//! Chat summaries, chat projections, message windows and turn start.

use aiden_json::Object;
use serde::{Deserialize, Serialize};

use super::{Role, ThinkingLevel, Value};
use crate::error::{ProtoError, fail};
use crate::limits::{MAX_CHAT_MESSAGES, MAX_CHAT_TITLE, MAX_JSON_RESPONSE_BYTES, MAX_MESSAGE_TEXT, MAX_REASONING_TEXT};
use crate::sse::safe_integer;
use crate::strict_json::assert_json_value;
use crate::text::bounded_js_text;
use crate::time::{compare_rfc3339, date_time_value};

/// `ChatSummary`: one chat list row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSummary {
    /// Chat id.
    pub id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Title (≤ 1024 characters).
    pub title: String,
    /// The title is still being generated.
    pub title_pending: bool,
    /// Created.
    pub created_at: String,
    /// Updated.
    pub updated_at: String,
    /// `rev_` + 43 base64url characters.
    pub revision: String,
    /// `idle` or `active`.
    pub activity: String,
    /// Revision 18: `needs_approval`, `needs_input`, `working` or `idle`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_state: Option<String>,
    /// Revision 18: assistant output arrived after the last view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<bool>,
    /// Revision 36: present only as `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_failed: Option<bool>,
    /// Revision 21: fork lineage without its summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<Value>,
    /// Revision 52.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_since: Option<String>,
    /// Revision 52.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_started_at: Option<String>,
    /// The reply a read may acknowledge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_message_id: Option<String>,
    /// Revision 52.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_at: Option<String>,
    /// Revision 52.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage_revision: Option<u64>,
    /// Revision 52.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at: Option<String>,
    /// Revision 52.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at: Option<String>,
    /// Revision 52.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<String>,
    /// Revision 52.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_bucket: Option<String>,
    /// Revision 52.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_sort_at: Option<String>,
}

/// `GET /chats/summaries` (`ChatSummaryPage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSummaryPage {
    /// Rows, newest first.
    pub summaries: Vec<ChatSummary>,
    /// Opaque cursor for the next page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// `MessageAttachment`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageAttachment {
    /// Attachment id.
    pub id: String,
    /// File name.
    pub name: String,
    /// MIME type.
    pub mime_type: String,
    /// `image` or `text`.
    pub kind: String,
    /// Bytes.
    pub size: u64,
    /// Revision 44: the tool step that produced an assistant image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

/// `{ id, title }` of an HTML artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlArtifact {
    /// Media id.
    pub id: String,
    /// Title.
    pub title: String,
}

/// Revision 28: an inline visual.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Visual {
    /// Visual id.
    pub id: String,
    /// `ui` or `html`.
    pub kind: String,
    /// Title.
    pub title: String,
    /// The tool step that drew it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Text for when there is no image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_text: Option<String>,
    /// An attachment id on the same message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_attachment_id: Option<String>,
    /// `wide`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
}

/// `MessageOutcome`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageOutcome {
    /// `failed` or `cancelled`.
    pub status: String,
    /// Failure category.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Attempts made (0–16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u64>,
    /// Retries are exhausted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_exhausted: Option<bool>,
}

/// `Message`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// Message id.
    pub id: String,
    /// Author.
    pub role: Role,
    /// Text (≤ 200,000 characters).
    pub text: String,
    /// Visible reasoning, regular assistants only (≤ 100,000 UTF-16 units).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// Created.
    pub created_at: String,
    /// Attachments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<MessageAttachment>>,
    /// App-control cards (v1 topics).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_panels: Option<Vec<Value>>,
    /// HTML artifacts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_artifacts: Option<Vec<HtmlArtifact>>,
    /// Inline visuals, in reply order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visuals: Option<Vec<Visual>>,
    /// Failed or cancelled turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<MessageOutcome>,
    /// Generation timeline v3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline: Option<Value>,
    /// Revision 60: `voice`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_source: Option<String>,
}

/// `GET /chats/{chatId}` (`Chat`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatProjection {
    /// Chat id.
    pub id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Bot chats only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// Title.
    pub title: String,
    /// With `modelId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// With `providerId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Revision 70: with a model, regular chats only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
    /// Visible messages, oldest first.
    pub messages: Vec<Message>,
    /// Created.
    pub created_at: String,
    /// Updated.
    pub updated_at: String,
    /// Opaque revision.
    pub revision: String,
    /// Present only as `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_pending: Option<bool>,
    /// Revision 21: fork lineage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<Value>,
}

/// `GET /chats/{chatId}/messages` (`ChatMessagesWindow`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessagesWindow {
    /// Chat id.
    pub chat_id: String,
    /// Covers messages and metadata.
    pub revision: String,
    /// Oldest first.
    pub messages: Vec<Message>,
    /// Older messages exist.
    pub has_older: bool,
    /// Revision 23 metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Bot chats only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// Title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// With `modelId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// With `providerId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Revision 70.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
    /// Created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// Updated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// Present only as `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_pending: Option<bool>,
    /// Fork lineage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<Value>,
}

/// `SkillInvocation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillInvocation {
    /// Always 1.
    pub version: u8,
    /// ≤ 64 characters.
    pub invocation_id: String,
    /// ≤ 80 characters.
    pub display_name: String,
    /// `builtin`, `configured`, `workspace` or `global`.
    pub source: String,
}

/// `POST /chats/{chatId}/turns` body (`TurnStartRequest`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnStartRequest {
    /// Prompt (≤ 200,000 characters).
    pub text: String,
    /// Model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// Model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Thinking level override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    /// Remember the selection for the chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_selection: Option<bool>,
    /// Uploaded attachment references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_ids: Option<Vec<String>>,
    /// A slash skill invocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<SkillInvocation>,
}

/// `TurnStartResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnStartResponse {
    /// Turn id.
    pub turn_id: String,
    /// Stream to follow.
    pub stream_id: String,
    /// Always `accepted`.
    pub status: String,
    /// The committed user message.
    pub message: Message,
}

fn record<'a>(value: &'a Value, label: &str) -> Result<&'a Object, ProtoError> {
    value.as_object().ok_or_else(|| ProtoError::new(format!("{label} must be an object.")))
}

/// The offset half of `parseGenerationTimeline(timeline, text.length, reasoning.length)`: every
/// step's `contentOffset` stays within the text and its reasoning offsets within the reasoning,
/// in UTF-16 units.
fn timeline_offsets_fit(timeline: &Value, text_units: usize, reasoning_units: usize) -> bool {
    let within = |step: &Value, key: &str, limit: usize| match step.get(key) {
        None => true,
        Some(value) => safe_integer(Some(value)).is_some_and(|offset| offset >= 0 && offset as usize <= limit),
    };
    timeline.get("version").and_then(Value::as_f64) == Some(3.0)
        && timeline.get("steps").and_then(Value::as_array).is_some_and(|steps| {
            steps.len() <= aiden_protocol::timeline::MAX_GENERATION_TIMELINE_STEPS
                && steps.iter().all(|step| {
                    step.is_object()
                        && within(step, "contentOffset", text_units)
                        && within(step, "reasoningStartOffset", reasoning_units)
                        && within(step, "reasoningEndOffset", reasoning_units)
                })
        })
        && aiden_json::from_value_ref::<aiden_protocol::timeline::GenerationTimeline>(timeline).is_ok()
}

/// `parseAidenRemoteChatProjection` (label `Chat response`).
pub fn parse_chat_projection(value: &Value) -> Result<ChatProjection, ProtoError> {
    parse_chat_projection_labelled(value, "Chat response")
}

/// `parseAidenRemoteChatProjection` with a caller label.
pub fn parse_chat_projection_labelled(value: &Value, label: &str) -> Result<ChatProjection, ProtoError> {
    let chat = record(value, label)?;
    if aiden_json::to_string(value).len() > MAX_JSON_RESPONSE_BYTES {
        return fail(format!("{label} exceeds the 1 MiB JSON response ceiling."));
    }
    let messages = match chat.get("messages").and_then(Value::as_array) {
        Some(messages) if messages.len() <= MAX_CHAT_MESSAGES => messages,
        _ => return fail(format!("{label} messages must contain at most {MAX_CHAT_MESSAGES} items.")),
    };
    let is_bot = chat.contains_key("botId");
    for (index, entry) in messages.iter().enumerate() {
        let message =
            entry.as_object().ok_or_else(|| ProtoError::new(format!("{label} message {index} must be an object.")))?;
        let text =
            bounded_js_text(message.get("text"), &format!("{label} message {index} text"), MAX_MESSAGE_TEXT, true)?;
        let role = message.get("role").and_then(Value::as_str);
        if message.contains_key("reasoning") && (role != Some("assistant") || is_bot) {
            return fail(format!("{label} message {index} reasoning is regular-assistant-only."));
        }
        let reasoning = match message.get("reasoning") {
            Some(reasoning) => {
                let reasoning = bounded_js_text(
                    Some(reasoning),
                    &format!("{label} message {index} reasoning"),
                    MAX_REASONING_TEXT,
                    false,
                )?;
                if reasoning.encode_utf16().count() > MAX_REASONING_TEXT {
                    return fail(format!("{label} message {index} reasoning exceeds the UTF-16 limit."));
                }
                Some(reasoning)
            }
            None => None,
        };
        bounded_js_text(message.get("id"), &format!("{label} message {index} id"), 128, false)?;
        if !matches!(role, Some("user" | "assistant")) {
            return fail(format!("{label} message {index} role is invalid."));
        }
        let created_label = format!("{label} message {index} createdAt");
        date_time_value(bounded_js_text(message.get("createdAt"), &created_label, 80, false)?, &created_label)?;
        if let Some(timeline) = message.get("timeline") {
            let reasoning_units = reasoning.map_or(0, |reasoning| reasoning.encode_utf16().count());
            if !timeline_offsets_fit(timeline, text.encode_utf16().count(), reasoning_units) {
                return fail(format!("{label} message {index} timeline is invalid."));
            }
        }
    }
    let created_label = format!("{label} createdAt");
    let updated_label = format!("{label} updatedAt");
    let created = date_time_value(bounded_js_text(chat.get("createdAt"), &created_label, 80, false)?, &created_label)?;
    let updated = date_time_value(bounded_js_text(chat.get("updatedAt"), &updated_label, 80, false)?, &updated_label)?;
    if compare_rfc3339(updated, &updated_label, created, &created_label)?.is_lt() {
        return fail(format!("{label} updatedAt must not precede createdAt."));
    }
    if chat.contains_key("providerId") != chat.contains_key("modelId") {
        return fail(format!("{label} providerId and modelId must be supplied together."));
    }
    if chat.contains_key("thinkingLevel") && (!chat.contains_key("modelId") || is_bot) {
        return fail(format!("{label} thinkingLevel needs a model and is regular-chat-only."));
    }
    bounded_js_text(chat.get("id"), &format!("{label} id"), 128, false)?;
    bounded_js_text(chat.get("workspaceId"), &format!("{label} workspaceId"), 128, false)?;
    bounded_js_text(chat.get("title"), &format!("{label} title"), MAX_CHAT_TITLE, true)?;
    bounded_js_text(chat.get("revision"), &format!("{label} revision"), 128, false)?;
    if chat.get("titlePending").is_some_and(|pending| pending.as_bool() != Some(true)) {
        return fail(format!("{label} titlePending may only be true."));
    }
    // Field bounds first (their messages name the field), then the whole-value wire checks.
    assert_json_value(value, label)?;
    super::from_value(value).map_err(|error| ProtoError::new(format!("{label} is invalid: {error}")))
}
