//! 1:1 Rust port of `renderer/lib/remote-approval.ts`.

use aiden_json::Value as AidenValue;
use aiden_shared::command_reading::parse_command_reading;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use serde_json::Value;

use crate::hosts::remote_stream_translator::RemoteRunApprovalPrompt;

/// `RemoteApprovalPrompt` (wire payload returned by `aidenRemoteApi.getPendingApproval`).
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteApprovalPromptInput {
    pub approval_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub summary: String,
    pub can_allow: bool,
    pub scopes: Option<Vec<ToolApprovalScope>>,
    pub details: Option<Value>,
    pub reading: Option<Value>,
    pub expires_at: String,
}

fn parse_rfc3339_millis(s: &str) -> Option<i64> {
    let dt = time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()?;
    Some((dt.unix_timestamp_nanos() / 1_000_000) as i64)
}

fn serde_to_aiden_value(v: &Value) -> Option<AidenValue> {
    let s = serde_json::to_string(v).ok()?;
    aiden_json::parse(&s).ok()
}

/// `mergeRemoteApproval`.
pub fn merge_remote_approval(
    current: &[RemoteRunApprovalPrompt],
    remote: Option<&RemoteApprovalPromptInput>,
    now_ms: i64,
) -> Vec<RemoteRunApprovalPrompt> {
    let mut local: Vec<RemoteRunApprovalPrompt> =
        current.iter().filter(|a| a.source.as_deref() != Some("remote")).cloned().collect();
    let Some(remote) = remote else {
        return local;
    };
    let Some(expires_ms) = parse_rfc3339_millis(&remote.expires_at) else {
        return local;
    };
    if expires_ms <= now_ms {
        return local;
    }
    let reading = remote.reading.as_ref().and_then(parse_command_reading);
    local.push(RemoteRunApprovalPrompt {
        approval_id: remote.approval_id.clone(),
        tool_call_id: remote.tool_call_id.clone(),
        tool_name: remote.tool_name.clone(),
        summary: remote.summary.clone(),
        can_allow: remote.can_allow,
        scopes: if remote.can_allow { remote.scopes.clone() } else { None },
        details: remote.details.as_ref().and_then(serde_to_aiden_value),
        reading,
        source: Some("remote".to_owned()),
    });
    local
}

/// `isLatestRemoteApprovalRefresh`.
pub fn is_latest_remote_approval_refresh(request_id: u64, latest_request_id: u64) -> bool {
    request_id == latest_request_id
}
