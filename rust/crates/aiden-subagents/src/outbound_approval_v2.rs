//! Main-owned one-shot outbound approval broker for child web and read-only MCP calls
//! (1:1 port of `main/services/subagents/outbound-approval-v2.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::approval_v2::{
    PrepareSubagentApprovalV2Input, SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS, SubagentApprovalLedgerV2,
};
use crate::authority_v2::{SubagentAuthorityV2, SubagentMcpToolScopeV2};
use crate::wire::SubagentExecutionModeV2;

pub const SUBAGENT_EGRESS_APPROVAL_WINDOW_MS: i64 = 60_000;
pub const MAX_SUBAGENT_MCP_APPROVAL_ARGUMENT_BYTES: usize = 8 * 1024;
pub const MAX_SUBAGENT_OUTBOUND_APPROVAL_SUMMARY_CHARS: usize = 12_000;

/// Kind of child outbound tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentOutboundToolKindV2 {
    Web,
    Mcp,
}

/// MCP binding metadata required when `kind == Mcp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentOutboundMcpBindingV2 {
    pub server_id: String,
    pub connection_fingerprint: String,
    pub tool: SubagentMcpToolScopeV2,
}

/// Exact child-facing outbound tool binding (`SubagentOutboundToolBindingV2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentOutboundToolBindingV2 {
    pub tool_name: String,
    pub kind: SubagentOutboundToolKindV2,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<SubagentOutboundMcpBindingV2>,
}

/// Prompt sent to the owner renderer for approval (`Omit<ToolApprovalPrompt, "approvalId">`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentOutboundApprovalPromptV2 {
    pub stream_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub summary: String,
}

/// Result returned when `before_tool_call` blocks an invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeforeToolCallBlock {
    pub block: bool,
    pub reason: String,
}

/// Context passed into `before_tool_call`.
#[derive(Debug, Clone, PartialEq)]
pub struct OutboundBeforeToolCallContext {
    pub tool_call_id: String,
    pub tool_name: String,
    pub args: Value,
}

/// Effect passed into `consume`.
#[derive(Debug, Clone, PartialEq)]
pub struct OutboundConsumeInput {
    pub tool_call_id: String,
    pub tool_name: String,
    pub arguments: Value,
}

/// Equality check across every bound field of `SubagentAuthorityV2` (`sameSubagentAuthorityBindingV2`).
pub fn same_subagent_authority_binding_v2(
    expected: &SubagentAuthorityV2,
    current: Option<&SubagentAuthorityV2>,
) -> bool {
    let Some(curr) = current else {
        return false;
    };
    curr.version == expected.version
        && curr.grant_id == expected.grant_id
        && curr.tree_root_id == expected.tree_root_id
        && curr.run_id == expected.run_id
        && curr.parent_run_id == expected.parent_run_id
        && curr.depth == expected.depth
        && curr.authority_revision == expected.authority_revision
        && curr.generation_id == expected.generation_id
        && curr.chat_id == expected.chat_id
        && curr.workspace_id == expected.workspace_id
        && curr.workspace_revision == expected.workspace_revision
        && curr.owner_document_id == expected.owner_document_id
        && curr.provider_fingerprint == expected.provider_fingerprint
        && curr.model_fingerprint == expected.model_fingerprint
        && curr.context_revision == expected.context_revision
        && curr.execution == expected.execution
        && curr.context == expected.context
        && curr.thinking_level == expected.thinking_level
        && curr.expires_at == expected.expires_at
        && serde_json::to_string(&curr.capabilities).ok() == serde_json::to_string(&expected.capabilities).ok()
        && serde_json::to_string(&curr.budgets).ok() == serde_json::to_string(&expected.budgets).ok()
}

fn authority_allows(authority: &SubagentAuthorityV2, binding: &SubagentOutboundToolBindingV2) -> bool {
    let valid_execution = authority.execution == SubagentExecutionModeV2::Foreground
        || (authority.execution == SubagentExecutionModeV2::Background
            && authority.depth == 1
            && authority.parent_run_id.is_none());
    if !valid_execution {
        return false;
    }
    match binding.kind {
        SubagentOutboundToolKindV2::Web => authority.capabilities.web && binding.mcp.is_none(),
        SubagentOutboundToolKindV2::Mcp => {
            let Some(mcp) = binding.mcp.as_ref() else {
                return false;
            };
            if !matches!(mcp.tool, SubagentMcpToolScopeV2::Read { .. }) {
                return false;
            }
            authority.capabilities.mcp.iter().any(|scope| {
                scope.server_id == mcp.server_id
                    && scope.connection_fingerprint == mcp.connection_fingerprint
                    && scope.tools.iter().any(|tool| {
                        tool.tool_name() == mcp.tool.tool_name()
                            && tool.schema_hash() == mcp.tool.schema_hash()
                            && matches!(tool, SubagentMcpToolScopeV2::Read { .. })
                    })
            })
        }
    }
}

fn canonical_approval_value(value: &Value) -> Result<Value, String> {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => Ok(value.clone()),
        Value::Number(n) => {
            if n.as_f64().is_some_and(f64::is_finite) {
                Ok(value.clone())
            } else {
                Err("Subagent approval arguments are not displayable.".to_owned())
            }
        }
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(canonical_approval_value(item)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut sorted = Map::new();
            for key in keys {
                if let Some(v) = map.get(key) {
                    sorted.insert(key.clone(), canonical_approval_value(v)?);
                }
            }
            Ok(Value::Object(sorted))
        }
    }
}

/// Builds the exact user-facing approval summary (`subagentOutboundApprovalSummaryV2`).
pub fn subagent_outbound_approval_summary_v2(
    binding: &SubagentOutboundToolBindingV2,
    arguments_value: &Value,
) -> Result<String, String> {
    let canonical = canonical_approval_value(arguments_value)?;
    let args = canonical.as_object().ok_or_else(|| "Subagent approval arguments are not displayable.".to_owned())?;
    let summary = match binding.kind {
        SubagentOutboundToolKindV2::Web => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| "Subagent web approval query is invalid.".to_owned())?;
            let result_count = args.get("numResults").cloned().unwrap_or_else(|| Value::Number(5u64.into()));
            let query_json = serde_json::to_string(query).unwrap_or_default();
            let count_json = serde_json::to_string(&result_count).unwrap_or_default();
            format!("Search the public web\nQuery: {query_json}\nResults: {count_json}")
        }
        SubagentOutboundToolKindV2::Mcp => {
            let mcp = binding.mcp.as_ref().ok_or_else(|| "Subagent MCP approval binding is invalid.".to_owned())?;
            let canonical_args = serde_json::to_string(&canonical).unwrap_or_default();
            if canonical_args.len() > MAX_SUBAGENT_MCP_APPROVAL_ARGUMENT_BYTES {
                return Err("Subagent MCP approval arguments are too large to review safely.".to_owned());
            }
            format!(
                "Call server-declared read-only MCP tool {}:{}\nThe configured server controls the actual effect.\nArguments: {}",
                mcp.server_id,
                mcp.tool.tool_name(),
                canonical_args
            )
        }
    };
    if summary.chars().count() > MAX_SUBAGENT_OUTBOUND_APPROVAL_SUMMARY_CHARS {
        return Err("Subagent approval summary is too large to review safely.".to_owned());
    }
    Ok(summary)
}

pub type CurrentAuthorityFn = Arc<dyn Fn(&str) -> Option<SubagentAuthorityV2> + Send + Sync>;
pub type RequestOutboundApprovalFn = Arc<
    dyn Fn(
            SubagentOutboundApprovalPromptV2,
            Option<CancellationToken>,
            String,
        ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone)]
struct PendingAuthorized {
    approval_id: String,
    expires_at: i64,
    tool_name: String,
}

/// Main-owned one-shot outbound approval broker (`createSubagentOutboundApprovalBrokerV2`).
pub struct SubagentOutboundApprovalBrokerV2 {
    authority: SubagentAuthorityV2,
    child_id: String,
    tools: HashMap<String, SubagentOutboundToolBindingV2>,
    ledger: Arc<Mutex<SubagentApprovalLedgerV2>>,
    current_authority: CurrentAuthorityFn,
    request_approval: RequestOutboundApprovalFn,
    clock: Arc<dyn Clock>,
    authorized: Mutex<HashMap<String, PendingAuthorized>>,
}

impl SubagentOutboundApprovalBrokerV2 {
    pub fn new(
        authority: SubagentAuthorityV2,
        child_id: String,
        tools_list: Vec<SubagentOutboundToolBindingV2>,
        ledger: Arc<Mutex<SubagentApprovalLedgerV2>>,
        current_authority: CurrentAuthorityFn,
        request_approval: RequestOutboundApprovalFn,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, String> {
        let mut tools = HashMap::with_capacity(tools_list.len());
        for tool in tools_list {
            if tools.contains_key(&tool.tool_name) {
                return Err("Duplicate subagent outbound tool approval binding.".to_owned());
            }
            if !authority_allows(&authority, &tool) {
                return Err("Subagent outbound tool exceeds its authority ceiling.".to_owned());
            }
            tools.insert(tool.tool_name.clone(), tool);
        }
        Ok(Self {
            authority,
            child_id,
            tools,
            ledger,
            current_authority,
            request_approval,
            clock,
            authorized: Mutex::new(HashMap::new()),
        })
    }

    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// Evaluates approval before an outbound tool executes. Returns `None` if allowed, or
    /// `Some(BeforeToolCallBlock)` if blocked.
    pub async fn before_tool_call(
        &self,
        context: &OutboundBeforeToolCallContext,
        cancel: Option<CancellationToken>,
    ) -> Option<BeforeToolCallBlock> {
        self.before_tool_call_with_args_provider(
            &context.tool_call_id,
            &context.tool_name,
            || context.args.clone(),
            cancel,
        )
        .await
    }

    /// Variant that reads arguments dynamically (mirrors JS mutable object references across await).
    pub async fn before_tool_call_with_args_provider<F>(
        &self,
        tool_call_id: &str,
        tool_name: &str,
        get_args: F,
        cancel: Option<CancellationToken>,
    ) -> Option<BeforeToolCallBlock>
    where
        F: Fn() -> Value,
    {
        let tool = self.tools.get(tool_name)?;
        let authority = (self.current_authority)(&self.authority.run_id);
        let Some(authority) = authority else {
            return Some(BeforeToolCallBlock {
                block: true,
                reason: "This subagent authority expired or was revoked.".to_owned(),
            });
        };
        if !same_subagent_authority_binding_v2(&self.authority, Some(&authority))
            || authority.expires_at <= self.now_ms()
        {
            return Some(BeforeToolCallBlock {
                block: true,
                reason: "This subagent authority expired or was revoked.".to_owned(),
            });
        }
        if !authority_allows(&authority, tool) {
            return Some(BeforeToolCallBlock {
                block: true,
                reason: "This subagent tool is no longer authorized.".to_owned(),
            });
        }
        let approval_window_ms = if authority.execution == SubagentExecutionModeV2::Background {
            SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS
        } else {
            SUBAGENT_EGRESS_APPROVAL_WINDOW_MS
        };
        let expires_at = authority.expires_at.min(self.now_ms() + approval_window_ms);
        let build_exact = || PrepareSubagentApprovalV2Input {
            tree_root_id: authority.tree_root_id.clone(),
            run_id: authority.run_id.clone(),
            child_id: self.child_id.clone(),
            chat_id: authority.chat_id.clone(),
            workspace_id: authority.workspace_id.clone(),
            owner_document_id: authority.owner_document_id.clone(),
            tool_call_id: tool_call_id.to_owned(),
            tool_name: tool_name.to_owned(),
            authority_revision: authority.authority_revision,
            arguments: get_args().into(),
            expires_at,
        };

        let (prepared_approval_id, _prepared_binding) = {
            let mut ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
            match ledger.prepare(&build_exact()) {
                Ok(entry) => entry,
                Err(_) => {
                    return Some(BeforeToolCallBlock {
                        block: true,
                        reason: "This subagent action could not be prepared for approval.".to_owned(),
                    });
                }
            }
        };

        let summary = match subagent_outbound_approval_summary_v2(tool, &get_args()) {
            Ok(s) => s,
            Err(_) => {
                let mut ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
                ledger.deny(&prepared_approval_id, &authority.owner_document_id);
                return Some(BeforeToolCallBlock {
                    block: true,
                    reason: "This subagent action is too large to review safely.".to_owned(),
                });
            }
        };

        let prompt = SubagentOutboundApprovalPromptV2 {
            stream_id: authority.generation_id.clone(),
            tool_call_id: tool_call_id.to_owned(),
            tool_name: tool_name.to_owned(),
            summary,
        };
        let allowed =
            (self.request_approval)(prompt, cancel.clone(), authority.owner_document_id.clone()).await.unwrap_or(false);

        if !allowed {
            let mut ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
            ledger.deny(&prepared_approval_id, &authority.owner_document_id);
            let reason = if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
                "This subagent action was cancelled."
            } else {
                "The user denied this subagent action."
            };
            return Some(BeforeToolCallBlock { block: true, reason: reason.to_owned() });
        }

        let live = (self.current_authority)(&authority.run_id);
        let live_ok = live.as_ref().is_some_and(|l| {
            same_subagent_authority_binding_v2(&authority, Some(l))
                && l.expires_at > self.now_ms()
                && authority_allows(l, tool)
        });
        if !live_ok {
            let mut ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
            ledger.deny(&prepared_approval_id, &authority.owner_document_id);
            return Some(BeforeToolCallBlock {
                block: true,
                reason: "This subagent authority changed after approval.".to_owned(),
            });
        }

        let current = build_exact();
        let authorized_ok = {
            let mut ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
            if ledger.authorize(&prepared_approval_id, &authority.owner_document_id, &current) {
                true
            } else {
                ledger.deny(&prepared_approval_id, &authority.owner_document_id);
                false
            }
        };
        if !authorized_ok {
            return Some(BeforeToolCallBlock {
                block: true,
                reason: "This subagent approval expired or no longer matches the action.".to_owned(),
            });
        }

        let mut authorized = self.authorized.lock().unwrap_or_else(|e| e.into_inner());
        authorized.insert(
            tool_call_id.to_owned(),
            PendingAuthorized { approval_id: prepared_approval_id, expires_at, tool_name: tool_name.to_owned() },
        );
        None
    }

    /// Consumes the one-shot approval at effect execution time.
    pub fn consume(&self, effect: &OutboundConsumeInput) -> Result<(), String> {
        let pending = {
            let mut authorized = self.authorized.lock().unwrap_or_else(|e| e.into_inner());
            authorized.remove(&effect.tool_call_id)
        };
        let Some(pending) = pending else {
            return Err("This subagent action does not have a live one-shot approval.".to_owned());
        };
        if pending.tool_name != effect.tool_name {
            let mut ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
            ledger.deny(&pending.approval_id, &self.authority.owner_document_id);
            return Err("This subagent action does not have a live one-shot approval.".to_owned());
        }
        let tool = self.tools.get(&effect.tool_name);
        let authority = (self.current_authority)(&self.authority.run_id);
        let current = PrepareSubagentApprovalV2Input {
            tree_root_id: self.authority.tree_root_id.clone(),
            run_id: self.authority.run_id.clone(),
            child_id: self.child_id.clone(),
            chat_id: self.authority.chat_id.clone(),
            workspace_id: self.authority.workspace_id.clone(),
            owner_document_id: self.authority.owner_document_id.clone(),
            tool_call_id: effect.tool_call_id.clone(),
            tool_name: effect.tool_name.clone(),
            authority_revision: self.authority.authority_revision,
            arguments: effect.arguments.clone().into(),
            expires_at: pending.expires_at,
        };
        let mut ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
        let ok = tool.is_some_and(|t| {
            authority.as_ref().is_some_and(|a| {
                same_subagent_authority_binding_v2(&self.authority, Some(a))
                    && a.expires_at > self.now_ms()
                    && authority_allows(a, t)
                    && ledger.consume(&pending.approval_id, &current)
            })
        });
        if !ok {
            ledger.deny(&pending.approval_id, &self.authority.owner_document_id);
            return Err("This subagent approval expired, changed, was revoked, or was already used.".to_owned());
        }
        Ok(())
    }
}
