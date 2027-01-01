//! Subagent V2 authority, capability intersection, budget intersection, and MCP effect profiles
//! (port of `main/services/subagents/authority-v2.ts`).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use aiden_approvals::subagent_run_grant::{SubagentAuthorityLike, subagent_authority_digest_from_json};
use aiden_json::Value;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

use crate::safe_text::is_safe_subagent_identifier;
use crate::wire::{SubagentContextModeV2, SubagentExecutionModeV2};

pub const SUBAGENT_AUTHORITY_VERSION: u8 = 2;
pub const MAX_SUBAGENT_MCP_SCOPES: usize = 16;
pub const MAX_SUBAGENT_MCP_TOOLS_PER_SCOPE: usize = 32;
pub const MAX_SUBAGENT_TREE_DEPTH: u32 = 2;

const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const CAPABILITY_KEYS: [&str; 6] = ["workspaceRead", "workspaceWrite", "shell", "web", "delegation", "mcp"];
const BUDGET_KEYS: [&str; 10] = [
    "deadlineMs",
    "maxTurns",
    "maxToolCalls",
    "maxOutputChars",
    "maxTokens",
    "maxLaunches",
    "maxDepth",
    "maxActive",
    "maxQueued",
    "maxNetworkOperations",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentMcpMutationClassificationV2 {
    DeclaredMutating,
    UnprovenMutating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentMcpDestructiveProfileV2 {
    Destructive,
    Additive,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentMcpIdempotencyProfileV2 {
    Idempotent,
    NotDeclared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentMcpOpenWorldProfileV2 {
    Open,
    Closed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentMcpTaskSupportV2 {
    Forbidden,
    Optional,
}

/// `SubagentMcpMutationEffectProfileV2`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentMcpMutationEffectProfileV2 {
    pub classification: SubagentMcpMutationClassificationV2,
    pub destructive: SubagentMcpDestructiveProfileV2,
    pub idempotency: SubagentMcpIdempotencyProfileV2,
    pub open_world: SubagentMcpOpenWorldProfileV2,
    pub task_support: SubagentMcpTaskSupportV2,
    pub fingerprint: String,
}

/// `SubagentMcpToolScopeV2`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case")]
pub enum SubagentMcpToolScopeV2 {
    #[serde(rename_all = "camelCase")]
    Read { tool_name: String, schema_hash: String },
    #[serde(rename_all = "camelCase")]
    Mutating { tool_name: String, schema_hash: String, effect_profile: SubagentMcpMutationEffectProfileV2 },
}

impl SubagentMcpToolScopeV2 {
    pub fn tool_name(&self) -> &str {
        match self {
            Self::Read { tool_name, .. } | Self::Mutating { tool_name, .. } => tool_name,
        }
    }

    pub fn schema_hash(&self) -> &str {
        match self {
            Self::Read { schema_hash, .. } | Self::Mutating { schema_hash, .. } => schema_hash,
        }
    }

    pub fn is_read(&self) -> bool {
        matches!(self, Self::Read { .. })
    }
}

/// `SubagentMcpScopeV2`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentMcpScopeV2 {
    pub server_id: String,
    pub connection_fingerprint: String,
    pub tools: Vec<SubagentMcpToolScopeV2>,
}

/// `SubagentCapabilitySetV2`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentCapabilitySetV2 {
    pub workspace_read: bool,
    pub workspace_write: bool,
    pub shell: bool,
    pub web: bool,
    pub delegation: bool,
    pub mcp: Vec<SubagentMcpScopeV2>,
}

/// `SubagentBudgetV2`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentBudgetV2 {
    pub deadline_ms: u64,
    pub max_turns: u32,
    pub max_tool_calls: u32,
    pub max_output_chars: u32,
    pub max_tokens: u64,
    pub max_launches: u32,
    pub max_depth: u32,
    pub max_active: u32,
    pub max_queued: u32,
    pub max_network_operations: u32,
}

/// `SubagentRolloutPolicyV2`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRolloutPolicyV2 {
    pub background: bool,
    pub fork: bool,
    pub workspace_write: bool,
    pub shell: bool,
    pub web: bool,
    pub mcp: bool,
    pub delegation: bool,
}

/// `SubagentAuthorityV2`. It is only ever read through [`parse_subagent_authority_v2`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "serde_json::Value")]
pub struct SubagentAuthorityV2 {
    pub version: u8,
    pub grant_id: String,
    pub tree_root_id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    pub depth: u32,
    pub authority_revision: u32,
    pub generation_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub workspace_revision: String,
    pub owner_document_id: String,
    pub provider_fingerprint: String,
    pub model_fingerprint: String,
    pub context_revision: String,
    pub execution: SubagentExecutionModeV2,
    pub context: SubagentContextModeV2,
    pub thinking_level: String,
    pub capabilities: SubagentCapabilitySetV2,
    pub budgets: SubagentBudgetV2,
    pub expires_at: i64,
}

/// Input to [`create_subagent_authority_v2`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateSubagentAuthorityV2Input {
    pub grant_id: String,
    pub tree_root_id: String,
    pub run_id: String,
    pub parent_run_id: Option<String>,
    pub depth: u32,
    pub authority_revision: u32,
    pub generation_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub workspace_revision: String,
    pub owner_document_id: String,
    pub provider_fingerprint: String,
    pub model_fingerprint: String,
    pub context_revision: String,
    pub execution: SubagentExecutionModeV2,
    pub context: SubagentContextModeV2,
    pub thinking_level: String,
    #[serde(deserialize_with = "stored_capabilities")]
    pub capabilities: SubagentCapabilitySetV2,
    #[serde(deserialize_with = "stored_budgets")]
    pub budgets: SubagentBudgetV2,
    pub expires_at: i64,
}

/// `subagentAuthorityDigestV2`.
pub fn subagent_authority_digest_v2(authority: &SubagentAuthorityV2) -> String {
    let serialized = serde_json::to_string(authority).unwrap_or_default();
    subagent_authority_digest_from_json(&serialized)
}

impl SubagentAuthorityLike for SubagentAuthorityV2 {
    fn expires_at_ms(&self) -> i64 {
        self.expires_at
    }

    fn authority_digest(&self) -> String {
        subagent_authority_digest_v2(self)
    }
}

/// `subagentMcpEffectProfileFingerprintV2`.
pub fn subagent_mcp_effect_profile_fingerprint_v2(
    classification: SubagentMcpMutationClassificationV2,
    destructive: SubagentMcpDestructiveProfileV2,
    idempotency: SubagentMcpIdempotencyProfileV2,
    open_world: SubagentMcpOpenWorldProfileV2,
    task_support: SubagentMcpTaskSupportV2,
) -> String {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ProfilePayload {
        classification: SubagentMcpMutationClassificationV2,
        destructive: SubagentMcpDestructiveProfileV2,
        idempotency: SubagentMcpIdempotencyProfileV2,
        open_world: SubagentMcpOpenWorldProfileV2,
        task_support: SubagentMcpTaskSupportV2,
    }
    let json =
        serde_json::to_string(&ProfilePayload { classification, destructive, idempotency, open_world, task_support })
            .unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(b"aiden-subagent-mcp-effect-profile-v2\0");
    hasher.update(json.as_bytes());
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn is_exact_fingerprint(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn bounded_private_identity(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.contains('\0')
}

fn has_exact_keys(obj: &aiden_json::Object, expected: &[&str]) -> bool {
    obj.len() == expected.len() && expected.iter().all(|k| obj.contains_key(k))
}

fn bounded_positive_u64(value: Option<&Value>, max: u64, field: &str) -> Result<u64, String> {
    let Some(n) = value.and_then(Value::as_f64) else {
        return Err(format!("Invalid subagent {field}."));
    };
    if !n.is_finite() || n.fract() != 0.0 || n < 1.0 || n > max as f64 {
        return Err(format!("Invalid subagent {field}."));
    }
    Ok(n as u64)
}

/// `parseSubagentMcpMutationEffectProfileV2`.
pub fn parse_subagent_mcp_mutation_effect_profile_v2(
    value: &Value,
) -> Result<SubagentMcpMutationEffectProfileV2, String> {
    let Some(obj) = value.as_object() else {
        return Err("Invalid subagent MCP mutation effect profile.".to_owned());
    };
    if !has_exact_keys(
        obj,
        &["classification", "destructive", "idempotency", "openWorld", "taskSupport", "fingerprint"],
    ) {
        return Err("Invalid subagent MCP mutation effect profile fields.".to_owned());
    }
    let classification = match obj.get("classification").and_then(Value::as_str) {
        Some("declared_mutating") => SubagentMcpMutationClassificationV2::DeclaredMutating,
        Some("unproven_mutating") => SubagentMcpMutationClassificationV2::UnprovenMutating,
        _ => return Err("Invalid or stale subagent MCP mutation effect profile.".to_owned()),
    };
    let destructive = match obj.get("destructive").and_then(Value::as_str) {
        Some("destructive") => SubagentMcpDestructiveProfileV2::Destructive,
        Some("additive") => SubagentMcpDestructiveProfileV2::Additive,
        Some("unknown") => SubagentMcpDestructiveProfileV2::Unknown,
        _ => return Err("Invalid or stale subagent MCP mutation effect profile.".to_owned()),
    };
    let idempotency = match obj.get("idempotency").and_then(Value::as_str) {
        Some("idempotent") => SubagentMcpIdempotencyProfileV2::Idempotent,
        Some("not_declared") => SubagentMcpIdempotencyProfileV2::NotDeclared,
        _ => return Err("Invalid or stale subagent MCP mutation effect profile.".to_owned()),
    };
    let open_world = match obj.get("openWorld").and_then(Value::as_str) {
        Some("open") => SubagentMcpOpenWorldProfileV2::Open,
        Some("closed") => SubagentMcpOpenWorldProfileV2::Closed,
        Some("unknown") => SubagentMcpOpenWorldProfileV2::Unknown,
        _ => return Err("Invalid or stale subagent MCP mutation effect profile.".to_owned()),
    };
    let task_support = match obj.get("taskSupport").and_then(Value::as_str) {
        Some("forbidden") => SubagentMcpTaskSupportV2::Forbidden,
        Some("optional") => SubagentMcpTaskSupportV2::Optional,
        _ => return Err("Invalid or stale subagent MCP mutation effect profile.".to_owned()),
    };
    let expected =
        subagent_mcp_effect_profile_fingerprint_v2(classification, destructive, idempotency, open_world, task_support);
    let fingerprint = obj.get("fingerprint").and_then(Value::as_str).unwrap_or_default();
    if fingerprint != expected {
        return Err("Invalid or stale subagent MCP mutation effect profile.".to_owned());
    }
    Ok(SubagentMcpMutationEffectProfileV2 {
        classification,
        destructive,
        idempotency,
        open_world,
        task_support,
        fingerprint: fingerprint.to_owned(),
    })
}

fn parse_mcp_scopes(value: &Value) -> Result<Vec<SubagentMcpScopeV2>, String> {
    let Some(arr) = value.as_array() else {
        return Err("Invalid subagent MCP scope.".to_owned());
    };
    if arr.len() > MAX_SUBAGENT_MCP_SCOPES {
        return Err("Invalid subagent MCP scope.".to_owned());
    }
    let mut servers = HashSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            return Err("Invalid subagent MCP scope fields.".to_owned());
        };
        if !has_exact_keys(obj, &["serverId", "connectionFingerprint", "tools"]) {
            return Err("Invalid subagent MCP scope fields.".to_owned());
        }
        let server_id = obj
            .get("serverId")
            .and_then(Value::as_str)
            .filter(|s| is_safe_subagent_identifier(s))
            .ok_or_else(|| "Invalid subagent MCP server identity.".to_owned())?;
        if !servers.insert(server_id.to_owned()) {
            return Err("Duplicate subagent MCP server scope.".to_owned());
        }
        let conn_fp = obj
            .get("connectionFingerprint")
            .and_then(Value::as_str)
            .filter(|s| is_exact_fingerprint(s))
            .ok_or_else(|| "Invalid subagent MCP tool scope.".to_owned())?;
        let tools_arr = obj
            .get("tools")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty() && a.len() <= MAX_SUBAGENT_MCP_TOOLS_PER_SCOPE)
            .ok_or_else(|| "Invalid subagent MCP tool scope.".to_owned())?;
        let mut tool_names = HashSet::new();
        let mut tools = Vec::with_capacity(tools_arr.len());
        for t in tools_arr {
            let Some(tobj) = t.as_object() else {
                return Err("Invalid subagent MCP tool binding.".to_owned());
            };
            let schema_hash = tobj
                .get("schemaHash")
                .and_then(Value::as_str)
                .filter(|s| is_exact_fingerprint(s))
                .ok_or_else(|| "Invalid subagent MCP tool binding.".to_owned())?;
            let effect = tobj
                .get("effect")
                .and_then(Value::as_str)
                .ok_or_else(|| "Invalid subagent MCP tool binding.".to_owned())?;
            match effect {
                "read" => {
                    if !has_exact_keys(tobj, &["toolName", "schemaHash", "effect"]) {
                        return Err("Invalid subagent MCP tool binding fields.".to_owned());
                    }
                    let tool_name = tobj
                        .get("toolName")
                        .and_then(Value::as_str)
                        .filter(|s| is_safe_subagent_identifier(s))
                        .ok_or_else(|| "Invalid subagent MCP tool identity.".to_owned())?;
                    if !tool_names.insert(tool_name.to_owned()) {
                        return Err("Duplicate subagent MCP tool scope.".to_owned());
                    }
                    tools.push(SubagentMcpToolScopeV2::Read {
                        tool_name: tool_name.to_owned(),
                        schema_hash: schema_hash.to_owned(),
                    });
                }
                "mutating" => {
                    if !has_exact_keys(tobj, &["toolName", "schemaHash", "effect", "effectProfile"]) {
                        return Err("Invalid subagent MCP tool binding fields.".to_owned());
                    }
                    let tool_name = tobj
                        .get("toolName")
                        .and_then(Value::as_str)
                        .filter(|s| is_safe_subagent_identifier(s))
                        .ok_or_else(|| "Invalid subagent MCP tool identity.".to_owned())?;
                    if !tool_names.insert(tool_name.to_owned()) {
                        return Err("Duplicate subagent MCP tool scope.".to_owned());
                    }
                    let profile = parse_subagent_mcp_mutation_effect_profile_v2(
                        tobj.get("effectProfile").ok_or_else(|| "Invalid subagent MCP tool binding.".to_owned())?,
                    )?;
                    tools.push(SubagentMcpToolScopeV2::Mutating {
                        tool_name: tool_name.to_owned(),
                        schema_hash: schema_hash.to_owned(),
                        effect_profile: profile,
                    });
                }
                _ => return Err("Invalid subagent MCP tool binding.".to_owned()),
            }
        }
        out.push(SubagentMcpScopeV2 {
            server_id: server_id.to_owned(),
            connection_fingerprint: conn_fp.to_owned(),
            tools,
        });
    }
    Ok(out)
}

/// `parseSubagentCapabilitySetV2`.
pub fn parse_subagent_capability_set_v2(value: &Value) -> Result<SubagentCapabilitySetV2, String> {
    let Some(obj) = value.as_object() else {
        return Err("Invalid subagent V2 capability fields.".to_owned());
    };
    if !has_exact_keys(obj, &CAPABILITY_KEYS) {
        return Err("Invalid subagent V2 capability fields.".to_owned());
    }
    let bool_field =
        |k: &str| obj.get(k).and_then(Value::as_bool).ok_or_else(|| "Invalid subagent V2 capability value.".to_owned());
    Ok(SubagentCapabilitySetV2 {
        workspace_read: bool_field("workspaceRead")?,
        workspace_write: bool_field("workspaceWrite")?,
        shell: bool_field("shell")?,
        web: bool_field("web")?,
        delegation: bool_field("delegation")?,
        mcp: parse_mcp_scopes(obj.get("mcp").ok_or_else(|| "Invalid subagent MCP scope.".to_owned())?)?,
    })
}

/// `parseSubagentBudgetV2`.
pub fn parse_subagent_budget_v2(value: &Value) -> Result<SubagentBudgetV2, String> {
    let Some(obj) = value.as_object() else {
        return Err("Invalid subagent V2 budget fields.".to_owned());
    };
    if !has_exact_keys(obj, &BUDGET_KEYS) {
        return Err("Invalid subagent V2 budget fields.".to_owned());
    }
    Ok(SubagentBudgetV2 {
        deadline_ms: bounded_positive_u64(obj.get("deadlineMs"), 24 * 60 * 60_000, "deadline budget")?,
        max_turns: bounded_positive_u64(obj.get("maxTurns"), 128, "turn budget")? as u32,
        max_tool_calls: bounded_positive_u64(obj.get("maxToolCalls"), 512, "tool-call budget")? as u32,
        max_output_chars: bounded_positive_u64(obj.get("maxOutputChars"), 1_000_000, "output budget")? as u32,
        max_tokens: bounded_positive_u64(obj.get("maxTokens"), 10_000_000, "token budget")?,
        max_launches: bounded_positive_u64(obj.get("maxLaunches"), 64, "launch budget")? as u32,
        max_depth: bounded_positive_u64(obj.get("maxDepth"), u64::from(MAX_SUBAGENT_TREE_DEPTH), "depth budget")?
            as u32,
        max_active: bounded_positive_u64(obj.get("maxActive"), 32, "active-child budget")? as u32,
        max_queued: bounded_positive_u64(obj.get("maxQueued"), 32, "queued-child budget")? as u32,
        max_network_operations: bounded_positive_u64(obj.get("maxNetworkOperations"), 512, "network-operation budget")?
            as u32,
    })
}

fn validate_mcp_scopes_typed(scopes: &[SubagentMcpScopeV2]) -> Result<(), String> {
    if scopes.len() > MAX_SUBAGENT_MCP_SCOPES {
        return Err("Invalid subagent MCP scope.".to_owned());
    }
    let mut servers = HashSet::new();
    for s in scopes {
        if !is_safe_subagent_identifier(&s.server_id) {
            return Err("Invalid subagent MCP server identity.".to_owned());
        }
        if !servers.insert(&s.server_id) {
            return Err("Duplicate subagent MCP server scope.".to_owned());
        }
        if !is_exact_fingerprint(&s.connection_fingerprint)
            || s.tools.is_empty()
            || s.tools.len() > MAX_SUBAGENT_MCP_TOOLS_PER_SCOPE
        {
            return Err("Invalid subagent MCP tool scope.".to_owned());
        }
        let mut names = HashSet::new();
        for t in &s.tools {
            if !is_safe_subagent_identifier(t.tool_name()) {
                return Err("Invalid subagent MCP tool identity.".to_owned());
            }
            if !is_exact_fingerprint(t.schema_hash()) {
                return Err("Invalid subagent MCP tool binding.".to_owned());
            }
            if !names.insert(t.tool_name()) {
                return Err("Duplicate subagent MCP tool scope.".to_owned());
            }
            if let SubagentMcpToolScopeV2::Mutating { effect_profile, .. } = t {
                let expected = subagent_mcp_effect_profile_fingerprint_v2(
                    effect_profile.classification,
                    effect_profile.destructive,
                    effect_profile.idempotency,
                    effect_profile.open_world,
                    effect_profile.task_support,
                );
                if effect_profile.fingerprint != expected {
                    return Err("Invalid or stale subagent MCP mutation effect profile.".to_owned());
                }
            }
        }
    }
    Ok(())
}

fn validate_budget_typed(b: &SubagentBudgetV2) -> Result<(), String> {
    if b.deadline_ms == 0 || b.deadline_ms > 24 * 60 * 60_000 {
        return Err("Invalid subagent deadline budget.".to_owned());
    }
    if b.max_turns == 0 || b.max_turns > 128 {
        return Err("Invalid subagent turn budget.".to_owned());
    }
    if b.max_tool_calls == 0 || b.max_tool_calls > 512 {
        return Err("Invalid subagent tool-call budget.".to_owned());
    }
    if b.max_output_chars == 0 || b.max_output_chars > 1_000_000 {
        return Err("Invalid subagent output budget.".to_owned());
    }
    if b.max_tokens == 0 || b.max_tokens > 10_000_000 {
        return Err("Invalid subagent token budget.".to_owned());
    }
    if b.max_launches == 0 || b.max_launches > 64 {
        return Err("Invalid subagent launch budget.".to_owned());
    }
    if b.max_depth == 0 || b.max_depth > MAX_SUBAGENT_TREE_DEPTH {
        return Err("Invalid subagent depth budget.".to_owned());
    }
    if b.max_active == 0 || b.max_active > 32 {
        return Err("Invalid subagent active-child budget.".to_owned());
    }
    if b.max_queued == 0 || b.max_queued > 32 {
        return Err("Invalid subagent queued-child budget.".to_owned());
    }
    if b.max_network_operations == 0 || b.max_network_operations > 512 {
        return Err("Invalid subagent network-operation budget.".to_owned());
    }
    Ok(())
}

fn mcp_pair_key(scope: &SubagentMcpScopeV2, tool: &SubagentMcpToolScopeV2) -> String {
    let (effect, fp) = match tool {
        SubagentMcpToolScopeV2::Read { .. } => ("read", "read"),
        SubagentMcpToolScopeV2::Mutating { effect_profile, .. } => ("mutating", effect_profile.fingerprint.as_str()),
    };
    format!(
        "{}\0{}\0{}\0{}\0{effect}\0{fp}",
        scope.server_id,
        scope.connection_fingerprint,
        tool.tool_name(),
        tool.schema_hash()
    )
}

fn mcp_pairs(scopes: &[SubagentMcpScopeV2]) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for s in scopes {
        for t in &s.tools {
            set.insert(mcp_pair_key(s, t));
        }
    }
    set
}

fn intersect_mcp(scopes_list: &[&[SubagentMcpScopeV2]]) -> Vec<SubagentMcpScopeV2> {
    let Some(&first) = scopes_list.first() else {
        return Vec::new();
    };
    let mut remaining = mcp_pairs(first);
    for &scopes in &scopes_list[1..] {
        let allowed = mcp_pairs(scopes);
        remaining.retain(|k| allowed.contains(k));
    }
    let mut grouped: BTreeMap<(String, String), Vec<SubagentMcpToolScopeV2>> = BTreeMap::new();
    for pair in remaining {
        let parts: Vec<&str> = pair.split('\0').collect();
        if parts.len() != 6 {
            continue;
        }
        let (server_id, conn_fp, tool_name, schema_hash, effect, fp) =
            (parts[0], parts[1], parts[2], parts[3], parts[4], parts[5]);
        let found =
            first.iter().find(|s| s.server_id == server_id && s.connection_fingerprint == conn_fp).and_then(|s| {
                s.tools.iter().find(|t| {
                    t.tool_name() == tool_name
                        && t.schema_hash() == schema_hash
                        && match (effect, t) {
                            ("read", SubagentMcpToolScopeV2::Read { .. }) => true,
                            ("mutating", SubagentMcpToolScopeV2::Mutating { effect_profile, .. }) => {
                                effect_profile.fingerprint == fp
                            }
                            _ => false,
                        }
                })
            });
        if let Some(t) = found {
            grouped.entry((server_id.to_owned(), conn_fp.to_owned())).or_default().push(t.clone());
        }
    }
    grouped
        .into_iter()
        .map(|((server_id, connection_fingerprint), tools)| SubagentMcpScopeV2 {
            server_id,
            connection_fingerprint,
            tools,
        })
        .collect()
}

/// Consent mode for combined workspace + egress (`"unavailable" | "per_call"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceEgressApproval {
    Unavailable,
    PerCall,
}

/// Input to [`resolve_subagent_capabilities_v2`].
pub struct ResolveSubagentCapabilitiesV2Input<'a> {
    pub requested: &'a SubagentCapabilitySetV2,
    pub root: &'a SubagentCapabilitySetV2,
    pub parent: &'a SubagentCapabilitySetV2,
    pub role: &'a SubagentCapabilitySetV2,
    pub rollout: SubagentRolloutPolicyV2,
    pub user_grant: &'a SubagentCapabilitySetV2,
    pub workspace_permission: &'a str,
    pub workspace_egress_approval: WorkspaceEgressApproval,
}

/// `resolveSubagentCapabilitiesV2`.
pub fn resolve_subagent_capabilities_v2(
    input: &ResolveSubagentCapabilitiesV2Input<'_>,
) -> Result<SubagentCapabilitySetV2, String> {
    let sources = [input.requested, input.root, input.parent, input.role, input.user_grant];
    let workspace_allowed = input.workspace_permission != "none";
    let mcp_slices: Vec<&[SubagentMcpScopeV2]> = sources.iter().map(|s| s.mcp.as_slice()).collect();
    let capabilities = SubagentCapabilitySetV2 {
        workspace_read: workspace_allowed && sources.iter().all(|s| s.workspace_read),
        workspace_write: workspace_allowed
            && input.workspace_egress_approval == WorkspaceEgressApproval::PerCall
            && input.rollout.workspace_write
            && sources.iter().all(|s| s.workspace_write),
        shell: workspace_allowed && input.rollout.shell && sources.iter().all(|s| s.shell),
        web: input.rollout.web && sources.iter().all(|s| s.web),
        delegation: input.rollout.delegation && sources.iter().all(|s| s.delegation),
        mcp: if input.rollout.mcp { intersect_mcp(&mcp_slices) } else { Vec::new() },
    };
    if capabilities.workspace_read
        && (capabilities.web || !capabilities.mcp.is_empty())
        && input.workspace_egress_approval != WorkspaceEgressApproval::PerCall
    {
        return Err("Workspace read plus network egress requires an explicit combined grant.".to_owned());
    }
    Ok(capabilities)
}

/// `intersectSubagentBudgetsV2`.
pub fn intersect_subagent_budgets_v2(budgets: &[SubagentBudgetV2]) -> Result<SubagentBudgetV2, String> {
    let Some(first) = budgets.first() else {
        return Err("Subagent budget intersection requires a ceiling.".to_owned());
    };
    let mut acc = first.clone();
    for b in &budgets[1..] {
        acc.deadline_ms = acc.deadline_ms.min(b.deadline_ms);
        acc.max_turns = acc.max_turns.min(b.max_turns);
        acc.max_tool_calls = acc.max_tool_calls.min(b.max_tool_calls);
        acc.max_output_chars = acc.max_output_chars.min(b.max_output_chars);
        acc.max_tokens = acc.max_tokens.min(b.max_tokens);
        acc.max_launches = acc.max_launches.min(b.max_launches);
        acc.max_depth = acc.max_depth.min(b.max_depth);
        acc.max_active = acc.max_active.min(b.max_active);
        acc.max_queued = acc.max_queued.min(b.max_queued);
        acc.max_network_operations = acc.max_network_operations.min(b.max_network_operations);
    }
    Ok(acc)
}

/// `createSubagentAuthorityV2`.
pub fn create_subagent_authority_v2(input: CreateSubagentAuthorityV2Input) -> Result<SubagentAuthorityV2, String> {
    let mut ids: Vec<&str> = vec![
        &input.grant_id,
        &input.tree_root_id,
        &input.run_id,
        &input.generation_id,
        &input.chat_id,
        &input.workspace_id,
    ];
    if let Some(p) = input.parent_run_id.as_deref() {
        ids.push(p);
    }
    if ids.iter().any(|id| !is_safe_subagent_identifier(id)) {
        return Err("Invalid subagent V2 authority identity.".to_owned());
    }
    if input.depth < 1
        || input.depth > MAX_SUBAGENT_TREE_DEPTH
        || input.authority_revision < 1
        || input.expires_at <= 0
        || !THINKING_LEVELS.contains(&input.thinking_level.as_str())
        || !bounded_private_identity(&input.owner_document_id)
        || !bounded_private_identity(&input.workspace_revision)
        || !bounded_private_identity(&input.provider_fingerprint)
        || !bounded_private_identity(&input.model_fingerprint)
        || !bounded_private_identity(&input.context_revision)
    {
        return Err("Invalid subagent V2 authority fields.".to_owned());
    }
    if input.depth == 1 && input.parent_run_id.is_some() {
        return Err("A direct subagent cannot name a parent run.".to_owned());
    }
    if input.depth > 1 && input.parent_run_id.is_none() {
        return Err("A nested subagent requires a parent run.".to_owned());
    }
    if input.parent_run_id.as_deref() == Some(input.run_id.as_str()) {
        return Err("A subagent run cannot be its own parent.".to_owned());
    }
    validate_mcp_scopes_typed(&input.capabilities.mcp)?;
    validate_budget_typed(&input.budgets)?;
    if input.depth > input.budgets.max_depth {
        return Err("Subagent depth exceeds its authority budget.".to_owned());
    }
    Ok(SubagentAuthorityV2 {
        version: SUBAGENT_AUTHORITY_VERSION,
        grant_id: input.grant_id,
        tree_root_id: input.tree_root_id,
        run_id: input.run_id,
        parent_run_id: input.parent_run_id,
        depth: input.depth,
        authority_revision: input.authority_revision,
        generation_id: input.generation_id,
        chat_id: input.chat_id,
        workspace_id: input.workspace_id,
        workspace_revision: input.workspace_revision,
        owner_document_id: input.owner_document_id,
        provider_fingerprint: input.provider_fingerprint,
        model_fingerprint: input.model_fingerprint,
        context_revision: input.context_revision,
        execution: input.execution,
        context: input.context,
        thinking_level: input.thinking_level,
        capabilities: input.capabilities,
        budgets: input.budgets,
        expires_at: input.expires_at,
    })
}

fn stored_capabilities<'de, D: Deserializer<'de>>(from: D) -> Result<SubagentCapabilitySetV2, D::Error> {
    parse_subagent_capability_set_v2(&Value::deserialize(from)?).map_err(D::Error::custom)
}

fn stored_budgets<'de, D: Deserializer<'de>>(from: D) -> Result<SubagentBudgetV2, D::Error> {
    parse_subagent_budget_v2(&Value::deserialize(from)?).map_err(D::Error::custom)
}

/// `parseSubagentAuthorityV2`: exactly the keys of this version, and every rule of
/// [`create_subagent_authority_v2`]. A record of another version is refused, so nothing writes over
/// what this app doesn't know.
pub fn parse_subagent_authority_v2(mut value: serde_json::Value) -> Result<SubagentAuthorityV2, String> {
    let invalid = || "Invalid subagent V2 authority.".to_owned();
    let fields = value.as_object_mut().ok_or_else(invalid)?;
    let version = fields.remove("version");
    if version.and_then(|version| version.as_f64()) != Some(f64::from(SUBAGENT_AUTHORITY_VERSION))
        || fields.get("parentRunId").is_some_and(serde_json::Value::is_null)
    {
        return Err(invalid());
    }
    create_subagent_authority_v2(serde_json::from_value(value).map_err(|_| invalid())?)
}

impl TryFrom<serde_json::Value> for SubagentAuthorityV2 {
    type Error = String;

    fn try_from(value: serde_json::Value) -> Result<Self, String> {
        parse_subagent_authority_v2(value)
    }
}

/// `assertSubagentLaunchRolloutV2`.
pub fn assert_subagent_launch_rollout_v2(
    execution: SubagentExecutionModeV2,
    context: SubagentContextModeV2,
    rollout: SubagentRolloutPolicyV2,
) -> Result<(), String> {
    if execution == SubagentExecutionModeV2::Background && !rollout.background {
        return Err("Background subagents are not enabled.".to_owned());
    }
    if context == SubagentContextModeV2::Fork && !rollout.fork {
        return Err("Forked subagent context is not enabled.".to_owned());
    }
    Ok(())
}

/// `subagentCapabilitiesAreSubsetV2`.
pub fn subagent_capabilities_are_subset_v2(child: &SubagentCapabilitySetV2, parent: &SubagentCapabilitySetV2) -> bool {
    if (child.workspace_read && !parent.workspace_read)
        || (child.workspace_write && !parent.workspace_write)
        || (child.shell && !parent.shell)
        || (child.web && !parent.web)
        || (child.delegation && !parent.delegation)
    {
        return false;
    }
    let parent_mcp = mcp_pairs(&parent.mcp);
    mcp_pairs(&child.mcp).iter().all(|pair| parent_mcp.contains(pair))
}

/// One task inside [`SubagentLaunchRequestV2`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentLaunchTaskV2 {
    pub role: crate::wire::SubagentRole,
    pub label: String,
    pub task: String,
}

/// Validated V2 launch request (`SubagentLaunchRequestV2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentLaunchRequestV2 {
    pub version: u8,
    pub execution: SubagentExecutionModeV2,
    pub context: SubagentContextModeV2,
    pub capabilities: SubagentCapabilitySetV2,
    pub limits: SubagentBudgetV2,
    pub tasks: Vec<SubagentLaunchTaskV2>,
}

/// Parses a V2 launch request (`parseSubagentLaunchRequestV2`).
pub fn parse_subagent_launch_request_v2(value: &Value) -> Result<SubagentLaunchRequestV2, String> {
    let Some(obj) = value.as_object() else {
        return Err("Invalid subagent V2 launch request.".to_owned());
    };
    if !has_exact_keys(obj, &["version", "execution", "context", "capabilities", "limits", "tasks"]) {
        return Err("Invalid subagent V2 launch request fields.".to_owned());
    }
    if obj.get("version").and_then(Value::as_f64) != Some(f64::from(SUBAGENT_AUTHORITY_VERSION)) {
        return Err("Invalid subagent V2 launch version.".to_owned());
    }
    let execution = match obj.get("execution").and_then(Value::as_str) {
        Some("foreground") => SubagentExecutionModeV2::Foreground,
        Some("background") => SubagentExecutionModeV2::Background,
        _ => return Err("Invalid subagent V2 execution mode.".to_owned()),
    };
    let context = match obj.get("context").and_then(Value::as_str) {
        Some("fresh") => SubagentContextModeV2::Fresh,
        Some("fork") => SubagentContextModeV2::Fork,
        _ => return Err("Invalid subagent V2 context mode.".to_owned()),
    };
    let capabilities = parse_subagent_capability_set_v2(
        obj.get("capabilities").ok_or_else(|| "Invalid subagent V2 capability set.".to_owned())?,
    )?;
    let limits =
        parse_subagent_budget_v2(obj.get("limits").ok_or_else(|| "Invalid subagent V2 budget fields.".to_owned())?)?;
    let raw_tasks = obj
        .get("tasks")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && a.len() <= 8)
        .ok_or_else(|| "Invalid subagent launch tasks.".to_owned())?;
    let mut tasks = Vec::with_capacity(raw_tasks.len());
    for t in raw_tasks {
        let Some(tobj) = t.as_object() else {
            return Err("Invalid subagent launch task.".to_owned());
        };
        if !has_exact_keys(tobj, &["role", "label", "task"]) {
            return Err("Invalid subagent launch task fields.".to_owned());
        }
        let role_str = tobj.get("role").and_then(Value::as_str).unwrap_or("");
        let role = crate::wire::SubagentRole::parse(role_str).ok_or_else(|| "Unknown subagent role.".to_owned())?;
        let label = tobj
            .get("label")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty() && s.len() <= 120)
            .ok_or_else(|| "Invalid subagent task label.".to_owned())?
            .to_owned();
        let task = tobj
            .get("task")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "Invalid subagent task text.".to_owned())?
            .to_owned();
        tasks.push(SubagentLaunchTaskV2 { role, label, task });
    }
    Ok(SubagentLaunchRequestV2 { version: SUBAGENT_AUTHORITY_VERSION, execution, context, capabilities, limits, tasks })
}
