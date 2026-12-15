//! Conversation transcript model and cancellation seams for Bot memory review, recall and
//! compaction (`main/services/bot-memory/{review,recall,compaction}.ts` and the Pi types they read).
//!
//! `BotMemoryConversation` is the synchronous port of the `Conversation` operations memory uses:
//! committed entries (oldest first), appending a memory-review marker, and resolving committed
//! submissions by request id. The real app binds it to its durable conversation store; tests use
//! [`super::support::TestConversation`].

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::types::{BotMemoryError, BotMemoryReviewEntryData};

/// `BOT_NOTICE_ENTRY_KIND`.
pub const BOT_NOTICE_ENTRY_KIND: &str = "aiden.bot-notice";
/// `BOT_ROUTINE_INPUT_KIND`.
pub const BOT_ROUTINE_INPUT_KIND: &str = "aiden.routine-input";
/// `BOT_PERSON_INPUT_KIND`.
pub const BOT_PERSON_INPUT_KIND: &str = "aiden.person-input";
/// `BOT_PEER_INPUT_KIND`.
pub const BOT_PEER_INPUT_KIND: &str = "aiden.peer-input";
/// `BOT_MESSAGE_INPUT_KIND`.
pub const BOT_MESSAGE_INPUT_KIND: &str = "aiden.bot-message-input";
/// `BOT_INTRO_REQUEST_PREFIX`.
pub const BOT_INTRO_REQUEST_PREFIX: &str = "intro:";
/// `BOT_MESSAGE_REQUEST_PREFIX`.
pub const BOT_MESSAGE_REQUEST_PREFIX: &str = "bot:";
/// `BOT_REPLY_REQUEST_PREFIX`.
pub const BOT_REPLY_REQUEST_PREFIX: &str = "botreply:";
/// Pi's user input entry kind.
pub const PI_USER_KIND: &str = "pi.user";
/// Pi's assistant entry kind.
pub const PI_ASSISTANT_KIND: &str = "pi.assistant";
/// Pi's tool result entry kind.
pub const PI_TOOL_RESULT_KIND: &str = "pi.tool-result";
/// Pi's compaction summary entry kind.
pub const PI_COMPACTION_KIND: &str = "pi.compaction";

/// `isBotInputEntryKind`.
pub fn is_bot_input_entry_kind(kind: &str) -> bool {
    kind == PI_USER_KIND
        || kind == BOT_PERSON_INPUT_KIND
        || kind == BOT_ROUTINE_INPUT_KIND
        || kind == BOT_PEER_INPUT_KIND
        || kind == BOT_MESSAGE_INPUT_KIND
}

/// `isBotMessageRequestId`.
pub fn is_bot_message_request_id(id: Option<&str>) -> bool {
    id.is_some_and(|value| value.starts_with(BOT_MESSAGE_REQUEST_PREFIX) || value.starts_with(BOT_REPLY_REQUEST_PREFIX))
}

/// `Message` role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageRole {
    /// `user`.
    User,
    /// `assistant`.
    Assistant,
    /// `system`.
    System,
    /// `toolResult`.
    ToolResult,
}

/// A tool call part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Tool call id.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Call arguments.
    pub arguments: serde_json::Value,
}

/// One content part of an assistant message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ContentPart {
    /// Text.
    #[serde(rename = "text")]
    Text {
        /// Text.
        text: String,
    },
    /// Thinking.
    #[serde(rename = "thinking")]
    Thinking {
        /// Thinking text.
        thinking: String,
    },
    /// Tool call.
    #[serde(rename = "toolCall")]
    ToolCall {
        /// Call id.
        id: String,
        /// Tool name.
        name: String,
        /// Arguments.
        arguments: serde_json::Value,
    },
}

/// Message content: a string or a list of parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    /// A plain string.
    Text(String),
    /// Content parts.
    Parts(Vec<ContentPart>),
}

impl MessageContent {
    /// The text parts joined with `"\n"` (`textOf`).
    pub fn text_of(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    /// The text parts joined with `""`.
    pub fn joined_text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(""),
        }
    }
}

/// `StopReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    /// Finished normally.
    Stop,
    /// Requests tool calls.
    ToolUse,
    /// Error.
    Error,
    /// Aborted.
    Aborted,
    /// Hit the token limit.
    Length,
    /// Deferred.
    Deferred,
}

/// One model message (`Message`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Role.
    pub role: MessageRole,
    /// Content.
    pub content: MessageContent,
    /// Timestamp (epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<i64>,
    /// Tool call id (tool results).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Tool name (tool results).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Whether the tool result is an error.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
    /// Assistant stop reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
    /// Assistant error message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Reported context tokens (assistant usage), when a provider supplied them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_tokens: Option<i64>,
    /// Reported output tokens (`usage.output`), when a provider supplied them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<i64>,
}

impl Message {
    fn base(role: MessageRole, content: MessageContent) -> Self {
        Self {
            role,
            content,
            timestamp: None,
            tool_call_id: None,
            tool_name: None,
            is_error: false,
            stop_reason: None,
            error_message: None,
            usage_tokens: None,
            output_tokens: None,
        }
    }

    /// A user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self::base(MessageRole::User, MessageContent::Text(content.into()))
    }

    /// A user message with parts.
    pub fn user_parts(parts: Vec<ContentPart>) -> Self {
        Self::base(MessageRole::User, MessageContent::Parts(parts))
    }

    /// An assistant message with parts.
    pub fn assistant(parts: Vec<ContentPart>, stop_reason: StopReason) -> Self {
        let mut message = Self::base(MessageRole::Assistant, MessageContent::Parts(parts));
        message.stop_reason = Some(stop_reason);
        message
    }

    /// An assistant text answer.
    pub fn assistant_text(text: impl Into<String>, stop_reason: StopReason) -> Self {
        Self::assistant(vec![ContentPart::Text { text: text.into() }], stop_reason)
    }

    /// A failed assistant message.
    pub fn assistant_error(stop_reason: StopReason, message: impl Into<String>) -> Self {
        let mut answer = Self::assistant(Vec::new(), stop_reason);
        answer.error_message = Some(message.into());
        answer
    }

    /// A tool result message.
    pub fn tool_result(
        tool_call_id: impl Into<String>,
        tool_name: impl Into<String>,
        content: Vec<ContentPart>,
        is_error: bool,
    ) -> Self {
        let mut message = Self::base(MessageRole::ToolResult, MessageContent::Parts(content));
        message.tool_call_id = Some(tool_call_id.into());
        message.tool_name = Some(tool_name.into());
        message.is_error = is_error;
        message
    }

    /// The text of this message (`textOf(message.content)`).
    pub fn text(&self) -> String {
        self.content.text_of()
    }

    /// The text parts of an assistant message.
    pub fn text_parts(&self) -> Vec<String> {
        match &self.content {
            MessageContent::Text(text) => vec![text.clone()],
            MessageContent::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Text { text } => Some(text.clone()),
                    _ => None,
                })
                .collect(),
        }
    }

    /// Tool calls in this message.
    pub fn tool_calls(&self) -> Vec<ToolCall> {
        match &self.content {
            MessageContent::Text(_) => Vec::new(),
            MessageContent::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::ToolCall { id, name, arguments } => {
                        Some(ToolCall { id: id.clone(), name: name.clone(), arguments: arguments.clone() })
                    }
                    _ => None,
                })
                .collect(),
        }
    }

    /// `JSON.stringify(message)` for message identity in summary labelling.
    pub fn json_key(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| String::new())
    }
}

/// `textOf` for a message's content.
pub fn text_of(message: &Message) -> String {
    message.content.text_of()
}

/// Entry data used by memory provenance and review markers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub enum EntryData {
    /// No data.
    #[default]
    None,
    /// `aiden.bot-notice`.
    Notice {
        /// `notice`: `routine`, `hidden_input`, `bot_message`, ...
        notice: String,
        /// Optional label.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// The submission's request id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    /// `aiden.peer-input`.
    PeerInput {
        /// The peer request id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer_request_id: Option<String>,
    },
    /// `aiden.bot-message-input`.
    BotMessageInput,
    /// `aiden.memory-review`.
    Review(BotMemoryReviewEntryData),
    /// Arbitrary JSON data.
    Json(serde_json::Value),
}

/// A committed conversation entry (`EntryRecord`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntryRecord {
    /// Entry id.
    pub id: String,
    /// Entry kind (`pi.user`, `pi.assistant`, `aiden.bot-notice`, ...).
    pub kind: String,
    /// Host-owned data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<EntryData>,
    /// Model messages carried by this entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Vec<Message>>,
}

impl EntryRecord {
    /// A new entry with no messages.
    pub fn new(id: impl Into<String>, kind: impl Into<String>, data: Option<EntryData>, model: Vec<Message>) -> Self {
        Self { id: id.into(), kind: kind.into(), data, model: if model.is_empty() { None } else { Some(model) } }
    }

    /// The first model message, if any.
    pub fn first_message(&self) -> Option<&Message> {
        self.model.as_ref().and_then(|messages| messages.first())
    }
}

/// A committed submission record (`SubmissionRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmissionRecord {
    /// `input` or `write`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The entry the submission became.
    pub entry: Option<String>,
    /// `done`, `queued`, ...
    pub status: String,
    /// The entry that answered it.
    pub answer: Option<String>,
}

/// Looks up committed submissions by request id, in order (`undefined` when none).
pub type SubmissionLookup = dyn Fn(&[String]) -> Vec<Option<SubmissionRecord>> + Send + Sync;

/// The durable conversation operations memory uses.
pub trait MemoryConversation: Send + Sync {
    /// Committed entries, oldest first.
    fn entries(&self) -> Vec<EntryRecord>;
    /// Append one entry (a memory-review marker or compaction summary).
    fn append_entry(&self, kind: &str, data: Option<EntryData>, model: Vec<Message>) -> EntryRecord;
    /// Resolve a committed submission by request id.
    fn submission_by_request(&self, request_id: &str) -> Option<SubmissionRecord>;
}

/// Tool declaration passed to a model request (`Tool`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDeclaration {
    /// Tool name.
    pub name: String,
    /// Description.
    pub description: String,
    /// JSON Schema parameters.
    pub parameters: serde_json::Value,
}

/// Result of executing a tool (`AgentToolResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutput {
    /// Text content parts.
    pub content: Vec<ContentPart>,
    /// Details (for `bot_memory`: `changed` and `targets`).
    pub details: serde_json::Value,
    /// Whether the call failed.
    pub is_error: bool,
}

/// A tool a Bot turn, review or flush can call.
pub trait MemoryTool: Send + Sync {
    /// The declaration sent to the model.
    fn declaration(&self) -> ToolDeclaration;
    /// Execute one call.
    fn execute(
        &self,
        call_id: &str,
        params: &serde_json::Value,
        signal: &CancelSignal,
    ) -> Result<ToolOutput, BotMemoryError>;
    /// Whether a call may run under the base ingress policy (no policy check outside the harness).
    fn execute_with_policy(
        &self,
        call_id: &str,
        params: &serde_json::Value,
        signal: &CancelSignal,
    ) -> Result<ToolOutput, BotMemoryError> {
        self.execute(call_id, params, signal)
    }
}

/// `replay` policy of a tool entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolReplay {
    /// Safe to replay.
    Safe,
    /// Unsafe.
    Unsafe,
}

/// Binds a tool entry to the conversation it runs in.
pub type ToolBinder = Arc<dyn Fn(Arc<dyn MemoryConversation>) -> Arc<dyn MemoryTool> + Send + Sync>;

/// A tool offered to a Bot turn (`BotToolEntry`).
#[derive(Clone)]
pub struct BotToolEntry {
    /// The tool.
    pub tool: Arc<dyn MemoryTool>,
    /// Replay policy.
    pub replay: ToolReplay,
    /// Binds the tool to the conversation it runs in (recall reads its history).
    pub bind: Option<ToolBinder>,
}

impl BotToolEntry {
    /// The tool bound to `conversation`, when it has a binder.
    pub fn bind_to(&self, conversation: Arc<dyn MemoryConversation>) -> Arc<dyn MemoryTool> {
        match &self.bind {
            Some(bind) => bind(conversation),
            None => Arc::clone(&self.tool),
        }
    }
}

/// A model request (`completeSimple` arguments).
#[derive(Clone)]
pub struct ModelRequest {
    /// System prompt.
    pub system_prompt: String,
    /// Messages.
    pub messages: Vec<Message>,
    /// Tool declarations.
    pub tools: Vec<ToolDeclaration>,
    /// Maximum answer tokens.
    pub max_tokens: i64,
    /// Prompt cache retention (`"none"` for one-off calls).
    pub cache_retention: Option<&'static str>,
    /// Abort signal.
    pub signal: CancelSignal,
}

/// A model that answers one completion (`Models` + `completeSimple`).
pub trait MemoryModel: Send + Sync {
    /// The model's own maximum output tokens (`0` when unknown).
    fn max_tokens(&self) -> i64 {
        0
    }

    /// One completion.
    fn complete_simple(&self, request: ModelRequest) -> Result<Message, BotMemoryError>;
}

/// A model plus the model's maximum output tokens (`MemoryReviewModel`).
#[derive(Clone)]
pub struct MemoryReviewModel {
    /// The completion port.
    pub model: Arc<dyn MemoryModel>,
    /// The model's maximum output tokens (`model.maxTokens`).
    pub max_tokens: i64,
}

impl MemoryReviewModel {
    /// Wrap a model port.
    pub fn new(model: Arc<dyn MemoryModel>) -> Self {
        let max_tokens = model.max_tokens();
        Self { model, max_tokens }
    }
}

#[derive(Debug, Default)]
struct CancelState {
    aborted: Mutex<bool>,
    reason: Mutex<String>,
    condvar: Condvar,
}

/// An abort signal (`AbortSignal`), combinable from several sources.
#[derive(Clone, Default)]
pub struct CancelSignal {
    state: Arc<CancelState>,
    parents: Vec<CancelSignal>,
}

impl std::fmt::Debug for CancelSignal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("CancelSignal").field("aborted", &self.is_aborted()).finish()
    }
}

impl CancelSignal {
    /// A fresh, unaborted signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// A signal that aborts when any of `signals` aborts (`AbortSignal.any`).
    pub fn any(signals: Vec<CancelSignal>) -> Self {
        Self { state: Arc::new(CancelState::default()), parents: signals }
    }

    /// Abort with default cancellation message.
    pub fn abort(&self) {
        self.abort_with_reason("The memory review was cancelled.");
    }

    /// Abort with a reason.
    pub fn abort_with_reason(&self, reason: impl Into<String>) {
        let mut aborted = self.state.aborted.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*aborted {
            *aborted = true;
            *self.state.reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = reason.into();
        }
        self.state.condvar.notify_all();
    }

    /// Whether this signal, or any parent, is aborted.
    pub fn is_aborted(&self) -> bool {
        let own = *self.state.aborted.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        own || self.parents.iter().any(CancelSignal::is_aborted)
    }

    /// The abort reason, when aborted.
    pub fn reason(&self) -> Option<String> {
        let own = *self.state.aborted.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if own {
            let reason = self.state.reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
            return Some(if reason.is_empty() { "The memory review was cancelled.".to_owned() } else { reason });
        }
        self.parents.iter().find_map(CancelSignal::reason)
    }

    /// `signal.throwIfAborted()`.
    pub fn throw_if_aborted(&self) -> Result<(), BotMemoryError> {
        match self.reason() {
            Some(reason) => Err(BotMemoryError::Cancelled(reason)),
            None => Ok(()),
        }
    }

    /// Block until the signal aborts (used by tests and blocking providers).
    pub fn wait_until_aborted(&self) {
        loop {
            if self.is_aborted() {
                return;
            }
            let guard = self.state.aborted.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let _unused = self.state.condvar.wait_timeout(guard, Duration::from_millis(2));
        }
    }

    /// Whether both handles share the same own state.
    pub fn same_state(&self, other: &CancelSignal) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }
}
