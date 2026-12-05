//! Stream status, approvals and run input.

use aiden_json::Object;
use serde::{Deserialize, Serialize};

use super::{ApprovalDecision, ApprovalScope, RunInputMode, Value};
use crate::error::{ProtoError, fail};
use crate::limits::RUN_INPUT_MAX_TEXT;
use crate::text::bounded_js_text;

/// `StreamStatus` (also the `POST /streams/{streamId}/cancel` response).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamStatus {
    /// Stream id.
    pub stream_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Turn id.
    pub turn_id: String,
    /// `queued`, `running`, `waiting_for_approval`, `reconciling`, `done`, `error`,
    /// `cancelled` or `interrupted`.
    pub state: String,
    /// Last emitted sequence (≤ 2^53 − 1).
    pub last_sequence: u64,
    /// Updated.
    pub updated_at: String,
}

/// `PendingApproval`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingApproval {
    /// Approval id.
    pub approval_id: String,
    /// Stream id.
    pub stream_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Plain-words summary.
    pub summary: String,
    /// The tool call waiting.
    pub tool_call_id: String,
    /// The tool.
    pub tool_name: String,
    /// Expiry.
    pub expires_at: String,
    /// Whether this device may allow it.
    pub can_allow: bool,
    /// Revision 17: scopes a device may choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<ApprovalScope>>,
    /// Approval schedule (`approvals:settings`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Value>,
}

/// `GET /streams/{streamId}/approval` (`StreamApprovalSnapshot`): `approval` is `null`, not
/// absent, when nothing waits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamApprovalSnapshot {
    /// The waiting approval, or `null`.
    pub approval: Option<PendingApproval>,
}

/// `POST /approvals/{approvalId}/respond` body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRespondRequest {
    /// Allow or deny.
    pub decision: ApprovalDecision,
    /// Only with `allow`; one of `PendingApproval.scopes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ApprovalScope>,
}

impl ApprovalRespondRequest {
    /// The OpenAPI `if scope then decision = allow` rule.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if self.scope.is_some() && self.decision != ApprovalDecision::Allow {
            return fail("An approval scope is valid only with decision allow.");
        }
        Ok(())
    }
}

/// `POST /approvals/{approvalId}/respond` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApprovalRespondResponse {
    /// Approval id.
    pub approval_id: String,
    /// The recorded decision.
    pub decision: ApprovalDecision,
    /// Echoed only when the request carried one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ApprovalScope>,
    /// When it was resolved.
    pub resolved_at: String,
}

/// `POST /streams/{streamId}/inputs` body (`AidenRemoteStreamInputRequest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamInputRequest {
    /// Steer or queue.
    pub mode: RunInputMode,
    /// 1–200,000 characters.
    pub text: String,
}

/// The admission lane of an admitted input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StreamInputQueue {
    /// `steer`
    Steer,
    /// `follow-up`
    FollowUp,
}

/// Why an input was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamInputRejection {
    /// `run_not_active`
    RunNotActive,
    /// `cancelled`
    Cancelled,
    /// `capacity`
    Capacity,
    /// `invalid`
    Invalid,
}

/// `AidenRemoteStreamInputResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StreamInputResult {
    /// Stream id.
    pub stream_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Turn id.
    pub turn_id: String,
    /// The requested mode.
    pub mode: RunInputMode,
    /// `admitted` or `rejected`.
    pub status: String,
    /// Admitted only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<StreamInputQueue>,
    /// Rejected only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<StreamInputRejection>,
    /// The user message is durable in the transcript.
    pub committed: bool,
    /// The committed message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
}

fn exact_keys(record: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    match record.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => fail(format!("{label} contains unsupported field {key}.")),
        None => Ok(()),
    }
}

fn enum_member<'a>(value: Option<&'a Value>, values: &[&str], label: &str) -> Result<&'a str, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(member) if values.contains(&member) => Ok(member),
        _ => fail(format!("{label} is invalid.")),
    }
}

fn wire<T: serde::de::DeserializeOwned>(member: &str) -> Result<T, ProtoError> {
    super::from_value(&Value::from(member))
}

/// `parseAidenRemoteStreamInputRequest`.
pub fn parse_stream_input_request(value: &Value) -> Result<StreamInputRequest, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Stream input request must be an object.");
    };
    exact_keys(record, &["mode", "text"], "Stream input request")?;
    let mode = enum_member(record.get("mode"), &["steer", "queue"], "Stream input mode")?;
    let text = bounded_js_text(record.get("text"), "Stream input text", RUN_INPUT_MAX_TEXT, false)?;
    Ok(StreamInputRequest { mode: wire(mode)?, text: text.to_owned() })
}

/// `parseAidenRemoteStreamInputResult`.
pub fn parse_stream_input_result(value: &Value) -> Result<StreamInputResult, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Stream input result must be an object.");
    };
    exact_keys(
        record,
        &["streamId", "chatId", "turnId", "mode", "status", "queue", "reason", "committed", "messageId"],
        "Stream input result",
    )?;
    let stream_id = bounded_js_text(record.get("streamId"), "Stream input result streamId", 128, false)?;
    let chat_id = bounded_js_text(record.get("chatId"), "Stream input result chatId", 128, false)?;
    let turn_id = bounded_js_text(record.get("turnId"), "Stream input result turnId", 128, false)?;
    let mode = enum_member(record.get("mode"), &["steer", "queue"], "Stream input result mode")?;
    let status = enum_member(record.get("status"), &["admitted", "rejected"], "Stream input result status")?;
    let queue = match record.get("queue") {
        Some(queue) => Some(enum_member(Some(queue), &["steer", "follow-up"], "Stream input result queue")?),
        None => None,
    };
    let reason = match record.get("reason") {
        Some(reason) => Some(enum_member(
            Some(reason),
            &["run_not_active", "cancelled", "capacity", "invalid"],
            "Stream input result reason",
        )?),
        None => None,
    };
    let Some(committed) = record.get("committed").and_then(Value::as_bool) else {
        return fail("Stream input result committed must be boolean.");
    };
    let message_id = match record.get("messageId") {
        Some(id) => Some(bounded_js_text(Some(id), "Stream input result messageId", 128, false)?),
        None => None,
    };
    if status == "admitted" && (queue.is_none() || reason.is_some() || !committed || message_id.is_none()) {
        return fail("Admitted stream input results must carry queue, committed, and messageId.");
    }
    if status == "rejected" && (reason.is_none() || queue.is_some()) {
        return fail("Rejected stream input results must carry reason and no queue.");
    }
    if committed && message_id.is_none() {
        return fail("Committed stream input results must carry messageId.");
    }
    Ok(StreamInputResult {
        stream_id: stream_id.to_owned(),
        chat_id: chat_id.to_owned(),
        turn_id: turn_id.to_owned(),
        mode: wire(mode)?,
        status: status.to_owned(),
        queue: queue.map(wire).transpose()?,
        reason: reason.map(wire).transpose()?,
        committed,
        message_id: message_id.map(str::to_owned),
    })
}
