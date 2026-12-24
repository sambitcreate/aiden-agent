//! Real SQLite-backed durable conversation and harness runtime (Rust equivalent of
//! `@earendil-works/pi-durable`), supporting persistent transcripts, submissions, memos,
//! live document streaming (`pi.live`), windowed watches, explicit crash recovery,
//! and schema-validated tool execution.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_pi_ai::types::{AssistantMessage, StopReason, ToolCall};
use rusqlite::ErrorCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, broadcast, oneshot};

use crate::error::{BotSignal, HARNESS_CLOSING};
use crate::harness_host::BOT_PARTIAL_ANSWER_DOC_KEY;
use crate::pi_session::{CallPlace, Outcome, ResumePoint, ToolOutcome};

mod identity;
mod sqlite_memory;
mod storage;

pub use storage::SqliteDurableStorage;

/// Maximum entries in a windowed `Conversation::watch()` frame (matching Pi Durable 1.5.0).
pub const WATCH_WINDOW_SIZE: usize = 50;

/// Kind of tool result entry in durable transcripts (`ToolResultEntry.kind`).
pub const TOOL_RESULT_ENTRY_KIND: &str = "pi.tool-result";
/// Kind of assistant entry in durable transcripts.
pub const ASSISTANT_ENTRY_KIND: &str = "pi.assistant";
/// Kind of user entry in durable transcripts.
pub const USER_ENTRY_KIND: &str = "pi.user";
/// Set in the data of a user entry an [`AnswerHook`] wrote: nobody sent it.
pub const ANSWER_HOOK_INPUT_KEY: &str = "answerHook";
/// Kind of reset head-marker entry in durable transcripts.
pub const RESET_ENTRY_KIND: &str = "pi.reset";
/// Kind of system section snapshot / patch entry in durable transcripts.
pub const SYSTEM_ENTRY_KIND: &str = "pi.system";
/// Live streaming document key (`pi.live`).
pub const LIVE_DOC_KEY: &str = "pi.live";
/// Document key of the inputs waiting for a turn (`pi.inbox`).
pub const INBOX_DOC_KEY: &str = "pi.inbox";
/// Saved on a call's task right before its tool runs: an unsafe call that has it never runs again.
pub(crate) const TOOL_STARTED_MEMO: &str = "pi.tool-started";
/// The result of an unsafe call that may have had its effect when its process stopped.
pub const TOOL_INTERRUPTED: &str = "The tool call was interrupted before it finished.";

/// Errors returned by the durable harness.
#[derive(Debug, Clone, thiserror::Error)]
pub enum DurableError {
    #[error("Corrupt SQLite database: {0}")]
    CorruptDatabase(String),
    #[error("Storage error: {0}")]
    Storage(String),
    #[error("Harness is closed")]
    Closed,
    #[error("Aborted: {0}")]
    Aborted(String),
    /// A `whenBusy: "reject"` input arrived while a turn was running.
    #[error("This Bot is busy.")]
    Busy,
    /// The file holds something this version cannot read whole. It is never written to.
    #[error("This Bot's conversation was saved by a newer version of Aiden. Update Aiden to open it.")]
    ForeignSession,
    #[error("{0}")]
    Other(String),
}

impl DurableError {
    /// Whether this error represents a corrupt SQLite database file.
    pub fn is_corrupt_database(&self) -> bool {
        matches!(self, Self::CorruptDatabase(_))
    }
}

/// One tool call waiting for its result: the assistant entry that asked for it and its place in that
/// message. Providers repeat call ids, so an id alone would not tell a later call from an earlier one.
#[derive(Debug, Clone)]
pub(crate) struct PendingToolCall {
    pub(crate) call: ToolCall,
    assistant: u64,
    index: usize,
}

impl PendingToolCall {
    fn place(&self) -> CallPlace<'_> {
        CallPlace { assistant: self.assistant.cast_signed(), index: self.index, call_id: &self.call.id }
    }
}

fn tool_calls_of(assistant: u64, message: &Value) -> Vec<PendingToolCall> {
    let blocks = message.get("content").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let calls = blocks.iter().filter_map(parse_tool_call_block).enumerate();
    calls.map(|(index, call)| PendingToolCall { call, assistant, index }).collect()
}

fn parse_tool_call_block(block: &Value) -> Option<ToolCall> {
    if block.get("type").and_then(Value::as_str) != Some("toolCall") {
        return None;
    }
    let id = block.get("id").and_then(Value::as_str)?.to_owned();
    let name = block.get("name").and_then(Value::as_str)?.to_owned();
    let mut arguments = aiden_json::Object::new();
    if let Some(map) = block.get("arguments").and_then(Value::as_object) {
        for (key, value) in map {
            if let Ok(converted) = aiden_json::to_value(value) {
                arguments.insert(key.clone(), converted);
            }
        }
    }
    Some(ToolCall { id, name, arguments, arguments_error: None, namespace: None, thought_signature: None })
}

/// Tool calls committed in the transcript that have no tool result yet. A result answers the first
/// unanswered call with its id, since ids repeat.
pub(crate) fn pending_tool_calls(entries: &[EntryRecord]) -> Vec<PendingToolCall> {
    let mut pending: Vec<PendingToolCall> = Vec::new();
    for entry in entries {
        if entry.kind == ASSISTANT_ENTRY_KIND {
            let Some(message) = entry.model.first() else { continue };
            let calls = tool_calls_of(entry.id, message);
            if !calls.is_empty() {
                pending = calls;
            }
        } else if entry.kind == TOOL_RESULT_ENTRY_KIND {
            for message in &entry.model {
                if let Some(id) = message.get("toolCallId").and_then(Value::as_str)
                    && let Some(at) = pending.iter().position(|pending| pending.call.id == id)
                {
                    pending.remove(at);
                }
            }
        }
    }
    pending
}

/// A user message's content: plain text, or the parts of an input with attachments.
pub(crate) fn user_message(content: &Value) -> Value {
    let parts = match content {
        Value::String(text) => json!([{ "type": "text", "text": text }]),
        Value::Array(_) => content.clone(),
        other => json!([{ "type": "text", "text": other.to_string() }]),
    };
    json!({ "role": "user", "content": parts, "timestamp": now_ms() })
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn map_sqlite_err(err: rusqlite::Error) -> DurableError {
    if let rusqlite::Error::SqliteFailure(ref f, ref msg) = err {
        if matches!(f.code, ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) {
            return DurableError::CorruptDatabase(msg.clone().unwrap_or_else(|| err.to_string()));
        }
    }
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("file is not a database") || lower.contains("database disk image is malformed") {
        return DurableError::CorruptDatabase(msg);
    }
    DurableError::Storage(msg)
}

/// Replay safety declaration for a durable tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolReplay {
    Safe,
    Unsafe,
}

/// Scan order for `Conversation::entries`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryScanOrder {
    Ascending,
    Descending,
}

/// A committed entry in a durable conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryRecord {
    pub id: u64,
    pub conversation_id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model: Vec<Value>,
    #[serde(default)]
    pub created_at: i64,
}

/// Paginated entry scan result.
#[derive(Debug, Clone)]
pub struct EntryPage {
    pub items: Vec<EntryRecord>,
    pub next: Option<u64>,
}

/// A committed submission in a durable conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionRecord {
    pub id: u64,
    pub conversation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(rename = "type")]
    pub sub_type: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Value>,
    /// Why an `unanswered` submission has no answer (`aborted`, `model_error`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The provider's own words for that reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The assistant entry that answered a `done` input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<u64>,
    /// A Stop was accepted while nothing was running; the next Resume settles it without a model call.
    #[serde(default)]
    pub abort_requested: bool,
    /// The turn that served this input asked for a tool, so running it again could repeat an effect.
    #[serde(default)]
    pub tools_started: bool,
}

/// What [`DurableConversation::withdraw_submission`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WithdrawOutcome {
    /// Withdrawn before its turn began.
    Withdrawn,
    /// Already part of a turn.
    AlreadyPlaced,
    /// Already answered or given up.
    Settled,
    /// No such input here.
    NotFound,
}

/// One watch frame over a durable conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationView {
    pub conversation_id: String,
    pub entries: Vec<EntryRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<u64>,
    pub docs: HashMap<String, Value>,
}

/// Active context returned by `Conversation::context`.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveContext {
    pub entries: Vec<EntryRecord>,
}

/// Reason a watch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEnd {
    Stopped,
    Closed,
}

/// Harness inspection snapshot (never starts scheduled work).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessInspection {
    pub interrupted_submissions: Vec<String>,
    pub queued_submissions: Vec<String>,
    pub active_submissions: Vec<String>,
}

/// Model reference configured on a conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DurableModelRef {
    pub provider: String,
    pub model_id: String,
}

/// Agent configuration for `Harness::root`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DurableAgentConfig {
    pub model: Option<DurableModelRef>,
    pub system_prompt: Option<String>,
}

/// Input to `Conversation::submit`.
#[derive(Debug, Clone)]
pub struct SubmitInput {
    pub sub_type: String,
    pub content: Value,
    pub request_id: Option<String>,
    pub entry_kind: Option<String>,
    pub entry_data: Option<Value>,
    pub when_busy: Option<String>,
}

impl SubmitInput {
    /// Construct an `"input"` submission with plain text content.
    pub fn input(text: impl Into<String>) -> Self {
        Self {
            sub_type: "input".to_owned(),
            content: Value::String(text.into()),
            request_id: None,
            entry_kind: None,
            entry_data: None,
            when_busy: None,
        }
    }

    /// Set the idempotency request id.
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }

    /// Set `whenBusy` (`"steer"`, `"followUp"` or `"reject"`).
    pub fn with_when_busy(mut self, when_busy: impl Into<String>) -> Self {
        self.when_busy = Some(when_busy.into());
        self
    }

    /// Set custom input entry kind and data.
    pub fn with_entry(mut self, kind: impl Into<String>, data: Option<Value>) -> Self {
        self.entry_kind = Some(kind.into());
        self.entry_data = data;
        self
    }
}

/// Control flags returned by a tool execution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolExecutionControl {
    pub terminate: bool,
}

/// Result returned by a [`DurableTool`] execution.
#[derive(Debug, Clone, Default)]
pub struct ToolExecutionResult {
    pub output: Vec<Value>,
    pub details: Option<Value>,
    pub is_error: bool,
    pub usage: Option<Value>,
    pub control: Option<ToolExecutionControl>,
}

/// Runtime API passed to a [`DurableTool::execute`] invocation.
#[derive(Clone)]
pub struct ToolExecutionApi {
    pub call_id: String,
    pub task_id: u64,
    pub conversation_id: String,
    pub(crate) storage: Arc<SqliteDurableStorage>,
    pub(crate) live: Arc<Mutex<LiveState>>,
    pub(crate) notifier: broadcast::Sender<()>,
    pub(crate) active_request_ids: Arc<Mutex<Vec<Option<String>>>>,
    pub(crate) active_input_ids: Arc<Mutex<Vec<String>>>,
}

impl ToolExecutionApi {
    /// Append streamed text output to this tool call's live slot (`pi.live`).
    pub fn output(&self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = live.tools.iter_mut().rev().find(|t| t.call_id == self.call_id) {
                slot.output.push_str(chunk);
            }
        }
        let _ = self.notifier.send(());
    }

    /// Replace this tool call's live `details` value (`pi.live`).
    pub fn details(&self, details: Value) {
        {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = live.tools.iter_mut().rev().find(|t| t.call_id == self.call_id) {
                slot.details = Some(details);
            }
        }
        let _ = self.notifier.send(());
    }

    /// Durable per-task memo: stores `candidate` if absent, otherwise returns the stored value.
    pub fn memo(&self, name: &str, candidate: Value) -> Result<Value, DurableError> {
        self.storage.memo_get_or_set(self.task_id, name, &candidate)
    }

    /// Read a durable per-task memo without writing.
    pub fn read_memo(&self, name: &str) -> Result<Option<Value>, DurableError> {
        self.storage.memo_get(self.task_id, name)
    }

    /// Every committed entry of the calling conversation (newest first), compacted ones included.
    pub fn entries(&self) -> Result<Vec<EntryRecord>, DurableError> {
        self.storage.all_entries(&self.conversation_id)
    }

    /// Lookup committed submissions by request id, in order.
    pub fn submissions(&self, request_ids: &[String]) -> Result<Vec<Option<SubmissionRecord>>, DurableError> {
        let mut out = Vec::with_capacity(request_ids.len());
        for rid in request_ids {
            out.push(self.storage.submission_by_request(&self.conversation_id, rid)?);
        }
        Ok(out)
    }

    /// Append a bookkeeping/display entry to the calling conversation.
    pub fn append_entry(&self, kind: &str, data: Value) -> Result<EntryRecord, DurableError> {
        let rec = self.storage.append_entry(&self.conversation_id, kind, None, Some(data), Vec::new())?;
        let _ = self.notifier.send(());
        Ok(rec)
    }

    /// Idempotently append a bookkeeping entry keyed by `request_id`.
    pub fn append_entry_once(&self, request_id: &str, kind: &str, data: Value) -> Result<(), DurableError> {
        self.storage.append_entry_once(&self.conversation_id, request_id, kind, data)?;
        let _ = self.notifier.send(());
        Ok(())
    }

    /// Current run's request ids.
    pub fn run_request_ids(&self) -> Vec<Option<String>> {
        self.active_request_ids.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Current run's stable input ids.
    pub fn run_input_ids(&self) -> Vec<String> {
        self.active_input_ids.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Async execute callback for a [`DurableTool`].
pub type DurableToolExecute = Arc<
    dyn Fn(
            Value,
            ToolExecutionApi,
            BotSignal,
        ) -> Pin<Box<dyn Future<Output = Result<ToolExecutionResult, String>> + Send>>
        + Send
        + Sync,
>;

/// A registered durable tool (`ToolRegistration`).
#[derive(Clone)]
pub struct DurableTool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub replay: ToolReplay,
    pub execution_mode: Option<String>,
    pub prepare_arguments: Option<Arc<dyn Fn(Value) -> Value + Send + Sync>>,
    pub execute: DurableToolExecute,
}

/// Decision returned by a [`BeforeToolCallHook`].
#[derive(Debug, Clone)]
pub enum BeforeToolCallDecision {
    /// Proceed with executing the tool normally.
    Allow,
    /// Proceed with these arguments instead. Later hooks and the tool see them; earlier hooks do not run
    /// again, so anything they allowed must check the arguments when the tool starts.
    Arguments(Value),
    /// Block execution and return an error tool result with this text.
    Block(String),
    /// Short-circuit execution and return this tool result directly (e.g. after a rule hand-off).
    Result(ToolExecutionResult),
}

/// Async hook run before each model request (`beforeRequest` in `bot-extension.ts`).
///
/// Returning `Err(reason)` fails closed: the turn terminates as `unanswered` without calling the model.
pub type BeforeRequestHook = Arc<
    dyn Fn(
            DurableConversation,
            DurableModelRequest,
            Vec<EntryRecord>,
        ) -> Pin<Box<dyn Future<Output = Result<DurableModelRequest, String>> + Send>>
        + Send
        + Sync,
>;

/// Async hook run before each tool call (`beforeToolCall` in `bot-extension.ts`).
pub type BeforeToolCallHook = Arc<
    dyn Fn(
            DurableConversation,
            ToolCall,
            Value,
            ToolExecutionApi,
            BotSignal,
        ) -> Pin<Box<dyn Future<Output = Result<BeforeToolCallDecision, String>> + Send>>
        + Send
        + Sync,
>;

/// Async hook run after each turn finishes (before the submission settles).
pub type AfterTurnHook =
    Arc<dyn Fn(DurableConversation, u64, String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// A final answer that is not saved yet.
#[derive(Clone)]
pub struct TurnAnswer {
    /// The task that owns the running turn. Every answer of a turn has its own.
    pub task_id: u64,
    pub message: AssistantMessage,
    pub signal: BotSignal,
}

/// Async hook run on an answer that asks for no more tools, before it is saved (`onYield`).
///
/// Text it returns is saved as the turn's next user message, and the turn goes on. The first hook that
/// returns some wins. A message already waiting for the Bot is answered instead.
pub type AnswerHook =
    Arc<dyn Fn(DurableConversation, TurnAnswer) -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;

/// Async resolver for one named system prompt section (`defineExtension({ sections })`).
pub type SectionResolver =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>> + Send + Sync>;

/// One named system prompt section registered on a [`DurableRegistry`].
#[derive(Clone)]
pub struct DurableSection {
    pub key: String,
    pub resolve: SectionResolver,
}

/// An extension installed into a [`DurableRegistry`].
#[derive(Clone, Default)]
pub struct DurableExtension {
    pub name: String,
    pub tools: Vec<DurableTool>,
}

/// Registry of extensions and tools for a [`DurableHarness`].
#[derive(Clone, Default)]
pub struct DurableRegistry {
    tools: Arc<Mutex<HashMap<String, DurableTool>>>,
    extensions: Arc<Mutex<Vec<DurableExtension>>>,
    sections: Arc<Mutex<Vec<DurableSection>>>,
    before_request_hooks: Arc<Mutex<Vec<BeforeRequestHook>>>,
    before_tool_call_hooks: Arc<Mutex<Vec<BeforeToolCallHook>>>,
    after_turn_hooks: Arc<Mutex<Vec<AfterTurnHook>>>,
    answer_hooks: Arc<Mutex<Vec<AnswerHook>>>,
}

impl DurableRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Install an extension.
    pub fn install(&self, extension: DurableExtension) {
        let mut tool_map = self.tools.lock().unwrap_or_else(|e| e.into_inner());
        for tool in &extension.tools {
            tool_map.insert(tool.name.clone(), tool.clone());
        }
        self.extensions.lock().unwrap_or_else(|e| e.into_inner()).push(extension);
    }

    /// Replace an extension with the same name (or install it if absent) and rebuild the tool map.
    pub fn replace_extension(&self, extension: DurableExtension) {
        let mut extensions = self.extensions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = extensions.iter_mut().find(|item| item.name == extension.name) {
            *existing = extension;
        } else {
            extensions.push(extension);
        }
        let mut tool_map = self.tools.lock().unwrap_or_else(|e| e.into_inner());
        tool_map.clear();
        for tool in extensions.iter().flat_map(|item| &item.tools) {
            tool_map.insert(tool.name.clone(), tool.clone());
        }
    }

    /// Replace the registered system prompt sections (in emission order).
    pub fn set_sections(&self, sections: Vec<DurableSection>) {
        *self.sections.lock().unwrap_or_else(|e| e.into_inner()) = sections;
    }

    /// Append one system prompt section resolver.
    pub fn register_section(&self, section: DurableSection) {
        self.sections.lock().unwrap_or_else(|e| e.into_inner()).push(section);
    }

    /// Registered system prompt sections in order.
    pub fn sections(&self) -> Vec<DurableSection> {
        self.sections.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Register a `before_request` hook.
    pub fn on_before_request(&self, hook: BeforeRequestHook) {
        self.before_request_hooks.lock().unwrap_or_else(|e| e.into_inner()).push(hook);
    }

    /// Register a `before_tool_call` hook.
    pub fn on_before_tool_call(&self, hook: BeforeToolCallHook) {
        self.before_tool_call_hooks.lock().unwrap_or_else(|e| e.into_inner()).push(hook);
    }

    /// Register an `after_turn` hook.
    pub fn on_after_turn(&self, hook: AfterTurnHook) {
        self.after_turn_hooks.lock().unwrap_or_else(|e| e.into_inner()).push(hook);
    }

    /// Register an `on_yield` hook.
    pub fn on_answer(&self, hook: AnswerHook) {
        self.answer_hooks.lock().unwrap_or_else(|e| e.into_inner()).push(hook);
    }

    /// Lookup a registered tool by name.
    pub fn tool(&self, name: &str) -> Option<DurableTool> {
        self.tools.lock().unwrap_or_else(|e| e.into_inner()).get(name).cloned()
    }

    /// List all registered tool names in registration order. The order reaches the provider, so it must
    /// be the same for every request and after a restart, or each one misses the prompt cache.
    pub fn tool_names(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for tool in self.extensions.lock().unwrap_or_else(|e| e.into_inner()).iter().flat_map(|e| &e.tools) {
            if !names.contains(&tool.name) {
                names.push(tool.name.clone());
            }
        }
        names
    }
}

/// Project request messages through the shared image trimming (`trimScreenshots`): the person's
/// images and every tool result's count together. Stored transcript entries stay intact; only the
/// model request sees a note in place of each older image a batch cut leaves out.
pub(crate) fn trim_request_images(mut messages: Vec<Value>) -> Vec<Value> {
    use aiden_chat_orchestration::generation::{SCREENSHOT_TRIM_LIMITS, omitted_image_note, screenshots_left_out};
    let is_image = |part: &Value| part.get("type").and_then(Value::as_str) == Some("image");
    let note_for = |message: &Value| match message.get("role").and_then(Value::as_str) {
        Some("user") => Some(omitted_image_note(None)),
        Some("toolResult") => {
            Some(omitted_image_note(Some(message.get("toolName").and_then(Value::as_str).unwrap_or_default())))
        }
        _ => None,
    };
    let sizes: Vec<usize> = messages
        .iter()
        .filter(|message| note_for(message).is_some())
        .filter_map(|message| message.get("content").and_then(Value::as_array))
        .flatten()
        .filter(|part| is_image(part))
        .map(|part| part.get("data").and_then(Value::as_str).unwrap_or_default().len())
        .collect();
    let mut left_out = screenshots_left_out(&sizes, SCREENSHOT_TRIM_LIMITS);
    for message in &mut messages {
        let Some(note) = note_for(message) else { continue };
        let parts = message.as_object_mut().and_then(|m| m.get_mut("content")).and_then(Value::as_array_mut);
        for part in parts.into_iter().flatten().filter(|part| is_image(part)) {
            if left_out == 0 {
                return messages;
            }
            left_out -= 1;
            *part = json!({ "type": "text", "text": note });
        }
    }
    messages
}

/// Fold all journaled `role == "system"` section patches in `messages` into one combined system prompt.
pub fn merged_system_prompt_from_messages(messages: &[Value], section_order: Option<&[String]>) -> Option<String> {
    let mut values: HashMap<String, String> = HashMap::new();
    let mut seen_order: Vec<String> = Vec::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("system") {
            continue;
        }
        let Some(sections) = message.get("sections").and_then(Value::as_object) else {
            continue;
        };
        for (key, value) in sections {
            if !seen_order.contains(key) {
                seen_order.push(key.clone());
            }
            match value.as_str() {
                Some(text) if !text.is_empty() => {
                    values.insert(key.clone(), text.to_owned());
                }
                _ => {
                    values.remove(key);
                }
            }
        }
    }
    let ordered_keys: Vec<&str> = match section_order {
        Some(order) => {
            let mut keys: Vec<&str> = order.iter().map(String::as_str).collect();
            for key in &seen_order {
                if !keys.contains(&key.as_str()) {
                    keys.push(key.as_str());
                }
            }
            keys
        }
        None => seen_order.iter().map(String::as_str).collect(),
    };
    let parts: Vec<&str> = ordered_keys.into_iter().filter_map(|key| values.get(key).map(String::as_str)).collect();
    if parts.is_empty() { None } else { Some(parts.join("\n\n")) }
}

fn current_journaled_sections(entries: &[EntryRecord]) -> HashMap<String, String> {
    let mut current = HashMap::new();
    for message in entries.iter().flat_map(|entry| &entry.model) {
        if message.get("role").and_then(Value::as_str) != Some("system") {
            continue;
        }
        let Some(sections) = message.get("sections").and_then(Value::as_object) else {
            continue;
        };
        for (key, value) in sections {
            match value.as_str() {
                Some(text) if !text.is_empty() => {
                    current.insert(key.clone(), text.to_owned());
                }
                _ => {
                    current.remove(key);
                }
            }
        }
    }
    current
}

/// Request passed to a [`DurableModelProvider`].
#[derive(Debug, Clone)]
pub struct DurableModelRequest {
    pub conversation_id: String,
    pub model: Option<DurableModelRef>,
    /// The Bot's current system prompt, sent apart from the transcript.
    pub system_prompt: Option<String>,
    pub messages: Vec<Value>,
    pub tool_names: Vec<String>,
}

/// Model provider trait for [`DurableHarness`].
pub trait DurableModelProvider: Send + Sync {
    /// Generate one assistant message for `request`.
    fn generate(
        &self,
        request: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>>;

    /// [`Self::generate`], publishing the message so far to `partial` while it streams. A provider that
    /// wraps another must forward this, or the wrapped one's streaming is lost.
    fn generate_streaming(
        &self,
        request: DurableModelRequest,
        signal: BotSignal,
        partial: DurablePartialSink,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        let _ = partial;
        self.generate(request, signal)
    }
}

/// Receives the whole assistant message so far, each time a streaming answer grows.
pub type DurablePartialSink = Arc<dyn Fn(&AssistantMessage) + Send + Sync>;

/// How often a streaming answer is saved, so a crash keeps most of it without a write per token.
const PARTIAL_SAVE_INTERVAL_MS: i64 = 250;

pub(crate) fn now_ms() -> i64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
}

#[derive(Debug, Clone, Default)]
pub(crate) struct LiveToolSlot {
    pub call_id: String,
    pub tool_name: String,
    pub status: String,
    pub output: String,
    pub details: Option<Value>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct LiveState {
    pub active: bool,
    pub text: String,
    pub thinking: String,
    pub tools: Vec<LiveToolSlot>,
    /// The assistant message being streamed, as `pi.live.generation.message`.
    pub generation: Option<Value>,
    /// When the streamed message was last saved.
    pub saved_at: i64,
}

impl LiveState {
    fn to_doc_value(&self) -> Value {
        let tools: Vec<Value> = self
            .tools
            .iter()
            .map(|t| {
                let mut m = Map::new();
                m.insert("callId".to_owned(), Value::String(t.call_id.clone()));
                m.insert("toolName".to_owned(), Value::String(t.tool_name.clone()));
                m.insert("name".to_owned(), Value::String(t.tool_name.clone()));
                m.insert("status".to_owned(), Value::String(t.status.clone()));
                if !t.output.is_empty() {
                    m.insert("output".to_owned(), Value::String(t.output.clone()));
                }
                if let Some(ref d) = t.details {
                    m.insert("details".to_owned(), d.clone());
                }
                Value::Object(m)
            })
            .collect();
        let mut doc = json!({
            "active": self.active,
            "text": self.text,
            "thinking": self.thinking,
            "tools": tools,
        });
        if let Some(message) = &self.generation {
            doc["generation"] = json!({ "message": message });
        }
        doc
    }
}

/// Options for opening a [`DurableHarness`].
#[derive(Clone)]
pub struct DurableHarnessOptions {
    pub models: Arc<dyn DurableModelProvider>,
    pub registry: DurableRegistry,
    /// Optional retry cap for crash-interrupted turns (`Some(0)` ends immediately as `interrupted`).
    pub max_retries: Option<u32>,
}

impl DurableHarnessOptions {
    /// Construct options with default retry policy.
    pub fn new(models: Arc<dyn DurableModelProvider>, registry: DurableRegistry) -> Self {
        Self { models, registry, max_retries: None }
    }
}

/// Handle to a submitted turn, supporting `.wait()`.
pub struct SubmissionHandle {
    pub record: SubmissionRecord,
    pub deduped: bool,
    storage: Arc<SqliteDurableStorage>,
    done_rx: Option<oneshot::Receiver<SubmissionRecord>>,
}

impl SubmissionHandle {
    /// Wait until the submission settles (`done` or `unanswered`). A run the harness closed, or one a
    /// storage failure ended, comes back with its unsettled status: Resume can still answer it.
    pub async fn wait(mut self) -> Result<SubmissionRecord, DurableError> {
        if let Some(rx) = self.done_rx.take()
            && let Ok(settled) = rx.await
        {
            return Ok(settled);
        }
        self.storage
            .submission_by_id(self.record.id)?
            .ok_or_else(|| DurableError::Other(format!("submission {} not found", self.record.id)))
    }
}

/// Active watch over a [`DurableConversation`].
pub struct DurableConversationWatch {
    conversation: DurableConversation,
    latest: Arc<Mutex<ConversationView>>,
    stop_tx: Mutex<Option<oneshot::Sender<()>>>,
    closed_rx: Mutex<Option<oneshot::Receiver<WatchEnd>>>,
    /// Subscribed before the first frame was read, so nothing committed before `start` is missed.
    changes: Mutex<Option<broadcast::Receiver<()>>>,
    started: AtomicBool,
}

impl DurableConversationWatch {
    /// Current windowed frame.
    pub fn value(&self) -> ConversationView {
        self.latest.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Install the watch listener; frames folded while the listener runs arrive as one.
    pub fn start<F, Fut>(&self, listener: F)
    where
        F: Fn(ConversationView) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let conv = self.conversation.clone();
        let latest = Arc::clone(&self.latest);
        let subscribed = lock(&self.changes).take();
        let mut rx = subscribed.unwrap_or_else(|| conv.inner.notifier.subscribe());
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let (closed_tx, closed_rx) = oneshot::channel::<WatchEnd>();
        *self.stop_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop_tx);
        *self.closed_rx.lock().unwrap_or_else(|e| e.into_inner()) = Some(closed_rx);

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stop_rx => {
                        let _ = closed_tx.send(WatchEnd::Stopped);
                        return;
                    }
                    recv = rx.recv() => {
                        match recv {
                            Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                                // Drain coalesced notifications.
                                while rx.try_recv().is_ok() {}
                                if conv.inner.closed.load(Ordering::SeqCst) {
                                    let _ = closed_tx.send(WatchEnd::Closed);
                                    return;
                                }
                                if let Ok(frame) = conv.snapshot_view() {
                                    *latest.lock().unwrap_or_else(|e| e.into_inner()) = frame.clone();
                                    listener(frame).await;
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => {
                                let _ = closed_tx.send(WatchEnd::Closed);
                                return;
                            }
                        }
                    }
                }
            }
        });
    }

    /// Stop the watch.
    pub async fn stop(&self) -> WatchEnd {
        if let Some(tx) = self.stop_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(());
        }
        let rx = self.closed_rx.lock().unwrap_or_else(|e| e.into_inner()).take();
        match rx {
            Some(r) => r.await.unwrap_or(WatchEnd::Stopped),
            None => WatchEnd::Stopped,
        }
    }
}

struct ActiveRun {
    submission_id: u64,
    signal: BotSignal,
    closing: Arc<AtomicBool>,
    join_notify: Arc<Notify>,
    finished: Arc<AtomicBool>,
}

impl ActiveRun {
    /// Wait until the run has settled and released the conversation.
    async fn joined(&self) {
        loop {
            // Registered before the check: a run that ends in between still wakes this waiter.
            let notified = self.join_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.finished.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
}

/// Admission state. Held while a submission is admitted and while a run hands over to the next, so
/// two inputs never both start and an input never joins a run that has already ended.
#[derive(Default)]
struct Schedule {
    /// Inputs waiting for their own turn.
    queued: Vec<(u64, SubmitInput)>,
    /// Inputs waiting to join the running turn at its next model request.
    steers: Vec<(u64, SubmitInput)>,
    /// Inputs already placed in the running turn beside the one that started it.
    joined: Vec<u64>,
}

/// How one turn ended. `status` is `"placed"` when it was cut short and Resume can still answer it.
struct TurnEnd {
    status: &'static str,
    reason: Option<&'static str>,
    detail: Option<String>,
    answer: Option<u64>,
}

impl TurnEnd {
    fn done(answer: u64) -> Self {
        Self { status: "done", reason: None, detail: None, answer: Some(answer) }
    }

    fn interrupted() -> Self {
        Self { status: "placed", reason: None, detail: None, answer: None }
    }

    fn unanswered(reason: &'static str, detail: Option<String>) -> Self {
        Self { status: "unanswered", reason: Some(reason), detail, answer: None }
    }
}

struct ConversationInner {
    id: String,
    storage: Arc<SqliteDurableStorage>,
    models: Arc<dyn DurableModelProvider>,
    registry: DurableRegistry,
    agent: Mutex<DurableAgentConfig>,
    live: Arc<Mutex<LiveState>>,
    notifier: broadcast::Sender<()>,
    active: Mutex<Option<Arc<ActiveRun>>>,
    active_request_ids: Arc<Mutex<Vec<Option<String>>>>,
    active_input_ids: Arc<Mutex<Vec<String>>>,
    waiters: Mutex<HashMap<u64, Vec<oneshot::Sender<SubmissionRecord>>>>,
    schedule: Mutex<Schedule>,
    /// What ended the last run early, when a failed write or a panic did.
    last_failure: Mutex<Option<String>>,
    closed: AtomicBool,
}

/// A durable conversation hosted by [`DurableHarness`].
#[derive(Clone)]
pub struct DurableConversation {
    inner: Arc<ConversationInner>,
}

impl DurableConversation {
    /// Configure the conversation's agent settings (e.g. model ref).
    pub fn configure(&self, agent: DurableAgentConfig) -> Result<(), DurableError> {
        let saved = self.inner.storage.set_agent_model(&self.inner.id, agent.model.as_ref());
        *lock(&self.inner.agent) = agent;
        saved
    }

    /// Conversation id (e.g. `"root"`).
    pub fn id(&self) -> &str {
        &self.inner.id
    }

    /// Read a persisted document `(kind, scope)` for this conversation.
    pub fn read_doc(&self, kind: &str, scope: &str) -> Result<Option<Value>, DurableError> {
        self.inner.storage.doc(&self.inner.id, &format!("{kind}:{scope}"))
    }

    /// Write a persisted document `(kind, scope)` for this conversation.
    pub fn write_doc(&self, kind: &str, scope: &str, value: &Value) -> Result<(), DurableError> {
        let key = format!("{kind}:{scope}");
        self.inner.storage.set_doc(&self.inner.id, &key, value)
    }

    /// Read all entries in this conversation's active context.
    pub fn all_entries(&self) -> Result<Vec<EntryRecord>, DurableError> {
        Ok(self.context(None)?.entries)
    }

    /// Current active request IDs for the running turn (including host-assigned `input:<uuid>` for unnamed inputs).
    pub fn active_request_ids(&self) -> Vec<Option<String>> {
        self.inner.active_request_ids.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Abort a specific submission by id: cancels the active run if it matches (or is a joined steer),
    /// or withdraws a waiting submission before it starts and settles its waiter as `unanswered`.
    pub async fn abort_submission(&self, submission_id: u64) -> Result<bool, DurableError> {
        let active = {
            let mut schedule = lock(&self.inner.schedule);
            let active = lock(&self.inner.active).clone();
            let runs_now = active.as_ref().is_some_and(|run| run.submission_id == submission_id)
                || schedule.joined.contains(&submission_id);
            if runs_now {
                active
            } else {
                if self.withdraw_locked(&mut schedule, submission_id)? != WithdrawOutcome::Withdrawn {
                    return Ok(false);
                }
                None
            }
        };
        if let Some(run) = active {
            run.signal.abort("Submission aborted.");
            run.joined().await;
        } else {
            let _ = self.inner.notifier.send(());
        }
        Ok(true)
    }

    /// Withdraw an input that has not joined a turn yet. Never stops a turn, and never starts one.
    pub fn withdraw_submission(&self, submission_id: u64) -> Result<WithdrawOutcome, DurableError> {
        let outcome = self.withdraw_locked(&mut lock(&self.inner.schedule), submission_id)?;
        if outcome == WithdrawOutcome::Withdrawn {
            let _ = self.inner.notifier.send(());
        }
        Ok(outcome)
    }

    fn withdraw_locked(&self, schedule: &mut Schedule, submission_id: u64) -> Result<WithdrawOutcome, DurableError> {
        let record = self.inner.storage.submission_by_id(submission_id)?;
        let Some(record) = record.filter(|row| row.sub_type == "input" && row.conversation_id == self.inner.id) else {
            return Ok(WithdrawOutcome::NotFound);
        };
        match record.status.as_str() {
            "queued" => {}
            "placed" => return Ok(WithdrawOutcome::AlreadyPlaced),
            _ => return Ok(WithdrawOutcome::Settled),
        }
        // Its turn may have been started and not yet placed.
        if lock(&self.inner.active).as_ref().is_some_and(|run| run.submission_id == submission_id) {
            return Ok(WithdrawOutcome::AlreadyPlaced);
        }
        self.inner.storage.settle_unanswered(&self.inner.id, &[submission_id], "aborted")?;
        schedule.queued.retain(|(id, _)| *id != submission_id);
        schedule.steers.retain(|(id, _)| *id != submission_id);
        self.release_waiters(&[submission_id]);
        Ok(WithdrawOutcome::Withdrawn)
    }

    /// Inputs of the running turn, the one that started it first. Empty when nothing runs.
    pub fn running_inputs(&self) -> Vec<u64> {
        let schedule = lock(&self.inner.schedule);
        let Some(first) = lock(&self.inner.active).as_ref().map(|run| run.submission_id) else {
            return Vec::new();
        };
        std::iter::once(first).chain(schedule.joined.iter().copied()).collect()
    }

    /// Inputs of the interrupted turn, oldest first.
    pub fn placed_inputs(&self) -> Result<Vec<u64>, DurableError> {
        Ok(self.unfinished_inputs("placed")?.into_iter().map(|row| row.id).collect())
    }

    /// Stop the running turn only if it serves this input and no other. The check and the stop share
    /// the admission lock, so an input that joins meanwhile is never stopped with it.
    pub async fn abort_sole_input(&self, submission_id: u64) -> bool {
        let run = {
            let schedule = lock(&self.inner.schedule);
            let active = lock(&self.inner.active).clone();
            let Some(run) = active.filter(|run| run.submission_id == submission_id && schedule.joined.is_empty())
            else {
                return false;
            };
            run.signal.abort("Submission aborted.");
            run
        };
        run.joined().await;
        true
    }

    /// Record a Stop for a placed input while nothing is running. The turn stays interrupted until a
    /// Resume settles it; nothing else is started or withdrawn.
    pub fn request_abort(&self, submission_id: u64) -> Result<(), DurableError> {
        let _schedule = lock(&self.inner.schedule);
        self.inner.storage.request_abort(&self.inner.id, submission_id)?;
        let _ = self.inner.notifier.send(());
        Ok(())
    }

    /// One entry by id, including history the active context no longer shows.
    pub fn entry_by_id(&self, id: u64) -> Result<Option<EntryRecord>, DurableError> {
        self.inner.storage.entry_by_id(&self.inner.id, id)
    }

    /// Wait until an input settles or its harness closes; returns its record then. Never starts work.
    pub async fn settled(&self, submission_id: u64) -> Result<Option<SubmissionRecord>, DurableError> {
        let mut changes = self.changes();
        loop {
            let record = self.submission_by_id(submission_id)?;
            let open = record.as_ref().is_some_and(|row| matches!(row.status.as_str(), "placed" | "queued"));
            if !open || self.is_closed() || self.running_inputs().is_empty() {
                // With nothing running, no change can settle it but a Resume.
                return self.submission_by_id(submission_id);
            }
            if matches!(changes.recv().await, Err(broadcast::error::RecvError::Closed)) {
                return self.submission_by_id(submission_id);
            }
        }
    }

    /// Hand every waiter of these submissions their current record.
    fn release_waiters(&self, ids: &[u64]) {
        for id in ids {
            let Some(waiters) = lock(&self.inner.waiters).remove(id) else { continue };
            // Without a readable record the senders drop, and each waiter reads storage itself.
            if let Ok(Some(record)) = self.inner.storage.submission_by_id(*id) {
                for waiter in waiters {
                    let _ = waiter.send(record.clone());
                }
            }
        }
    }

    /// Durable task ids of tool calls the active transcript still waits on.
    pub fn pending_tool_task_ids(&self) -> Result<Vec<u64>, DurableError> {
        self.inner.storage.waiting_calls(&self.inner.id)
    }

    /// Whether the harness that owns this conversation has closed.
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// Why the last run ended without settling, when a failed write or a panic ended it.
    pub fn last_failure(&self) -> Option<String> {
        lock(&self.inner.last_failure).clone()
    }

    /// Subscribe to "something in this conversation changed".
    pub fn changes(&self) -> broadcast::Receiver<()> {
        self.inner.notifier.subscribe()
    }

    /// Append an entry once per `data.effectId`. Returns whether it was appended.
    pub fn append_entry_for_effect(
        &self,
        effect_id: &str,
        kind: &str,
        data: Option<Value>,
    ) -> Result<bool, DurableError> {
        let appended = self.inner.storage.append_entry_for_effect(&self.inner.id, effect_id, kind, data)?;
        if appended {
            let _ = self.inner.notifier.send(());
        }
        Ok(appended)
    }

    /// Append a custom entry directly.
    pub fn append_entry(
        &self,
        kind: &str,
        data: Option<Value>,
        model: Vec<Value>,
    ) -> Result<EntryRecord, DurableError> {
        let rec = self.inner.storage.append_entry(&self.inner.id, kind, None, data, model)?;
        let _ = self.inner.notifier.send(());
        Ok(rec)
    }

    /// Append a batch of entries and notify watchers once.
    pub fn append_entries(
        &self,
        batch: Vec<(String, Option<Value>, Vec<Value>)>,
    ) -> Result<Vec<EntryRecord>, DurableError> {
        let out = self.inner.storage.append_entries(&self.inner.id, batch)?;
        let _ = self.inner.notifier.send(());
        Ok(out)
    }

    /// Start a durable compaction task on this conversation (`root.compact()`).
    /// Returns the durable task id. If the harness closes mid-compaction, the task stays `"pending"`
    /// so reopening leaves scheduling paused without resuming compaction.
    pub fn compact(&self) -> Result<u64, DurableError> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(DurableError::Closed);
        }
        let task = self.inner.storage.insert_compaction_task(&self.inner.id)?;
        let conv = self.clone();
        let task_id = task.id;
        tokio::spawn(async move {
            let _ = conv.inner.storage.update_compaction_task_status(task_id, "running");
            let signal = BotSignal::new();
            let entries = conv.inner.storage.active_context(&conv.inner.id, None).unwrap_or_default();
            let messages: Vec<Value> = entries.iter().flat_map(|e| e.model.clone()).collect();
            let agent = lock(&conv.inner.agent).clone();
            let request = DurableModelRequest {
                conversation_id: conv.inner.id.clone(),
                model: agent.model,
                system_prompt: Some("Summarize the conversation concisely.".to_owned()),
                messages,
                tool_names: Vec::new(),
            };
            let mut changes = conv.inner.notifier.subscribe();
            let result = tokio::select! {
                biased;
                _ = async {
                    loop {
                        if conv.inner.closed.load(Ordering::SeqCst) {
                            signal.abort(HARNESS_CLOSING);
                            break;
                        }
                        if changes.recv().await.is_err() {
                            break;
                        }
                    }
                } => None,
                res = conv.inner.models.generate(request, signal.clone()) => Some(res),
            };
            if conv.inner.closed.load(Ordering::SeqCst) {
                let _ = conv.inner.storage.update_compaction_task_status(task_id, "pending");
                return;
            }
            if let Some(Ok(_summary)) = result {
                let _ = conv.inner.storage.update_compaction_task_status(task_id, "terminal");
            } else {
                let _ = conv.inner.storage.update_compaction_task_status(task_id, "pending");
            }
        });
        Ok(task.id)
    }

    /// Reset the conversation with a summary head marker.
    pub fn reset(&self, summary: &str) -> Result<EntryRecord, DurableError> {
        let rec = self.inner.storage.append_reset(&self.inner.id, summary)?;
        let _ = self.inner.notifier.send(());
        Ok(rec)
    }

    /// Append a `pi.compaction` head marker whose `head` points to `first_kept` (or itself).
    pub fn append_compaction(
        &self,
        first_kept: Option<u64>,
        data: Option<Value>,
        summary: &str,
    ) -> Result<EntryRecord, DurableError> {
        let model = vec![json!({
            "role": "assistant",
            "stopReason": "stop",
            "content": [{ "type": "text", "text": summary }],
            "timestamp": now_ms(),
        })];
        let rec = match first_kept {
            Some(_) => self.inner.storage.append_entry(&self.inner.id, "pi.compaction", first_kept, data, model)?,
            None => self.inner.storage.append_self_head(&self.inner.id, "pi.compaction", data, model)?,
        };
        let _ = self.inner.notifier.send(());
        Ok(rec)
    }

    /// Current configured system prompt for this conversation, if any.
    pub fn system_prompt(&self) -> Option<String> {
        self.inner.agent.lock().unwrap_or_else(|e| e.into_inner()).system_prompt.clone()
    }

    /// Update the configured system prompt for this conversation.
    pub fn set_system_prompt(&self, prompt: Option<String>) {
        self.inner.agent.lock().unwrap_or_else(|e| e.into_inner()).system_prompt = prompt;
    }

    /// Active transcript context (optionally as of entry id `at`).
    pub fn context(&self, at: Option<u64>) -> Result<ActiveContext, DurableError> {
        Ok(ActiveContext { entries: self.inner.storage.active_context(&self.inner.id, at)? })
    }

    /// Paginated entry scan.
    pub fn entries(&self, order: EntryScanOrder, limit: usize, cursor: Option<u64>) -> Result<EntryPage, DurableError> {
        self.inner.storage.scan_entries(&self.inner.id, order, limit, cursor)
    }

    /// Lookup a submission by request id.
    pub fn submission_by_request(&self, request_id: &str) -> Result<Option<SubmissionRecord>, DurableError> {
        self.inner.storage.submission_by_request(&self.inner.id, request_id)
    }

    /// Lookup a submission by durable id.
    pub fn submission_by_id(&self, id: u64) -> Result<Option<SubmissionRecord>, DurableError> {
        self.inner.storage.submission_by_id(id)
    }

    /// Snapshot the current windowed [`ConversationView`].
    pub fn snapshot_view(&self) -> Result<ConversationView, DurableError> {
        let (entries, before) = self.inner.storage.windowed_entries(&self.inner.id)?;
        let mut docs = self.inner.storage.docs(&self.inner.id)?;
        let running = self.running_inputs();
        let mut live = lock(&self.inner.live).to_doc_value();
        if !running.is_empty() {
            live["run"] = json!({ "inputs": running });
        }
        docs.insert(LIVE_DOC_KEY.to_owned(), live);
        // An input keeps its queued status until its started turn places it.
        let mut waiting = self.inner.storage.queued_inputs(&self.inner.id)?;
        waiting.retain(|(id, _)| !running.contains(id));
        let items: Vec<Value> = waiting
            .into_iter()
            .map(|(id, input)| {
                let mode = if input.when_busy.as_deref() == Some("steer") { "steer" } else { "followUp" };
                json!({ "id": id, "mode": mode, "content": input.content })
            })
            .collect();
        docs.insert(INBOX_DOC_KEY.to_owned(), json!({ "items": items }));
        Ok(ConversationView { conversation_id: self.inner.id.clone(), entries, before, docs })
    }

    /// Open a windowed watch on this conversation.
    pub fn watch(&self) -> Result<DurableConversationWatch, DurableError> {
        let changes = self.inner.notifier.subscribe();
        let initial = self.snapshot_view()?;
        Ok(DurableConversationWatch {
            conversation: self.clone(),
            latest: Arc::new(Mutex::new(initial)),
            stop_tx: Mutex::new(None),
            closed_rx: Mutex::new(None),
            changes: Mutex::new(Some(changes)),
            started: AtomicBool::new(false),
        })
    }

    /// Submit a new input (or write) to the conversation.
    pub async fn submit(&self, input: SubmitInput) -> Result<SubmissionHandle, DurableError> {
        let mut schedule = lock(&self.inner.schedule);
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(DurableError::Closed);
        }
        if let Some(request_id) = input.request_id.as_deref()
            && let Some(record) = self.inner.storage.submission_by_request(&self.inner.id, request_id)?
        {
            let known = lock(&self.inner.active).as_ref().is_some_and(|run| run.submission_id == record.id)
                || schedule.joined.contains(&record.id)
                || schedule.queued.iter().chain(&schedule.steers).any(|(id, _)| *id == record.id);
            let done_rx = known.then(|| self.wait_for(record.id));
            return Ok(SubmissionHandle { record, deduped: true, storage: Arc::clone(&self.inner.storage), done_rx });
        }
        let busy = lock(&self.inner.active).is_some();
        if busy && input.when_busy.as_deref() == Some("reject") {
            return Err(DurableError::Busy);
        }
        if !busy {
            // A new turn: calls an earlier turn left unanswered are over, never run for this input.
            self.append_interrupted_results_for_pending()?;
        }
        // Placed here, not in the turn's own task, so a reader sees the message as soon as this returns.
        let status = if busy { "queued" } else { "placed" };
        let (record, _) = self.inner.storage.create_submission(&self.inner.id, &input, status)?;
        if busy {
            if input.when_busy.as_deref() == Some("steer") {
                schedule.steers.push((record.id, input));
            } else {
                schedule.queued.push((record.id, input));
            }
        } else if let Err(error) = self.start_run(&record, None) {
            self.inner.storage.settle_unanswered(&self.inner.id, &[record.id], "failed")?;
            return Err(error);
        }
        let done_rx = Some(self.wait_for(record.id));
        drop(schedule);
        let _ = self.inner.notifier.send(());
        Ok(SubmissionHandle { record, deduped: false, storage: Arc::clone(&self.inner.storage), done_rx })
    }

    /// Register a waiter. Call with the schedule locked, so the submission cannot settle first.
    fn wait_for(&self, submission_id: u64) -> oneshot::Receiver<SubmissionRecord> {
        let (tx, rx) = oneshot::channel();
        lock(&self.inner.waiters).entry(submission_id).or_default().push(tx);
        rx
    }

    /// Mark every unresolved assistant tool call as interrupted without running it.
    fn append_interrupted_results_for_pending(&self) -> Result<(), DurableError> {
        let entries = self.inner.storage.active_context(&self.inner.id, None)?;
        for pending in pending_tool_calls(&entries) {
            self.append_interrupted_result(&pending)?;
        }
        Ok(())
    }

    fn append_interrupted_result(&self, pending: &PendingToolCall) -> Result<(), DurableError> {
        self.finish_tool(
            pending,
            ToolOutcome {
                name: pending.call.name.clone(),
                is_error: true,
                content: vec![json!({ "type": "text", "text": TOOL_INTERRUPTED })],
                details: None,
                usage: None,
                diagnostics: vec![diagnostic("interrupted", TOOL_INTERRUPTED)],
                terminate: false,
                interrupted: Some(TOOL_INTERRUPTED.to_owned()),
            },
        )
    }

    fn finish_tool(&self, pending: &PendingToolCall, outcome: ToolOutcome) -> Result<(), DurableError> {
        self.inner.storage.finish_tool(&self.inner.id, pending.place(), outcome)?;
        let _ = self.inner.notifier.send(());
        Ok(())
    }

    /// Ids of unfinished inputs with this status.
    fn unfinished_inputs(&self, status: &str) -> Result<Vec<SubmissionRecord>, DurableError> {
        let rows = self.inner.storage.submissions_with_status(&self.inner.id, status)?;
        Ok(rows.into_iter().filter(|row| row.sub_type == "input").collect())
    }

    /// Abort the running turn and withdraw every input waiting behind it, settling each `unanswered`.
    /// With nothing running, settles the interrupted turn instead.
    pub async fn abort(&self) -> Result<(), DurableError> {
        let active = {
            let mut schedule = lock(&self.inner.schedule);
            let active = lock(&self.inner.active).clone();
            let mut ids: Vec<u64> = schedule.queued.iter().chain(&schedule.steers).map(|(id, _)| *id).collect();
            if active.is_none() {
                let unfinished = self.unfinished_inputs("placed")?.into_iter().chain(self.unfinished_inputs("queued")?);
                ids = unfinished.map(|row| row.id).collect();
                if !ids.is_empty() {
                    self.append_interrupted_results_for_pending()?;
                }
            }
            if !ids.is_empty() {
                self.inner.storage.settle_unanswered(&self.inner.id, &ids, "aborted")?;
            }
            schedule.queued.clear();
            schedule.steers.clear();
            self.release_waiters(&ids);
            active
        };
        if let Some(run) = active {
            run.signal.abort("Conversation aborted");
            run.joined().await;
        }
        let _ = self.inner.notifier.send(());
        Ok(())
    }

    /// Dismiss an interrupted submission (mark `unanswered`). Its unfinished tool calls are settled as
    /// interrupted, so the next turn never runs them.
    pub fn dismiss(&self, submission_id: u64) -> Result<(), DurableError> {
        let _schedule = lock(&self.inner.schedule);
        if lock(&self.inner.active).is_some() {
            return Err(DurableError::Other("This Bot is answering now. Stop it instead.".to_owned()));
        }
        self.append_interrupted_results_for_pending()?;
        self.inner.storage.settle_unanswered(&self.inner.id, &[submission_id], "aborted")?;
        self.release_waiters(&[submission_id]);
        let _ = self.inner.notifier.send(());
        Ok(())
    }

    /// Resume an interrupted submission. Inputs that had joined its turn settle with it, and inputs
    /// that were waiting behind it run after it. `None` when there is nothing to resume.
    pub async fn resume(&self, submission_id: u64) -> Result<Option<SubmissionHandle>, DurableError> {
        let mut schedule = lock(&self.inner.schedule);
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(DurableError::Closed);
        }
        if lock(&self.inner.active).is_some() {
            return Ok(None);
        }
        let placed = self.unfinished_inputs("placed")?;
        let queued = self.unfinished_inputs("queued")?;
        let Some(record) = placed.iter().chain(&queued).find(|row| row.id == submission_id).cloned() else {
            return Ok(None);
        };
        let mut joined = Vec::new();
        let mut waiting = Vec::new();
        for row in placed.iter().chain(&queued).filter(|row| row.id != submission_id) {
            if row.entry.is_some() && record.entry.is_some() {
                joined.push(row.id);
            } else {
                waiting.push((row.id, self.saved_input(row.id)?));
            }
        }
        if record.entry.is_some() {
            let point = self.inner.storage.resume_run(&self.inner.id, submission_id)?;
            self.start_run(&record, Some(point))?;
        } else {
            self.start_queued(&record)?;
        }
        schedule.joined = joined;
        schedule.queued = waiting;
        let done_rx = Some(self.wait_for(record.id));
        Ok(Some(SubmissionHandle { record, deduped: false, storage: Arc::clone(&self.inner.storage), done_rx }))
    }

    fn saved_input(&self, submission_id: u64) -> Result<SubmitInput, DurableError> {
        self.inner
            .storage
            .submission_input(submission_id)?
            .ok_or_else(|| DurableError::Other(format!("submission {submission_id} not found")))
    }

    /// The id a run's authority is bound to: the request id, or a host-made one for an unnamed input.
    fn run_input_id(&self, submission_id: u64, request_id: Option<&str>) -> Result<String, DurableError> {
        match request_id {
            Some(id) => Ok(id.to_owned()),
            None => crate::bot_extension::resolve_unnamed_input_identity(self, &submission_id.to_string())
                .map(|uuid| format!("input:{uuid}"))
                .map_err(DurableError::Storage),
        }
    }

    fn bind_run_inputs(&self, inputs: Vec<(Option<String>, String)>) {
        let (request_ids, input_ids) = inputs.into_iter().unzip();
        *lock(&self.inner.active_request_ids) = request_ids;
        *lock(&self.inner.active_input_ids) = input_ids;
    }

    /// Place a waiting input in the transcript and start its run.
    fn start_queued(&self, record: &SubmissionRecord) -> Result<(), DurableError> {
        self.append_interrupted_results_for_pending()?;
        self.inner.storage.start_queued(&self.inner.id, record.id)?;
        let _ = self.inner.notifier.send(());
        self.start_run(record, None)
    }

    /// Start a run for a placed input; `resumed` says where a cut-off one goes on. Call with the
    /// schedule locked and no run active.
    fn start_run(&self, record: &SubmissionRecord, resumed: Option<ResumePoint>) -> Result<(), DurableError> {
        let named = |row: &SubmissionRecord| -> Result<(Option<String>, String), DurableError> {
            Ok((row.request_id.clone(), self.run_input_id(row.id, row.request_id.as_deref())?))
        };
        let mut ids = vec![named(record)?];
        if resumed.is_some() {
            // The turn serves every input already placed in it, as it did before.
            for row in self.unfinished_inputs("placed")? {
                if row.id != record.id && row.entry.is_some() {
                    ids.push(named(&row)?);
                }
            }
        }
        let run = Arc::new(ActiveRun {
            submission_id: record.id,
            signal: BotSignal::new(),
            closing: Arc::new(AtomicBool::new(false)),
            join_notify: Arc::new(Notify::new()),
            finished: Arc::new(AtomicBool::new(false)),
        });
        *lock(&self.inner.active) = Some(Arc::clone(&run));
        *lock(&self.inner.last_failure) = None;
        self.bind_run_inputs(ids);
        let conversation = self.clone();
        let record = record.clone();
        tokio::spawn(async move {
            let worker = conversation.clone();
            let turn_run = Arc::clone(&run);
            // A turn of its own, so a tool that panics ends the turn instead of leaving the Bot busy.
            let turn = tokio::spawn(async move { worker.execute_turn(&record, resumed, &turn_run).await });
            let end = match turn.await {
                Ok(Ok(end)) => Some(end),
                // A write that failed, or a panic: what was committed stays, and Resume continues it.
                Ok(Err(error)) => {
                    *lock(&conversation.inner.last_failure) = Some(error.to_string());
                    None
                }
                Err(error) => {
                    *lock(&conversation.inner.last_failure) = Some(error.to_string());
                    None
                }
            };
            conversation.finish_run(&run, end);
        });
        Ok(())
    }

    /// Settle a finished run and hand the conversation to the next waiting input.
    fn finish_run(&self, run: &Arc<ActiveRun>, end: Option<TurnEnd>) {
        let mut schedule = lock(&self.inner.schedule);
        let mut served = vec![run.submission_id];
        served.append(&mut schedule.joined);
        let failed = end.is_none();
        let end = end.unwrap_or_else(TurnEnd::interrupted);
        let outcome = match end.answer {
            Some(answer) => Outcome::Done(answer.cast_signed()),
            None => Outcome::Unanswered { reason: end.reason.unwrap_or("failed"), detail: end.detail.as_deref() },
        };
        let settled = end.status == "placed" || self.inner.storage.settle(&self.inner.id, &served, outcome).is_ok();
        {
            let mut live = lock(&self.inner.live);
            live.active = false;
            live.tools.clear();
            live.generation = None;
        }
        *lock(&self.inner.active) = None;
        self.bind_run_inputs(Vec::new());
        self.release_waiters(&served);

        // An input that meant to join after the last model request gets its own turn, first in line.
        let late = std::mem::take(&mut schedule.steers);
        schedule.queued.splice(0..0, late);
        let stopped = failed || !settled || run.closing.load(Ordering::SeqCst) || self.is_closed();
        if !stopped {
            while !schedule.queued.is_empty() {
                let (id, _) = schedule.queued.remove(0);
                let started = self.inner.storage.submission_by_id(id).and_then(|record| match record {
                    Some(record) if record.status == "queued" => self.start_queued(&record).map(|()| true),
                    _ => Ok(false),
                });
                match started {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(_) => {
                        // Unreadable storage: leave it and the rest saved as interrupted work.
                        let mut waiting = vec![id];
                        waiting.extend(schedule.queued.drain(..).map(|(id, _)| id));
                        self.release_waiters(&waiting);
                    }
                }
            }
        } else {
            let waiting: Vec<u64> = schedule.queued.drain(..).map(|(id, _)| id).collect();
            self.release_waiters(&waiting);
        }
        drop(schedule);
        let _ = self.inner.notifier.send(());
        run.finished.store(true, Ordering::SeqCst);
        run.join_notify.notify_waiters();
    }

    /// Place waiting steers in the running turn.
    fn place_steers(&self) -> Result<(), DurableError> {
        let mut schedule = lock(&self.inner.schedule);
        while let Some((id, input)) = schedule.steers.first().cloned() {
            let input_id = self.run_input_id(id, input.request_id.as_deref())?;
            self.inner.storage.join_run(&self.inner.id, id)?;
            schedule.steers.remove(0);
            schedule.joined.push(id);
            lock(&self.inner.active_request_ids).push(input.request_id.clone());
            lock(&self.inner.active_input_ids).push(input_id);
            let _ = self.inner.notifier.send(());
        }
        Ok(())
    }

    async fn execute_turn(
        &self,
        record: &SubmissionRecord,
        resumed: Option<ResumePoint>,
        run: &ActiveRun,
    ) -> Result<TurnEnd, DurableError> {
        {
            let mut live = lock(&self.inner.live);
            live.active = true;
            live.text.clear();
            live.thinking.clear();
            live.tools.clear();
            live.generation = None;
        }
        let end = self.run_turn(record, resumed, run).await?;
        if end.status == "unanswered" {
            // No later turn may run a call this one left behind.
            self.append_interrupted_results_for_pending()?;
        }
        let hooks: Vec<AfterTurnHook> = lock(&self.inner.registry.after_turn_hooks).clone();
        for hook in hooks {
            hook(self.clone(), record.id, end.status.to_owned()).await;
        }
        Ok(end)
    }

    async fn run_turn(
        &self,
        record: &SubmissionRecord,
        resumed: Option<ResumePoint>,
        run: &ActiveRun,
    ) -> Result<TurnEnd, DurableError> {
        let signal = &run.signal;
        let stopped = || {
            if run.closing.load(Ordering::SeqCst) {
                TurnEnd::interrupted()
            } else {
                TurnEnd::unanswered("aborted", None)
            }
        };
        if let Some(point) = resumed {
            if let ResumePoint::Answered(answer) = point {
                // Only settling it was left.
                return Ok(TurnEnd::done(answer.unsigned_abs()));
            }
            if record.abort_requested {
                // Stopped while the Bot was paused: Resume only finishes that Stop.
                return Ok(TurnEnd::unanswered("aborted", None));
            }
            // Finish the tool calls whose results were never committed.
            let entries = self.inner.storage.active_context(&self.inner.id, None)?;
            for pending in pending_tool_calls(&entries) {
                if signal.aborted() {
                    return Ok(stopped());
                }
                if self.answer_tool_call(&pending, signal).await?.is_none() {
                    return Ok(stopped());
                }
            }
            if let Some(answer) = self.inner.storage.finished_round(&self.inner.id)? {
                return Ok(TurnEnd::done(answer));
            }
        }

        loop {
            if signal.aborted() {
                return Ok(stopped());
            }
            self.place_steers()?;
            let mut entries = self.inner.storage.active_context(&self.inner.id, None)?;
            let registered_sections = self.inner.registry.sections();
            let section_order: Vec<String> = registered_sections.iter().map(|s| s.key.clone()).collect();
            if !registered_sections.is_empty() {
                let current = current_journaled_sections(&entries);
                let mut patch = Map::new();
                for section in &registered_sections {
                    let resolved = match (section.resolve)().await {
                        Ok(Some(text)) if !text.is_empty() => Some(text),
                        Ok(_) => None,
                        Err(_) if signal.aborted() => return Ok(stopped()),
                        Err(error) => return Ok(TurnEnd::unanswered("failed", Some(error))),
                    };
                    if current.get(&section.key) != resolved.as_ref() {
                        match resolved {
                            Some(text) => {
                                patch.insert(section.key.clone(), Value::String(text));
                            }
                            None if current.contains_key(&section.key) => {
                                patch.insert(section.key.clone(), Value::Null);
                            }
                            None => {}
                        }
                    }
                }
                if !patch.is_empty() {
                    let message = json!({
                        "role": "system",
                        "sections": Value::Object(patch),
                        "timestamp": now_ms(),
                    });
                    self.inner.storage.append_entry(&self.inner.id, SYSTEM_ENTRY_KIND, None, None, vec![message])?;
                    let _ = self.inner.notifier.send(());
                    entries = self.inner.storage.active_context(&self.inner.id, None)?;
                }
            }
            let messages = entries.iter().flat_map(|e| e.model.clone()).collect();
            let agent = lock(&self.inner.agent).clone();
            let explicit_system_prompt = agent.system_prompt.clone();
            let mut request = DurableModelRequest {
                conversation_id: self.inner.id.clone(),
                model: agent.model,
                system_prompt: agent.system_prompt,
                messages,
                tool_names: self.inner.registry.tool_names(),
            };
            let hooks: Vec<BeforeRequestHook> = lock(&self.inner.registry.before_request_hooks).clone();
            for hook in hooks {
                match hook(self.clone(), request.clone(), entries.clone()).await {
                    Ok(next) => request = next,
                    Err(_) if signal.aborted() => return Ok(stopped()),
                    Err(error) => return Ok(TurnEnd::unanswered("failed", Some(error))),
                }
            }
            if explicit_system_prompt.is_none() && !section_order.is_empty() {
                request.system_prompt = merged_system_prompt_from_messages(&request.messages, Some(&section_order));
            }
            if signal.aborted() {
                return Ok(stopped());
            }
            self.inner.storage.begin_request(&self.inner.id, request.model.as_ref())?;
            let response = tokio::select! {
                biased;
                () = signal.cancelled() => None,
                response = self.inner.models.generate_streaming(request, signal.clone(), self.partial_sink(signal)) => {
                    // An abort since the check above ends the request with an error that is not the model's.
                    let cut_off = |stop| matches!(stop, StopReason::Error | StopReason::Aborted);
                    Some(response).filter(|r| !signal.aborted() || r.as_ref().is_ok_and(|m| !cut_off(m.stop_reason)))
                }
            };
            let assistant = match response {
                None => {
                    let end = stopped();
                    self.end_partial(end.status == "unanswered")?;
                    return Ok(end);
                }
                Some(Ok(message)) => message,
                Some(Err(error)) => {
                    let message = json!({
                        "role": "assistant", "stopReason": "error", "errorMessage": error,
                        "content": [], "timestamp": now_ms(),
                    });
                    self.append_assistant(message, &[], false)?;
                    return Ok(TurnEnd::unanswered("model_error", Some(error)));
                }
            };
            let failed = matches!(assistant.stop_reason, StopReason::Error | StopReason::Aborted);
            let message = assistant_to_model_json(&assistant)?;
            let asked: Vec<(String, String)> = if assistant.stop_reason == StopReason::ToolUse {
                tool_calls_of(0, &message).into_iter().map(|pending| (pending.call.id, pending.call.name)).collect()
            } else {
                Vec::new()
            };
            // An answer that was complete when the turn was stopped still stands.
            if asked.is_empty() && !failed && !signal.aborted() {
                let next = self.after_answer(&assistant, signal).await?;
                if signal.aborted() {
                    lock(&self.inner.live).generation = Some(message);
                    let end = stopped();
                    self.end_partial(end.status == "unanswered")?;
                    return Ok(end);
                }
                if let Some(next) = next {
                    let (entry, goes_on) = self.inner.storage.append_answer_and_ask(&self.inner.id, message, &next)?;
                    self.answer_saved();
                    if goes_on || !lock(&self.inner.schedule).steers.is_empty() {
                        continue;
                    }
                    return Ok(TurnEnd::done(entry.id));
                }
            }
            let entry = self.append_assistant(message, &asked, !failed)?;
            if failed {
                return Ok(TurnEnd::unanswered("model_error", assistant.error_message));
            }
            let calls = match entry.model.first() {
                Some(message) if !asked.is_empty() => tool_calls_of(entry.id, message),
                _ => Vec::new(),
            };
            if calls.is_empty() {
                if lock(&self.inner.schedule).steers.is_empty() {
                    return Ok(TurnEnd::done(entry.id));
                }
                continue;
            }
            // Every call gets its result; the round ends the turn only when each of them asked to.
            let mut terminate = true;
            for pending in calls {
                if signal.aborted() {
                    return Ok(stopped());
                }
                match self.answer_tool_call(&pending, signal).await? {
                    Some(ends_turn) => terminate &= ends_turn,
                    None => return Ok(stopped()),
                }
            }
            if terminate {
                return Ok(TurnEnd::done(entry.id));
            }
        }
    }

    /// Publish a streaming answer in `pi.live`, and save it now and then for crash recovery.
    fn partial_sink(&self, signal: &BotSignal) -> DurablePartialSink {
        let conversation = self.clone();
        let signal = signal.clone();
        Arc::new(move |message| {
            let Ok(message) = assistant_to_model_json(message) else { return };
            let save = {
                let mut live = lock(&conversation.inner.live);
                // A provider that streams on after Stop, or after its turn, has nothing to publish to.
                if signal.aborted() || !live.active {
                    return;
                }
                live.generation = Some(message.clone());
                let now = now_ms();
                let due = now - live.saved_at >= PARTIAL_SAVE_INTERVAL_MS;
                if due {
                    live.saved_at = now;
                }
                due
            };
            if save {
                // Best effort: the settled answer is what must be saved.
                let _ =
                    conversation.inner.storage.set_doc(&conversation.inner.id, BOT_PARTIAL_ANSWER_DOC_KEY, &message);
            }
            let _ = conversation.inner.notifier.send(());
        })
    }

    /// A streaming answer was cut off. What it wrote stays in the transcript as `aborted`, whether it
    /// was stopped or the harness is closing; closing, the turn goes back to before its request.
    fn end_partial(&self, stopped: bool) -> Result<(), DurableError> {
        let partial = lock(&self.inner.live).generation.take();
        if !stopped {
            return self.inner.storage.suspend_request(&self.inner.id, partial.as_ref());
        }
        if let Some(mut message) = partial {
            message["stopReason"] = json!("aborted");
            self.append_assistant(message, &[], false)?;
        }
        Ok(())
    }

    fn append_assistant(
        &self,
        message: Value,
        calls: &[(String, String)],
        answers: bool,
    ) -> Result<EntryRecord, DurableError> {
        let entry = self.inner.storage.append_answer(&self.inner.id, message, calls, answers)?;
        self.answer_saved();
        Ok(entry)
    }

    fn answer_saved(&self) {
        {
            let mut live = lock(&self.inner.live);
            live.generation = None;
            live.saved_at = 0;
        }
        let _ = self.inner.notifier.send(());
    }

    /// What the hooks want the model to read next instead of ending the turn with `message`.
    async fn after_answer(
        &self,
        message: &AssistantMessage,
        signal: &BotSignal,
    ) -> Result<Option<String>, DurableError> {
        let hooks: Vec<AnswerHook> = lock(&self.inner.registry.answer_hooks).clone();
        let Some(task_id) = self.running_task()? else { return Ok(None) };
        for hook in hooks {
            let answer = TurnAnswer { task_id, message: message.clone(), signal: signal.clone() };
            if let Some(next) = hook(self.clone(), answer).await {
                return Ok(Some(next));
            }
        }
        Ok(None)
    }

    /// The task that owns the running turn. The work of each answer and its tool calls has its own.
    pub fn running_task(&self) -> Result<Option<u64>, DurableError> {
        self.inner.storage.running_task(&self.inner.id)
    }

    /// The signal that stops the running turn.
    pub fn running_signal(&self) -> Option<BotSignal> {
        lock(&self.inner.active).as_ref().map(|run| run.signal.clone())
    }

    /// Read or save a value on a task. The first value saved stays.
    pub(crate) fn task_memo(&self, task: u64, name: &str, new: Option<&Value>) -> Result<Option<Value>, DurableError> {
        match new {
            Some(value) => self.inner.storage.memo_get_or_set(task, name, value).map(Some),
            None => self.inner.storage.memo_get(task, name),
        }
    }

    /// Run one tool call and commit its result. Returns whether it asked to end the turn, or `None`
    /// when the turn was stopped meanwhile.
    async fn answer_tool_call(
        &self,
        pending: &PendingToolCall,
        signal: &BotSignal,
    ) -> Result<Option<bool>, DurableError> {
        let call = &pending.call;
        let replay = self.inner.registry.tool(&call.name).map(|tool| tool.replay);
        let state = self.inner.storage.open_call(&self.inner.id, pending.place(), replay)?;
        if state.spent {
            self.append_interrupted_result(pending)?;
            return Ok(Some(false));
        }
        lock(&self.inner.live).tools.push(LiveToolSlot {
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            status: "running".to_owned(),
            output: String::new(),
            details: None,
        });
        let _ = self.inner.notifier.send(());
        let args = Value::Object(
            call.arguments.iter().map(|(k, v)| (k.clone(), serde_json::to_value(v).unwrap_or(Value::Null))).collect(),
        );
        let result = if state.unoffered {
            Err(format!("Tool {} is not available", call.name).into())
        } else {
            self.run_single_tool(call, state.task, args, signal.clone()).await
        };
        if signal.aborted() {
            return Ok(None);
        }
        let blocked = matches!(result, Err(ToolCallError::Blocked(_)));
        let mut diagnostics = Vec::new();
        let result = result.unwrap_or_else(|error| {
            let error = error.to_string();
            if blocked {
                diagnostics.push(diagnostic("blocked", &error));
            }
            let output = vec![json!({ "type": "text", "text": error })];
            ToolExecutionResult { output, is_error: true, ..ToolExecutionResult::default() }
        });
        let ToolExecutionResult { output: mut content, details, is_error, usage, control } = result;
        let terminate = control.is_some_and(|control| control.terminate);
        if content.is_empty() {
            content.push(json!({ "type": "text", "text": "" }));
        }
        if let Some(slot) = lock(&self.inner.live).tools.iter_mut().rev().find(|slot| slot.call_id == call.id) {
            slot.status = if is_error { "error".to_owned() } else { "done".to_owned() };
            if details.is_some() {
                slot.details.clone_from(&details);
            }
        }
        // The Electron app adds a tool's usage up field by field, so only a whole record is kept.
        let usage = usage.filter(|usage| usage.get("cost").is_some_and(Value::is_object));
        let name = call.name.clone();
        let outcome =
            ToolOutcome { name, is_error, content, details, usage, diagnostics, terminate, interrupted: None };
        self.finish_tool(pending, outcome)?;
        Ok(Some(terminate))
    }

    async fn run_single_tool(
        &self,
        tc: &ToolCall,
        task_id: u64,
        args: Value,
        signal: BotSignal,
    ) -> Result<ToolExecutionResult, ToolCallError> {
        let Some(tool) = self.inner.registry.tool(&tc.name) else {
            return Err(format!("Unknown tool: {}", tc.name).into());
        };
        let mut prepared = match &tool.prepare_arguments {
            Some(prep) => prep(args),
            None => args,
        };
        if let Err(err) = validate_json_schema(&tool.parameters, &prepared) {
            return Err(format!("Invalid arguments for {}: {err}", tc.name).into());
        }
        let api = ToolExecutionApi {
            call_id: tc.id.clone(),
            task_id,
            conversation_id: self.inner.id.clone(),
            storage: Arc::clone(&self.inner.storage),
            live: Arc::clone(&self.inner.live),
            notifier: self.inner.notifier.clone(),
            active_request_ids: Arc::clone(&self.inner.active_request_ids),
            active_input_ids: Arc::clone(&self.inner.active_input_ids),
        };
        let before_tool_hooks: Vec<BeforeToolCallHook> = lock(&self.inner.registry.before_tool_call_hooks).clone();
        for hook in before_tool_hooks {
            match hook(self.clone(), tc.clone(), prepared.clone(), api.clone(), signal.clone()).await? {
                BeforeToolCallDecision::Allow => {}
                BeforeToolCallDecision::Arguments(changed) => prepared = changed,
                BeforeToolCallDecision::Block(reason) => return Err(ToolCallError::Blocked(reason)),
                BeforeToolCallDecision::Result(res) => return Ok(res),
            }
        }
        // A hook can wait on the person for a long time; a turn stopped meanwhile runs nothing.
        signal.check().map_err(|error| error.to_string())?;
        // Until here a call only waited on the person. From here an unsafe one may have had its effect.
        self.inner
            .storage
            .begin_tool(&self.inner.id, task_id, &prepared, tool.replay)
            .map_err(|error| error.to_string())?;
        Ok((tool.execute)(prepared, api, signal).await?)
    }
}

fn diagnostic(code: &str, message: &str) -> Value {
    json!({ "severity": "error", "code": code, "message": message })
}

/// Why a tool call has no result of its own.
#[derive(Debug, thiserror::Error)]
enum ToolCallError {
    /// Access, a rule or the person refused it.
    #[error("Tool call blocked: {0}")]
    Blocked(String),
    #[error("{0}")]
    Failed(String),
}

impl From<String> for ToolCallError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// Validate `value` against a JSON Schema / TypeBox object schema (type, properties, required, items, enum).
pub fn validate_json_schema(schema: &Value, value: &Value) -> Result<(), String> {
    let Some(obj) = schema.as_object() else {
        return Ok(());
    };
    if let Some(expected_type) = obj.get("type").and_then(Value::as_str) {
        let ok = match expected_type {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "number" => value.is_number(),
            "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            _ => true,
        };
        if !ok {
            return Err(format!("expected {expected_type}"));
        }
    }
    if let Some(enum_vals) = obj.get("enum").and_then(Value::as_array)
        && !enum_vals.iter().any(|v| v == value)
    {
        return Err("value not in enum".to_owned());
    }
    if let (Some(props), Some(val_obj)) = (obj.get("properties").and_then(Value::as_object), value.as_object()) {
        if let Some(required) = obj.get("required").and_then(Value::as_array) {
            for req in required {
                if let Some(key) = req.as_str()
                    && !val_obj.contains_key(key)
                {
                    return Err(format!("missing required property '{key}'"));
                }
            }
        }
        for (k, prop_schema) in props {
            if let Some(prop_val) = val_obj.get(k) {
                validate_json_schema(prop_schema, prop_val).map_err(|e| format!("property '{k}': {e}"))?;
            }
        }
    }
    if let (Some(item_schema), Some(arr)) = (obj.get("items"), value.as_array()) {
        for (idx, item) in arr.iter().enumerate() {
            validate_json_schema(item_schema, item).map_err(|e| format!("item [{idx}]: {e}"))?;
        }
    }
    Ok(())
}

/// The stored assistant message: the whole message, so thinking signatures, usage and the provider's
/// own error survive a reopen.
fn assistant_to_model_json(message: &AssistantMessage) -> Result<Value, DurableError> {
    let mut value = serde_json::to_value(message).map_err(|error| DurableError::Storage(error.to_string()))?;
    let Some(object) = value.as_object_mut() else {
        return Err(DurableError::Storage("The assistant message is not an object.".to_owned()));
    };
    object.insert("role".to_owned(), Value::String("assistant".to_owned()));
    Ok(value)
}

/// One durable background task (e.g. a compaction task).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableTaskRecord {
    pub id: u64,
    pub conversation_id: String,
    pub status: String,
    pub abort_requested: bool,
}

/// Top-level durable harness hosting one or more conversations over a [`SqliteDurableStorage`].
#[derive(Clone)]
pub struct DurableHarness {
    storage: Arc<SqliteDurableStorage>,
    options: DurableHarnessOptions,
    conversations: Arc<Mutex<HashMap<String, DurableConversation>>>,
    closed: Arc<AtomicBool>,
    before_close: Arc<Mutex<Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>>>,
    before_inspect: Arc<Mutex<Option<Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>>>>,
}

impl DurableHarness {
    /// Open a harness over `storage`. Never resumes interrupted work automatically.
    pub fn open(storage: Arc<SqliteDurableStorage>, options: DurableHarnessOptions) -> Self {
        Self {
            storage,
            options,
            conversations: Arc::new(Mutex::new(HashMap::new())),
            closed: Arc::new(AtomicBool::new(false)),
            before_close: Arc::new(Mutex::new(None)),
            before_inspect: Arc::new(Mutex::new(None)),
        }
    }

    /// Underlying SQLite durable storage.
    pub fn storage(&self) -> &Arc<SqliteDurableStorage> {
        &self.storage
    }

    /// Install a hook called at the start of [`Self::close`]. Returning `Err` aborts close without
    /// marking the harness closed, so a host can retain its guard and retry teardown.
    pub fn set_before_close(&self, hook: Arc<dyn Fn() -> Result<(), String> + Send + Sync>) {
        *lock(&self.before_close) = Some(hook);
    }

    /// Install an async hook awaited during [`Self::inspect_async`].
    pub fn set_before_inspect(&self, hook: Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>) {
        *lock(&self.before_inspect) = Some(hook);
    }

    /// Look up a durable compaction task by id (`getTask`).
    pub fn get_task(&self, task_id: u64) -> Result<Option<DurableTaskRecord>, DurableError> {
        self.storage.compaction_task_by_id(task_id)
    }

    /// Async inspection that awaits any installed `before_inspect` hook before reading state.
    pub async fn inspect_async(&self) -> Result<HarnessInspection, DurableError> {
        let hook = lock(&self.before_inspect).clone();
        if let Some(hook) = hook {
            hook().await;
        }
        self.inspect()
    }

    /// Open or return the `"root"` conversation.
    pub fn root(&self, agent: DurableAgentConfig) -> Result<DurableConversation, DurableError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(DurableError::Closed);
        }
        let mut map = self.conversations.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get("root") {
            return Ok(existing.clone());
        }
        self.storage.ensure_conversation("root", &agent)?;
        let (notifier, _) = broadcast::channel(256);
        let conv = DurableConversation {
            inner: Arc::new(ConversationInner {
                id: "root".to_owned(),
                storage: Arc::clone(&self.storage),
                models: Arc::clone(&self.options.models),
                registry: self.options.registry.clone(),
                agent: Mutex::new(agent),
                live: Arc::new(Mutex::new(LiveState::default())),
                notifier,
                active: Mutex::new(None),
                active_request_ids: Arc::new(Mutex::new(Vec::new())),
                active_input_ids: Arc::new(Mutex::new(Vec::new())),
                waiters: Mutex::new(HashMap::new()),
                schedule: Mutex::new(Schedule::default()),
                last_failure: Mutex::new(None),
                closed: AtomicBool::new(false),
            }),
        };
        map.insert("root".to_owned(), conv.clone());
        Ok(conv)
    }

    /// Inspect unfinished submissions without starting any work. With no run active, everything
    /// unfinished is interrupted, including inputs that were still waiting when the app quit.
    pub fn inspect(&self) -> Result<HarnessInspection, DurableError> {
        let conversation = lock(&self.conversations).get("root").cloned();
        let schedule = conversation.as_ref().map(|conversation| lock(&conversation.inner.schedule));
        let active_id = conversation
            .as_ref()
            .and_then(|conversation| lock(&conversation.inner.active).as_ref().map(|run| run.submission_id));
        let ids = |status: &str| -> Result<Vec<u64>, DurableError> {
            let rows = self.storage.submissions_with_status("root", status)?;
            Ok(rows.into_iter().filter(|row| row.sub_type == "input").map(|row| row.id).collect())
        };
        let placed = ids("placed")?;
        let queued = ids("queued")?;
        let names = |ids: Vec<u64>| ids.into_iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let Some(active_id) = active_id else {
            return Ok(HarnessInspection {
                interrupted_submissions: names(placed.into_iter().chain(queued).collect()),
                queued_submissions: Vec::new(),
                active_submissions: Vec::new(),
            });
        };
        let joined = schedule.as_ref().map(|schedule| schedule.joined.clone()).unwrap_or_default();
        let (mut active, interrupted): (Vec<u64>, Vec<u64>) =
            placed.into_iter().partition(|id| *id == active_id || joined.contains(id));
        active.sort_by_key(|id| (*id != active_id, *id));
        Ok(HarnessInspection {
            interrupted_submissions: names(interrupted),
            queued_submissions: names(queued),
            active_submissions: names(active),
        })
    }

    /// Resume any interrupted (`placed`) input submission on the root conversation.
    /// If `max_retries == Some(0)`, marks the interrupted submission `unanswered` and records
    /// `runFailure: { reason: "interrupted" }` in `pi.live` without calling the provider.
    pub async fn resume(&self) -> Result<(), DurableError> {
        let insp = self.inspect()?;
        let Some(sub_id_str) = insp.interrupted_submissions.first() else {
            return Ok(());
        };
        let Ok(sub_id) = sub_id_str.parse::<u64>() else {
            return Ok(());
        };
        let conv = self.root(DurableAgentConfig::default())?;
        if self.options.max_retries == Some(0) {
            conv.dismiss(sub_id)?;
            self.storage.set_doc("root", "aiden.run-failure", &json!({ "reason": "interrupted" }))?;
            let _ = conv.inner.notifier.send(());
            return Ok(());
        }
        let _ = conv.resume(sub_id).await?;
        Ok(())
    }

    /// Close the harness: signal active tasks to stop cleanly WITHOUT marking their submissions
    /// unanswered (so they remain `placed` / interrupted on next open), and join them.
    pub async fn close(&self) -> Result<(), DurableError> {
        if let Some(hook) = lock(&self.before_close).clone() {
            hook().map_err(DurableError::Storage)?;
        }
        self.closed.store(true, Ordering::SeqCst);
        let convs: Vec<DurableConversation> =
            self.conversations.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for conv in convs {
            let active = {
                // Under the admission lock: no input can start a run this close would not see.
                let _schedule = lock(&conv.inner.schedule);
                conv.inner.closed.store(true, Ordering::SeqCst);
                let active = lock(&conv.inner.active).clone();
                if let Some(run) = &active {
                    run.closing.store(true, Ordering::SeqCst);
                }
                active
            };
            let _ = conv.inner.notifier.send(());
            if let Some(run) = active {
                run.signal.abort(HARNESS_CLOSING);
                run.joined().await;
            }
            // A tool or compaction this close cut short is taken up again by the next open.
            let _ = self.storage.park(&conv.inner.id);
            let waiting: Vec<u64> = lock(&conv.inner.waiters).keys().copied().collect();
            conv.release_waiters(&waiting);
            let _ = conv.inner.notifier.send(());
        }
        let _ = self.storage.reclaim_pages();
        Ok(())
    }
}
