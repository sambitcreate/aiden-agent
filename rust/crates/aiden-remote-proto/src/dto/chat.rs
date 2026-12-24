//! Chat summaries, chat projections, message windows and turn start.

use aiden_json::Object;
use serde::{Deserialize, Serialize};

use super::{Role, ThinkingLevel, Value};
use crate::error::{ProtoError, fail};
use crate::limits::{
    MAX_CHAT_MESSAGES, MAX_CHAT_TITLE, MAX_JSON_RESPONSE_BYTES, MAX_MESSAGE_TEXT, MAX_REASONING_TEXT, MAX_SAFE_INTEGER,
};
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
    /// Revision 75: App Proposal card references (`app-proposals:read`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_proposals: Option<Vec<Value>>,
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

/// `parseChatVisualsProjection`: at most 40 visuals, malformed entries dropped, valid entries
/// rebuilt with only their modelled keys.
fn project_visuals(value: &Value, label: &str, attachments: Option<&Value>) -> Result<Vec<Visual>, ProtoError> {
    const MAX_VISUALS: usize = 40;
    const KEYS: [&str; 7] = ["id", "kind", "title", "toolCallId", "fallbackText", "snapshotAttachmentId", "layout"];
    let Some(entries) = value.as_array() else {
        return fail(format!("{label} visuals must contain at most 40 items."));
    };
    if entries.len() > MAX_VISUALS {
        return fail(format!("{label} visuals must contain at most 40 items."));
    }
    let attachment_ids: Vec<&str> = attachments
        .and_then(Value::as_array)
        .map(|attachments| attachments.iter().filter_map(|entry| entry.get("id").and_then(Value::as_str)).collect())
        .unwrap_or_default();
    let mut ids: Vec<&str> = Vec::new();
    let mut visuals = Vec::new();
    for entry in entries {
        let Some(record) = entry.as_object() else { continue };
        if record.keys().any(|key| !KEYS.contains(&key.as_str())) {
            continue;
        }
        let id = record.get("id").and_then(Value::as_str).unwrap_or_default();
        let id_ok = (1..=256).contains(&id.len())
            && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'));
        if !id_ok || ids.contains(&id) {
            continue;
        }
        let kind = record.get("kind").and_then(Value::as_str);
        if !matches!(kind, Some("ui" | "html")) {
            continue;
        }
        let title = record.get("title").and_then(Value::as_js_string);
        let Some(title) = title else { continue };
        let title_text = title.as_str();
        if title_text.is_empty() || aiden_shared::js::trim(title_text) != title_text || title_text.chars().count() > 120
        {
            continue;
        }
        let tool_call_id = record.get("toolCallId").and_then(Value::as_str);
        if record.contains_key("toolCallId") && !tool_call_id.is_some_and(is_call_id) {
            continue;
        }
        let fallback_text = record.get("fallbackText").and_then(Value::as_js_string);
        if record.contains_key("fallbackText") {
            let Some(fallback) = fallback_text else { continue };
            if fallback.as_str().is_empty() || fallback.as_str().chars().count() > 4_000 {
                continue;
            }
        }
        let snapshot_attachment_id = record.get("snapshotAttachmentId").and_then(Value::as_str);
        if record.contains_key("snapshotAttachmentId")
            && !snapshot_attachment_id.is_some_and(|attachment| attachment_ids.contains(&attachment))
        {
            continue;
        }
        let layout = record.get("layout").and_then(Value::as_str);
        if record.contains_key("layout") && layout != Some("wide") {
            continue;
        }
        ids.push(id);
        visuals.push(Visual {
            id: id.to_owned(),
            kind: kind.unwrap_or_default().to_owned(),
            title: title_text.to_owned(),
            tool_call_id: tool_call_id.map(str::to_owned),
            fallback_text: fallback_text.map(|text| text.as_str().to_owned()),
            snapshot_attachment_id: snapshot_attachment_id.map(str::to_owned),
            layout: layout.map(str::to_owned),
        });
    }
    Ok(visuals)
}

/// `^call-[1-9]\d*$`.
fn is_call_id(value: &str) -> bool {
    value.strip_prefix("call-").is_some_and(|rest| {
        rest.as_bytes().first().is_some_and(|byte| (b'1'..=b'9').contains(byte))
            && rest.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// `^[A-Za-z0-9._:-]+$` over one to 160 characters (`boundedBotId`).
pub fn bounded_bot_id(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    let id = bounded_js_text(value, label, 160, false)?;
    if !id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')) {
        return fail(format!("{label} must use the canonical Bot identifier grammar."));
    }
    Ok(id.to_owned())
}

/// `enumMember(value, values, label)`.
fn enum_member<'a>(value: Option<&'a Value>, values: &[&str], label: &str) -> Result<&'a str, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(member) if values.contains(&member) => Ok(member),
        _ => fail(format!("{label} is invalid.")),
    }
}

/// `boundedIntegerValue(value, label, minimum, maximum)`.
fn bounded_integer(value: Option<&Value>, label: &str, minimum: i64, maximum: i64) -> Result<i64, ProtoError> {
    safe_integer(value)
        .filter(|number| *number >= minimum && *number <= maximum)
        .ok_or_else(|| ProtoError::new(format!("{label} must be an integer from {minimum} through {maximum}.")))
}

/// `parseChatMessageAttachments`: at most 20 attachments, each rebuilt with its bounded fields.
fn parse_attachments(value: &Value, label: &str) -> Result<Vec<MessageAttachment>, ProtoError> {
    let Some(entries) = value.as_array() else {
        return fail(format!("{label} attachments must contain at most 20 items."));
    };
    if entries.len() > 20 {
        return fail(format!("{label} attachments must contain at most 20 items."));
    }
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let attachment = entry
                .as_object()
                .ok_or_else(|| ProtoError::new(format!("{label} attachment {index} must be an object.")))?;
            let id_label = format!("{label} attachment {index} id");
            let id = bounded_js_text(attachment.get("id"), &id_label, 256, false)?;
            if !id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')) {
                return fail(format!("{label} attachment {index} id is invalid."));
            }
            let name =
                bounded_js_text(attachment.get("name"), &format!("{label} attachment {index} name"), 255, false)?;
            let unsafe_name = name.contains(['/', '\\'])
                || name.chars().any(|character| {
                    let code = u32::from(character);
                    code <= 0x1f || code == 0x7f
                });
            if unsafe_name {
                return fail(format!("{label} attachment {index} name is unsafe."));
            }
            let mime_type = bounded_js_text(
                attachment.get("mimeType"),
                &format!("{label} attachment {index} mimeType"),
                120,
                false,
            )?;
            let kind =
                enum_member(attachment.get("kind"), &["image", "text"], &format!("{label} attachment {index} kind"))?;
            let size = bounded_integer(
                attachment.get("size"),
                &format!("{label} attachment {index} size"),
                0,
                i64::try_from(MAX_SAFE_INTEGER).unwrap_or(i64::MAX),
            )?;
            Ok(MessageAttachment {
                id: id.to_owned(),
                name: name.to_owned(),
                mime_type: mime_type.to_owned(),
                kind: kind.to_owned(),
                size: size as u64,
                tool_call_id: None,
            })
        })
        .collect()
}

fn parse_outcome(value: &Value, label: &str) -> Result<MessageOutcome, ProtoError> {
    let Some(outcome) = value.as_object() else {
        return fail(format!("{label} outcome must be an object."));
    };
    let status =
        enum_member(outcome.get("status"), &["failed", "cancelled"], &format!("{label} outcome status"))?.to_owned();
    let category = match outcome.contains_key("category") {
        true => Some(
            enum_member(
                outcome.get("category"),
                &[
                    "network",
                    "timeout",
                    "service_unavailable",
                    "rate_limit",
                    "authentication",
                    "quota",
                    "invalid_request",
                    "context_window",
                    "output_limit",
                    "interrupted",
                    "context_management",
                    "unknown",
                ],
                &format!("{label} outcome category"),
            )?
            .to_owned(),
        ),
        false => None,
    };
    let attempts = match outcome.contains_key("attempts") {
        true => Some(bounded_integer(outcome.get("attempts"), &format!("{label} outcome attempts"), 0, 16)? as u64),
        false => None,
    };
    let retry_exhausted = match outcome.contains_key("retryExhausted") {
        true => match outcome.get("retryExhausted").and_then(Value::as_bool) {
            Some(value) => Some(value),
            None => return fail(format!("{label} outcome retryExhausted must be boolean.")),
        },
        false => None,
    };
    Ok(MessageOutcome { status, category, attempts, retry_exhausted })
}

/// `parseAidenRemoteChatProjection` with a caller label.
pub fn parse_chat_projection_labelled(value: &Value, label: &str) -> Result<ChatProjection, ProtoError> {
    let chat = record(value, label)?;
    crate::private_fields::assert_no_private_child_fields(value, label)?;
    if aiden_json::to_string(value).len() > MAX_JSON_RESPONSE_BYTES {
        return fail(format!("{label} exceeds the 1 MiB JSON response ceiling."));
    }
    let messages = match chat.get("messages").and_then(Value::as_array) {
        Some(messages) if messages.len() <= MAX_CHAT_MESSAGES => messages,
        _ => return fail(format!("{label} messages must contain at most {MAX_CHAT_MESSAGES} items.")),
    };
    let is_bot = chat.contains_key("botId");
    let mut projected_visuals: Vec<Option<Vec<Visual>>> = Vec::with_capacity(messages.len());
    let mut projected_attachments: Vec<Option<Vec<MessageAttachment>>> = Vec::with_capacity(messages.len());
    let mut projected_outcomes: Vec<Option<MessageOutcome>> = Vec::with_capacity(messages.len());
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
        projected_visuals.push(match message.get("visuals") {
            Some(visuals) => {
                Some(project_visuals(visuals, &format!("{label} message {index}"), message.get("attachments"))?)
            }
            None => None,
        });
        projected_attachments.push(match message.get("attachments") {
            Some(attachments) => Some(parse_attachments(attachments, &format!("{label} message {index}"))?),
            None => None,
        });
        projected_outcomes.push(match message.get("outcome") {
            Some(outcome) => Some(parse_outcome(outcome, &format!("{label} message {index}"))?),
            None => None,
        });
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
    if chat.contains_key("providerId") {
        bounded_js_text(chat.get("providerId"), &format!("{label} providerId"), 256, false)?;
        bounded_js_text(chat.get("modelId"), &format!("{label} modelId"), 512, false)?;
    }
    if chat.contains_key("thinkingLevel") && (!chat.contains_key("modelId") || is_bot) {
        return fail(format!("{label} thinkingLevel needs a model and is regular-chat-only."));
    }
    if let Some(level) = chat.get("thinkingLevel").and_then(Value::as_str)
        && !aiden_shared::generation_thinking::is_generation_thinking_level(level)
    {
        return fail(format!("{label} thinkingLevel is invalid."));
    }
    bounded_js_text(chat.get("id"), &format!("{label} id"), 128, false)?;
    bounded_js_text(chat.get("workspaceId"), &format!("{label} workspaceId"), 128, false)?;
    bounded_js_text(chat.get("title"), &format!("{label} title"), MAX_CHAT_TITLE, true)?;
    bounded_js_text(chat.get("revision"), &format!("{label} revision"), 128, false)?;
    if let Some(bot) = chat.get("botId") {
        bounded_bot_id(Some(bot), &format!("{label} botId"))?;
    }
    if chat.get("titlePending").is_some_and(|pending| pending.as_bool() != Some(true)) {
        return fail(format!("{label} titlePending may only be true."));
    }
    // Field bounds first (their messages name the field), then the whole-value wire checks.
    assert_json_value(value, label)?;
    // Revision 60: `inputSource` is display-only, user messages only, and no value but `voice`
    // reads as anything (an assistant or unknown value is dropped, as TS does).
    let mut normalized = value.clone();
    if let Some(messages) =
        normalized.as_object_mut().and_then(|chat| chat.get_mut("messages")).and_then(Value::as_array_mut)
    {
        for entry in messages {
            if let Some(message) = entry.as_object_mut() {
                let user_voice = message.get("role").and_then(Value::as_str) == Some("user")
                    && message.get("inputSource").and_then(Value::as_str) == Some("voice");
                message.remove("inputSource");
                if user_voice {
                    message.insert("inputSource", "voice".into());
                }
            }
        }
    }
    let mut projection: ChatProjection =
        super::from_value(&normalized).map_err(|error| ProtoError::new(format!("{label} is invalid: {error}")))?;
    for (message, visuals) in projection.messages.iter_mut().zip(projected_visuals) {
        message.visuals = visuals;
    }
    for ((message, attachments), outcome) in
        projection.messages.iter_mut().zip(projected_attachments).zip(projected_outcomes)
    {
        message.attachments = attachments;
        message.outcome = outcome;
    }
    Ok(projection)
}
