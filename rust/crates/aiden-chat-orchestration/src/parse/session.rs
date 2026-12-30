//! `main/handlers/chat-session-params.ts`: the copy, chat-only and context pressure requests.

use aiden_json::{Object, Value};
use aiden_protocol::AttachmentKind;

use super::{ParseError, bounded_string, js_len, keys_within};

/// `MAX_CHAT_ID_CHARS` (`CHAT_SESSION_ID_LIMITS.chatCharacters`).
pub const MAX_CHAT_ID_CHARS: usize = 160;
/// `MAX_CHAT_ID_BYTES` (`CHAT_SESSION_ID_LIMITS.chatBytes`).
pub const MAX_CHAT_ID_BYTES: usize = 640;
const MAX_DRAFT_TEXT_CHARS: usize = 65_536;
/// `MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS`.
const MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS: usize = 1_000;
const MAX_CONTEXT_PRESSURE_ATTACHMENTS: usize = 20;
const MAX_ATTACHMENT_NAME_CHARS: usize = 512;
const MAX_ATTACHMENT_MIME_CHARS: usize = 128;
const MAX_ATTACHMENT_TEXT_CHARS: usize = 16 * 1024 * 1024;
const MAX_PROVIDER_ID_CHARS: usize = 256;
const MAX_MODEL_ID_CHARS: usize = 512;

fn invalid(label: &str) -> ParseError {
    ParseError::new(format!("Invalid {label}."))
}

fn exact_record<'v>(value: &'v Value, allowed: &[&str], label: &str) -> Result<&'v Object, ParseError> {
    value.as_object().filter(|record| keys_within(record, allowed)).ok_or_else(|| invalid(label))
}

fn bounded_id(value: Option<&Value>, label: &str) -> Result<String, ParseError> {
    bounded_string(value, label, MAX_CHAT_ID_CHARS, MAX_CHAT_ID_BYTES, false)?.ok_or_else(|| invalid(label))
}

/// `ChatForkPosition`: which side of the message a fork cuts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatForkPosition {
    /// Keep the message.
    After,
    /// Drop the message.
    Before,
}

impl ChatForkPosition {
    /// The wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::After => "after",
            Self::Before => "before",
        }
    }
}

/// Where a fork cuts (`forkAt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedForkPoint {
    /// The message at the cut.
    pub message_id: String,
    /// Which side of it the cut falls on.
    pub position: ChatForkPosition,
}

/// What `chats:duplicate` asks for. A cut or a summary belongs to a fork only, and continuing in
/// another workspace takes the whole conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatCopyKind {
    /// A whole-chat clone.
    Clone,
    /// A fork, with the focus of the summary it starts with: `None` for no summary, `Some(None)`
    /// for a summary without a focus.
    Fork {
        /// Where to cut.
        at: ParsedForkPoint,
        /// The pending summary and its focus.
        summary: Option<Option<String>>,
    },
    /// Continue a chat whose folder is gone in this workspace.
    ContinueIn {
        /// The workspace the new chat lands in.
        workspace_id: String,
    },
}

/// `ParsedChatCopyRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedChatCopyRequest {
    /// The chat to copy.
    pub chat_id: String,
    /// What to make of it.
    pub kind: ChatCopyKind,
}

fn parse_fork_summary_request(value: &Value) -> Result<Option<String>, ParseError> {
    let record = exact_record(value, &["instructions"], "fork summary request")?;
    let Some(instructions) = record.get("instructions") else { return Ok(None) };
    let instructions = aiden_shared::js::trim(instructions.as_str().ok_or_else(|| invalid("summary focus"))?);
    if js_len(instructions) > MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS {
        return Err(ParseError::new("The summary focus is too long."));
    }
    Ok((!instructions.is_empty()).then(|| instructions.to_owned()))
}

/// `parseChatCopyRequest`: `{ chatId }` clones; `{ chatId, messageId, position }` forks. The older
/// `{ chatId, throughMessageId }` shape is a fork after that reply. `{ chatId,
/// continueInWorkspaceId }` continues a chat whose folder is gone in that workspace.
pub fn parse_chat_copy_request(value: &Value) -> Result<ParsedChatCopyRequest, ParseError> {
    const KEYS: [&str; 6] = ["chatId", "throughMessageId", "messageId", "position", "summary", "continueInWorkspaceId"];
    let record = exact_record(value, &KEYS, "chat copy request")?;
    let chat_id = bounded_id(record.get("chatId"), "chat id")?;
    let has = |key: &str| record.contains_key(key);
    if has("continueInWorkspaceId") {
        if has("throughMessageId") || has("messageId") || has("position") || has("summary") {
            return Err(ParseError::new("Continuing in a new chat takes the whole conversation."));
        }
        let workspace_id = bounded_id(record.get("continueInWorkspaceId"), "workspace id")?;
        return Ok(ParsedChatCopyRequest { chat_id, kind: ChatCopyKind::ContinueIn { workspace_id } });
    }
    let summary = record.get("summary").map(parse_fork_summary_request).transpose()?;
    let at = if has("throughMessageId") {
        if has("messageId") || has("position") {
            return Err(invalid("chat copy request"));
        }
        let message_id = bounded_id(record.get("throughMessageId"), "turn id")?;
        ParsedForkPoint { message_id, position: ChatForkPosition::After }
    } else if has("messageId") || has("position") {
        let position = match record.get("position").and_then(Value::as_str) {
            Some("after") => ChatForkPosition::After,
            Some("before") => ChatForkPosition::Before,
            _ => return Err(invalid("fork position")),
        };
        ParsedForkPoint { message_id: bounded_id(record.get("messageId"), "message id")?, position }
    } else if summary.is_some() {
        return Err(ParseError::new("Only a fork can carry a summary."));
    } else {
        return Ok(ParsedChatCopyRequest { chat_id, kind: ChatCopyKind::Clone });
    };
    Ok(ParsedChatCopyRequest { chat_id, kind: ChatCopyKind::Fork { at, summary } })
}

/// `parseChatOnlyRequest`: the chat id of `{ chatId }`.
pub fn parse_chat_only_request(value: &Value) -> Result<String, ParseError> {
    bounded_id(exact_record(value, &["chatId"], "chat request")?.get("chatId"), "chat id")
}

/// `ParsedContextPressureAttachment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedContextPressureAttachment {
    /// The draft attachment's id.
    pub id: String,
    /// Its display name.
    pub name: String,
    /// Image, text or PDF.
    pub kind: AttachmentKind,
    /// Its media type.
    pub mime_type: String,
    /// UTF-16 length of a text payload; token estimates need only its size.
    pub text_length: Option<usize>,
}

/// `ParsedChatContextPressureRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedChatContextPressureRequest {
    /// The chat to price.
    pub chat_id: String,
    /// Draft text folded into the next-request projection.
    pub draft_text: Option<String>,
    /// The composer's provider, so a switch that is not saved yet still prices correctly.
    pub provider_id: Option<String>,
    /// The composer's model.
    pub model_id: Option<String>,
    /// Pending attachments.
    pub attachments: Option<Vec<ParsedContextPressureAttachment>>,
}

fn text_within(value: Option<&Value>, max_chars: usize) -> Option<&str> {
    value.and_then(Value::as_str).filter(|text| js_len(text) <= max_chars)
}

fn parse_context_pressure_attachment(value: &Value) -> Result<ParsedContextPressureAttachment, ParseError> {
    const KEYS: [&str; 5] = ["id", "name", "kind", "mimeType", "textLength"];
    let record = exact_record(value, &KEYS, "context pressure attachment")?;
    let kind = match record.get("kind").and_then(Value::as_str) {
        Some("image") => AttachmentKind::Image,
        Some("text") => AttachmentKind::Text,
        Some("document") => AttachmentKind::Document,
        _ => return Err(invalid("attachment kind")),
    };
    let (Some(name), Some(mime_type)) = (
        text_within(record.get("name"), MAX_ATTACHMENT_NAME_CHARS),
        text_within(record.get("mimeType"), MAX_ATTACHMENT_MIME_CHARS),
    ) else {
        return Err(invalid("attachment descriptor"));
    };
    let text_length = match record.get("textLength") {
        None => None,
        Some(length) => Some(
            length
                .as_f64()
                .filter(|length| length.fract() == 0.0 && (0.0..=MAX_ATTACHMENT_TEXT_CHARS as f64).contains(length))
                .ok_or_else(|| invalid("attachment text length"))? as usize,
        ),
    };
    Ok(ParsedContextPressureAttachment {
        id: bounded_id(record.get("id"), "attachment id")?,
        name: name.to_owned(),
        kind,
        mime_type: mime_type.to_owned(),
        text_length,
    })
}

/// `parseChatContextPressureRequest`.
pub fn parse_chat_context_pressure_request(value: &Value) -> Result<ParsedChatContextPressureRequest, ParseError> {
    const KEYS: [&str; 5] = ["chatId", "draftText", "providerId", "modelId", "attachments"];
    let record = exact_record(value, &KEYS, "context pressure request")?;
    let optional = |key: &str, max_chars: usize, label: &str| match record.get(key) {
        None => Ok(None),
        present => text_within(present, max_chars).map(|text| Some(text.to_owned())).ok_or_else(|| invalid(label)),
    };
    let draft_text = optional("draftText", MAX_DRAFT_TEXT_CHARS, "draft text")?;
    // An empty id means "no live selection yet": the chat's saved provider and model price it.
    let provider_id = optional("providerId", MAX_PROVIDER_ID_CHARS, "model selection")?.filter(|id| !id.is_empty());
    let model_id = optional("modelId", MAX_MODEL_ID_CHARS, "model selection")?.filter(|id| !id.is_empty());
    let attachments = match record.get("attachments") {
        None => None,
        Some(list) => {
            let list = list
                .as_array()
                .filter(|list| list.len() <= MAX_CONTEXT_PRESSURE_ATTACHMENTS)
                .ok_or_else(|| invalid("attachments"))?;
            let parsed = list.iter().map(parse_context_pressure_attachment).collect::<Result<Vec<_>, _>>()?;
            // The projection materializes each text length, so the draft as a whole keeps the
            // composer's aggregate attachment budget.
            let total: usize = parsed.iter().filter_map(|attachment| attachment.text_length).sum();
            if total > MAX_ATTACHMENT_TEXT_CHARS {
                return Err(invalid("attachments"));
            }
            Some(parsed)
        }
    };
    let chat_id = bounded_id(record.get("chatId"), "chat id")?;
    Ok(ParsedChatContextPressureRequest { chat_id, draft_text, provider_id, model_id, attachments })
}
