//! Durable subagent approval & effect records (1:1 port of `main/services/subagents/subagent-effect-v2.ts`).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::safe_text::is_safe_subagent_identifier;
use crate::wire::SubagentEffectActivityV1;

pub const MAX_DURABLE_SUBAGENT_EFFECTS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurableSubagentApprovalStateV2 {
    Prepared,
    Authorized,
    Consumed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurableSubagentEffectStateV2 {
    Prepared,
    Authorized,
    DispatchStarted,
    Completed,
    RemoteError,
    CancelledBeforeDispatch,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurableSubagentEffectKindV2 {
    McpMutation,
    Shell,
}

impl DurableSubagentEffectKindV2 {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::McpMutation => "mcp_mutation",
            Self::Shell => "shell",
        }
    }
}

impl DurableSubagentEffectStateV2 {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Authorized => "authorized",
            Self::DispatchStarted => "dispatch_started",
            Self::Completed => "completed",
            Self::RemoteError => "remote_error",
            Self::CancelledBeforeDispatch => "cancelled_before_dispatch",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DurableSubagentApprovalV2 {
    pub version: u8,
    pub approval_id: String,
    pub effect_id: String,
    pub run_id: String,
    pub chat_id: String,
    pub child_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub state: DurableSubagentApprovalStateV2,
    pub argument_digest: String,
    pub effect_digest: String,
    pub authority_digest: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DurableSubagentEffectV2 {
    pub version: u8,
    pub effect_id: String,
    pub approval_id: String,
    pub run_id: String,
    pub chat_id: String,
    pub child_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub effect_kind: DurableSubagentEffectKindV2,
    pub state: DurableSubagentEffectStateV2,
    pub argument_digest: String,
    pub effect_digest: String,
    pub authority_digest: String,
    pub prepared_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareDurableSubagentEffectV2Input {
    pub approval_id: String,
    pub effect_id: String,
    pub run_id: String,
    pub chat_id: String,
    pub child_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub effect_kind: DurableSubagentEffectKindV2,
    pub argument_digest: String,
    pub effect_digest: String,
    pub authority_digest: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DurableSubagentEffectOwnerV2 {
    pub effect_id: String,
    pub approval_id: String,
    pub run_id: String,
    pub chat_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishDurableSubagentEffectV2Input {
    pub effect_id: String,
    pub approval_id: String,
    pub run_id: String,
    pub chat_id: String,
    pub state: DurableSubagentEffectStateV2,
    pub terminal_digest: String,
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn has_exact_keys(obj: &serde_json::Map<String, Value>, req: &[&str], opt: &[&str]) -> bool {
    req.iter().all(|k| obj.contains_key(*k))
        && obj.keys().all(|k| req.contains(&k.as_str()) || opt.contains(&k.as_str()))
}

fn is_non_negative_number(value: &Value) -> bool {
    value.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0)
}

pub fn parse_prepare_durable_subagent_effect_v2_input(value: &Value) -> Option<PrepareDurableSubagentEffectV2Input> {
    let obj = value.as_object()?;
    const KEYS: &[&str] = &[
        "approvalId",
        "effectId",
        "runId",
        "chatId",
        "childId",
        "toolCallId",
        "toolName",
        "effectKind",
        "argumentDigest",
        "effectDigest",
        "authorityDigest",
        "expiresAt",
    ];
    if !has_exact_keys(obj, KEYS, &[]) || !is_non_negative_number(obj.get("expiresAt")?) {
        return None;
    }
    let parsed: PrepareDurableSubagentEffectV2Input = serde_json::from_value(value.clone()).ok()?;
    if !is_safe_subagent_identifier(&parsed.approval_id)
        || !is_safe_subagent_identifier(&parsed.effect_id)
        || !is_safe_subagent_identifier(&parsed.run_id)
        || !is_safe_subagent_identifier(&parsed.chat_id)
        || !is_safe_subagent_identifier(&parsed.child_id)
        || !is_safe_subagent_identifier(&parsed.tool_call_id)
        || !is_safe_subagent_identifier(&parsed.tool_name)
        || !is_hex64(&parsed.argument_digest)
        || !is_hex64(&parsed.effect_digest)
        || !is_hex64(&parsed.authority_digest)
        || parsed.expires_at < 0
    {
        return None;
    }
    Some(parsed)
}

pub fn parse_durable_subagent_effect_owner_v2(value: &Value) -> Option<DurableSubagentEffectOwnerV2> {
    let obj = value.as_object()?;
    if !has_exact_keys(obj, &["effectId", "approvalId", "runId", "chatId"], &[]) {
        return None;
    }
    let parsed: DurableSubagentEffectOwnerV2 = serde_json::from_value(value.clone()).ok()?;
    if !is_safe_subagent_identifier(&parsed.effect_id)
        || !is_safe_subagent_identifier(&parsed.approval_id)
        || !is_safe_subagent_identifier(&parsed.run_id)
        || !is_safe_subagent_identifier(&parsed.chat_id)
    {
        return None;
    }
    Some(parsed)
}

pub fn parse_finish_durable_subagent_effect_v2_input(value: &Value) -> Option<FinishDurableSubagentEffectV2Input> {
    let obj = value.as_object()?;
    if !has_exact_keys(obj, &["effectId", "approvalId", "runId", "chatId", "state", "terminalDigest"], &[]) {
        return None;
    }
    let parsed: FinishDurableSubagentEffectV2Input = serde_json::from_value(value.clone()).ok()?;
    if !is_safe_subagent_identifier(&parsed.effect_id)
        || !is_safe_subagent_identifier(&parsed.approval_id)
        || !is_safe_subagent_identifier(&parsed.run_id)
        || !is_safe_subagent_identifier(&parsed.chat_id)
        || !matches!(
            parsed.state,
            DurableSubagentEffectStateV2::Completed
                | DurableSubagentEffectStateV2::RemoteError
                | DurableSubagentEffectStateV2::Unknown
        )
        || !is_hex64(&parsed.terminal_digest)
    {
        return None;
    }
    Some(parsed)
}

pub fn parse_durable_subagent_approval_v2(value: &Value) -> Option<DurableSubagentApprovalV2> {
    let obj = value.as_object()?;
    const KEYS: &[&str] = &[
        "version",
        "approvalId",
        "effectId",
        "runId",
        "chatId",
        "childId",
        "toolCallId",
        "toolName",
        "state",
        "argumentDigest",
        "effectDigest",
        "authorityDigest",
        "createdAt",
        "updatedAt",
        "expiresAt",
    ];
    if !has_exact_keys(obj, KEYS, &[]) {
        return None;
    }
    let parsed: DurableSubagentApprovalV2 = serde_json::from_value(value.clone()).ok()?;
    if parsed.version != 1
        || !is_safe_subagent_identifier(&parsed.approval_id)
        || !is_safe_subagent_identifier(&parsed.effect_id)
        || !is_safe_subagent_identifier(&parsed.run_id)
        || !is_safe_subagent_identifier(&parsed.chat_id)
        || !is_safe_subagent_identifier(&parsed.child_id)
        || !is_safe_subagent_identifier(&parsed.tool_call_id)
        || !is_safe_subagent_identifier(&parsed.tool_name)
        || !is_hex64(&parsed.argument_digest)
        || !is_hex64(&parsed.effect_digest)
        || !is_hex64(&parsed.authority_digest)
        || parsed.created_at < 0
        || parsed.updated_at < parsed.created_at
        || parsed.expires_at < parsed.created_at
    {
        return None;
    }
    Some(parsed)
}

pub fn is_durable_subagent_effect_terminal_v2(state: DurableSubagentEffectStateV2) -> bool {
    matches!(
        state,
        DurableSubagentEffectStateV2::Completed
            | DurableSubagentEffectStateV2::RemoteError
            | DurableSubagentEffectStateV2::CancelledBeforeDispatch
            | DurableSubagentEffectStateV2::Unknown
    )
}

pub fn parse_durable_subagent_effect_v2(value: &Value) -> Option<DurableSubagentEffectV2> {
    let obj = value.as_object()?;
    const REQ: &[&str] = &[
        "version",
        "effectId",
        "approvalId",
        "runId",
        "chatId",
        "childId",
        "toolCallId",
        "toolName",
        "effectKind",
        "state",
        "argumentDigest",
        "effectDigest",
        "authorityDigest",
        "preparedAt",
        "updatedAt",
    ];
    if !has_exact_keys(obj, REQ, &["terminalDigest"]) {
        return None;
    }
    let parsed: DurableSubagentEffectV2 = serde_json::from_value(value.clone()).ok()?;
    if parsed.version != 1
        || !is_safe_subagent_identifier(&parsed.effect_id)
        || !is_safe_subagent_identifier(&parsed.approval_id)
        || !is_safe_subagent_identifier(&parsed.run_id)
        || !is_safe_subagent_identifier(&parsed.chat_id)
        || !is_safe_subagent_identifier(&parsed.child_id)
        || !is_safe_subagent_identifier(&parsed.tool_call_id)
        || !is_safe_subagent_identifier(&parsed.tool_name)
        || !is_hex64(&parsed.argument_digest)
        || !is_hex64(&parsed.effect_digest)
        || !is_hex64(&parsed.authority_digest)
        || parsed.prepared_at < 0
        || parsed.updated_at < parsed.prepared_at
    {
        return None;
    }
    let terminal = is_durable_subagent_effect_terminal_v2(parsed.state);
    match (terminal, parsed.terminal_digest.as_deref()) {
        (true, Some(d)) if is_hex64(d) => Some(parsed),
        (false, None) => Some(parsed),
        _ => None,
    }
}

pub fn durable_subagent_effect_records_match_v2(
    approval: &DurableSubagentApprovalV2,
    effect: &DurableSubagentEffectV2,
) -> bool {
    let paired_state = matches!(
        (effect.state, approval.state),
        (DurableSubagentEffectStateV2::Prepared, DurableSubagentApprovalStateV2::Prepared)
            | (DurableSubagentEffectStateV2::Authorized, DurableSubagentApprovalStateV2::Authorized)
            | (DurableSubagentEffectStateV2::CancelledBeforeDispatch, DurableSubagentApprovalStateV2::Cancelled)
            | (
                DurableSubagentEffectStateV2::DispatchStarted
                    | DurableSubagentEffectStateV2::Completed
                    | DurableSubagentEffectStateV2::RemoteError
                    | DurableSubagentEffectStateV2::Unknown,
                DurableSubagentApprovalStateV2::Consumed
            )
    );
    paired_state
        && approval.approval_id == effect.approval_id
        && approval.effect_id == effect.effect_id
        && approval.run_id == effect.run_id
        && approval.chat_id == effect.chat_id
        && approval.child_id == effect.child_id
        && approval.tool_call_id == effect.tool_call_id
        && approval.tool_name == effect.tool_name
        && approval.argument_digest == effect.argument_digest
        && approval.effect_digest == effect.effect_digest
        && approval.authority_digest == effect.authority_digest
        && approval.created_at == effect.prepared_at
        && approval.updated_at == effect.updated_at
}

pub fn subagent_effect_evidence_digest_v2(label: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"aiden-subagent-effect-evidence-v1\0");
    hasher.update(label.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}").ok();
    }
    out
}

pub fn project_durable_subagent_effect_activity_v1(effect: &DurableSubagentEffectV2) -> SubagentEffectActivityV1 {
    let label = match (effect.effect_kind, effect.state) {
        (DurableSubagentEffectKindV2::McpMutation, DurableSubagentEffectStateV2::Prepared) => "Remote change prepared",
        (DurableSubagentEffectKindV2::McpMutation, DurableSubagentEffectStateV2::Authorized) => {
            "Remote change authorized"
        }
        (DurableSubagentEffectKindV2::McpMutation, DurableSubagentEffectStateV2::DispatchStarted) => {
            "Remote change sent"
        }
        (DurableSubagentEffectKindV2::McpMutation, DurableSubagentEffectStateV2::Completed) => {
            "Remote change completed"
        }
        (DurableSubagentEffectKindV2::McpMutation, DurableSubagentEffectStateV2::RemoteError) => "Remote change failed",
        (DurableSubagentEffectKindV2::McpMutation, DurableSubagentEffectStateV2::CancelledBeforeDispatch) => {
            "Remote change cancelled before sending"
        }
        (DurableSubagentEffectKindV2::McpMutation, DurableSubagentEffectStateV2::Unknown) => {
            "Remote change outcome unknown. Check the remote system before retrying."
        }
        (DurableSubagentEffectKindV2::Shell, DurableSubagentEffectStateV2::Prepared) => "Command prepared",
        (DurableSubagentEffectKindV2::Shell, DurableSubagentEffectStateV2::Authorized) => "Command authorized",
        (DurableSubagentEffectKindV2::Shell, DurableSubagentEffectStateV2::DispatchStarted) => "Command started",
        (DurableSubagentEffectKindV2::Shell, DurableSubagentEffectStateV2::Completed) => "Command completed",
        (DurableSubagentEffectKindV2::Shell, DurableSubagentEffectStateV2::RemoteError) => "Command failed",
        (DurableSubagentEffectKindV2::Shell, DurableSubagentEffectStateV2::CancelledBeforeDispatch) => {
            "Command cancelled before starting"
        }
        (DurableSubagentEffectKindV2::Shell, DurableSubagentEffectStateV2::Unknown) => {
            "Command outcome unknown. Check the workspace before retrying."
        }
    };
    SubagentEffectActivityV1 {
        version: 1,
        kind: effect.effect_kind.as_str().to_owned(),
        state: effect.state.as_str().to_owned(),
        label: label.to_owned(),
        updated_at: effect.updated_at,
    }
}

/// Local transport receipt: the call failed before its first HTTP attempt.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct McpToolCallNotSentError(pub String);
