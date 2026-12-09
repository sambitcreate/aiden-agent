//! `chat-fork-v1` client parsers: `POST /chats/{chatId}/fork`'s result, its lineage and prefill,
//! and the revision-64 Continue in a new chat fixture. Ported from
//! `parseAidenRemoteChatForkResult`, `parseChatForkLineageProjection`,
//! `parseChatForkSummaryProjection`, `parseAidenRemoteDeviceCapabilitiesUpdateRequest` and
//! `parseContinueInNewChatFixture` in `main/services/aiden-remote-protocol.ts`.

use aiden_json::{Object, Value};

use crate::contract::parse_error_envelope;
use crate::dto::{ChatProjection, parse_chat_projection_labelled};
use crate::error::{ProtoError, fail};
use crate::text::bounded_js_text;
use crate::time::date_time_value;

/// `MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS` (`renderer/shared/chat-copy-contract.ts`).
pub const MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS: usize = 1_000;
/// `MAX_FORK_SUMMARY_TEXT_CHARS` (`renderer/shared/chat-copy-contract.ts`).
pub const MAX_FORK_SUMMARY_TEXT_CHARS: usize = 32_000;
/// `AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES[0]`.
pub const CONTINUE_IN_NEW_CHAT_CAPABILITY: &str = "chat:continue-in-new-chat";

fn exact_keys(record: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    if let Some(key) = record.keys().find(|key| !allowed.contains(&key.as_str())) {
        return fail(format!("{label} contains unsupported field {key}."));
    }
    Ok(())
}

fn safe_id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// `AidenRemoteChatForkSummaryProjection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkSummaryProjection {
    /// `pending`, `ready` or `failed`.
    pub state: String,
    /// The message the summary follows.
    pub after_message_id: String,
    /// What the summary was asked to focus on.
    pub focus: Option<String>,
    /// The summary text.
    pub text: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
}

impl ForkSummaryProjection {
    /// The wire object, in TS key order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("state", self.state.as_str().into());
        out.insert("afterMessageId", self.after_message_id.as_str().into());
        if let Some(focus) = &self.focus {
            out.insert("focus", focus.as_str().into());
        }
        if let Some(text) = &self.text {
            out.insert("text", text.as_str().into());
        }
        if let Some(error) = &self.error {
            out.insert("error", error.as_str().into());
        }
        Value::Object(out)
    }
}

/// `AidenRemoteChatForkLineageProjection`: where a chat was copied from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkLineageProjection {
    /// The source chat.
    pub chat_id: String,
    /// The message the copy was cut at.
    pub message_id: String,
    /// `after` or `before`.
    pub position: String,
    /// When the copy was made (strict RFC 3339).
    pub at: String,
    /// The summary, on a chat read.
    pub summary: Option<ForkSummaryProjection>,
}

impl ForkLineageProjection {
    /// The wire object, in TS key order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("chatId", self.chat_id.as_str().into());
        out.insert("messageId", self.message_id.as_str().into());
        out.insert("position", self.position.as_str().into());
        out.insert("at", self.at.as_str().into());
        if let Some(summary) = &self.summary {
            out.insert("summary", summary.to_value());
        }
        Value::Object(out)
    }
}

/// `parseChatForkSummaryProjection`.
pub fn parse_fork_summary_projection(value: &Value, label: &str) -> Result<ForkSummaryProjection, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    exact_keys(record, &["state", "afterMessageId", "focus", "text", "error"], label)?;
    let after_message_id =
        bounded_js_text(record.get("afterMessageId"), &format!("{label} afterMessageId"), 160, false)?;
    if !after_message_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return fail(format!("{label} afterMessageId is invalid."));
    }
    let state = match record.get("state").and_then(Value::as_str) {
        Some(state @ ("pending" | "ready" | "failed")) => state,
        _ => return fail(format!("{label} state is invalid.")),
    };
    if state == "ready" && !record.contains_key("text") {
        return fail(format!("{label} must carry text when ready."));
    }
    if state != "failed" && record.contains_key("error") {
        return fail(format!("{label} error belongs to a failed summary."));
    }
    let bounded = |key: &str, maximum: usize| -> Result<Option<String>, ProtoError> {
        match record.get(key) {
            None => Ok(None),
            Some(_) => Ok(Some(bounded_js_text(record.get(key), &format!("{label} {key}"), maximum, true)?.to_owned())),
        }
    };
    Ok(ForkSummaryProjection {
        state: state.to_owned(),
        after_message_id: after_message_id.to_owned(),
        focus: bounded("focus", MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS)?,
        text: bounded("text", MAX_FORK_SUMMARY_TEXT_CHARS)?,
        error: bounded("error", MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS)?,
    })
}

/// `parseChatForkLineageProjection`.
pub fn parse_fork_lineage_projection(
    value: &Value,
    label: &str,
    allow_summary: bool,
) -> Result<ForkLineageProjection, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail(format!("{label} forkedFrom must be an object."));
    };
    exact_keys(
        record,
        if allow_summary {
            &["chatId", "messageId", "position", "at", "summary"]
        } else {
            &["chatId", "messageId", "position", "at"]
        },
        &format!("{label} forkedFrom"),
    )?;
    let chat_id = bounded_js_text(record.get("chatId"), &format!("{label} forkedFrom chatId"), 128, false)?;
    let message_id = bounded_js_text(record.get("messageId"), &format!("{label} forkedFrom messageId"), 128, false)?;
    if !safe_id(chat_id) || !safe_id(message_id) {
        return fail(format!("{label} forkedFrom identifiers are invalid."));
    }
    let position = match record.get("position").and_then(Value::as_str) {
        Some(position @ ("after" | "before")) => position,
        _ => return fail(format!("{label} forkedFrom position is invalid.")),
    };
    let at = bounded_js_text(record.get("at"), &format!("{label} forkedFrom at"), 80, false)?;
    date_time_value(at, &format!("{label} forkedFrom at"))?;
    let summary = match record.get("summary") {
        Some(value) => Some(parse_fork_summary_projection(value, &format!("{label} forkedFrom summary"))?),
        None => None,
    };
    Ok(ForkLineageProjection {
        chat_id: chat_id.to_owned(),
        message_id: message_id.to_owned(),
        position: position.to_owned(),
        at: at.to_owned(),
        summary,
    })
}

/// `AidenRemoteChatForkPrefill`: the message a before-a-prompt fork resends.
#[derive(Debug, Clone, PartialEq)]
pub struct ForkPrefill {
    /// The text.
    pub text: String,
    /// Restaged attachments, sent back by upload id with the fork's next turn.
    pub attachments: Vec<Value>,
}

/// `AidenRemoteChatForkResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct ForkResult {
    /// The new chat.
    pub chat: ChatProjection,
    /// The prefill, for a fork before a prompt.
    pub prefill: Option<ForkPrefill>,
}

impl ForkResult {
    /// The wire object, in TS key order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        if let Ok(chat) = aiden_json::to_value(&self.chat) {
            out.insert("chat", chat);
        }
        if let Some(prefill) = &self.prefill {
            let mut value = Object::new();
            value.insert("text", prefill.text.as_str().into());
            if !prefill.attachments.is_empty() {
                value.insert("attachments", Value::Array(prefill.attachments.clone()));
            }
            out.insert("prefill", Value::Object(value));
        }
        Value::Object(out)
    }
}

fn parse_prefill_attachment(value: &Value, label: &str) -> Result<Value, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    let id = bounded_js_text(record.get("id"), &format!("{label} id"), 256, false)?;
    if !safe_id(id) {
        return fail(format!("{label} id is invalid."));
    }
    if !(id.starts_with("att_") && id.len() == 47) {
        return fail(format!("{label} id must be an uploaded attachment ID."));
    }
    let name = bounded_js_text(record.get("name"), &format!("{label} name"), 255, false)?;
    if name.contains('/') || name.contains('\\') || name.chars().any(|c| (c as u32) <= 0x1f || c == '\u{7f}') {
        return fail(format!("{label} name is unsafe."));
    }
    let mime_type = bounded_js_text(record.get("mimeType"), &format!("{label} mimeType"), 120, false)?;
    let kind = match record.get("kind").and_then(Value::as_str) {
        Some(kind @ ("image" | "text")) => kind,
        _ => return fail(format!("{label} kind is invalid.")),
    };
    let size = record
        .get("size")
        .and_then(Value::as_f64)
        .filter(|size| size.is_finite() && *size >= 0.0 && *size <= crate::MAX_SAFE_INTEGER as f64)
        .ok_or_else(|| ProtoError::new(format!("{label} size is invalid.")))?;
    let expires_at = bounded_js_text(record.get("expiresAt"), &format!("{label} expiresAt"), 80, false)?;
    date_time_value(expires_at, &format!("{label} expiresAt"))?;
    let mut out = Object::new();
    out.insert("id", id.into());
    out.insert("name", name.into());
    out.insert("mimeType", mime_type.into());
    out.insert("kind", kind.into());
    out.insert("size", size.into());
    out.insert("expiresAt", expires_at.into());
    Ok(Value::Object(out))
}

/// `parseAidenRemoteChatForkResult`.
pub fn parse_fork_result(value: &Value, label: &str) -> Result<ForkResult, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    exact_keys(record, &["chat", "prefill"], label)?;
    let chat = parse_chat_projection_labelled(record.get("chat").unwrap_or(&Value::Null), &format!("{label} chat"))?;
    let raw_chat = record.get("chat").and_then(Value::as_object);
    let lineage = match raw_chat.and_then(|chat| chat.get("forkedFrom")) {
        Some(lineage) => Some(parse_fork_lineage_projection(lineage, label, true)?),
        None => None,
    };
    let Some(lineage) = lineage else {
        return fail(format!("{label} chat must carry forkedFrom."));
    };
    let Some(prefill) = record.get("prefill") else {
        return Ok(ForkResult { chat, prefill: None });
    };
    if lineage.position != "before" {
        return fail(format!("{label} prefill belongs to a fork before a prompt."));
    }
    let Some(prefill) = prefill.as_object() else {
        return fail(format!("{label} prefill must be an object."));
    };
    exact_keys(prefill, &["text", "attachments"], &format!("{label} prefill"))?;
    let text = bounded_js_text(prefill.get("text"), &format!("{label} prefill text"), 200_000, true)?.to_owned();
    let mut attachments = Vec::new();
    if let Some(entries) = prefill.get("attachments") {
        let Some(entries) = entries.as_array().filter(|entries| entries.len() <= 10) else {
            return fail(format!("{label} prefill attachments must contain at most 10 items."));
        };
        for (index, entry) in entries.iter().enumerate() {
            attachments.push(parse_prefill_attachment(entry, &format!("{label} prefill attachment {index}"))?);
        }
    }
    Ok(ForkResult { chat, prefill: Some(ForkPrefill { text, attachments }) })
}

/// `parseAidenRemoteDeviceCapabilitiesUpdateRequest`: a phone's negotiated opt-ins.
pub fn parse_device_capabilities_update_request(value: &Value) -> Result<Vec<String>, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Device capabilities update request must be an object.");
    };
    exact_keys(record, &["accepts"], "Device capabilities update request")?;
    let Some(entries) = record.get("accepts").and_then(Value::as_array) else {
        return fail("Device capabilities update accepts must list known negotiable capabilities.");
    };
    let negotiable = crate::tokens::NEGOTIABLE_CAPABILITIES;
    if entries.is_empty() || entries.len() > negotiable.len() || {
        let listed: Vec<&str> = entries.iter().filter_map(Value::as_str).collect();
        listed.len() != entries.len() || {
            let unique: std::collections::HashSet<&str> = listed.iter().copied().collect();
            unique.len() != listed.len()
                || listed.iter().any(|entry| !negotiable.iter().any(|known| known.as_str() == *entry))
        }
    } {
        return fail("Device capabilities update accepts must list known negotiable capabilities.");
    }
    Ok(entries.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

/// `AidenRemoteContinueInNewChatFixture` (contract revision 64).
#[derive(Debug, Clone, PartialEq)]
pub struct ContinueInNewChatFixture {
    /// The capability, `chat:continue-in-new-chat`.
    pub capability: String,
    /// A capable phone's refusal with `reason` and `canContinueInNewChat`.
    pub refused: crate::dto::ErrorEnvelope,
    /// An older phone's path-free sentence, with no details.
    pub plain_refusal: crate::dto::ErrorEnvelope,
    /// The continue request.
    pub request: Value,
    /// The continued chat.
    pub response: ForkResult,
}

impl ContinueInNewChatFixture {
    /// The section as the shared fixture spells it, in TS key order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("capability", self.capability.as_str().into());
        if let Ok(refused) = aiden_json::to_value(&self.refused) {
            out.insert("refused", refused);
        }
        if let Ok(plain) = aiden_json::to_value(&self.plain_refusal) {
            out.insert("plainRefusal", plain);
        }
        out.insert("request", self.request.clone());
        out.insert("response", self.response.to_value());
        Value::Object(out)
    }
}

/// A path-looking word never reaches a phone in the folder-gone sentence.
fn names_a_path(message: &str) -> bool {
    message.split_whitespace().any(|word| {
        word.starts_with('/')
            || word.starts_with("~/")
            || word.starts_with("\\\\")
            || word.get(1..2).is_some_and(|second| second == ":")
            || word.starts_with("../")
    })
}

/// `parseContinueInNewChatFixture`.
pub fn parse_continue_in_new_chat_fixture(value: &Value) -> Result<ContinueInNewChatFixture, ProtoError> {
    let Some(section) = value.as_object() else {
        return fail("Continue in a new chat fixture must be an object.");
    };
    exact_keys(
        section,
        &["capability", "refused", "plainRefusal", "request", "response"],
        "Continue in a new chat fixture",
    )?;
    if section.get("capability").and_then(Value::as_str) != Some(CONTINUE_IN_NEW_CHAT_CAPABILITY) {
        return fail("Continue in a new chat fixture must name chat:continue-in-new-chat.");
    }
    let refused = parse_error_envelope(section.get("refused"), "Continue in a new chat refused")?;
    let plain = parse_error_envelope(section.get("plainRefusal"), "Continue in a new chat plainRefusal")?;
    for (label, envelope) in [("refused", &refused), ("plainRefusal", &plain)] {
        if envelope.error.code != crate::tokens::ErrorCode::WorkspaceUnavailable {
            return fail(format!("Continue in a new chat {label} must be workspace_unavailable."));
        }
        if names_a_path(&envelope.error.message) {
            return fail(format!("Continue in a new chat {label} must not name a path."));
        }
    }
    let Some(details) = &refused.error.details else {
        return fail("Continue in a new chat refused must carry reason and canContinueInNewChat.");
    };
    if details.reason.is_none() || details.can_continue_in_new_chat.is_none() {
        return fail("Continue in a new chat refused must carry reason and canContinueInNewChat.");
    }
    if plain.error.details.is_some() {
        return fail("Continue in a new chat plainRefusal must carry no details.");
    }
    if plain.error.message != refused.error.message {
        return fail("Continue in a new chat refusals must say the same sentence with and without details.");
    }
    let Some(request) = section.get("request").and_then(Value::as_object) else {
        return fail("Continue in a new chat request must be an object.");
    };
    exact_keys(request, &["continueIn"], "Continue in a new chat request")?;
    let Some(continue_in) = request.get("continueIn").and_then(Value::as_object) else {
        return fail("Continue in a new chat request continueIn must be an object.");
    };
    exact_keys(continue_in, &["workspaceId"], "Continue in a new chat request continueIn")?;
    let workspace_id =
        bounded_js_text(continue_in.get("workspaceId"), "Continue in a new chat request workspaceId", 128, false)?;
    if !safe_id(workspace_id) {
        return fail("Continue in a new chat request workspaceId is invalid.");
    }
    let response =
        parse_fork_result(section.get("response").unwrap_or(&Value::Null), "Continue in a new chat response")?;
    if response.prefill.is_some() {
        return fail("Continue in a new chat response carries no prefill.");
    }
    if response.chat.workspace_id != workspace_id {
        return fail("Continue in a new chat response must be in the chosen workspace.");
    }
    let lineage = aiden_json::to_value(&response.chat)
        .ok()
        .and_then(|chat| chat.get("forkedFrom").cloned())
        .map(|lineage| parse_fork_lineage_projection(&lineage, "Continue in a new chat response", true))
        .transpose()?;
    let Some(lineage) = lineage else {
        return fail("Continue in a new chat response must fork after the newest reply, without a summary.");
    };
    if lineage.position != "after" || lineage.summary.is_some() {
        return fail("Continue in a new chat response must fork after the newest reply, without a summary.");
    }
    if lineage.chat_id == response.chat.id {
        return fail("Continue in a new chat response must be a new chat.");
    }
    let mut request_out = Object::new();
    let mut continue_out = Object::new();
    continue_out.insert("workspaceId", workspace_id.into());
    request_out.insert("continueIn", Value::Object(continue_out));
    Ok(ContinueInNewChatFixture {
        capability: CONTINUE_IN_NEW_CHAT_CAPABILITY.to_owned(),
        refused,
        plain_refusal: plain,
        request: Value::Object(request_out),
        response,
    })
}

/// `AIDEN_REMOTE_MAX_NEW_WORKTREE_TEXT`: the message a worktree may be named from.
pub const MAX_NEW_WORKTREE_TEXT: usize = 4_000;

/// `parseAidenRemoteChatNewWorktreeRequest`: exactly `{ text }`, non-blank and bounded.
pub fn parse_new_worktree_request(value: &Value) -> Result<String, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("A new worktree request must be an object.");
    };
    exact_keys(record, &["text"], "New worktree request")?;
    let text = bounded_js_text(record.get("text"), "New worktree request text", MAX_NEW_WORKTREE_TEXT, false)?;
    if text.trim().is_empty() {
        return fail("A new worktree request needs the message text.");
    }
    Ok(text.to_owned())
}

/// `parseAidenRemoteChatNewWorktreeResponse`: the chat (still without messages) and its branch.
pub fn parse_new_worktree_response(value: &Value) -> Result<(ChatProjection, String), ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("A new worktree response must be an object.");
    };
    exact_keys(record, &["chat", "branch"], "New worktree response")?;
    let chat = parse_chat_projection_labelled(record.get("chat").unwrap_or(&Value::Null), "New worktree chat")?;
    if !chat.messages.is_empty() {
        return fail("A chat moved into a new worktree has no messages yet.");
    }
    let branch = bounded_js_text(record.get("branch"), "New worktree branch", 200, false)?;
    Ok((chat, branch.to_owned()))
}

/// `AidenRemoteChatNewWorktreeFixture` (contract revision 53).
#[derive(Debug, Clone, PartialEq)]
pub struct NewWorktreeFixture {
    /// The request text.
    pub request: String,
    /// The moved chat and its worktree branch.
    pub response: (ChatProjection, String),
    /// A chat with messages stays where it is.
    pub not_empty: crate::dto::ErrorEnvelope,
    /// Git could not make the worktree.
    pub failed: crate::dto::ErrorEnvelope,
}

/// `parseChatNewWorktreeFixture`.
pub fn parse_new_worktree_fixture(value: &Value) -> Result<NewWorktreeFixture, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("New worktree fixture must be an object.");
    };
    exact_keys(record, &["request", "response", "notEmpty", "failed"], "New worktree fixture")?;
    let request = parse_new_worktree_request(record.get("request").unwrap_or(&Value::Null))?;
    let response = parse_new_worktree_response(record.get("response").unwrap_or(&Value::Null))?;
    let not_empty = parse_error_envelope(record.get("notEmpty"), "New worktree for a chat with messages")?;
    let failed = parse_error_envelope(record.get("failed"), "New worktree that Git could not make")?;
    if not_empty.error.code != crate::tokens::ErrorCode::OperationStale {
        return fail("A chat with messages is operation_stale.");
    }
    if failed.error.code != crate::tokens::ErrorCode::GitCapabilityDenied {
        return fail("A worktree Git could not make is git_capability_denied.");
    }
    Ok(NewWorktreeFixture { request, response, not_empty, failed })
}
