//! Chat request envelopes: the parsers the desktop IPC handlers and the server's
//! `POST /chats/{id}/turns` run before anything is persisted or generated.
//!
//! Ports `main/handlers/chat-params.ts`, `chat-create-params.ts`, `chat-append-params.ts`,
//! `chat-first-message-params.ts` and the origin check in `main/services/chat-cancel.ts`. Every
//! parser projects an untrusted [`Value`] into a bounded, owned shape and refuses anything else
//! with the exact copy the TypeScript shows.
//!
//! Renderer-supplied Bot identity (`botId`, `instructions`, `systemPrompt`, `interactionSurface`)
//! and generation history are never accepted: both envelopes refuse them, exactly as TS does.
//! Browser `grabbedElements` are a v0.4 feature: an empty list is accepted and dropped, a non-empty
//! one is refused rather than partially understood. First-message worktree creation is v0.3, so a
//! `worktree` request is refused in this build (see the plan's section 10).

use aiden_json::Value;

pub mod append;
pub mod create;
pub mod first_message;
pub mod session;
pub mod start;

#[cfg(test)]
mod tests;

pub use append::ChatInputSource;
pub use append::{
    ParsedAttachment, ParsedAttachmentKind, ParsedChatAppend, ParsedSkillInvocation, attachment_representation_bytes,
    parse_attachments, parse_chat_append,
};
pub use create::{ParsedChatCreate, parse_chat_create};
pub use first_message::{ParsedChatFirstMessage, parse_chat_first_message};
pub use session::{
    ChatCopyKind, ChatForkPosition, ParsedChatContextPressureRequest, ParsedChatCopyRequest,
    ParsedContextPressureAttachment, ParsedForkPoint, parse_chat_context_pressure_request, parse_chat_copy_request,
    parse_chat_only_request,
};
pub use start::{
    ChatStartMode, DesignViewSize, DesignViewState, InlineVisualsMode, ParsedChatStart, ThinkingLevel,
    parse_chat_start, parse_design_view_state,
};

/// A refused envelope, with the exact copy the renderer shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ParseError {
    /// The refusal copy.
    pub message: String,
}

impl ParseError {
    /// A refusal with `message`.
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

/// `parseChatCancelOrigin`: only the explicit lifecycle detach and the person's Stop name an
/// origin; anything else cancels nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatCancelOrigin {
    /// `lifecycle`: the renderer document detached.
    Lifecycle,
    /// `user_stop`: the person pressed Stop.
    UserStop,
}

impl ChatCancelOrigin {
    /// The wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lifecycle => "lifecycle",
            Self::UserStop => "user_stop",
        }
    }
}

/// `parseChatCancelOrigin`.
pub fn parse_chat_cancel_origin(value: Option<&Value>) -> Option<ChatCancelOrigin> {
    match value.and_then(Value::as_str) {
        Some("lifecycle") => Some(ChatCancelOrigin::Lifecycle),
        Some("user_stop") => Some(ChatCancelOrigin::UserStop),
        _ => None,
    }
}

/// JavaScript's `String.length`: UTF-16 code units.
pub(crate) fn js_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// `hasExactKeys(record, required)`: every required key is present and no other key is.
pub(crate) fn has_exact_keys(record: &aiden_json::Object, required: &[&str]) -> bool {
    required.iter().all(|key| record.contains_key(key)) && keys_within(record, required)
}

/// JavaScript's `String.prototype.trim`: strips ECMAScript white space and line terminators,
/// which include U+FEFF and exclude U+0085 (unlike Rust's `str::trim`).
pub(crate) fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| {
        matches!(
            c,
            '\t' | '\u{b}'
                | '\u{c}'
                | ' '
                | '\u{a0}'
                | '\u{feff}'
                | '\n'
                | '\r'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{1680}'
                | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
        )
    })
}

/// `Number.isSafeInteger`.
pub(crate) fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

/// `hasOwnProperty` iteration: every key of a plain object is an own data key in [`Value`].
pub(crate) fn keys_within(record: &aiden_json::Object, allowed: &[&str]) -> bool {
    record.len() <= allowed.len() && record.keys().all(|key| allowed.contains(&key.as_str()))
}

/// `boundedString(value, label, maxChars, maxBytes)`, required or optional.
pub(crate) fn bounded_string(
    value: Option<&Value>,
    label: &str,
    max_chars: usize,
    max_bytes: usize,
    optional: bool,
) -> Result<Option<String>, ParseError> {
    let Some(value) = value else {
        if optional {
            return Ok(None);
        }
        return Err(ParseError::new(format!("Invalid {label}.")));
    };
    let Some(text) = value.as_str() else {
        return Err(ParseError::new(format!("Invalid {label}.")));
    };
    let chars = js_len(text);
    if chars == 0 || chars > max_chars || text.len() > max_bytes {
        return Err(ParseError::new(format!("Invalid {label}.")));
    }
    Ok(Some(text.to_owned()))
}

/// The bounded-string byte length, for the retention accounting.
pub(crate) fn byte_len(value: Option<&String>) -> f64 {
    value.map_or(0.0, |value| value.len() as f64)
}
