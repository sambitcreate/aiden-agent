//! Tool candidate and per-call context types shared by the runtime tools.
//!
//! These mirror the structural interfaces in `tool-adapter.ts` and `bot-tool-assembly.ts` so the
//! tool assembly (Wave H2B) and these tools speak the same shapes.

use std::sync::Arc;

use aiden_agent_core::tool::{AgentTool, AgentToolResult};
use aiden_json::Object;

use crate::durable_harness::EntryRecord;
use crate::error::{BotError, BotResult, BotSignal};

pub mod command_output;
pub(crate) mod connector_identity;
pub mod host;

/// How a crash recovery may replay a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotToolReplay {
    /// Safe to replay.
    Safe,
    /// Never replayed.
    Unsafe,
}

impl BotToolReplay {
    /// The TS string value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Unsafe => "unsafe",
        }
    }
}

/// What a bound tool may use of the conversation it runs in (`BotToolCall`).
#[derive(Clone)]
pub struct BotToolCall {
    /// Host-owned call id.
    pub call_id: String,
    /// Host-owned durable task id.
    pub task_id: Option<String>,
    /// The call's abort signal.
    pub signal: BotSignal,
    /// Whether the owning run is still active.
    pub assert_run_active: Option<Arc<dyn Fn() -> BotResult<()> + Send + Sync>>,
    /// Request ids of the inputs the calling run serves.
    pub run_request_ids: Option<Arc<dyn Fn() -> BotResult<Vec<Option<String>>> + Send + Sync>>,
    /// Stable host input identities.
    pub run_input_ids: Option<Arc<dyn Fn() -> BotResult<Vec<String>> + Send + Sync>>,
    /// Read a task memo.
    pub read_memo: Option<Arc<dyn Fn(&str) -> BotResult<Option<serde_json::Value>> + Send + Sync>>,
    /// Read or store a task memo.
    pub memo: Option<Arc<dyn Fn(&str, serde_json::Value) -> BotResult<serde_json::Value> + Send + Sync>>,
    /// Append a display entry (a card) to the calling conversation.
    pub append_entry: Option<BotCallAppend>,
    /// [`Self::append_entry`], but only the first time for this request id, also after a restart.
    pub append_entry_once: Option<BotCallAppendOnce>,
    /// The calling conversation's committed entries, as `(kind, data)`.
    pub entries: Option<BotCallEntries>,
    /// Full committed conversation entries (including `id`, `kind`, `data`, and `model`), newest-first.
    pub full_entries: Option<BotCallFullEntries>,
    /// Adds to what the call shows while it runs. Its result keeps that when the call is cut off.
    pub show_output: Option<BotCallShowOutput>,
}

/// `output(text)` of a tool call (`ToolExecutionApi.output`).
pub type BotCallShowOutput = Arc<dyn Fn(&str) + Send + Sync>;

/// `appendEntry(kind, data)` of a tool call.
pub type BotCallAppend = Arc<dyn Fn(&str, serde_json::Value) -> BotResult<()> + Send + Sync>;
/// `appendEntryOnce(requestId, kind, data)` of a tool call.
pub type BotCallAppendOnce = Arc<dyn Fn(&str, &str, serde_json::Value) -> BotResult<()> + Send + Sync>;
/// `entries()` of a tool call, as `(kind, data)`.
pub type BotCallEntries = Arc<dyn Fn() -> BotResult<Vec<(String, serde_json::Value)>> + Send + Sync>;
/// Full `entries()` of a tool call (`EntryRecord`s in descending / newest-first order).
pub type BotCallFullEntries = Arc<dyn Fn() -> BotResult<Vec<EntryRecord>> + Send + Sync>;

impl BotToolCall {
    /// A minimal call with an id and signal.
    pub fn new(call_id: impl Into<String>, signal: BotSignal) -> Self {
        Self {
            call_id: call_id.into(),
            task_id: None,
            signal,
            assert_run_active: None,
            run_request_ids: None,
            run_input_ids: None,
            read_memo: None,
            memo: None,
            append_entry: None,
            append_entry_once: None,
            entries: None,
            full_entries: None,
            show_output: None,
        }
    }

    /// Call `assertRunActive` when present.
    pub fn assert_active(&self) -> BotResult<()> {
        match &self.assert_run_active {
            Some(check) => check(),
            None => Ok(()),
        }
    }

    /// The request ids of the calling run, or an empty list when absent.
    pub fn request_ids(&self) -> BotResult<Vec<Option<String>>> {
        match &self.run_request_ids {
            Some(read) => read(),
            None => Ok(Vec::new()),
        }
    }

    /// `entries()`: the whole conversation, newest first, also what a compaction summarized away. The
    /// model's own context (`DurableConversation::all_entries`) lacks that, even the input a run answers.
    pub fn history(&self) -> BotResult<Vec<EntryRecord>> {
        let read = self.full_entries.as_ref().ok_or_else(|| BotError::new("This Bot conversation can't be read."))?;
        read()
    }

    /// The mapped input ids of the calling run.
    pub fn input_ids(&self) -> BotResult<Vec<String>> {
        match &self.run_input_ids {
            Some(read) => read(),
            None => Ok(Vec::new()),
        }
    }

    /// `readMemo(name)`.
    pub fn read_memo_value(&self, name: &str) -> BotResult<Option<serde_json::Value>> {
        match &self.read_memo {
            Some(read) => read(name),
            None => Ok(None),
        }
    }

    /// `memo(name, candidate)`: the first candidate is stored and returned on later calls.
    pub fn memo_value(&self, name: &str, candidate: serde_json::Value) -> BotResult<serde_json::Value> {
        match &self.memo {
            Some(memo) => memo(name, candidate),
            None => Ok(candidate),
        }
    }

    /// `memo(name, candidate)` requiring a memo implementation.
    pub fn require_memo(&self, name: &str, candidate: serde_json::Value) -> BotResult<serde_json::Value> {
        match &self.memo {
            Some(memo) => memo(name, candidate),
            None => Err(BotError::new("The owning Bot task memo is unavailable.")),
        }
    }
}

/// The call being checked for live approval (`BotToolCallCheck`).
#[derive(Clone, Default)]
pub struct BotToolCallCheck {
    /// Host-owned call id.
    pub call_id: String,
    /// Arguments.
    pub args: serde_json::Value,
    /// Abort signal.
    pub signal: Option<BotSignal>,
}

impl BotToolCallCheck {
    /// A call with an id, arguments and signal.
    pub fn new(call_id: impl Into<String>, args: serde_json::Value, signal: Option<BotSignal>) -> Self {
        Self { call_id: call_id.into(), args, signal }
    }
}

/// One candidate tool a Bot turn may be offered (`BotToolCandidate`).
#[derive(Clone)]
pub struct BotToolCandidate {
    /// The tool declaration and default executor.
    pub tool: Arc<dyn AgentTool>,
    /// Crash replay policy for this candidate.
    pub replay: Option<BotToolReplay>,
    /// A connection (MCP) tool: never replay-safe.
    pub mcp: bool,
    /// Build the tool for one call from the conversation it runs in.
    pub bind: Option<Arc<dyn Fn(BotToolCall) -> Arc<dyn AgentTool> + Send + Sync>>,
    /// The call waits on the person and holds no authority admission while it waits.
    pub interactive: bool,
}

impl BotToolCandidate {
    /// A candidate with no call binding.
    pub fn new(tool: Arc<dyn AgentTool>, replay: Option<BotToolReplay>) -> Self {
        Self { tool, replay, mcp: false, bind: None, interactive: false }
    }

    /// A candidate that binds per call.
    pub fn bound(
        tool: Arc<dyn AgentTool>,
        replay: Option<BotToolReplay>,
        bind: impl Fn(BotToolCall) -> Arc<dyn AgentTool> + Send + Sync + 'static,
    ) -> Self {
        Self { tool, replay, mcp: false, bind: Some(Arc::new(bind)), interactive: false }
    }

    /// Mark as interactive (waits on the person).
    pub fn interactive(mut self) -> Self {
        self.interactive = true;
        self
    }

    /// Mark as an MCP tool.
    pub fn mcp(mut self) -> Self {
        self.mcp = true;
        self
    }

    /// Bind the candidate for one call, falling back to the declared tool.
    pub fn bind_call(&self, call: BotToolCall) -> Arc<dyn AgentTool> {
        match &self.bind {
            Some(bind) => bind(call),
            None => Arc::clone(&self.tool),
        }
    }
}

/// An approval requirement or live approval from a tool source (`BotLiveApproval`).
#[derive(Clone, Default)]
pub struct BotLiveApproval {
    /// The approval requirement; `None` means no approval is needed.
    pub approval: Option<crate::bot_approvals::BotApprovalRequirement>,
    /// The action for the rules classifier.
    pub action: Option<aiden_bots::rules::classify::BotClassifiableAction>,
    /// An https page the card may open (the Bot browser's page).
    pub open: Option<BotHandoffOpen>,
    /// The browser tab identity kept on the host.
    pub browser_target: Option<aiden_browser::policies::BrowserApprovalTarget>,
    /// What a rule-made card says the call does when there is no baseline approval.
    pub summary: Option<String>,
    /// The card asks in every mode, offers no Always and covers no plan.
    pub explicit_only: bool,
}

/// An `{ url }` open link on a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHandoffOpen {
    /// The https page.
    pub url: String,
}

/// Convert a `serde_json::Value` into the `aiden_json::Value` the agent tool seam uses.
pub fn to_aiden(value: &serde_json::Value) -> aiden_json::Value {
    aiden_json::to_value(value).unwrap_or(aiden_json::Value::Null)
}

/// Convert an `aiden_json::Value` into a `serde_json::Value`.
pub fn to_serde(value: &aiden_json::Value) -> serde_json::Value {
    aiden_json::from_value_ref(value).unwrap_or(serde_json::Value::Null)
}

/// Convert agent tool arguments into a `serde_json::Value`.
pub fn arguments_to_serde(arguments: &Object) -> serde_json::Value {
    to_serde(&aiden_json::Value::Object(arguments.clone()))
}

/// Convert a JSON object value into the agent tool seam's `Object`.
pub fn to_aiden_object(value: serde_json::Value) -> Object {
    match to_aiden(&value) {
        aiden_json::Value::Object(object) => object,
        _ => Object::new(),
    }
}

/// A text-only `AgentToolResult`.
pub fn text_result(text: impl Into<String>) -> AgentToolResult {
    AgentToolResult::text(text)
}

/// An `AgentToolResult` with text and details.
pub fn details_result(text: impl Into<String>, details: serde_json::Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![aiden_pi_ai::Content::text(text)],
        details: Some(to_aiden(&details)),
        ..AgentToolResult::default()
    }
}

/// An error `AgentToolResult` (`isError: true`).
pub fn error_tool_result(text: impl Into<String>, details: serde_json::Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![aiden_pi_ai::Content::text(text)],
        details: Some(to_aiden(&details)),
        is_error: Some(true),
        ..AgentToolResult::default()
    }
}

/// Join the text parts of an `AgentToolResult`.
pub fn result_text(result: &AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|part| match part {
            aiden_pi_ai::Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// A JSON object parameter schema with no properties.
pub fn empty_object_schema() -> serde_json::Value {
    serde_json::json!({ "type": "object", "properties": {}, "additionalProperties": false })
}
