//! `main/handlers/chat-create-params.ts`: the `chat:create` envelope.

use aiden_json::Value;
use aiden_protocol::chat_message_contract::{
    MAX_MODEL_ID_BYTES, MAX_MODEL_ID_CHARS, MAX_PROVIDER_ID_BYTES, MAX_PROVIDER_ID_CHARS, MAX_WORKSPACE_ID_BYTES,
    MAX_WORKSPACE_ID_CHARS,
};

use super::{ParseError, bounded_string, keys_within};

/// `CHAT_CREATE_KEYS`.
const CHAT_CREATE_KEYS: [&str; 4] = ["model", "providerId", "title", "workspaceId"];
/// `MAX_CREATE_TITLE_CHARS`.
const MAX_CREATE_TITLE_CHARS: usize = 120;
/// `MAX_CREATE_TITLE_BYTES`.
const MAX_CREATE_TITLE_BYTES: usize = 480;

/// `ParsedPublicChatCreate`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedChatCreate {
    /// Chat title, when supplied.
    pub title: Option<String>,
    /// The workspace the chat belongs to.
    pub workspace_id: String,
    /// Provider, when supplied.
    pub provider_id: Option<String>,
    /// Model, when supplied.
    pub model: Option<String>,
}

fn exact_record<'v>(value: &'v Value, allowed: &[&str], label: &str) -> Result<&'v aiden_json::Object, ParseError> {
    let record = value.as_object().ok_or_else(|| ParseError::new(format!("Invalid {label}.")))?;
    if !keys_within(record, allowed) {
        return Err(ParseError::new(format!("Invalid {label}.")));
    }
    Ok(record)
}

/// `parseChatCreate`.
pub fn parse_chat_create(value: &Value) -> Result<ParsedChatCreate, ParseError> {
    let record = exact_record(value, &CHAT_CREATE_KEYS, "chat creation fields")?;
    let title =
        bounded_string(record.get("title"), "chat title", MAX_CREATE_TITLE_CHARS, MAX_CREATE_TITLE_BYTES, true)?;
    let workspace_id = bounded_string(
        record.get("workspaceId"),
        "workspace id",
        MAX_WORKSPACE_ID_CHARS,
        MAX_WORKSPACE_ID_BYTES,
        true,
    )?;
    let provider_id =
        bounded_string(record.get("providerId"), "provider id", MAX_PROVIDER_ID_CHARS, MAX_PROVIDER_ID_BYTES, true)?;
    let model = bounded_string(record.get("model"), "model id", MAX_MODEL_ID_CHARS, MAX_MODEL_ID_BYTES, true)?;
    let Some(workspace_id) = workspace_id else { return Err(ParseError::new("Invalid workspace id.")) };
    Ok(ParsedChatCreate { title, workspace_id, provider_id, model })
}
