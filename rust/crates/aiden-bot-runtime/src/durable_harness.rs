//! Real SQLite-backed durable conversation and harness runtime (Rust equivalent of
//! `@earendil-works/pi-durable`), supporting persistent transcripts, submissions, memos,
//! live document streaming (`pi.live`), windowed watches, explicit crash recovery,
//! and schema-validated tool execution.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_pi_ai::types::{AssistantMessage, StopReason, ToolCall};
use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, broadcast, oneshot};

use crate::error::BotSignal;

/// Maximum entries in a windowed `Conversation::watch()` frame (matching Pi Durable 1.5.0).
pub const WATCH_WINDOW_SIZE: usize = 50;

/// Kind of tool result entry in durable transcripts (`ToolResultEntry.kind`).
pub const TOOL_RESULT_ENTRY_KIND: &str = "pi.tool-result";
/// Kind of assistant entry in durable transcripts.
pub const ASSISTANT_ENTRY_KIND: &str = "pi.assistant";
/// Kind of user entry in durable transcripts.
pub const USER_ENTRY_KIND: &str = "pi.user";
/// Kind of reset head-marker entry in durable transcripts.
pub const RESET_ENTRY_KIND: &str = "pi.reset";
/// Kind of system section snapshot / patch entry in durable transcripts.
pub const SYSTEM_ENTRY_KIND: &str = "pi.system";
/// Live streaming document key (`pi.live`).
pub const LIVE_DOC_KEY: &str = "pi.live";
/// Saved on a call's task right before its tool runs: an unsafe call that has it never runs again.
const TOOL_STARTED_MEMO: &str = "pi.tool-started";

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
    /// The file is a Pi Durable session (the Electron app's format). It is never written to.
    #[error("This Bot's conversation was saved by another version of Aiden and has not been moved over yet.")]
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

/// Tool calls one assistant message can hold before task ids of two messages could meet.
const TOOL_TASK_STRIDE: u64 = 4096;

/// Durable task identity of one tool call: the assistant entry that asked for it and its place in
/// that message. Providers repeat call ids, so a call id alone would hand a later call the memos
/// (and the approval) of an earlier one.
fn tool_task_id(assistant_entry: u64, index: usize) -> Result<u64, DurableError> {
    let index = u64::try_from(index).unwrap_or(u64::MAX);
    if index >= TOOL_TASK_STRIDE {
        return Err(DurableError::Other("The model asked for too many tool calls at once.".to_owned()));
    }
    assistant_entry
        .checked_mul(TOOL_TASK_STRIDE)
        .and_then(|base| base.checked_add(index + 1))
        .ok_or_else(|| DurableError::Other("The tool call has no task identity.".to_owned()))
}

/// One tool call waiting for its result.
#[derive(Debug, Clone)]
struct PendingToolCall {
    call: ToolCall,
    task_id: u64,
}

fn tool_calls_of(entry_id: u64, message: &Value) -> Result<Vec<PendingToolCall>, DurableError> {
    let blocks = message.get("content").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    blocks
        .iter()
        .filter_map(parse_tool_call_block)
        .enumerate()
        .map(|(index, call)| Ok(PendingToolCall { call, task_id: tool_task_id(entry_id, index)? }))
        .collect()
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
fn pending_tool_calls(entries: &[EntryRecord]) -> Result<Vec<PendingToolCall>, DurableError> {
    let mut pending: Vec<PendingToolCall> = Vec::new();
    for entry in entries {
        if entry.kind == ASSISTANT_ENTRY_KIND {
            let Some(message) = entry.model.first() else { continue };
            let calls = tool_calls_of(entry.id, message)?;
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
    Ok(pending)
}

/// A user message's content: plain text, or the parts of an input with attachments.
fn user_message(content: &Value) -> Value {
    let parts = match content {
        Value::String(text) => json!([{ "type": "text", "text": text }]),
        Value::Array(_) => content.clone(),
        other => json!([{ "type": "text", "text": other.to_string() }]),
    };
    json!({ "role": "user", "content": parts, "timestamp": now_ms() })
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn map_sqlite_err(err: rusqlite::Error) -> DurableError {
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

const SUBMISSION_COLUMNS: &str = "id, conversation_id, request_id, sub_type, status, entry_id, content_json, reason, \
                                  detail, answer_id, abort_requested, tools_started";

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
        self.storage.memo_get_or_set(&self.task_id.to_string(), name, &candidate)
    }

    /// Read a durable per-task memo without writing.
    pub fn read_memo(&self, name: &str) -> Result<Option<Value>, DurableError> {
        self.storage.memo_get(&self.task_id.to_string(), name)
    }

    /// Scan all committed entries of the calling conversation (newest first).
    pub fn entries(&self) -> Result<Vec<EntryRecord>, DurableError> {
        let page = self.storage.scan_entries(&self.conversation_id, EntryScanOrder::Descending, 100_000, None)?;
        Ok(page.items)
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

/// Project request messages through Bot screenshot trimming (`trimRequestScreenshots`).
/// Stored transcript entries stay intact; only the model request sees skipped older screenshots
/// replaced by their tool note once more than eight are carried or their bytes exceed the cap.
fn trim_request_screenshot_messages(mut messages: Vec<Value>) -> Vec<Value> {
    use aiden_chat_orchestration::generation::{
        OLDER_BROWSER_SCREENSHOT_NOTE, OLDER_COMPUTER_SCREENSHOT_NOTE, SCREENSHOT_TRIM_LIMITS, screenshots_left_out,
    };
    let note_for = |tool_name: &str| match tool_name {
        "computer_use" | "computer" => Some(OLDER_COMPUTER_SCREENSHOT_NOTE),
        "browser_snapshot" => Some(OLDER_BROWSER_SCREENSHOT_NOTE),
        _ => None,
    };
    let mut positions: Vec<(usize, usize, &'static str)> = Vec::new();
    let mut sizes = Vec::new();
    for (message_index, message) in messages.iter().enumerate() {
        if message.get("role").and_then(Value::as_str) != Some("toolResult") {
            continue;
        }
        let tool_name = message.get("toolName").and_then(Value::as_str).unwrap_or("");
        let Some(note) = note_for(tool_name) else { continue };
        let Some(content) = message.get("content").and_then(Value::as_array) else { continue };
        for (part_index, part) in content.iter().enumerate() {
            if part.get("type").and_then(Value::as_str) != Some("image") {
                continue;
            }
            let data = part.get("data").and_then(Value::as_str).unwrap_or("");
            positions.push((message_index, part_index, note));
            sizes.push(data.encode_utf16().count());
        }
    }
    let left_out = screenshots_left_out(&sizes, SCREENSHOT_TRIM_LIMITS);
    if left_out == 0 {
        return messages;
    }
    for (message_index, part_index, note) in positions.into_iter().take(left_out) {
        if let Some(parts) = messages
            .get_mut(message_index)
            .and_then(Value::as_object_mut)
            .and_then(|message| message.get_mut("content"))
            .and_then(Value::as_array_mut)
            && let Some(part) = parts.get_mut(part_index)
        {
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
}

/// Summary of a completed Electron Pi Durable `session.sqlite` migration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElectronSessionMigration {
    pub conversations: usize,
    pub entries: usize,
    pub submissions: usize,
    pub backup_path: std::path::PathBuf,
}

/// Inspect whether `path` is an Electron `@earendil-works/pi-durable` SQLite database without
/// modifying the file.
pub fn is_electron_session_sqlite(path: &Path) -> Result<bool, DurableError> {
    if !path.exists() {
        return Ok(false);
    }
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(map_sqlite_err)?;
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table'
             AND name IN ('durable_schema', 'durable_metadata') LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    Ok(found.is_some())
}

/// Migrate an Electron `@earendil-works/pi-durable` `session.sqlite` into the Rust
/// [`SqliteDurableStorage`] schema, keeping a backup of the original file at
/// `<path>.electron.bak` and swapping atomically.
pub fn migrate_electron_session_sqlite(path: &Path) -> Result<ElectronSessionMigration, DurableError> {
    if !is_electron_session_sqlite(path)? {
        return Err(DurableError::Storage("Session file is not an Electron Pi Durable database.".to_owned()));
    }
    let src = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(map_sqlite_err)?;
    let tmp_path = path.with_extension("sqlite.migrating");
    let _ = std::fs::remove_file(&tmp_path);
    let _ = std::fs::remove_file(tmp_path.with_extension("sqlite.migrating-wal"));
    let _ = std::fs::remove_file(tmp_path.with_extension("sqlite.migrating-shm"));

    let dst = SqliteDurableStorage::open_file(&tmp_path)?;
    let mut conversations_count = 0usize;
    let mut entries_count = 0usize;
    let mut submissions_count = 0usize;

    {
        let dst_conn = lock(&dst.conn);
        let tx = dst_conn.unchecked_transaction().map_err(map_sqlite_err)?;

        // 1. Conversations
        if table_exists(&src, "conversations")? {
            let mut stmt =
                src.prepare("SELECT id, record FROM conversations ORDER BY id ASC").map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))
                .map_err(map_sqlite_err)?;
            for row in rows {
                let (id, record_json) = row.map_err(map_sqlite_err)?;
                let rec: Value = serde_json::from_str(&record_json).unwrap_or_else(|_| json!({}));
                let conv_id = if id == 1 { "root".to_owned() } else { id.to_string() };
                let model = rec.get("agent").and_then(|a| a.get("model")).cloned().unwrap_or(Value::Null);
                let system_prompt =
                    rec.get("agent").and_then(|a| a.get("systemPrompt")).cloned().unwrap_or(Value::Null);
                let agent_json = serde_json::to_string(&json!({
                    "model": model,
                    "systemPrompt": system_prompt,
                }))
                .unwrap_or_else(|_| "{}".to_owned());
                let created_at = rec.get("createdAt").and_then(Value::as_i64).unwrap_or_else(now_ms);
                tx.execute(
                    "INSERT OR REPLACE INTO conversations (id, agent_json, created_at) VALUES (?1, ?2, ?3)",
                    params![conv_id, agent_json, created_at],
                )
                .map_err(map_sqlite_err)?;
                conversations_count += 1;
            }
        }

        // 2. Entries
        if table_exists(&src, "entries")? {
            let mut stmt = src
                .prepare("SELECT id, conversation_id, kind, head, record FROM entries ORDER BY id ASC")
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })
                .map_err(map_sqlite_err)?;
            for row in rows {
                let (id, conv_num, kind, head, record_json) = row.map_err(map_sqlite_err)?;
                let rec: Value = serde_json::from_str(&record_json).unwrap_or_else(|_| json!({}));
                let conv_id = if conv_num == 1 { "root".to_owned() } else { conv_num.to_string() };
                let data_json = rec.get("data").and_then(|v| serde_json::to_string(v).ok());
                let model_val = rec.get("model").cloned().unwrap_or_else(|| Value::Array(Vec::new()));
                let model_json = serde_json::to_string(&model_val).unwrap_or_else(|_| "[]".to_owned());
                let created_at = rec.get("createdAt").and_then(Value::as_i64).unwrap_or_else(now_ms);
                tx.execute(
                    "INSERT INTO entries (id, conversation_id, kind, head, data_json, model_json, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![id, conv_id, kind, head, data_json, model_json, created_at],
                )
                .map_err(map_sqlite_err)?;
                entries_count += 1;
            }
        }

        // 3. Submissions
        if table_exists(&src, "submissions")? {
            let mut stmt = src
                .prepare("SELECT id, conversation_id, request_id, status, record FROM submissions ORDER BY id ASC")
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })
                .map_err(map_sqlite_err)?;
            for row in rows {
                let (id, conv_num, request_id, status, record_json) = row.map_err(map_sqlite_err)?;
                let rec: Value = serde_json::from_str(&record_json).unwrap_or_else(|_| json!({}));
                let conv_id = if conv_num == 1 { "root".to_owned() } else { conv_num.to_string() };
                let sub_type = rec.get("type").and_then(Value::as_str).unwrap_or("input").to_owned();
                let content_json = rec.get("content").and_then(|v| serde_json::to_string(v).ok());
                let entry_id = rec.get("entry").and_then(Value::as_i64);
                let when_busy = rec.get("whenBusy").and_then(Value::as_str).map(str::to_owned);
                let created_at = rec.get("createdAt").and_then(Value::as_i64).unwrap_or_else(now_ms);
                let reason = rec.get("reason").and_then(Value::as_str).map(str::to_owned);
                let detail = rec.get("detail").and_then(Value::as_str).map(str::to_owned);
                let answer_id = rec.get("answer").and_then(Value::as_i64);
                tx.execute(
                    "INSERT INTO submissions (
                         id, conversation_id, request_id, sub_type, status, content_json, entry_id,
                         when_busy, created_at, entry_kind, entry_data_json, reason, detail, answer_id,
                         abort_requested, tools_started
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, NULL, ?10, ?11, ?12, 0, 0)",
                    params![
                        id,
                        conv_id,
                        request_id,
                        sub_type,
                        status,
                        content_json,
                        entry_id,
                        when_busy,
                        created_at,
                        reason,
                        detail,
                        answer_id,
                    ],
                )
                .map_err(map_sqlite_err)?;
                submissions_count += 1;
            }
        }

        tx.commit().map_err(map_sqlite_err)?;
    }
    drop(dst);
    drop(src);

    let backup_path = path.with_extension("sqlite.electron.bak");
    std::fs::copy(path, &backup_path).map_err(|e| DurableError::Storage(e.to_string()))?;
    std::fs::rename(&tmp_path, path).map_err(|e| DurableError::Storage(e.to_string()))?;
    let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));

    Ok(ElectronSessionMigration {
        conversations: conversations_count,
        entries: entries_count,
        submissions: submissions_count,
        backup_path,
    })
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool, DurableError> {
    let found: Option<i64> = conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1", params![name], |row| {
            row.get(0)
        })
        .optional()
        .map_err(map_sqlite_err)?;
    Ok(found.is_some())
}

/// SQLite-backed storage for [`DurableHarness`] (supports both on-disk files and `:memory:`).
pub struct SqliteDurableStorage {
    conn: Mutex<Connection>,
    on_storage_error: Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>,
}

impl SqliteDurableStorage {
    /// Register a callback invoked whenever a SQLite storage error occurs on this database.
    pub fn set_on_storage_error(&self, cb: Arc<dyn Fn(&str) + Send + Sync>) {
        *lock(&self.on_storage_error) = Some(cb);
    }

    fn report_err(&self, err: rusqlite::Error) -> DurableError {
        let mapped = map_sqlite_err(err);
        if let Some(cb) = lock(&self.on_storage_error).clone() {
            cb(&mapped.to_string());
        }
        mapped
    }
    /// Open or create an on-disk SQLite session database with WAL & incremental auto_vacuum.
    pub fn open_file(path: &Path) -> Result<Arc<Self>, DurableError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| DurableError::Storage(e.to_string()))?;
        }
        let conn = Connection::open(path).map_err(map_sqlite_err)?;
        Self::init(conn)
    }

    /// Open an on-disk SQLite session database, automatically migrating an Electron Pi Durable
    /// `session.sqlite` first (preserving a `.electron.bak` backup).
    pub fn open_file_migrating(path: &Path) -> Result<Arc<Self>, DurableError> {
        if is_electron_session_sqlite(path)? {
            let _ = migrate_electron_session_sqlite(path)?;
        }
        Self::open_file(path)
    }

    /// Open an in-memory SQLite storage (`MemoryStorage`).
    pub fn open_memory() -> Result<Arc<Self>, DurableError> {
        let conn = Connection::open_in_memory().map_err(map_sqlite_err)?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Arc<Self>, DurableError> {
        // Pi Durable's tables share names with these, so check before the first write: the Electron
        // app's sessions must stay exactly as it left them until they are migrated.
        let foreign: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table'
                 AND name IN ('durable_schema', 'durable_metadata') LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if foreign.is_some() {
            return Err(DurableError::ForeignSession);
        }
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA auto_vacuum = INCREMENTAL;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS conversations (
                 id TEXT PRIMARY KEY,
                 agent_json TEXT NOT NULL,
                 created_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS entries (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 conversation_id TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 head INTEGER,
                 data_json TEXT,
                 model_json TEXT NOT NULL,
                 created_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_entries_conv_id ON entries(conversation_id, id);
             CREATE TABLE IF NOT EXISTS submissions (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 conversation_id TEXT NOT NULL,
                 request_id TEXT,
                 sub_type TEXT NOT NULL,
                 status TEXT NOT NULL,
                 content_json TEXT,
                 entry_id INTEGER,
                 when_busy TEXT,
                 created_at INTEGER NOT NULL,
                 entry_kind TEXT,
                 entry_data_json TEXT,
                 reason TEXT,
                 detail TEXT,
                 answer_id INTEGER,
                 abort_requested INTEGER NOT NULL DEFAULT 0,
                 tools_started INTEGER NOT NULL DEFAULT 0
             );
             CREATE UNIQUE INDEX IF NOT EXISTS idx_submissions_req
                 ON submissions(conversation_id, request_id)
                 WHERE request_id IS NOT NULL;
             CREATE TABLE IF NOT EXISTS memos (
                 task_id TEXT NOT NULL,
                 name TEXT NOT NULL,
                 value_json TEXT NOT NULL,
                 PRIMARY KEY (task_id, name)
             );
             CREATE TABLE IF NOT EXISTS docs (
                 conversation_id TEXT NOT NULL,
                 key TEXT NOT NULL,
                 value_json TEXT NOT NULL,
                 PRIMARY KEY (conversation_id, key)
             );
             CREATE TABLE IF NOT EXISTS compaction_tasks (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 conversation_id TEXT NOT NULL,
                 status TEXT NOT NULL,
                 abort_requested INTEGER NOT NULL DEFAULT 0,
                 created_at INTEGER NOT NULL
             );",
        )
        .map_err(map_sqlite_err)?;
        add_missing_submission_columns(&conn)?;
        Ok(Arc::new(Self { conn: Mutex::new(conn), on_storage_error: Mutex::new(None) }))
    }

    /// Reclaim free pages via `PRAGMA incremental_vacuum`.
    pub fn reclaim_pages(&self) -> Result<(), DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute_batch("PRAGMA incremental_vacuum;").map_err(map_sqlite_err)
    }

    /// Ensure a conversation row exists.
    pub fn ensure_conversation(&self, id: &str, agent: &DurableAgentConfig) -> Result<(), DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let json = serde_json::to_string(agent).unwrap_or_else(|_| "{}".to_owned());
        let now = now_ms();
        conn.execute(
            "INSERT OR IGNORE INTO conversations (id, agent_json, created_at) VALUES (?1, ?2, ?3)",
            params![id, json, now],
        )
        .map_err(map_sqlite_err)?;
        Ok(())
    }

    /// Append one entry to `conversation_id`.
    pub fn append_entry(
        &self,
        conversation_id: &str,
        kind: &str,
        head: Option<u64>,
        data: Option<Value>,
        model: Vec<Value>,
    ) -> Result<EntryRecord, DurableError> {
        insert_entry(&lock(&self.conn), conversation_id, kind, head, data, model)
    }

    /// Append several entries in one transaction.
    pub fn append_entries(
        &self,
        conversation_id: &str,
        batch: Vec<(String, Option<Value>, Vec<Value>)>,
    ) -> Result<Vec<EntryRecord>, DurableError> {
        let conn = lock(&self.conn);
        let tx = conn.unchecked_transaction().map_err(map_sqlite_err)?;
        let out = batch
            .into_iter()
            .map(|(kind, data, model)| insert_entry(&tx, conversation_id, &kind, None, data, model))
            .collect::<Result<Vec<_>, _>>()?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(out)
    }

    /// Append a head marker that starts the active context at itself.
    pub fn append_self_head(
        &self,
        conversation_id: &str,
        kind: &str,
        data: Option<Value>,
        model: Vec<Value>,
    ) -> Result<EntryRecord, DurableError> {
        let conn = lock(&self.conn);
        let tx = conn.unchecked_transaction().map_err(map_sqlite_err)?;
        let mut entry = insert_entry(&tx, conversation_id, kind, None, data, model)?;
        tx.execute("UPDATE entries SET head = ?1 WHERE id = ?1", params![entry.id as i64]).map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        entry.head = Some(entry.id);
        Ok(entry)
    }

    /// Append an entry unless one of this kind already carries the same `data.effectId`. The check and
    /// the append share one transaction, so a failed append leaves nothing behind and a restart finds it.
    pub fn append_entry_for_effect(
        &self,
        conversation_id: &str,
        effect_id: &str,
        kind: &str,
        data: Option<Value>,
    ) -> Result<bool, DurableError> {
        let conn = lock(&self.conn);
        let tx = conn.unchecked_transaction().map_err(map_sqlite_err)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM entries WHERE conversation_id = ?1 AND kind = ?2
                 AND json_extract(data_json, '$.effectId') = ?3 LIMIT 1",
                params![conversation_id, kind, effect_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if exists.is_some() {
            return Ok(false);
        }
        insert_entry(&tx, conversation_id, kind, None, data, Vec::new())?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(true)
    }

    /// Place an input: append its transcript entry and bind the submission to it in one transaction.
    pub fn place_submission(
        &self,
        conversation_id: &str,
        submission_id: u64,
        input: &SubmitInput,
    ) -> Result<EntryRecord, DurableError> {
        let conn = lock(&self.conn);
        let tx = conn.unchecked_transaction().map_err(map_sqlite_err)?;
        let entry = insert_entry(
            &tx,
            conversation_id,
            input.entry_kind.as_deref().unwrap_or(USER_ENTRY_KIND),
            None,
            input.entry_data.clone(),
            vec![user_message(&input.content)],
        )?;
        tx.execute(
            "UPDATE submissions SET status = 'placed', entry_id = ?1 WHERE id = ?2",
            params![entry.id as i64, submission_id as i64],
        )
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(entry)
    }

    /// Settle submissions with one outcome, all or none.
    pub fn settle_submissions(
        &self,
        ids: &[u64],
        status: &str,
        reason: Option<&str>,
        detail: Option<&str>,
    ) -> Result<(), DurableError> {
        let conn = lock(&self.conn);
        let tx = conn.unchecked_transaction().map_err(map_sqlite_err)?;
        for id in ids {
            tx.execute(
                "UPDATE submissions SET status = ?1, reason = ?2, detail = ?3 WHERE id = ?4",
                params![status, reason, detail, *id as i64],
            )
            .map_err(map_sqlite_err)?;
        }
        tx.commit().map_err(map_sqlite_err)
    }

    /// Settle the inputs one turn answered with the entry that answers them.
    pub fn settle_answered(&self, ids: &[u64], answer: u64) -> Result<(), DurableError> {
        let conn = lock(&self.conn);
        let tx = conn.unchecked_transaction().map_err(map_sqlite_err)?;
        for id in ids {
            tx.execute(
                "UPDATE submissions SET status = 'done', reason = NULL, detail = NULL, answer_id = ?1 WHERE id = ?2",
                params![answer as i64, *id as i64],
            )
            .map_err(map_sqlite_err)?;
        }
        tx.commit().map_err(map_sqlite_err)
    }

    /// Append an assistant message; when it asks for tools, note that on every input it serves in the
    /// same transaction, before any of those tools can run.
    fn append_answer(
        &self,
        conversation_id: &str,
        message: Value,
        served: &[u64],
        asks_for_tools: bool,
    ) -> Result<EntryRecord, DurableError> {
        let conn = lock(&self.conn);
        let tx = conn.unchecked_transaction().map_err(map_sqlite_err)?;
        let entry = insert_entry(&tx, conversation_id, ASSISTANT_ENTRY_KIND, None, None, vec![message])?;
        if asks_for_tools {
            for id in served {
                tx.execute("UPDATE submissions SET tools_started = 1 WHERE id = ?1", params![*id as i64])
                    .map_err(map_sqlite_err)?;
            }
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok(entry)
    }

    /// Remember that a placed input was stopped while nothing was running.
    pub fn request_abort(&self, id: u64) -> Result<(), DurableError> {
        lock(&self.conn)
            .execute(
                "UPDATE submissions SET abort_requested = 1 WHERE id = ?1 AND status = 'placed'",
                params![id as i64],
            )
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    /// One entry by id, including history the active context no longer shows.
    pub fn entry_by_id(&self, conversation_id: &str, id: u64) -> Result<Option<EntryRecord>, DurableError> {
        lock(&self.conn)
            .query_row(
                "SELECT id, conversation_id, kind, head, data_json, model_json, created_at
                 FROM entries WHERE conversation_id = ?1 AND id = ?2",
                params![conversation_id, id as i64],
                row_to_entry,
            )
            .optional()
            .map_err(map_sqlite_err)
    }

    /// The input a submission was created with, for work resumed after a restart.
    pub fn submission_input(&self, id: u64) -> Result<Option<SubmitInput>, DurableError> {
        let conn = lock(&self.conn);
        conn.query_row(
            "SELECT sub_type, content_json, request_id, entry_kind, entry_data_json, when_busy
             FROM submissions WHERE id = ?1",
            params![id as i64],
            |row| {
                Ok(SubmitInput {
                    sub_type: row.get(0)?,
                    content: json_column(1, row.get(1)?)?.unwrap_or(Value::Null),
                    request_id: row.get(2)?,
                    entry_kind: row.get(3)?,
                    entry_data: json_column(4, row.get(4)?)?,
                    when_busy: row.get(5)?,
                })
            },
        )
        .optional()
        .map_err(map_sqlite_err)
    }

    /// Append a reset head marker whose `head` points to itself (hiding all prior entries).
    pub fn append_reset(&self, conversation_id: &str, summary: &str) -> Result<EntryRecord, DurableError> {
        let model = vec![user_message(&Value::String(summary.to_owned()))];
        self.append_self_head(conversation_id, RESET_ENTRY_KIND, Some(json!({ "summary": summary })), model)
    }

    /// Paginated entry scan.
    pub fn scan_entries(
        &self,
        conversation_id: &str,
        order: EntryScanOrder,
        limit: usize,
        cursor: Option<u64>,
    ) -> Result<EntryPage, DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let fetch = (limit as i64).saturating_add(1);
        let mut items = Vec::new();
        match (order, cursor) {
            (EntryScanOrder::Ascending, None) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, conversation_id, kind, head, data_json, model_json, created_at
                         FROM entries WHERE conversation_id = ?1 ORDER BY id ASC LIMIT ?2",
                    )
                    .map_err(map_sqlite_err)?;
                let rows = stmt.query_map(params![conversation_id, fetch], row_to_entry).map_err(map_sqlite_err)?;
                for row in rows {
                    items.push(row.map_err(map_sqlite_err)?);
                }
            }
            (EntryScanOrder::Ascending, Some(c)) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, conversation_id, kind, head, data_json, model_json, created_at
                         FROM entries WHERE conversation_id = ?1 AND id > ?2 ORDER BY id ASC LIMIT ?3",
                    )
                    .map_err(map_sqlite_err)?;
                let rows =
                    stmt.query_map(params![conversation_id, c as i64, fetch], row_to_entry).map_err(map_sqlite_err)?;
                for row in rows {
                    items.push(row.map_err(map_sqlite_err)?);
                }
            }
            (EntryScanOrder::Descending, None) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, conversation_id, kind, head, data_json, model_json, created_at
                         FROM entries WHERE conversation_id = ?1 ORDER BY id DESC LIMIT ?2",
                    )
                    .map_err(map_sqlite_err)?;
                let rows = stmt.query_map(params![conversation_id, fetch], row_to_entry).map_err(map_sqlite_err)?;
                for row in rows {
                    items.push(row.map_err(map_sqlite_err)?);
                }
            }
            (EntryScanOrder::Descending, Some(c)) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, conversation_id, kind, head, data_json, model_json, created_at
                         FROM entries WHERE conversation_id = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3",
                    )
                    .map_err(map_sqlite_err)?;
                let rows =
                    stmt.query_map(params![conversation_id, c as i64, fetch], row_to_entry).map_err(map_sqlite_err)?;
                for row in rows {
                    items.push(row.map_err(map_sqlite_err)?);
                }
            }
        }
        let has_more = items.len() > limit;
        if has_more {
            items.truncate(limit);
        }
        let next = if has_more { items.last().map(|e| e.id) } else { None };
        Ok(EntryPage { items, next })
    }

    /// Active context up to optional entry id `at`: latest head marker (with `id <= at`) followed
    /// by all entries with `id >= marker.head` and `id <= at`.
    pub fn active_context(&self, conversation_id: &str, at: Option<u64>) -> Result<Vec<EntryRecord>, DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let cap = at.map(|v| v as i64).unwrap_or(i64::MAX);
        let head_marker: Option<(i64, i64)> = conn
            .query_row(
                "SELECT id, head FROM entries
                 WHERE conversation_id = ?1 AND id <= ?2 AND head IS NOT NULL
                 ORDER BY id DESC LIMIT 1",
                params![conversation_id, cap],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()
            .map_err(map_sqlite_err)?;

        let mut entries = Vec::new();
        if let Some((marker_id, min_id)) = head_marker {
            let marker = conn
                .query_row(
                    "SELECT id, conversation_id, kind, head, data_json, model_json, created_at
                     FROM entries WHERE id = ?1",
                    params![marker_id],
                    row_to_entry,
                )
                .map_err(map_sqlite_err)?;
            entries.push(marker);
            let mut stmt = conn
                .prepare(
                    "SELECT id, conversation_id, kind, head, data_json, model_json, created_at
                     FROM entries
                     WHERE conversation_id = ?1 AND id != ?2 AND head IS NULL AND id >= ?3 AND id <= ?4
                     ORDER BY id ASC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![conversation_id, marker_id, min_id, cap], row_to_entry)
                .map_err(map_sqlite_err)?;
            for row in rows {
                entries.push(row.map_err(map_sqlite_err)?);
            }
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT id, conversation_id, kind, head, data_json, model_json, created_at
                     FROM entries WHERE conversation_id = ?1 AND id <= ?2 ORDER BY id ASC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt.query_map(params![conversation_id, cap], row_to_entry).map_err(map_sqlite_err)?;
            for row in rows {
                entries.push(row.map_err(map_sqlite_err)?);
            }
        }
        Ok(entries)
    }

    /// Windowed view (newest [`WATCH_WINDOW_SIZE`] entries + `before` cursor).
    pub fn windowed_entries(&self, conversation_id: &str) -> Result<(Vec<EntryRecord>, Option<u64>), DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let limit = (WATCH_WINDOW_SIZE as i64) + 1;
        let mut stmt = conn
            .prepare(
                "SELECT id, conversation_id, kind, head, data_json, model_json, created_at
                 FROM entries WHERE conversation_id = ?1 ORDER BY id DESC LIMIT ?2",
            )
            .map_err(map_sqlite_err)?;
        let rows = stmt.query_map(params![conversation_id, limit], row_to_entry).map_err(map_sqlite_err)?;
        let mut rev = Vec::new();
        for row in rows {
            rev.push(row.map_err(map_sqlite_err)?);
        }
        let before = if rev.len() > WATCH_WINDOW_SIZE { rev.pop().map(|e| e.id) } else { None };
        rev.reverse();
        Ok((rev, before))
    }

    /// Create or deduplicate a submission. Returns `(record, deduped)`.
    pub fn create_submission(
        &self,
        conversation_id: &str,
        input: &SubmitInput,
        status: &str,
    ) -> Result<(SubmissionRecord, bool), DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref req_id) = input.request_id {
            if let Some(existing) = conn
                .query_row(
                    &format!(
                        "SELECT {SUBMISSION_COLUMNS} FROM submissions WHERE conversation_id = ?1 AND request_id = ?2"
                    ),
                    params![conversation_id, req_id],
                    row_to_submission,
                )
                .optional()
                .map_err(map_sqlite_err)?
            {
                return Ok((existing, true));
            }
        }
        let content_json = to_json(&input.content)?;
        let entry_data_json = input.entry_data.as_ref().map(to_json).transpose()?;
        let created_at = now_ms();
        conn.execute(
            "INSERT INTO submissions (conversation_id, request_id, sub_type, status, content_json, entry_id, when_busy,
                                      created_at, entry_kind, entry_data_json, tools_started)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8, ?9, 0)",
            params![
                conversation_id,
                input.request_id,
                input.sub_type,
                status,
                content_json,
                input.when_busy,
                created_at,
                input.entry_kind,
                entry_data_json
            ],
        )
        .map_err(|e| self.report_err(e))?;
        let id = conn.last_insert_rowid() as u64;
        Ok((
            SubmissionRecord {
                id,
                conversation_id: conversation_id.to_owned(),
                request_id: input.request_id.clone(),
                sub_type: input.sub_type.clone(),
                status: status.to_owned(),
                entry: None,
                content: Some(input.content.clone()),
                reason: None,
                detail: None,
                answer: None,
                abort_requested: false,
                tools_started: false,
            },
            false,
        ))
    }

    /// Update a submission's status and optional placed entry id.
    pub fn update_submission(&self, id: u64, status: &str, entry_id: Option<u64>) -> Result<(), DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(eid) = entry_id {
            conn.execute(
                "UPDATE submissions SET status = ?1, entry_id = ?2 WHERE id = ?3",
                params![status, eid as i64, id as i64],
            )
            .map_err(map_sqlite_err)?;
        } else {
            conn.execute("UPDATE submissions SET status = ?1 WHERE id = ?2", params![status, id as i64])
                .map_err(map_sqlite_err)?;
        }
        Ok(())
    }

    /// Lookup a submission by id.
    pub fn submission_by_id(&self, id: u64) -> Result<Option<SubmissionRecord>, DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            &format!("SELECT {SUBMISSION_COLUMNS} FROM submissions WHERE id = ?1"),
            params![id as i64],
            row_to_submission,
        )
        .optional()
        .map_err(map_sqlite_err)
    }

    /// Lookup a submission by `(conversation_id, request_id)`.
    pub fn submission_by_request(
        &self,
        conversation_id: &str,
        request_id: &str,
    ) -> Result<Option<SubmissionRecord>, DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            &format!("SELECT {SUBMISSION_COLUMNS} FROM submissions WHERE conversation_id = ?1 AND request_id = ?2"),
            params![conversation_id, request_id],
            row_to_submission,
        )
        .optional()
        .map_err(map_sqlite_err)
    }

    /// List submissions in `conversation_id` with a given status.
    pub fn submissions_with_status(
        &self,
        conversation_id: &str,
        status: &str,
    ) -> Result<Vec<SubmissionRecord>, DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                &format!("SELECT {SUBMISSION_COLUMNS} FROM submissions WHERE conversation_id = ?1 AND status = ?2 ORDER BY id ASC"),
            )
            .map_err(map_sqlite_err)?;
        let rows = stmt.query_map(params![conversation_id, status], row_to_submission).map_err(map_sqlite_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(map_sqlite_err)?);
        }
        Ok(out)
    }

    /// Atomically append a bookkeeping entry once per `request_id`.
    pub fn append_entry_once(
        &self,
        conversation_id: &str,
        request_id: &str,
        kind: &str,
        data: Value,
    ) -> Result<(), DurableError> {
        let conn = lock(&self.conn);
        let tx = conn.unchecked_transaction().map_err(map_sqlite_err)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM submissions WHERE conversation_id = ?1 AND request_id = ?2",
                params![conversation_id, request_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if exists.is_some() {
            return Ok(());
        }
        let entry = insert_entry(&tx, conversation_id, kind, None, Some(data), Vec::new())?;
        tx.execute(
            "INSERT INTO submissions (conversation_id, request_id, sub_type, status, content_json, entry_id, when_busy, created_at)
             VALUES (?1, ?2, 'write', 'placed', 'null', ?3, NULL, ?4)",
            params![conversation_id, request_id, entry.id as i64, entry.created_at],
        )
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)
    }

    /// Durable per-task memo: get existing or store `candidate`.
    pub fn memo_get_or_set(&self, task_id: &str, name: &str, candidate: &Value) -> Result<Value, DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(raw) = conn
            .query_row("SELECT value_json FROM memos WHERE task_id = ?1 AND name = ?2", params![task_id, name], |r| {
                r.get::<_, String>(0)
            })
            .optional()
            .map_err(map_sqlite_err)?
        {
            return serde_json::from_str(&raw).map_err(|e| DurableError::Storage(e.to_string()));
        }
        let raw = serde_json::to_string(candidate).map_err(|e| DurableError::Storage(e.to_string()))?;
        conn.execute("INSERT INTO memos (task_id, name, value_json) VALUES (?1, ?2, ?3)", params![task_id, name, raw])
            .map_err(map_sqlite_err)?;
        Ok(candidate.clone())
    }

    /// Read a durable per-task memo without inserting.
    pub fn memo_get(&self, task_id: &str, name: &str) -> Result<Option<Value>, DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let raw: Option<String> = conn
            .query_row("SELECT value_json FROM memos WHERE task_id = ?1 AND name = ?2", params![task_id, name], |r| {
                r.get(0)
            })
            .optional()
            .map_err(map_sqlite_err)?;
        match raw {
            Some(s) => serde_json::from_str(&s).map(Some).map_err(|e| DurableError::Storage(e.to_string())),
            None => Ok(None),
        }
    }

    /// Read all persisted documents for `conversation_id`.
    pub fn docs(&self, conversation_id: &str) -> Result<HashMap<String, Value>, DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt =
            conn.prepare("SELECT key, value_json FROM docs WHERE conversation_id = ?1").map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(params![conversation_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(map_sqlite_err)?;
        let mut out = HashMap::new();
        for row in rows {
            let (k, v) = row.map_err(map_sqlite_err)?;
            // An unreadable document is an error: reading it as absent would drop saved decisions.
            let parsed = serde_json::from_str::<Value>(&v).map_err(|e| DurableError::Storage(e.to_string()))?;
            out.insert(k, parsed);
        }
        Ok(out)
    }

    /// Write a persisted document for `conversation_id`.
    pub fn set_doc(&self, conversation_id: &str, key: &str, value: &Value) -> Result<(), DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let raw = to_json(value)?;
        conn.execute(
            "INSERT INTO docs (conversation_id, key, value_json) VALUES (?1, ?2, ?3)
             ON CONFLICT(conversation_id, key) DO UPDATE SET value_json = excluded.value_json",
            params![conversation_id, key, raw],
        )
        .map_err(map_sqlite_err)?;
        Ok(())
    }
}

fn to_json<T: Serialize + ?Sized>(value: &T) -> Result<String, DurableError> {
    serde_json::to_string(value).map_err(|error| DurableError::Storage(error.to_string()))
}

/// Parse a JSON column. A row that does not parse is an error, never an empty value.
fn json_column(index: usize, raw: Option<String>) -> rusqlite::Result<Option<Value>> {
    raw.map(|raw| serde_json::from_str(&raw))
        .transpose()
        .map_err(|error| rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(error)))
}

fn insert_entry(
    conn: &Connection,
    conversation_id: &str,
    kind: &str,
    head: Option<u64>,
    data: Option<Value>,
    model: Vec<Value>,
) -> Result<EntryRecord, DurableError> {
    let data_json = data.as_ref().map(to_json).transpose()?;
    let model_json = to_json(&model)?;
    let created_at = now_ms();
    conn.execute(
        "INSERT INTO entries (conversation_id, kind, head, data_json, model_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![conversation_id, kind, head.map(|h| h as i64), data_json, model_json, created_at],
    )
    .map_err(map_sqlite_err)?;
    Ok(EntryRecord {
        id: conn.last_insert_rowid() as u64,
        conversation_id: conversation_id.to_owned(),
        kind: kind.to_owned(),
        head,
        data,
        model,
        created_at,
    })
}

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<EntryRecord> {
    let id: i64 = row.get(0)?;
    let conversation_id: String = row.get(1)?;
    let kind: String = row.get(2)?;
    let head: Option<i64> = row.get(3)?;
    let data_json: Option<String> = row.get(4)?;
    let model_json: String = row.get(5)?;
    let created_at: i64 = row.get(6)?;
    let data = json_column(4, data_json)?;
    let model = serde_json::from_str(&model_json)
        .map_err(|error| rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(error)))?;
    Ok(EntryRecord { id: id as u64, conversation_id, kind, head: head.map(|h| h as u64), data, model, created_at })
}

/// Sessions written by an earlier build of this port lack the newer submission columns.
fn add_missing_submission_columns(conn: &Connection) -> Result<(), DurableError> {
    let mut statement = conn.prepare("SELECT name FROM pragma_table_info('submissions')").map_err(map_sqlite_err)?;
    let known = statement
        .query_map([], |row| row.get::<_, String>(0))
        .and_then(Iterator::collect::<rusqlite::Result<Vec<_>>>)
        .map_err(map_sqlite_err)?;
    for (name, definition) in [
        ("entry_kind", "TEXT"),
        ("entry_data_json", "TEXT"),
        ("reason", "TEXT"),
        ("detail", "TEXT"),
        ("answer_id", "INTEGER"),
        ("abort_requested", "INTEGER NOT NULL DEFAULT 0"),
        // An input whose history predates this column must not be retried on a guess.
        ("tools_started", "INTEGER NOT NULL DEFAULT 1"),
    ] {
        if !known.iter().any(|column| column == name) {
            conn.execute_batch(&format!("ALTER TABLE submissions ADD COLUMN {name} {definition}"))
                .map_err(map_sqlite_err)?;
        }
    }
    Ok(())
}

fn row_to_submission(row: &rusqlite::Row<'_>) -> rusqlite::Result<SubmissionRecord> {
    let id: i64 = row.get(0)?;
    let conversation_id: String = row.get(1)?;
    let request_id: Option<String> = row.get(2)?;
    let sub_type: String = row.get(3)?;
    let status: String = row.get(4)?;
    let entry_id: Option<i64> = row.get(5)?;
    let content_json: Option<String> = row.get(6)?;
    let content = json_column(6, content_json)?;
    Ok(SubmissionRecord {
        id: id as u64,
        conversation_id,
        request_id,
        sub_type,
        status,
        entry: entry_id.map(|e| e as u64),
        content,
        reason: row.get(7)?,
        detail: row.get(8)?,
        answer: row.get::<_, Option<i64>>(9)?.map(|id| id as u64),
        abort_requested: row.get(10)?,
        tools_started: row.get(11)?,
    })
}

fn now_ms() -> i64 {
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
        json!({
            "active": self.active,
            "text": self.text,
            "thinking": self.thinking,
            "tools": tools,
        })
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
        *self.inner.agent.lock().unwrap_or_else(|e| e.into_inner()) = agent;
        Ok(())
    }

    /// Conversation id (e.g. `"root"`).
    pub fn id(&self) -> &str {
        &self.inner.id
    }

    /// Read a persisted document `(kind, scope)` for this conversation.
    pub fn read_doc(&self, kind: &str, scope: &str) -> Result<Option<Value>, DurableError> {
        let key = format!("{kind}:{scope}");
        Ok(self.inner.storage.docs(&self.inner.id)?.remove(&key))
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
        self.inner.storage.settle_submissions(&[submission_id], "unanswered", Some("aborted"), None)?;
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
        self.inner.storage.request_abort(submission_id)?;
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
        let entries = self.inner.storage.active_context(&self.inner.id, None)?;
        Ok(pending_tool_calls(&entries)?.into_iter().map(|pending| pending.task_id).collect())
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
                            signal.abort("Harness closing");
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
        let live_val = self.inner.live.lock().unwrap_or_else(|e| e.into_inner()).to_doc_value();
        docs.insert(LIVE_DOC_KEY.to_owned(), live_val);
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
        let status = if busy { "queued" } else { "placed" };
        let (record, _) = self.inner.storage.create_submission(&self.inner.id, &input, status)?;
        if busy {
            if input.when_busy.as_deref() == Some("steer") {
                schedule.steers.push((record.id, input));
            } else {
                schedule.queued.push((record.id, input));
            }
        } else if let Err(error) = self.start_run(&record, input) {
            self.inner.storage.settle_submissions(&[record.id], "unanswered", Some("failed"), None)?;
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
        let pending = pending_tool_calls(&entries)?;
        if pending.is_empty() {
            return Ok(());
        }
        for pending in &pending {
            self.append_interrupted_result(&pending.call)?;
        }
        Ok(())
    }

    fn append_interrupted_result(&self, call: &ToolCall) -> Result<(), DurableError> {
        self.append_tool_result(
            call,
            true,
            vec![json!({ "type": "text", "text": "The tool call was interrupted before it finished." })],
            Some(json!({ "diagnostics": [{ "code": "interrupted" }] })),
        )
    }

    fn append_tool_result(
        &self,
        call: &ToolCall,
        is_error: bool,
        content: Vec<Value>,
        data: Option<Value>,
    ) -> Result<(), DurableError> {
        let model = json!({
            "role": "toolResult",
            "toolCallId": call.id,
            "toolName": call.name,
            "isError": is_error,
            "content": content,
            "timestamp": now_ms(),
        });
        self.inner.storage.append_entry(&self.inner.id, TOOL_RESULT_ENTRY_KIND, None, data, vec![model])?;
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
                self.inner.storage.settle_submissions(&ids, "unanswered", Some("aborted"), None)?;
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
        self.inner.storage.settle_submissions(&[submission_id], "unanswered", Some("aborted"), None)?;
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
        let input = self.saved_input(submission_id)?;
        self.start_run(&record, input)?;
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

    /// Start a run. Call with the schedule locked and no run active.
    fn start_run(&self, record: &SubmissionRecord, input: SubmitInput) -> Result<(), DurableError> {
        let named = |row: &SubmissionRecord| -> Result<(Option<String>, String), DurableError> {
            Ok((row.request_id.clone(), self.run_input_id(row.id, row.request_id.as_deref())?))
        };
        let mut ids = vec![named(record)?];
        if record.entry.is_some() {
            // Resumed: the turn serves every input already placed in it, as it did before.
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
            let turn = tokio::spawn(async move { worker.execute_turn(&record, &input, &turn_run).await });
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
        let settled = end.status == "placed"
            || match end.answer {
                Some(answer) => self.inner.storage.settle_answered(&served, answer),
                None => self.inner.storage.settle_submissions(&served, end.status, end.reason, end.detail.as_deref()),
            }
            .is_ok();
        {
            let mut live = lock(&self.inner.live);
            live.active = false;
            live.tools.clear();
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
                let (id, input) = schedule.queued.remove(0);
                let started = self.inner.storage.submission_by_id(id).and_then(|record| match record {
                    Some(record) if record.status == "queued" => self.start_run(&record, input).map(|()| true),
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
            self.inner.storage.place_submission(&self.inner.id, id, &input)?;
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
        input: &SubmitInput,
        run: &ActiveRun,
    ) -> Result<TurnEnd, DurableError> {
        {
            let mut live = lock(&self.inner.live);
            live.active = true;
            live.text.clear();
            live.thinking.clear();
            live.tools.clear();
        }
        let end = self.run_turn(record, input, run).await?;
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
        input: &SubmitInput,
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
        if record.entry.is_none() {
            // A new turn: calls an earlier turn left unanswered are over, never run for this input.
            self.append_interrupted_results_for_pending()?;
            self.inner.storage.place_submission(&self.inner.id, record.id, input)?;
            let _ = self.inner.notifier.send(());
        } else if record.abort_requested {
            // Stopped while the Bot was paused: Resume only finishes that Stop.
            return Ok(TurnEnd::unanswered("aborted", None));
        } else {
            // Resumed: finish the tool calls whose results were never committed.
            let entries = self.inner.storage.active_context(&self.inner.id, None)?;
            for pending in pending_tool_calls(&entries)? {
                if signal.aborted() {
                    return Ok(stopped());
                }
                let tool = self.inner.registry.tool(&pending.call.name);
                let started = self.inner.storage.memo_get(&pending.task_id.to_string(), TOOL_STARTED_MEMO)?;
                if started.is_some() && tool.is_some_and(|tool| tool.replay == ToolReplay::Unsafe) {
                    self.append_interrupted_result(&pending.call)?;
                } else if self.answer_tool_call(&pending, signal).await?.is_none() {
                    return Ok(stopped());
                }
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
            let messages = trim_request_screenshot_messages(entries.iter().flat_map(|e| e.model.clone()).collect());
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
            let response = tokio::select! {
                biased;
                () = signal.cancelled() => return Ok(stopped()),
                response = self.inner.models.generate(request, signal.clone()) => response,
            };
            let assistant = match response {
                Ok(message) => message,
                Err(error) => {
                    let message = json!({
                        "role": "assistant",
                        "stopReason": "error",
                        "errorMessage": error,
                        "content": [],
                        "timestamp": now_ms(),
                    });
                    self.append_assistant(record.id, message, false)?;
                    return Ok(TurnEnd::unanswered("model_error", Some(error)));
                }
            };
            let asks_for_tools = assistant.stop_reason == StopReason::ToolUse;
            let entry = self.append_assistant(record.id, assistant_to_model_json(&assistant)?, asks_for_tools)?;
            if matches!(assistant.stop_reason, StopReason::Error | StopReason::Aborted) {
                return Ok(TurnEnd::unanswered("model_error", assistant.error_message));
            }
            let calls = match entry.model.first() {
                Some(message) if assistant.stop_reason == StopReason::ToolUse => tool_calls_of(entry.id, message)?,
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

    fn append_assistant(
        &self,
        submission_id: u64,
        message: Value,
        asks_for_tools: bool,
    ) -> Result<EntryRecord, DurableError> {
        let mut served = vec![submission_id];
        served.extend_from_slice(&lock(&self.inner.schedule).joined);
        let entry = self.inner.storage.append_answer(&self.inner.id, message, &served, asks_for_tools)?;
        let _ = self.inner.notifier.send(());
        Ok(entry)
    }

    /// Run one tool call and commit its result. Returns whether it asked to end the turn, or `None`
    /// when the turn was stopped meanwhile.
    async fn answer_tool_call(
        &self,
        pending: &PendingToolCall,
        signal: &BotSignal,
    ) -> Result<Option<bool>, DurableError> {
        let call = &pending.call;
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
        let result = self.run_single_tool(call, pending.task_id, args, signal.clone()).await;
        if signal.aborted() {
            return Ok(None);
        }
        let blocked = matches!(result, Err(ToolCallError::Blocked(_)));
        let (is_error, mut content, details, terminate) = match result {
            Ok(result) => {
                let terminate = result.control.as_ref().is_some_and(|control| control.terminate);
                (result.is_error, result.output, result.details, terminate)
            }
            Err(error) => (true, vec![json!({ "type": "text", "text": error.to_string() })], None, false),
        };
        if content.is_empty() {
            content.push(json!({ "type": "text", "text": "" }));
        }
        if let Some(slot) = lock(&self.inner.live).tools.iter_mut().rev().find(|slot| slot.call_id == call.id) {
            slot.status = if is_error { "error".to_owned() } else { "done".to_owned() };
            if details.is_some() {
                slot.details.clone_from(&details);
            }
        }
        let mut data = serde_json::Map::new();
        if let Some(details) = details {
            data.insert("details".to_owned(), details);
        }
        if blocked {
            data.insert("diagnostics".to_owned(), json!([{ "severity": "error", "code": "blocked" }]));
        }
        self.append_tool_result(call, is_error, content, (!data.is_empty()).then_some(Value::Object(data)))?;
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
        let prepared = match &tool.prepare_arguments {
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
                BeforeToolCallDecision::Block(reason) => return Err(ToolCallError::Blocked(reason)),
                BeforeToolCallDecision::Result(res) => return Ok(res),
            }
        }
        // A hook can wait on the person for a long time; a turn stopped meanwhile runs nothing.
        signal.check().map_err(|error| error.to_string())?;
        // Until here a call only waited on the person. From here an unsafe one may have had its effect.
        api.memo(TOOL_STARTED_MEMO, Value::Bool(true)).map_err(|error| error.to_string())?;
        Ok((tool.execute)(prepared, api, signal).await?)
    }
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

impl SqliteDurableStorage {
    /// Insert a new compaction task row (`status = "pending"`).
    pub fn insert_compaction_task(&self, conversation_id: &str) -> Result<DurableTaskRecord, DurableError> {
        let conn = lock(&self.conn);
        let created_at = now_ms();
        conn.execute(
            "INSERT INTO compaction_tasks (conversation_id, status, abort_requested, created_at)
             VALUES (?1, 'pending', 0, ?2)",
            params![conversation_id, created_at],
        )
        .map_err(|e| self.report_err(e))?;
        let id = conn.last_insert_rowid() as u64;
        Ok(DurableTaskRecord {
            id,
            conversation_id: conversation_id.to_owned(),
            status: "pending".to_owned(),
            abort_requested: false,
        })
    }

    /// Update a compaction task's status (`"pending"`, `"running"`, `"terminal"`).
    pub fn update_compaction_task_status(&self, id: u64, status: &str) -> Result<(), DurableError> {
        let conn = lock(&self.conn);
        conn.execute("UPDATE compaction_tasks SET status = ?1 WHERE id = ?2", params![status, id as i64])
            .map_err(|e| self.report_err(e))?;
        Ok(())
    }

    /// Look up a compaction task by id.
    pub fn compaction_task_by_id(&self, id: u64) -> Result<Option<DurableTaskRecord>, DurableError> {
        let conn = lock(&self.conn);
        conn.query_row(
            "SELECT id, conversation_id, status, abort_requested FROM compaction_tasks WHERE id = ?1",
            params![id as i64],
            |row| {
                Ok(DurableTaskRecord {
                    id: row.get::<_, i64>(0)? as u64,
                    conversation_id: row.get(1)?,
                    status: row.get(2)?,
                    abort_requested: row.get::<_, i64>(3)? != 0,
                })
            },
        )
        .optional()
        .map_err(map_sqlite_err)
    }

    /// List pending/running compaction tasks for a conversation.
    pub fn pending_compaction_tasks(&self, conversation_id: &str) -> Result<Vec<DurableTaskRecord>, DurableError> {
        let conn = lock(&self.conn);
        let mut stmt = conn
            .prepare(
                "SELECT id, conversation_id, status, abort_requested
                 FROM compaction_tasks WHERE conversation_id = ?1 AND status != 'terminal' ORDER BY id ASC",
            )
            .map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(params![conversation_id], |row| {
                Ok(DurableTaskRecord {
                    id: row.get::<_, i64>(0)? as u64,
                    conversation_id: row.get(1)?,
                    status: row.get(2)?,
                    abort_requested: row.get::<_, i64>(3)? != 0,
                })
            })
            .map_err(map_sqlite_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(map_sqlite_err)?);
        }
        Ok(out)
    }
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
                run.signal.abort("Harness closing");
                run.joined().await;
            }
            // Any running compaction task reverts to pending on close.
            if let Ok(tasks) = self.storage.pending_compaction_tasks(&conv.inner.id) {
                for task in tasks {
                    if task.status == "running" {
                        let _ = self.storage.update_compaction_task_status(task.id, "pending");
                    }
                }
            }
            let waiting: Vec<u64> = lock(&conv.inner.waiters).keys().copied().collect();
            conv.release_waiters(&waiting);
            let _ = conv.inner.notifier.send(());
        }
        let _ = self.storage.reclaim_pages();
        Ok(())
    }
}

#[cfg(test)]
mod electron_migration_tests {
    use super::*;

    #[test]
    fn electron_session_sqlite_is_refused_by_open_file_and_migrated_by_open_file_migrating() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE durable_metadata (singleton INTEGER PRIMARY KEY, next_id TEXT NOT NULL, next_seq INTEGER NOT NULL);
                 INSERT INTO durable_metadata (singleton, next_id, next_seq) VALUES (1, '5', 2);
                 CREATE TABLE conversations (id INTEGER PRIMARY KEY, owner_conversation_id INTEGER, owner_task_id INTEGER, record TEXT NOT NULL);
                 INSERT INTO conversations (id, record) VALUES (1, '{\"agent\":{\"model\":{\"provider\":\"faux\",\"modelId\":\"m1\"}},\"createdAt\":100}');
                 CREATE TABLE entries (id INTEGER PRIMARY KEY, conversation_id INTEGER NOT NULL, kind TEXT NOT NULL, head INTEGER, record TEXT NOT NULL);
                 INSERT INTO entries (id, conversation_id, kind, head, record) VALUES (1, 1, 'pi.user', NULL, '{\"model\":[{\"role\":\"user\",\"content\":\"hello from electron\"}],\"createdAt\":101}');
                 CREATE TABLE submissions (id INTEGER PRIMARY KEY, conversation_id INTEGER NOT NULL, request_id TEXT, status TEXT NOT NULL, record TEXT NOT NULL);
                 INSERT INTO submissions (id, conversation_id, request_id, status, record) VALUES (1, 1, 'desk-1', 'done', '{\"type\":\"input\",\"content\":\"hello from electron\",\"entry\":1,\"createdAt\":101}');",
            )
            .unwrap();
        }
        assert!(is_electron_session_sqlite(&path).unwrap());
        assert!(matches!(SqliteDurableStorage::open_file(&path), Err(DurableError::ForeignSession)));

        let migrated = SqliteDurableStorage::open_file_migrating(&path).unwrap();
        assert!(!is_electron_session_sqlite(&path).unwrap());
        assert!(path.with_extension("sqlite.electron.bak").exists());
        let entries = migrated.active_context("root", None).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, USER_ENTRY_KIND);
        let sub = migrated.submission_by_request("root", "desk-1").unwrap().unwrap();
        assert_eq!(sub.status, "done");
    }
}
