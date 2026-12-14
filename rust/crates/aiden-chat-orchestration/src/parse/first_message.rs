//! `main/handlers/chat-first-message-params.ts`: the first-message envelope that creates a chat
//! and appends its first turn in one request.
//!
//! A dedicated draft UUID keeps a draft from impersonating bot, Assistant, scheduled, or imported
//! chat identities. The ordinary chat envelopes can never carry Bot identity. A `worktree` request
//! is validated by `aiden-worktrees`' `parse_first_message_worktree_request` (the same function the
//! renderer shares) and must belong to this draft and start from its workspace.

use aiden_json::{Object, Value};

use super::append::{ParsedChatAppend, parse_chat_append};
use super::create::parse_chat_create;
use super::start::ThinkingLevel;
use super::{ParseError, js_trim, keys_within};

/// `ASSISTANT_WORKSPACE_ID`.
const ASSISTANT_WORKSPACE_ID: &str = "assistant";
/// `KEYS`.
const KEYS: [&str; 12] = [
    "draftId",
    "workspaceId",
    "providerId",
    "model",
    "title",
    "turnId",
    "message",
    "skillInvocation",
    "worktree",
    "inputSource",
    "ephemeral",
    "thinkingLevel",
];

/// `isDraftChatId`: the UUID namespace used by first-message draft commits.
pub fn is_draft_chat_id(value: Option<&Value>) -> bool {
    let Some(value) = value.and_then(Value::as_str) else { return false };
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    let groups = [8, 4, 4, 4, 12];
    let mut index = 0;
    for (position, group) in groups.iter().enumerate() {
        if position > 0 {
            if bytes.get(index) != Some(&b'-') {
                return false;
            }
            index += 1;
        }
        let slice = &bytes[index..index + group];
        if !slice.iter().all(u8::is_ascii_hexdigit) {
            return false;
        }
        match position {
            2 if slice[0] != b'4' => return false,
            3 if !matches!(slice[0], b'8' | b'9' | b'a' | b'b' | b'A' | b'B') => return false,
            _ => {}
        }
        index += group;
    }
    true
}

/// `ParsedChatFirstMessage`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedChatFirstMessage {
    /// The first message, parsed as an ordinary append.
    pub append: ParsedChatAppend,
    /// The new chat's title, when supplied.
    pub title: Option<String>,
    /// The workspace the chat is created in.
    pub workspace_id: String,
    /// Temporary floating chat hidden until promoted or attached to a workspace.
    pub ephemeral: bool,
    /// The new chat's own reasoning effort, saved with its model. Absent without a model.
    pub thinking_level: Option<ThinkingLevel>,
    /// Conservative bytes retained across persistence.
    pub retained_bytes: f64,
    /// Create a managed worktree from the draft's workspace and save the chat there.
    pub worktree: Option<aiden_worktrees::params::ParsedFirstMessageWorktreeRequest>,
}

/// `parseChatFirstMessage`.
pub fn parse_chat_first_message(input: Option<&Value>) -> Result<ParsedChatFirstMessage, ParseError> {
    let Some(record) = input.and_then(Value::as_object) else {
        return Err(ParseError::new("Invalid first-message request."));
    };
    if !keys_within(record, &KEYS) {
        return Err(ParseError::new("Invalid first-message fields."));
    }
    // A dedicated UUID namespace prevents a draft from impersonating bot, Assistant, scheduled, or
    // imported chat identities.
    if !is_draft_chat_id(record.get("draftId")) {
        return Err(ParseError::new("Invalid draft identifier."));
    }
    let mut create = Object::new();
    for key in ["title", "workspaceId", "providerId", "model"] {
        if let Some(value) = record.get(key) {
            create.insert(key, value.clone());
        }
    }
    let create = parse_chat_create(&Value::Object(create))?;
    if create.workspace_id == ASSISTANT_WORKSPACE_ID {
        return Err(ParseError::new("Ordinary chat creation cannot create Aiden Assistant chats."));
    }
    let mut meta = Object::new();
    meta.insert("turnId", record.get("turnId").cloned().unwrap_or(Value::Null));
    if let Some(provider_id) = &create.provider_id {
        meta.insert("providerId", Value::String(provider_id.as_str().into()));
    }
    if let Some(model) = &create.model {
        meta.insert("model", Value::String(model.as_str().into()));
    }
    meta.insert("autoTitle", Value::Bool(true));
    if let Some(skill) = record.get("skillInvocation") {
        meta.insert("skillInvocation", skill.clone());
    }
    if let Some(input_source) = record.get("inputSource") {
        meta.insert("inputSource", input_source.clone());
    }
    let append = parse_chat_append(record.get("draftId"), record.get("message"), Some(&Value::Object(meta)))?;
    if js_trim(&append.content).is_empty()
        && append.attachments.as_ref().is_none_or(Vec::is_empty)
        && append.grabbed_elements.as_ref().is_none_or(Vec::is_empty)
    {
        return Err(ParseError::new("Add a message or attachment before sending."));
    }
    // Checked like `chats:setModel`'s level: a known level, or none (undefined or null).
    let thinking_level = match record.get("thinkingLevel") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value.as_str().and_then(ThinkingLevel::parse).ok_or_else(|| ParseError::new("Invalid thinking level."))?,
        ),
    };
    let ephemeral = match record.get("ephemeral") {
        None => false,
        Some(value) => value.as_bool().ok_or_else(|| ParseError::new("Expected a boolean for \"ephemeral\"."))?,
    };
    let mut worktree = None;
    if let Some(value) = record.get("worktree") {
        if ephemeral {
            return Err(ParseError::new("Temporary chats cannot create a worktree."));
        }
        let parsed = aiden_worktrees::params::parse_first_message_worktree_request(value).map_err(ParseError::new)?;
        if parsed.source_workspace_id != create.workspace_id {
            return Err(ParseError::new("A new worktree must start from the draft's workspace."));
        }
        let draft_id = record.get("draftId").and_then(Value::as_str).unwrap_or_default();
        if parsed.idempotency_key != draft_id.to_lowercase() {
            return Err(ParseError::new("The worktree request does not belong to this draft."));
        }
        worktree = Some(parsed);
    }
    let workspace_bytes = create.workspace_id.len() as f64;
    // `Buffer.byteLength(title, "utf8")`.
    let title_bytes = create.title.as_deref().map_or(0.0, |title| title.len() as f64);
    let retained_bytes = append.retained_bytes + workspace_bytes + title_bytes + 64.0;
    // A level belongs to a model: without one it would describe nothing.
    let thinking_level = thinking_level.filter(|_| create.provider_id.is_some() && create.model.is_some());
    Ok(ParsedChatFirstMessage {
        append,
        title: create.title,
        workspace_id: create.workspace_id,
        ephemeral,
        thinking_level,
        retained_bytes,
        worktree,
    })
}
