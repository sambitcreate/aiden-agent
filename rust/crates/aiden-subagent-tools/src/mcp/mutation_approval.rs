//! Owner-bound one-shot MCP mutation approval core
//! (1:1 port of `main/services/subagents/subagent-mcp-mutation-approval.ts`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use aiden_subagents::approval_v2::{
    MAX_CANONICAL_ARGUMENT_BYTES, PrepareSubagentApprovalV2Input, SubagentApprovalLedgerV2,
    canonical_subagent_approval_arguments_v2,
};
use aiden_subagents::authority_v2::{
    SubagentMcpDestructiveProfileV2, SubagentMcpIdempotencyProfileV2, SubagentMcpMutationClassificationV2,
    SubagentMcpMutationEffectProfileV2, SubagentMcpOpenWorldProfileV2, SubagentMcpTaskSupportV2,
    parse_subagent_mcp_mutation_effect_profile_v2,
};
use aiden_subagents::safe_text::is_safe_subagent_identifier;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_SUBAGENT_MCP_MUTATION_DISPLAY_ARGUMENT_BYTES: usize = 8 * 1024;
pub const MAX_SUBAGENT_MCP_MUTATION_TIMEOUT_MS: u64 = 120_000;
pub const SUBAGENT_MCP_MUTATION_DIGEST_PREFIX_LENGTH: usize = 12;
const MAX_ESCAPED_CHARS: usize = 64 * 1024;
const CHILD_LABEL_LIMIT: usize = 120;

#[derive(Debug, Clone, PartialEq)]
pub struct PrepareSubagentMcpMutationApprovalV2Input {
    pub tree_root_id: String,
    pub run_id: String,
    pub child_id: String,
    pub child_label: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub owner_document_id: String,
    pub tool_call_id: String,
    pub agent_tool_name: String,
    pub authority_revision: u32,
    pub server_id: String,
    pub connection_fingerprint: String,
    pub tool_name: String,
    pub schema_hash: String,
    pub effect_profile: SubagentMcpMutationEffectProfileV2,
    pub arguments: Value,
    pub timeout_ms: u64,
    pub expires_at: i64,
    pub prior_unknown_effect: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentMcpMutationApprovalDetails {
    pub kind: String,
    pub child_label: String,
    pub server_id: String,
    pub tool_name: String,
    pub connection_digest_prefix: String,
    pub schema_digest_prefix: String,
    pub profile_digest_prefix: String,
    pub argument_digest_prefix: String,
    pub classification: SubagentMcpMutationClassificationV2,
    pub destructive: SubagentMcpDestructiveProfileV2,
    pub idempotency: SubagentMcpIdempotencyProfileV2,
    pub open_world: SubagentMcpOpenWorldProfileV2,
    pub task_support: SubagentMcpTaskSupportV2,
    pub timeout_ms: u64,
    pub canonical_arguments: String,
    pub prior_unknown_effect: bool,
    pub automatic_retry: bool,
    pub rollback_available: bool,
}

#[derive(Debug, Clone)]
pub struct PreparedMcpMutationApproval {
    pub approval_id: String,
    pub binding_digest: String,
    pub details: SubagentMcpMutationApprovalDetails,
}

/// `subagentMcpMutationArgumentDigestV2`.
pub fn subagent_mcp_mutation_argument_digest_v2(canonical_arguments: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"aiden-subagent-mcp-mutation-arguments-v2\0");
    hasher.update(canonical_arguments.as_bytes());
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// `subagentMcpMutationBindingDigestV2`.
pub fn subagent_mcp_mutation_binding_digest_v2(
    server_id: &str,
    connection_fingerprint: &str,
    tool_name: &str,
    schema_hash: &str,
    effect_profile_fingerprint: &str,
    canonical_arguments: &str,
    prior_unknown_effect: bool,
) -> String {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Payload<'a> {
        server_id: &'a str,
        connection_fingerprint: &'a str,
        tool_name: &'a str,
        schema_hash: &'a str,
        effect_profile_fingerprint: &'a str,
        canonical_arguments: &'a str,
        prior_unknown_effect: bool,
    }
    let json = serde_json::to_string(&Payload {
        server_id,
        connection_fingerprint,
        tool_name,
        schema_hash,
        effect_profile_fingerprint,
        canonical_arguments,
        prior_unknown_effect,
    })
    .unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(b"aiden-subagent-mcp-mutation-binding-v2\0");
    hasher.update(json.as_bytes());
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn unsafe_control_or_bidi(point: u32) -> bool {
    point <= 0x1f
        || (0x7f..=0x9f).contains(&point)
        || point == 0x061c
        || point == 0x200e
        || point == 0x200f
        || (0x2028..=0x202e).contains(&point)
        || (0x2066..=0x2069).contains(&point)
}

/// `escapeSubagentMcpMutationApprovalJson`.
pub fn escape_subagent_mcp_mutation_approval_json(canonical_json: &str) -> String {
    let mut out = String::with_capacity(canonical_json.len());
    for ch in canonical_json.chars() {
        let p = ch as u32;
        if unsafe_control_or_bidi(p) {
            out.push_str(&format!("\\u{{{:04x}}}", p));
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_exact_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_digest_prefix(value: &str) -> bool {
    value.len() == SUBAGENT_MCP_MUTATION_DIGEST_PREFIX_LENGTH
        && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_safe_single_line(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.encode_utf16().count() <= limit
        && value.trim() == value
        && !value.chars().any(|c| unsafe_control_or_bidi(c as u32))
}

fn validate_details(d: &SubagentMcpMutationApprovalDetails) -> bool {
    d.kind == "subagent-mcp-mutation"
        && is_safe_single_line(&d.child_label, CHILD_LABEL_LIMIT)
        && is_safe_subagent_identifier(&d.server_id)
        && is_safe_subagent_identifier(&d.tool_name)
        && is_digest_prefix(&d.connection_digest_prefix)
        && is_digest_prefix(&d.schema_digest_prefix)
        && is_digest_prefix(&d.profile_digest_prefix)
        && is_digest_prefix(&d.argument_digest_prefix)
        && (1..=MAX_SUBAGENT_MCP_MUTATION_TIMEOUT_MS).contains(&d.timeout_ms)
        && !d.canonical_arguments.is_empty()
        && d.canonical_arguments.encode_utf16().count() <= MAX_ESCAPED_CHARS
        && !d.canonical_arguments.chars().any(|c| unsafe_control_or_bidi(c as u32))
        && !d.automatic_retry
        && !d.rollback_available
}

struct MutationSnapshot {
    binding_digest: String,
    ledger_input: PrepareSubagentApprovalV2Input,
    details: SubagentMcpMutationApprovalDetails,
}

fn snapshot_mutation(
    input: &PrepareSubagentMcpMutationApprovalV2Input,
    redact: &dyn Fn(&str) -> Result<String, String>,
) -> Result<MutationSnapshot, String> {
    let ids_ok = [
        input.tree_root_id.as_str(),
        input.run_id.as_str(),
        input.child_id.as_str(),
        input.chat_id.as_str(),
        input.workspace_id.as_str(),
        input.tool_call_id.as_str(),
        input.agent_tool_name.as_str(),
        input.server_id.as_str(),
        input.tool_name.as_str(),
    ]
    .into_iter()
    .all(is_safe_subagent_identifier);
    if !ids_ok
        || input.owner_document_id.is_empty()
        || input.owner_document_id.len() > 256
        || input.owner_document_id.contains('\0')
        || !is_exact_hash(&input.connection_fingerprint)
        || !is_exact_hash(&input.schema_hash)
        || input.authority_revision < 1
        || !(1..=MAX_SUBAGENT_MCP_MUTATION_TIMEOUT_MS).contains(&input.timeout_ms)
        || input.expires_at <= 0
    {
        return Err("Invalid subagent MCP mutation approval binding.".to_owned());
    }
    let profile_val = aiden_json::to_value(&input.effect_profile)
        .map_err(|_| "Invalid subagent MCP mutation effect profile.".to_owned())?;
    let effect_profile = parse_subagent_mcp_mutation_effect_profile_v2(&profile_val)?;
    let canonical_arguments = canonical_subagent_approval_arguments_v2(&input.arguments, MAX_CANONICAL_ARGUMENT_BYTES)?;
    if canonical_arguments.len() > MAX_SUBAGENT_MCP_MUTATION_DISPLAY_ARGUMENT_BYTES {
        return Err("Subagent MCP mutation arguments are too large to review safely.".to_owned());
    }
    let redacted = redact(&canonical_arguments)
        .map_err(|_| "Subagent MCP mutation arguments could not be redacted.".to_owned())?;
    if redacted != canonical_arguments {
        return Err("Subagent MCP mutation arguments contained credential material.".to_owned());
    }
    let display_arguments = escape_subagent_mcp_mutation_approval_json(&canonical_arguments);
    let argument_digest = subagent_mcp_mutation_argument_digest_v2(&canonical_arguments);
    let binding_digest = subagent_mcp_mutation_binding_digest_v2(
        &input.server_id,
        &input.connection_fingerprint,
        &input.tool_name,
        &input.schema_hash,
        &effect_profile.fingerprint,
        &canonical_arguments,
        input.prior_unknown_effect,
    );
    let prefix = |s: &str| s[..SUBAGENT_MCP_MUTATION_DIGEST_PREFIX_LENGTH].to_owned();
    let details = SubagentMcpMutationApprovalDetails {
        kind: "subagent-mcp-mutation".to_owned(),
        child_label: input.child_label.clone(),
        server_id: input.server_id.clone(),
        tool_name: input.tool_name.clone(),
        connection_digest_prefix: prefix(&input.connection_fingerprint),
        schema_digest_prefix: prefix(&input.schema_hash),
        profile_digest_prefix: prefix(&effect_profile.fingerprint),
        argument_digest_prefix: prefix(&argument_digest),
        classification: effect_profile.classification,
        destructive: effect_profile.destructive,
        idempotency: effect_profile.idempotency,
        open_world: effect_profile.open_world,
        task_support: effect_profile.task_support,
        timeout_ms: input.timeout_ms,
        canonical_arguments: display_arguments,
        prior_unknown_effect: input.prior_unknown_effect,
        automatic_retry: false,
        rollback_available: false,
    };
    if !validate_details(&details) {
        return Err("Subagent MCP mutation approval details were unsafe.".to_owned());
    }
    let mut args_obj = Object::new();
    args_obj.insert("bindingDigest", Value::from(binding_digest.as_str()));
    Ok(MutationSnapshot {
        binding_digest,
        details,
        ledger_input: PrepareSubagentApprovalV2Input {
            tree_root_id: input.tree_root_id.clone(),
            run_id: input.run_id.clone(),
            child_id: input.child_id.clone(),
            chat_id: input.chat_id.clone(),
            workspace_id: input.workspace_id.clone(),
            owner_document_id: input.owner_document_id.clone(),
            tool_call_id: input.tool_call_id.clone(),
            tool_name: input.agent_tool_name.clone(),
            authority_revision: input.authority_revision,
            arguments: Value::Object(args_obj),
            expires_at: input.expires_at,
        },
    })
}

pub type FallibleRedactorFn = Arc<dyn Fn(&str) -> Result<String, String> + Send + Sync>;

/// `SubagentMcpMutationApprovalCoreV2`.
pub struct SubagentMcpMutationApprovalCoreV2 {
    redact: FallibleRedactorFn,
    ledger: Arc<Mutex<SubagentApprovalLedgerV2>>,
    prepared: Mutex<HashMap<String, MutationSnapshot>>,
}

impl SubagentMcpMutationApprovalCoreV2 {
    pub fn new(redact: FallibleRedactorFn, ledger: Arc<Mutex<SubagentApprovalLedgerV2>>) -> Self {
        Self { redact, ledger, prepared: Mutex::new(HashMap::new()) }
    }

    pub fn prepare(
        &self,
        input: &PrepareSubagentMcpMutationApprovalV2Input,
    ) -> Result<PreparedMcpMutationApproval, String> {
        let snapshot = snapshot_mutation(input, &|t| (self.redact)(t))?;
        let (approval_id, _) = {
            let mut ledger = self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            ledger.prepare(&snapshot.ledger_input)?
        };
        let binding_digest = snapshot.binding_digest.clone();
        let details = snapshot.details.clone();
        self.prepared.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(approval_id.clone(), snapshot);
        Ok(PreparedMcpMutationApproval { approval_id, binding_digest, details })
    }

    pub fn authorize(
        &self,
        approval_id: &str,
        owner_document_id: &str,
        current: &PrepareSubagentMcpMutationApprovalV2Input,
    ) -> bool {
        let expected_digest = {
            let guard = self.prepared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(exp) = guard.get(approval_id) else {
                return false;
            };
            exp.binding_digest.clone()
        };
        let Ok(live) = snapshot_mutation(current, &|t| (self.redact)(t)) else {
            return false;
        };
        if live.binding_digest != expected_digest {
            return false;
        }
        let mut ledger = self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        ledger.authorize(approval_id, owner_document_id, &live.ledger_input)
    }

    pub fn consume(&self, approval_id: &str, current: &PrepareSubagentMcpMutationApprovalV2Input) -> bool {
        let expected_digest = {
            let guard = self.prepared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(exp) = guard.get(approval_id) else {
                return false;
            };
            exp.binding_digest.clone()
        };
        let Ok(live) = snapshot_mutation(current, &|t| (self.redact)(t)) else {
            return false;
        };
        if live.binding_digest != expected_digest {
            return false;
        }
        let consumed = {
            let mut ledger = self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            ledger.consume(approval_id, &live.ledger_input)
        };
        if consumed {
            self.prepared.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(approval_id);
        }
        consumed
    }

    pub fn deny(&self, approval_id: &str, owner_document_id: &str) -> bool {
        let denied = {
            let mut ledger = self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            ledger.deny(approval_id, owner_document_id)
        };
        if denied {
            self.prepared.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(approval_id);
        }
        denied
    }
}
