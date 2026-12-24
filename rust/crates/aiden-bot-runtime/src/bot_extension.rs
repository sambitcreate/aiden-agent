//! The `aiden-bot` durable extension (`main/services/bot-runtime/bot-extension.ts`).
//!
//! It stands between the model and every effect of a Bot turn: no model request and no tool call runs
//! for an expired or unverified Bot message, a call is checked against the Bot's current access, its
//! rules and the approval gate, and a card the person must answer keeps its identity across a restart.
//!
//! Not here yet: folder hooks, codemode, remembered approvals and the Auto judge.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_agent_runtime::codemode::{
    CodemodeExecuteFuture, CodemodeToolOutcome, PiCodemodeHost, create_pi_codemode_tool, is_pi_codemode_callable,
};
use aiden_approvals::gate::PlanCover;
use aiden_bots::file_tool_router::BOT_FILE_TOOL_NAMES;
use aiden_bots::memory::prompt::bot_memory_section_removed_from;
use aiden_bots::messages::shared::{BotMessageTurnKind, bot_message_turn_of, is_bot_message_request_id};
use aiden_bots::plans::BotPlanPermit;
use aiden_bots::rules::types::BotRule;
use aiden_browser::policies::{BrowserApprovalTarget, is_browser_tool_name};
use aiden_mcp::apps::ledger::mcp_app_capture_token;
use aiden_mcp::identity::has_mcp_agent_tool_name_shape;
use aiden_pi_ai::types::AssistantMessage;
use aiden_shared::tool_approval_scope::bot_approval_rule_key;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bot_allow_list::{BotApprovalSettlement, BotApprovalSettlementContext, BotApprovalSettlementInput};
use crate::bot_approval_tallies::{BotApprovalAnswer, BotApprovalDecision, BotApprovalSource};
use crate::bot_approvals::{
    AssertCurrent, BotAllowListRelease, BotApprovalOwner, BotApprovalRequest, BotApprovalRequirements,
    BotApprovalRuleRemember, PrepareAllowListRelease,
};
use crate::bot_call_decision::{BotCallDecision, BotCallFacts, decide_bot_call};
use crate::bot_handoffs::{BotRuleHandoffRequest, record_rule_handoff_entry};
use crate::bot_input_entry::{BOT_MESSAGE_INPUT_KIND, BOT_ROUTINE_INPUT_KIND, BotMessageInputMetadata};
use crate::bot_tool_assembly::{
    BotAssemblyApproval, BotAssemblyCall, BotAssemblyEvidence, BotAssemblyPolicyDecision, BotAssemblyTurnContext,
    BotPlanAdmit, BotPlanExecutionHooks, BotPlanPort, BotPlanStart, BotToolAssembly, canonical_json_string,
    effective_tool_replay, with_execution_hooks, with_image_references,
};
use crate::bot_tool_policy::{
    BOT_BROWSER_GATEWAY_TOOL, bot_ingress_allows_tool_with_peer, bot_ingress_refusal_with_peer,
};
use crate::contracts::{
    BotHandoffAnswer, BotHandoffKind, BotHandoffOutcome, BotHandoffResultDetails, BotHandoffRule, HandoffOpenUrl,
    handoff_skipped_text, is_bot_handoff_open_url, rule_handoff_done_block, rule_unattended_block,
};
use crate::durable_harness::{
    ASSISTANT_ENTRY_KIND, BeforeToolCallDecision, DurableConversation, DurableExtension, DurableModelProvider,
    DurableModelRequest, DurableRegistry, DurableSection, DurableTool, EntryRecord, EntryScanOrder, TOOL_INTERRUPTED,
    TOOL_RESULT_ENTRY_KIND, TOOL_STARTED_MEMO, ToolExecutionApi, ToolExecutionResult, ToolReplay,
};
use crate::error::{BotError, BotResult, BotSignal};
use crate::tools::{
    BotLiveApproval, BotToolCall, BotToolCallCheck, BotToolCandidate, to_aiden, to_aiden_object, to_serde,
};

/// Extension name installed into a Bot harness's registry.
pub const BOT_EXTENSION_NAME: &str = "aiden-bot";
/// Ordered system prompt section keys rendered by the Bot extension (`BOT_SECTION_KEYS`).
pub const BOT_SECTION_KEYS: [&str; 5] =
    ["aiden-base", "aiden-persona", "aiden-authority", "aiden-guidance", "aiden-memory"];
/// Memory section key evaluated before every model request (`MEMORY_SECTION_KEY`).
pub const MEMORY_SECTION_KEY: &str = "aiden-memory";
/// Tool name whose presence controls whether memory guidance is offered.
const MEMORY_TOOL_NAME: &str = "bot_memory";
/// Maximum number of per-input prompt tails kept in memory (`MAX_PROMPT_TAILS`).
const MAX_PROMPT_TAILS: usize = 256;
/// Durable memo key storing a tool call's execution id.
pub const BOT_EXECUTION_ID_MEMO: &str = "aiden.execution.id";
/// The settled result of one call a script made.
const NESTED_RESULT_MEMO: &str = "aiden.nested.result";
/// Durable entry kind storing host-assigned unnamed input identities.
pub const BOT_INPUT_IDENTITY_ENTRY: &str = "aiden.bot-input-identity";
/// The card a rule opened for this call.
const APPROVAL_MEMO: &str = "aiden.approval";
/// The person's answer to it, applied as answered whatever the rules say later.
const HANDOFF_ANSWER_MEMO: &str = "aiden.handoff.answer";
/// A PreToolUse hook's answer for this call.
const PRE_TOOL_HOOK_MEMO: &str = "aiden.hook.pre";
/// The wait a hook's ask opened for this call.
const HOOK_ASK_MEMO: &str = "aiden.hook.ask";
/// The person allowed this call on a hook's card.
const HOOK_ASK_ALLOWED_MEMO: &str = "aiden.hook.ask.allowed";
/// A PostToolUse hook's additions for this call.
const POST_TOOL_HOOK_MEMO: &str = "aiden.hook.post";
/// Nested codemode execution marker.
const NESTED_EXECUTION_MEMO: &str = "aiden.execution.nested";
/// Execution approval marker.
const EXECUTION_APPROVAL_MEMO: &str = "aiden.execution.approval";
/// How often a call is decided again because its card went stale while it waited.
const MAX_DECISIONS: usize = 4;
/// Runs whose declined actions are remembered.
const DECLINED_RUNS_KEPT: usize = 64;

const NO_INPUT: &str = "This tool is not available without an active input.";
const EXPIRED: &str = "This Bot message expired. No further actions can run.";
const NOBODY_APPROVED: &str = "The approval window expired. Nobody approved this action.";
const DECLINED: &str = "The person declined this action.";

/// Tool name of Pi Durable's codemode tool (`BOT_CODEMODE_TOOL_NAME`).
pub const BOT_CODEMODE_TOOL_NAME: &str = "codemode";
/// Lookups a codemode script may call besides file and connection tools.
const BOT_SCRIPT_LOOKUPS: &[&str] = &["web_search", "bot_recall"];

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Whether a codemode script may invoke `tool_name`. Everything not listed is called directly, where the
/// person can see its card.
pub fn bot_script_may_call(tool_name: &str) -> Result<(), String> {
    if BOT_SCRIPT_LOOKUPS.contains(&tool_name)
        || BOT_FILE_TOOL_NAMES.contains(&tool_name)
        || has_mcp_agent_tool_name_shape(tool_name)
    {
        return Ok(());
    }
    Err(format!("Tool '{tool_name}' can only be called directly by the model, not from inside codemode."))
}

/// Stable host-assigned UUID per unnamed input, persisted in `aiden.bot-input-identity`.
pub fn resolve_unnamed_input_identity(
    conversation: &DurableConversation,
    submission_id: &str,
) -> Result<String, String> {
    let key = format!("sub:{submission_id}");
    if let Some(existing) = conversation.read_doc(BOT_INPUT_IDENTITY_ENTRY, &key).map_err(|e| e.to_string())?
        && let Some(id) = existing.as_str()
        && !id.is_empty()
    {
        return Ok(id.to_owned());
    }
    let fresh = uuid::Uuid::new_v4().to_string();
    conversation.write_doc(BOT_INPUT_IDENTITY_ENTRY, &key, &json!(fresh)).map_err(|e| e.to_string())?;
    Ok(fresh)
}

/// A card asking the person to allow one call.
#[derive(Clone)]
pub struct BotExtensionApprovalPrompt {
    /// The tool.
    pub tool_name: String,
    /// The provider's call id.
    pub call_id: String,
    /// The card's words.
    pub summary: String,
    /// The card's identity: the same question keeps it across a restart, a changed one gets another.
    pub wait_id: String,
    /// What exactly is being allowed.
    pub authorization_fingerprint: String,
    /// The rule that made the card.
    pub rule: Option<BotHandoffRule>,
    /// The run and inputs the card answers for.
    pub owner: BotApprovalOwner,
    /// Aborted when the turn stops.
    pub signal: BotSignal,
}

/// One call to check against the Bot's access as it is now.
#[derive(Debug, Clone)]
pub struct BotToolPolicyCall {
    /// The tool.
    pub tool_name: String,
    /// Its arguments.
    pub arguments: Value,
    /// Requests the run answers.
    pub request_ids: Vec<Option<String>>,
}

/// Admits a call against the Bot's current access and the run's ingress. `Ok(Some(summary))` means the
/// call always needs the person's OK; `Err` carries the refusal the model reads.
pub type BotToolPolicyChecker =
    Arc<dyn Fn(BotToolPolicyCall) -> BoxFuture<Result<Option<String>, String>> + Send + Sync>;

/// The live approval and classification facts of one tool call.
pub type LiveApprovalResolver =
    Arc<dyn Fn(String, BotToolCallCheck) -> BoxFuture<Result<Option<BotLiveApproval>, String>> + Send + Sync>;

/// Asks the person about a tool call. The decision must name the prompt's wait id and fingerprint.
pub type ExtensionApproveFn =
    Arc<dyn Fn(BotExtensionApprovalPrompt) -> BoxFuture<Result<BotApprovalDecision, String>> + Send + Sync>;

/// Opens a rule's hand-off card and waits for the person's answer.
pub type ExtensionHandoffFn =
    Arc<dyn Fn(BotRuleHandoffRequest) -> BoxFuture<Result<BotHandoffAnswer, String>> + Send + Sync>;

/// Whether an approved plan covers this call, which reserves one use of it. The ids are the run's host
/// input identities, so a plan approved for an unnamed input still names its run.
pub type ExtensionPlanCoverFn =
    Arc<dyn Fn(String, Value, Vec<Option<String>>) -> BoxFuture<Result<bool, String>> + Send + Sync>;

/// Resolves the Bot's fixed-per-refresh system sections (`[base, persona, authority, guidance]`)
/// for the currently offered tool names.
pub type ExtensionSystemSectionsFn = Arc<dyn Fn(&[String]) -> BoxFuture<Result<Vec<String>, String>> + Send + Sync>;

/// Resolves the Bot's memory section before every request (`memory_offered` follows declaration).
pub type ExtensionMemorySectionFn = Arc<dyn Fn(bool) -> BoxFuture<Result<String, String>> + Send + Sync>;

/// Resolves the per-input prompt tail appended to the newest user message (open work, memory edits).
pub type ExtensionPromptTailFn = Arc<dyn Fn(&[String]) -> BoxFuture<Result<String, String>> + Send + Sync>;

/// Configuration for [`install_bot_extension`].
#[derive(Clone)]
pub struct BotExtensionConfig {
    /// Owning Bot id.
    pub bot_id: String,
    /// Named on a hand-off card.
    pub bot_name: Option<String>,
    /// Nobody can answer a card in this session, whatever started the turn.
    pub unattended: bool,
    /// Withhold `browser_*` until `browser` answered.
    pub disclose_browser_tools: bool,
    /// Checks the Bot's current access on every call, and again after a card was answered.
    pub check_policy: BotToolPolicyChecker,
    /// The Bot's rules. `Err` refuses the call.
    pub rules: Arc<dyn Fn() -> Result<Vec<BotRule>, String> + Send + Sync>,
    /// What the call does right now (e.g. `BotBrowser::approval_for`, `bot_computer_action`).
    pub live_approval: LiveApprovalResolver,
    /// Plan coverage (`BotPlans::cover`).
    pub plan_cover: Option<ExtensionPlanCoverFn>,
    /// Approval cards. Without one, a call that needs the person is refused.
    pub approve: Option<ExtensionApproveFn>,
    /// Hand-off cards. Without one, a rule hand-off is refused with what the person needs to do.
    pub request_handoff: Option<ExtensionHandoffFn>,
    /// System prompt sections (`[base, persona, authority, guidance]`), refreshed on `refresh()`.
    pub system_sections: Option<ExtensionSystemSectionsFn>,
    /// Memory section evaluated before every request.
    pub memory_section: Option<ExtensionMemorySectionFn>,
    /// Per-input prompt tail appended to the newest user message.
    pub prompt_tail: Option<ExtensionPromptTailFn>,
    /// Clock (ms).
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

impl BotExtensionConfig {
    /// A configuration with no rules, no plans and nobody to ask.
    pub fn new(
        bot_id: impl Into<String>,
        check_policy: BotToolPolicyChecker,
        live_approval: LiveApprovalResolver,
    ) -> Self {
        Self {
            bot_id: bot_id.into(),
            bot_name: None,
            unattended: false,
            disclose_browser_tools: false,
            check_policy,
            rules: Arc::new(|| Ok(Vec::new())),
            live_approval,
            plan_cover: None,
            approve: None,
            request_handoff: None,
            system_sections: None,
            memory_section: None,
            prompt_tail: None,
            now: None,
        }
    }
}

/// One input the run answers, as committed.
#[derive(Debug, Clone, PartialEq)]
struct RunInput {
    submission_id: u64,
    entry_id: Option<u64>,
    request_id: Option<String>,
    /// The Bot message this is, if it is one; `Err` when its provenance cannot be verified.
    message: Result<Option<BotMessageInputMetadata>, ()>,
}

/// A Bot message's committed metadata, when it is complete and names the same exchange.
fn message_metadata(request_id: Option<&str>, data: Option<&Value>) -> Option<BotMessageInputMetadata> {
    let metadata: BotMessageInputMetadata = serde_json::from_value(data?.clone()).ok()?;
    let named = [&metadata.bot_id, &metadata.bot_name, &metadata.delivery_id, &metadata.text];
    if named.iter().any(|text| text.is_empty()) {
        return None;
    }
    let matches = match bot_message_turn_of(request_id) {
        BotMessageTurnKind::Message { from_bot_id, delivery_id, .. } => {
            metadata.kind == "request" && delivery_id == metadata.delivery_id && from_bot_id == metadata.bot_id
        }
        BotMessageTurnKind::Reply { delivery_id } => metadata.kind == "reply" && delivery_id == metadata.delivery_id,
        _ => false,
    };
    (matches && i64::try_from(metadata.deadline).is_ok()).then_some(metadata)
}

fn run_inputs(conversation: &DurableConversation) -> Result<Vec<RunInput>, String> {
    let read = |id| {
        let record = conversation.submission_by_id(id)?;
        let Some(record) = record else { return Ok(None) };
        let entry_id = record.entry;
        let entry = record.entry.map(|entry| conversation.entry_by_id(entry)).transpose()?.flatten();
        let request_id = record.request_id;
        let is_message = entry.as_ref().is_some_and(|entry| entry.kind == BOT_MESSAGE_INPUT_KIND);
        let message = if is_message || is_bot_message_request_id(request_id.as_deref()) {
            let data = entry.filter(|_| is_message).and_then(|entry| entry.data);
            message_metadata(request_id.as_deref(), data.as_ref()).map(Some).ok_or(())
        } else {
            Ok(None)
        };
        Ok(Some(RunInput { submission_id: id, entry_id, request_id, message }))
    };
    let inputs: Result<Option<Vec<_>>, crate::durable_harness::DurableError> =
        conversation.running_inputs().into_iter().map(read).collect();
    // A run whose inputs cannot all be read has no owner, and nothing runs for it.
    Ok(inputs.map_err(|error| error.to_string())?.unwrap_or_default())
}

/// The inputs as a card or a stored approval names them.
fn approval_owner(owner: &[RunInput]) -> BotApprovalOwner {
    let inputs = owner.iter().map(|input| {
        let mut value = json!({ "submissionId": input.submission_id.to_string() });
        if let Some(entry) = input.entry_id {
            value["entryId"] = json!(entry.to_string());
        }
        if let Some(request_id) = &input.request_id {
            value["requestId"] = json!(request_id);
        }
        match &input.message {
            Ok(Some(message)) => value["botMessage"] = json!(message),
            Ok(None) => {}
            Err(()) => value["invalidBotInput"] = json!(true),
        }
        value
    });
    let run_id = owner.first().map(|input| input.submission_id.to_string()).unwrap_or_default();
    BotApprovalOwner { run_id, inputs: inputs.collect() }
}

fn entries_disclosed_browser(entries: &[EntryRecord]) -> bool {
    entries.iter().any(|entry| {
        entry.kind == TOOL_RESULT_ENTRY_KIND
            && entry.model.iter().any(|msg| {
                msg.get("role").and_then(Value::as_str) == Some("toolResult")
                    && msg.get("toolName").and_then(Value::as_str) == Some(BOT_BROWSER_GATEWAY_TOOL)
                    && msg.get("isError").and_then(Value::as_bool) != Some(true)
            })
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandoffAnswerMemo {
    outcome: String,
    note: Option<String>,
    summary: String,
    action: String,
    rule_id: String,
    rule_label: String,
}

impl HandoffAnswerMemo {
    fn done(&self) -> bool {
        self.outcome == BotHandoffOutcome::Done.as_str()
    }

    /// What the model reads: the call itself never runs.
    fn block(&self) -> String {
        if self.done() {
            rule_handoff_done_block(&self.summary, self.note.as_deref())
        } else {
            handoff_skipped_text(&self.action, self.note.as_deref())
        }
    }
}

/// Actions the person declined, per run: never asked again while that run lasts.
#[derive(Default)]
struct DeclinedActions(VecDeque<(String, HashSet<String>)>);

impl DeclinedActions {
    fn contains(&self, run: &str, action: &str) -> bool {
        self.0.iter().any(|(id, actions)| id == run && actions.contains(action))
    }

    fn insert(&mut self, run: &str, action: String) {
        let known = self.0.iter().position(|(id, _)| id == run).and_then(|at| self.0.remove(at));
        let (run, mut actions) = known.unwrap_or_else(|| (run.to_owned(), HashSet::new()));
        actions.insert(action);
        self.0.push_back((run, actions));
        while self.0.len() > DECLINED_RUNS_KEPT {
            self.0.pop_front();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Extension {
    config: BotExtensionConfig,
    declined: Mutex<DeclinedActions>,
    sections: Mutex<Option<Vec<String>>>,
    prompt_tails: Mutex<VecDeque<(String, String)>>,
    registry: DurableRegistry,
}

/// Handle returned by [`install_bot_extension_with_handle`] for refreshing sections and tools.
#[derive(Clone)]
pub struct BotExtensionHandle {
    extension: Arc<Extension>,
}

impl BotExtensionHandle {
    /// Re-read the Bot's fixed-per-refresh system sections (`base`, `persona`, `authority`, `guidance`)
    /// using the currently registered tool names so the next turn uses current sections.
    pub async fn refresh(&self) -> Result<(), String> {
        let Some(resolver) = &self.extension.config.system_sections else {
            return Ok(());
        };
        let tool_names = self.extension.registry.tool_names();
        let next = resolver(&tool_names).await?;
        let fixed_count = BOT_SECTION_KEYS.len() - 1;
        *lock(&self.extension.sections) = Some(next.into_iter().take(fixed_count).collect());
        Ok(())
    }
}

/// Stable hash key for a user message (`promptTailKey`).
fn prompt_tail_key(message: &Value) -> Option<String> {
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return None;
    }
    let mut hasher = Sha256::new();
    match message.get("timestamp") {
        Some(Value::Number(n)) => hasher.update(n.to_string().as_bytes()),
        Some(Value::String(s)) => hasher.update(s.as_bytes()),
        _ => {}
    }
    hasher.update(b"\0");
    match message.get("content") {
        Some(Value::String(s)) => hasher.update(s.as_bytes()),
        Some(Value::Array(blocks)) => {
            for block in blocks {
                if block.get("type").and_then(Value::as_str) == Some("text") {
                    hasher.update(b"t");
                    hasher.update(block.get("text").and_then(Value::as_str).unwrap_or("").as_bytes());
                } else {
                    hasher.update(b"i");
                    hasher.update(block.get("mimeType").and_then(Value::as_str).unwrap_or("").as_bytes());
                    hasher.update(b":");
                    let len = block.get("data").and_then(Value::as_str).map_or(0, str::len);
                    hasher.update(len.to_string().as_bytes());
                }
                hasher.update(b"\0");
            }
        }
        _ => {}
    }
    let digest = hasher.finalize();
    Some(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Append `text` as its own text block on a user message (`withAppendedText`).
fn with_appended_text(mut message: Value, text: &str) -> Value {
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return message;
    }
    let mut blocks = match message.get("content") {
        Some(Value::String(s)) => vec![json!({ "type": "text", "text": s })],
        Some(Value::Array(arr)) => arr.clone(),
        _ => Vec::new(),
    };
    blocks.push(json!({ "type": "text", "text": text }));
    if let Some(obj) = message.as_object_mut() {
        obj.insert("content".to_owned(), Value::Array(blocks));
    }
    message
}

/// Earlier system messages without a memory section a later one no longer shows an entry of
/// (`withoutRemovedMemory`). Additions alone keep every earlier system message untouched.
pub fn without_removed_memory(mut messages: Vec<Value>) -> Vec<Value> {
    let latest = messages.iter().rposition(|message| {
        message.get("role").and_then(Value::as_str) == Some("system")
            && message.get("sections").and_then(Value::as_object).is_some_and(|s| s.contains_key(MEMORY_SECTION_KEY))
    });
    let Some(latest) = latest else {
        return messages;
    };
    if latest == 0 {
        return messages;
    }
    let current = messages[latest]
        .get("sections")
        .and_then(Value::as_object)
        .and_then(|s| s.get(MEMORY_SECTION_KEY))
        .and_then(Value::as_str)
        .map(str::to_owned);
    for message in &mut messages[..latest] {
        if message.get("role").and_then(Value::as_str) != Some("system") {
            continue;
        }
        let should_drop = message
            .get("sections")
            .and_then(Value::as_object)
            .and_then(|s| s.get(MEMORY_SECTION_KEY))
            .and_then(Value::as_str)
            .is_some_and(|earlier| bot_memory_section_removed_from(earlier, current.as_deref()));
        if should_drop && let Some(sections) = message.get_mut("sections").and_then(Value::as_object_mut) {
            sections.remove(MEMORY_SECTION_KEY);
        }
    }
    messages
}

/// One tool call being authorized.
struct Call {
    conversation: DurableConversation,
    api: ToolExecutionApi,
    call_id: String,
    tool_name: String,
    arguments: Value,
    signal: BotSignal,
    owner: Vec<RunInput>,
    request_ids: Vec<Option<String>>,
}

impl Extension {
    fn now(&self) -> i64 {
        match &self.config.now {
            Some(now) => now(),
            None => aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()),
        }
    }

    fn expired(&self, owner: &[RunInput]) -> bool {
        let now = self.now();
        let past = |message: &BotMessageInputMetadata| i64::try_from(message.deadline).map_or(true, |at| at <= now);
        owner.iter().any(|input| input.message.as_ref().map_or(true, |message| message.as_ref().is_some_and(past)))
    }

    /// The run still serves exactly the inputs it did, none of them expired.
    fn assert_live(&self, call: &Call) -> Result<(), String> {
        let owner = run_inputs(&call.conversation)?;
        if owner.is_empty() {
            return Err(NO_INPUT.to_owned());
        }
        if self.expired(&owner) {
            return Err(EXPIRED.to_owned());
        }
        if owner != call.owner {
            return Err("This tool's owning inputs changed. Ask again.".to_owned());
        }
        call.signal.check().map_err(|error| error.to_string())
    }

    /// Decide the call on the Bot's access, its rules and the page or screen as they are now.
    async fn decide(&self, call: &Call, plan: bool) -> Result<(BotCallDecision, Option<BotLiveApproval>), String> {
        let policy = BotToolPolicyCall {
            tool_name: call.tool_name.clone(),
            arguments: call.arguments.clone(),
            request_ids: call.request_ids.clone(),
        };
        let required = (self.config.check_policy)(policy).await?;
        let check = BotToolCallCheck::new(call.call_id.clone(), call.arguments.clone(), Some(call.signal.clone()));
        let live = (self.config.live_approval)(call.tool_name.clone(), check).await?;
        let rules = (self.config.rules)()?;
        let approval = live.as_ref().and_then(|live| live.approval.as_ref()).map(|approval| approval.summary.clone());
        let approval = approval.or(required);
        let mut facts = BotCallFacts {
            approval: approval.as_deref(),
            summary: live.as_ref().and_then(|live| live.summary.as_deref()),
            action: live.as_ref().and_then(|live| live.action.as_ref()),
            explicit_only: live.as_ref().is_some_and(|live| live.explicit_only),
            rules: &rules,
            unattended: self.config.unattended,
            bot_name: self.config.bot_name.as_deref(),
            plan: (plan && self.config.plan_cover.is_some()).then_some(None),
            ..BotCallFacts::new(&call.tool_name, &call.arguments, &call.request_ids)
        };
        let mut decision = decide_bot_call(&facts);
        if decision == BotCallDecision::AskPlan
            && let Some(cover) = &self.config.plan_cover
        {
            // A plan that can't be read covers nothing: the card is shown.
            let ids = call.api.run_input_ids().into_iter().map(Some).collect();
            let covered = cover(call.tool_name.clone(), call.arguments.clone(), ids).await;
            let covered = if covered == Ok(true) { PlanCover::Covered } else { PlanCover::NotCovered };
            facts.plan = Some(Some(covered));
            decision = decide_bot_call(&facts);
        }
        Ok((decision, live))
    }

    /// Exactly what a card allows: another page, amount, rule or input is another question.
    fn fingerprint(
        call: &Call,
        summary: &str,
        rule: Option<&BotHandoffRule>,
        live: Option<&BotLiveApproval>,
    ) -> String {
        let identity = json!({
            "task": call.api.task_id,
            "tool": call.tool_name,
            "arguments": call.arguments,
            "inputs": call.owner.iter().map(|input| input.submission_id).collect::<Vec<_>>(),
            "summary": summary,
            "rule": rule.map(|rule| [rule.id.as_str(), rule.label.as_str()]),
            "page": live.and_then(|live| live.browser_target.as_ref()).map(|target| format!("{target:?}")),
        });
        Sha256::digest(canonical_json_string(&identity)).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The card's identity, minted once per question and kept in the call's durable memo. `false` when the
    /// card was first made for another page.
    fn wait_id(call: &Call, memo: &str, kind: &str, page: Option<&Value>) -> Result<(String, bool), String> {
        let mut candidate = json!({ "waitId": crate::error::random_uuid(), "toolCallId": call.call_id, "kind": kind });
        if let Some(page) = page {
            candidate["browserDocument"] = page.clone();
        }
        let saved = call.api.memo(memo, candidate).map_err(|error| error.to_string())?;
        let wait_id = saved["waitId"].as_str().ok_or_else(|| "This approval could not be read.".to_owned())?;
        Ok((wait_id.to_owned(), saved.get("browserDocument") == page))
    }

    /// `Ok(())` runs the call; `Err` is the refusal the model reads.
    async fn authorize(&self, call: &Call) -> Result<(), String> {
        if call.owner.is_empty() {
            return Err(NO_INPUT.to_owned());
        }
        if self.expired(&call.owner) {
            return Err(EXPIRED.to_owned());
        }
        call.api.memo(BOT_EXECUTION_ID_MEMO, json!(crate::error::random_uuid())).map_err(|error| error.to_string())?;
        // The person already did, or skipped, this step: deciding again could run what they did.
        if let Some(answered) = call.api.read_memo(HANDOFF_ANSWER_MEMO).map_err(|error| error.to_string())? {
            let answered: HandoffAnswerMemo = serde_json::from_value(answered).map_err(|error| error.to_string())?;
            return Err(Self::apply_handoff(call, &answered));
        }
        let run = format!("{:?}", call.owner.iter().map(|input| input.submission_id).collect::<Vec<_>>());
        for attempt in 0..MAX_DECISIONS {
            // A plan is asked once: every cover reserves a use.
            let (decision, live) = self.decide(call, attempt == 0).await?;
            self.assert_live(call)?;
            let (summary, rule) = match decision {
                BotCallDecision::Allow => return Self::bind(live.as_ref()),
                BotCallDecision::Block(reason) => return Err(reason),
                BotCallDecision::AskPlan => return Err("This plan no longer permits the action.".to_owned()),
                BotCallDecision::HandOff { rule, summary, action, why } => {
                    return Err(self.hand_off(call, live, rule, summary, action, why).await?);
                }
                BotCallDecision::Ask { summary, rule } => (summary, rule),
            };
            let Some(approve) = &self.config.approve else {
                return Err("Approval is unavailable for this turn.".to_owned());
            };
            let declined = canonical_json_string(&json!([call.tool_name, summary, call.arguments]));
            if self.declined.lock().unwrap_or_else(PoisonError::into_inner).contains(&run, &declined) {
                return Err(DECLINED.to_owned());
            }
            let fingerprint = Self::fingerprint(call, &summary, rule.as_ref(), live.as_ref());
            let memo = format!("{APPROVAL_MEMO}.attempt:{fingerprint}");
            let (wait_id, _) = Self::wait_id(call, &memo, "approval", None)?;
            let answer = approve(BotExtensionApprovalPrompt {
                tool_name: call.tool_name.clone(),
                call_id: call.call_id.clone(),
                summary,
                wait_id: wait_id.clone(),
                authorization_fingerprint: fingerprint.clone(),
                rule,
                owner: approval_owner(&call.owner),
                signal: call.signal.clone(),
            })
            .await?;
            if answer.id != wait_id || answer.authorization_fingerprint != fingerprint {
                return Err("This approval decision belongs to another authorization attempt.".to_owned());
            }
            // The card held the call, perhaps for hours. It answers only the question it asked.
            if self.expired(&run_inputs(&call.conversation)?) {
                return Err("This Bot message expired. The approval window ended.".to_owned());
            }
            if answer.answer == BotApprovalAnswer::Deny {
                return Err(match answer.source {
                    BotApprovalSource::Person => {
                        self.declined.lock().unwrap_or_else(PoisonError::into_inner).insert(&run, declined);
                        DECLINED.to_owned()
                    }
                    BotApprovalSource::Expiry => NOBODY_APPROVED.to_owned(),
                    BotApprovalSource::AllowList => "This action was not approved.".to_owned(),
                });
            }
            self.assert_live(call)?;
            let (current, live) = self.decide(call, false).await?;
            match current {
                BotCallDecision::Ask { summary, rule }
                    if Self::fingerprint(call, &summary, rule.as_ref(), live.as_ref()) == fingerprint =>
                {
                    Self::bind(live.as_ref())?;
                    return self.assert_live(call);
                }
                BotCallDecision::Block(reason) => return Err(reason),
                _ => {}
            }
        }
        Err("This action's approval requirements kept changing. Ask again.".to_owned())
    }

    /// Tie the approval to the exact page or element it was for.
    fn bind(live: Option<&BotLiveApproval>) -> Result<(), String> {
        match live.and_then(|live| live.approval.as_ref()).and_then(|approval| approval.on_allow.as_ref()) {
            Some(on_allow) => on_allow().map_err(|error| error.to_string()),
            None => Ok(()),
        }
    }

    /// Write what the person did to the transcript, once per call, and say it. The call never runs.
    fn apply_handoff(call: &Call, answered: &HandoffAnswerMemo) -> String {
        let outcome = if answered.done() { BotHandoffOutcome::Done } else { BotHandoffOutcome::Skipped };
        // The model must still read what the person did; the row is only the transcript's copy.
        let _ = record_rule_handoff_entry(
            &call.conversation,
            &BotHandoffResultDetails {
                kind: BotHandoffKind::Action,
                outcome,
                action: answered.action.clone(),
                note: answered.note.clone(),
                origin: None,
                tool_call_id: Some(call.call_id.clone()),
                rule: Some(BotHandoffRule { id: answered.rule_id.clone(), label: answered.rule_label.clone() }),
            },
        );
        answered.block()
    }

    /// Open the rule's card and say what the person did. The call never runs.
    async fn hand_off(
        &self,
        call: &Call,
        live: Option<BotLiveApproval>,
        rule: BotHandoffRule,
        summary: String,
        action: String,
        why: String,
    ) -> Result<String, String> {
        let Some(request_handoff) = &self.config.request_handoff else { return Ok(rule_unattended_block(&rule.label)) };
        let live = live.unwrap_or_default();
        // A resumed call can find another page open: the card keeps the first one.
        let page = live.browser_target.as_ref();
        let page = page.map(|page| json!([page.workspace_id, page.tab_id, page.document_revision]));
        let (wait_id, same_page) = Self::wait_id(call, APPROVAL_MEMO, "handoff", page.as_ref())?;
        let answer = request_handoff(BotRuleHandoffRequest {
            bot_id: self.config.bot_id.clone(),
            wait_id,
            tool_call_id: call.call_id.clone(),
            action: action.clone(),
            why,
            rule: rule.clone(),
            open: live
                .open
                .filter(|open| is_bot_handoff_open_url(&open.url))
                .map(|open| HandoffOpenUrl { url: open.url }),
            browser_target: live.browser_target.filter(|_| same_page),
            signal: Some(call.signal.clone()),
        })
        .await?;
        let memo = HandoffAnswerMemo {
            outcome: answer.outcome.as_str().to_owned(),
            note: answer.note,
            summary,
            action,
            rule_id: rule.id,
            rule_label: rule.label,
        };
        let memo = serde_json::to_value(&memo).map_err(|error| error.to_string())?;
        let saved = call.api.memo(HANDOFF_ANSWER_MEMO, memo).map_err(|error| error.to_string())?;
        let saved: HandoffAnswerMemo = serde_json::from_value(saved).map_err(|error| error.to_string())?;
        Ok(Self::apply_handoff(call, &saved))
    }
}

/// Install the live `aiden-bot` hooks (`before_request`, `before_tool_call`, and system sections)
/// onto `registry`, returning a [`BotExtensionHandle`] that supports `refresh()`.
pub fn install_bot_extension_with_handle(registry: &DurableRegistry, config: BotExtensionConfig) -> BotExtensionHandle {
    let extension = Arc::new(Extension {
        config,
        declined: Mutex::default(),
        sections: Mutex::new(None),
        prompt_tails: Mutex::new(VecDeque::new()),
        registry: registry.clone(),
    });
    if extension.config.system_sections.is_some() || extension.config.memory_section.is_some() {
        let mut durable_sections = Vec::with_capacity(BOT_SECTION_KEYS.len());
        for (index, &key) in BOT_SECTION_KEYS.iter().enumerate() {
            let ext = Arc::clone(&extension);
            if key == MEMORY_SECTION_KEY {
                durable_sections.push(DurableSection {
                    key: key.to_owned(),
                    resolve: Arc::new(move || {
                        let ext = Arc::clone(&ext);
                        Box::pin(async move {
                            let Some(resolver) = &ext.config.memory_section else {
                                return Ok(None);
                            };
                            let memory_offered = ext.registry.tool_names().iter().any(|name| name == MEMORY_TOOL_NAME);
                            let text = resolver(memory_offered).await?;
                            Ok(if text.is_empty() { None } else { Some(text) })
                        })
                    }),
                });
            } else {
                durable_sections.push(DurableSection {
                    key: key.to_owned(),
                    resolve: Arc::new(move || {
                        let ext = Arc::clone(&ext);
                        Box::pin(async move {
                            let cached = lock(&ext.sections).clone();
                            let list = match cached {
                                Some(list) => list,
                                None => {
                                    let Some(resolver) = &ext.config.system_sections else {
                                        return Ok(None);
                                    };
                                    let tool_names = ext.registry.tool_names();
                                    let resolved: Vec<String> = resolver(&tool_names)
                                        .await?
                                        .into_iter()
                                        .take(BOT_SECTION_KEYS.len() - 1)
                                        .collect();
                                    *lock(&ext.sections) = Some(resolved.clone());
                                    resolved
                                }
                            };
                            Ok(list.get(index).filter(|s| !s.is_empty()).cloned())
                        })
                    }),
                });
            }
        }
        registry.set_sections(durable_sections);
    }
    let requests = Arc::clone(&extension);
    registry.on_before_request(Arc::new(move |conversation: DurableConversation, mut request, entries| {
        let extension = Arc::clone(&requests);
        Box::pin(async move {
            let owner = run_inputs(&conversation)?;
            // A person who joined the turn keeps their reply; `authorize` still refuses its tools.
            let messages_only = owner
                .iter()
                .all(|input| is_bot_message_request_id(input.request_id.as_deref()) || input.message.is_err());
            if messages_only && extension.expired(&owner) {
                return Err("This Bot message expired.".to_owned());
            }
            if extension.config.disclose_browser_tools && !entries_disclosed_browser(&entries) {
                request.tool_names.retain(|name| !is_browser_tool_name(name));
            }
            request.messages = crate::durable_harness::trim_request_images(request.messages);
            request.messages = without_removed_memory(request.messages);
            if let Some(prompt_tail) = &extension.config.prompt_tail {
                let latest_key = request.messages.iter().rev().find_map(prompt_tail_key);
                if let Some(key) = latest_key {
                    let already_cached = lock(&extension.prompt_tails).iter().any(|(k, _)| k == &key);
                    if !already_cached {
                        let tail = prompt_tail(&request.tool_names).await?;
                        let mut tails = lock(&extension.prompt_tails);
                        if !tails.iter().any(|(k, _)| k == &key) {
                            tails.push_back((key, tail));
                            while tails.len() > MAX_PROMPT_TAILS {
                                tails.pop_front();
                            }
                        }
                    }
                }
                let tails_snapshot: Vec<(String, String)> = lock(&extension.prompt_tails).iter().cloned().collect();
                request.messages = request
                    .messages
                    .into_iter()
                    .map(|message| {
                        let tail = prompt_tail_key(&message)
                            .and_then(|key| tails_snapshot.iter().find(|(k, _)| k == &key).map(|(_, v)| v.as_str()));
                        match tail {
                            Some(text) if !text.is_empty() => with_appended_text(message, text),
                            _ => message,
                        }
                    })
                    .collect();
            }
            Ok(request)
        })
    }));
    let tool_ext = Arc::clone(&extension);
    registry.on_before_tool_call(Arc::new(move |conversation, tool_call, arguments, api, signal| {
        let extension = Arc::clone(&tool_ext);
        Box::pin(async move {
            let owner = run_inputs(&conversation)?;
            let call = Call {
                request_ids: owner.iter().map(|input| input.request_id.clone()).collect(),
                owner,
                conversation,
                api,
                call_id: tool_call.id,
                tool_name: tool_call.name,
                arguments,
                signal,
            };
            Ok(match extension.authorize(&call).await {
                Ok(()) => BeforeToolCallDecision::Allow,
                Err(reason) => BeforeToolCallDecision::Block(reason),
            })
        })
    }));
    BotExtensionHandle { extension }
}

/// Install the live `aiden-bot` hooks (`before_request` and `before_tool_call`) onto `registry`.
pub fn install_bot_extension(registry: &DurableRegistry, config: BotExtensionConfig) {
    let _ = install_bot_extension_with_handle(registry, config);
}

// ===========================================================================
// Rich Bot extension runtime (the full `bot-extension.ts` dep surface: hooks,
// codemode, memory/sections refresh, spending/readmission, approval settlement,
// remembered approvals, rules and the approval mode).
// ===========================================================================

/// Maximum Stop-hook continuations per run (`MAX_STOP_HOOK_CONTINUATIONS`).
pub const MAX_STOP_HOOK_CONTINUATIONS: u32 = 8;
/// Run tokens kept at once by the Stop-hook model wrapper.
const MAX_COUNTED_STOP_RUNS: usize = 64;
/// Conversations whose scanned tool names are kept.
const CONTEXT_TOOL_NAMES_KEPT: usize = 64;
/// Approval attempt ceiling.
const MAX_APPROVAL_ATTEMPTS: usize = 4;

/// Hook lifecycle events used by the Bot runtime (`HookEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BotHookEvent {
    /// Before a tool call.
    PreToolUse,
    /// After a tool call.
    PostToolUse,
    /// A user prompt was submitted.
    UserPromptSubmit,
    /// A session started.
    SessionStart,
    /// A session ended.
    SessionEnd,
    /// The Bot is stopping.
    Stop,
    /// A subagent stopped.
    SubagentStop,
    /// A notification.
    Notification,
    /// Before compaction.
    PreCompact,
    /// Worktree setup.
    WorktreeSetup,
    /// A routine ran.
    RoutineRun,
    /// A routine failed.
    RoutineFailed,
}

impl BotHookEvent {
    /// Wire string name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::SessionStart => "SessionStart",
            Self::SessionEnd => "SessionEnd",
            Self::Stop => "Stop",
            Self::SubagentStop => "SubagentStop",
            Self::Notification => "Notification",
            Self::PreCompact => "PreCompact",
            Self::WorktreeSetup => "WorktreeSetup",
            Self::RoutineRun => "RoutineRun",
            Self::RoutineFailed => "RoutineFailed",
        }
    }
}

/// Where a Bot's hooks are defined (`HookScope`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum BotHookScope {
    /// The whole app.
    Global,
    /// One Bot's own hooks.
    Bot {
        /// Bot id.
        #[serde(rename = "botId")]
        bot_id: String,
    },
}

/// Permission decision of a hook outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotHookDecision {
    /// Allow the call.
    Allow,
    /// Deny the call.
    Deny,
    /// Ask the person.
    Ask,
}

/// Combined outcome of every matching hook for one event (`HookOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotHookOutcome {
    /// Permission decision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<BotHookDecision>,
    /// The person-facing reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The fenced reason the model reads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_for_model: Option<String>,
    /// Hook context for the model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<String>,
    /// Hooks that ran.
    #[serde(default)]
    pub ran_hooks: Vec<String>,
    /// Flagged result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flagged_result: Option<bool>,
    /// Continue the turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continue_turn: Option<bool>,
    /// Stop the turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_turn: Option<bool>,
    /// Messages for the person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_messages: Option<Vec<String>>,
    /// Notices for the person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notices: Option<Vec<String>>,
}

/// Payload of one hook event (`HookPayload`).
#[derive(Debug, Clone, Default)]
pub struct BotHookPayload {
    /// Event.
    pub hook_event_name: Option<BotHookEvent>,
    /// Session id.
    pub session_id: String,
    /// Working directory.
    pub cwd: String,
    /// Claude tool spelling.
    pub tool_name: Option<String>,
    /// Aiden tool name.
    pub aiden_tool_name: Option<String>,
    /// Tool input.
    pub tool_input: Option<Value>,
    /// Tool response.
    pub tool_response: Option<Value>,
    /// Prompt text.
    pub prompt: Option<String>,
    /// Session source.
    pub source: Option<String>,
    /// Stop hook active.
    pub stop_hook_active: Option<bool>,
    /// Notification message.
    pub message: Option<String>,
    /// Compaction trigger.
    pub trigger: Option<String>,
    /// Tool call id.
    pub tool_use_id: Option<String>,
    /// Extra payload fields.
    pub extra: serde_json::Map<String, Value>,
}

impl BotHookPayload {
    /// A payload for `event`.
    pub fn new(event: BotHookEvent) -> Self {
        Self { hook_event_name: Some(event), ..Self::default() }
    }
}

/// Reporter for hook messages and notices.
pub type BotHookLinesReporter = Arc<dyn Fn(Vec<String>) + Send + Sync>;

/// Context passed to a [`BotHookDispatcher`].
#[derive(Clone)]
pub struct BotHookDispatchContext {
    /// Scopes in order.
    pub scopes: Vec<BotHookScope>,
    /// Working directory.
    pub cwd: String,
    /// Session id.
    pub session_id: String,
    /// Idempotency key.
    pub idempotency_key: Option<String>,
    /// Abort signal.
    pub signal: Option<BotSignal>,
    /// Background reporter.
    pub report_async: Option<BotHookLinesReporter>,
}

/// Dispatcher of a person's hooks (`HookDispatcher`).
#[async_trait::async_trait]
pub trait BotHookDispatcher: Send + Sync {
    /// Dispatch `event`.
    async fn dispatch(
        &self,
        event: BotHookEvent,
        payload: BotHookPayload,
        context: BotHookDispatchContext,
    ) -> Result<BotHookOutcome, String>;
    /// Whether any hook matches.
    fn has_hooks(&self, event: BotHookEvent, scopes: &[BotHookScope], tool_name: Option<&str>) -> bool;
}

/// A Bot's hook dependencies (`BotHookDeps`).
#[derive(Clone)]
pub struct BotHookDeps {
    /// The Bot's folder.
    pub cwd: Arc<dyn Fn(&str) -> BoxFuture<Result<String, String>> + Send + Sync>,
    /// Whether a run serving these requests has someone to answer a card.
    pub attended: Arc<dyn Fn(&[Option<String>]) -> bool + Send + Sync>,
    /// The process-wide dispatcher.
    pub dispatcher: Option<Arc<dyn Fn() -> Arc<dyn BotHookDispatcher> + Send + Sync>>,
    /// Hook messages and notices for the person.
    pub report: Option<Arc<dyn Fn(&str, &[String]) + Send + Sync>>,
}

fn hooks_label(outcome: &BotHookOutcome, noun: &str) -> String {
    if outcome.ran_hooks.is_empty() { format!("a {noun}") } else { format!("{noun} {}", outcome.ran_hooks.join(", ")) }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn fence_as_data(label: &str, text: &str) -> String {
    format!("<hook-data label=\"{label}\">{text}</hook-data>")
}

fn hook_notice_lines(outcome: Option<&BotHookOutcome>) -> Vec<String> {
    let Some(outcome) = outcome else { return Vec::new() };
    let mut lines = Vec::new();
    if let Some(messages) = &outcome.system_messages {
        let prefix = capitalized(&hooks_label(outcome, "hook"));
        for message in messages {
            lines.push(format!("{prefix}: {message}"));
        }
    }
    if let Some(notices) = &outcome.notices {
        lines.extend(notices.iter().cloned());
    }
    lines
}

fn hook_model_reason<'a>(outcome: &'a BotHookOutcome, fallback: &'a str) -> &'a str {
    let text = outcome.reason_for_model.as_deref().unwrap_or("").trim();
    if text.is_empty() { fallback } else { text }
}

fn hook_block_text(outcome: &BotHookOutcome) -> String {
    format!("Blocked by {}: {}", hooks_label(outcome, "hook"), hook_model_reason(outcome, "no reason given"))
}

fn hook_ask_text(outcome: &BotHookOutcome) -> String {
    let reason = outcome.reason.as_deref().unwrap_or("").trim();
    let suffix = if reason.is_empty() { "asks for your approval" } else { reason };
    format!("{}: {suffix}", capitalized(&hooks_label(outcome, "hook")))
}

fn hook_stop_continuation(outcome: Option<&BotHookOutcome>) -> Option<String> {
    let outcome = outcome?;
    if outcome.continue_turn != Some(true) || outcome.stop_turn == Some(true) {
        return None;
    }
    let instruction = outcome.reason_for_model.as_deref()?.trim();
    if instruction.is_empty() {
        return None;
    }
    Some(format!(
        "[Aiden hook] {} asked you to keep going before you finish:\n{instruction}",
        capitalized(&hooks_label(outcome, "Stop hook"))
    ))
}

fn hook_post_tool_additions(outcome: Option<&BotHookOutcome>) -> Option<String> {
    let outcome = outcome?;
    let mut additions = Vec::new();
    if outcome.flagged_result == Some(true) {
        let reason = outcome
            .reason_for_model
            .clone()
            .or_else(|| outcome.reason.as_deref().map(|reason| fence_as_data("Hook feedback", reason)));
        let mut line = format!("{} flagged this result.", capitalized(&hooks_label(outcome, "hook")));
        if let Some(reason) = reason {
            line.push('\n');
            line.push_str(&reason);
        }
        additions.push(line);
    }
    if let Some(context) = &outcome.additional_context {
        additions.push(context.clone());
    }
    if additions.is_empty() { None } else { Some(additions.join("\n\n")) }
}

fn hook_context_text(context: Option<&str>) -> Option<String> {
    let context = context?;
    if context.trim().is_empty() {
        return None;
    }
    Some(format!("[Aiden hook] Context from the person's hooks for this turn:\n\n{context}"))
}

fn hook_dispatch_failure(event: BotHookEvent, error: &str) -> Option<BotHookOutcome> {
    if event != BotHookEvent::PreToolUse {
        return None;
    }
    let reason = format!("Aiden could not run your hooks, so it blocked this tool call: {error}");
    Some(BotHookOutcome {
        decision: Some(BotHookDecision::Deny),
        reason: Some(reason.clone()),
        reason_for_model: Some(fence_as_data("Hook result", &reason)),
        notices: Some(vec![format!("{reason}.")]),
        ..BotHookOutcome::default()
    })
}

/// A host-assigned approval evidence pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeApprovalEvidence {
    /// Requirements fingerprint.
    pub requirements_fingerprint: String,
    /// Authorization fingerprint.
    pub authorization_fingerprint: String,
}

/// Async live assertion callback.
pub type BotRuntimeAssertCurrent = Arc<dyn Fn() -> BoxFuture<Result<(), String>> + Send + Sync>;
/// Async async handler without input.
pub type BotRuntimeAsyncFn = Arc<dyn Fn() -> BoxFuture<Result<(), String>> + Send + Sync>;
/// Policy check callback.
pub type BotRuntimePolicyChecker =
    Arc<dyn Fn(BotRuntimeToolCheck) -> BoxFuture<Result<BotRuntimePolicyDecision, String>> + Send + Sync>;
/// Live approval resolver (`BotLiveApproval`).
pub type BotRuntimeRequestApprovalFn =
    Arc<dyn Fn(BotApprovalRequest) -> BoxFuture<Result<BotApprovalDecision, String>> + Send + Sync>;
/// Approval settlement callback.
pub type BotRuntimeSettleApprovalFn = Arc<
    dyn Fn(
            BotApprovalSettlementInput,
            Option<BotApprovalSettlementContext>,
        ) -> BoxFuture<Result<BotApprovalSettlement, String>>
        + Send
        + Sync,
>;
/// Hand-off row recorder.
pub type BotRuntimeRecordHandoffFn =
    Arc<dyn Fn(BotRuleHandoffRecord, DurableConversation) -> BoxFuture<Result<(), String>> + Send + Sync>;
/// Readmission callback.
pub type BotRuntimeReadmitFn = Arc<dyn Fn(&str) -> BoxFuture<Result<BotReadmission, String>> + Send + Sync>;
/// Tool inventory callback.
pub type BotRuntimeCurrentToolsFn = Arc<dyn Fn() -> BoxFuture<Result<Vec<BotToolCandidate>, String>> + Send + Sync>;
/// Image input capability callback.
pub type BotRuntimeImageInputFn = Arc<dyn Fn(&str) -> BoxFuture<Result<bool, String>> + Send + Sync>;
/// Owner snapshot override (a host whose durable owner cannot be read).
pub type BotRuntimeRunOwnerReader =
    Arc<dyn Fn(&DurableConversation, &str) -> BoxFuture<Result<Option<Vec<RunInputView>>, String>> + Send + Sync>;

/// A run input as seen by a custom owner reader.
#[derive(Debug, Clone, PartialEq)]
pub struct RunInputView {
    /// Submission id.
    pub submission_id: u64,
    /// Entry id.
    pub entry_id: Option<u64>,
    /// Request id.
    pub request_id: Option<String>,
    /// Bot message metadata when valid.
    pub message: Option<BotMessageInputMetadata>,
    /// Whether the Bot metadata was invalid.
    pub invalid_bot_input: bool,
}

impl RunInputView {
    fn into_run_input(self) -> RunInput {
        let message = if self.invalid_bot_input { Err(()) } else { Ok(self.message) };
        RunInput { submission_id: self.submission_id, entry_id: self.entry_id, request_id: self.request_id, message }
    }
}

/// A host readmission answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotReadmission {
    /// Whether the Bot may run.
    pub ok: bool,
    /// Why not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl BotReadmission {
    /// Granted.
    pub fn ok() -> Self {
        Self { ok: true, reason: None }
    }

    /// Refused with a reason.
    pub fn refused(reason: impl Into<String>) -> Self {
        Self { ok: false, reason: Some(reason.into()) }
    }
}

/// Spending limits callbacks (`BotExtensionDeps["spending"]`).
#[derive(Clone)]
pub struct BotSpendingHooks {
    /// Refusal text when the Bot or routine may not spend more.
    pub refusal: Arc<dyn Fn(&str, &[Option<String>]) -> BoxFuture<Result<Option<String>, String>> + Send + Sync>,
    /// Count every response (`AssistantMessage`).
    pub record: Arc<dyn Fn(&str, &[Option<String>], &AssistantMessage) -> BoxFuture<Result<(), String>> + Send + Sync>,
}

/// A plan item that covers one call: the permit and the checks that must still hold when the effect starts.
///
/// Held in memory for the call only, never written to a memo or shown to the model.
#[derive(Clone)]
pub struct BotRuntimePlanCover {
    /// The reserved use.
    pub permit: Arc<BotPlanPermit>,
    /// The fingerprint of the operation these arguments describe now.
    pub operation: Arc<dyn Fn(&Value) -> Option<String> + Send + Sync>,
    /// Whether the rules the plan was approved under still hold.
    pub rules_current: Option<Arc<dyn Fn() -> BoxFuture<bool> + Send + Sync>>,
    /// Admits the effect under the permit. Without one nothing covered by the plan runs.
    pub port: Option<Arc<dyn BotPlanPort>>,
}

/// One requirement to ask the person (`BotApprovalRequirement`).
#[derive(Clone)]
pub struct BotRuntimeRequirement {
    /// The card's words.
    pub summary: String,
    /// The rule that made it.
    pub rule: Option<BotHandoffRule>,
    /// Remembered-approval target.
    pub remember: Option<BotApprovalRuleRemember>,
    /// Consent requirements.
    pub requirements: Option<BotApprovalRequirements>,
    /// Auto would judge this call.
    pub auto_would_judge: bool,
    /// Pre-approved (routine go-ahead, allow list, judge, exempt).
    pub preapproved: bool,
    /// The plan item that covers the call.
    pub plan: Option<BotRuntimePlanCover>,
    /// Host evidence.
    pub evidence: Option<BotRuntimeApprovalEvidence>,
    /// Runs after the person allows, before the tool executes.
    pub on_allow: Option<BotRuntimeAsyncFn>,
    /// Uses the remembered rule before running.
    pub allow_from_list: Option<Arc<dyn Fn(BotAllowListRelease) -> BoxFuture<Result<(), String>> + Send + Sync>>,
    /// Fresh ordinary-policy recheck after binding.
    pub revalidate: Option<Arc<dyn Fn() -> BoxFuture<Result<Option<BotRuntimeRequirement>, String>> + Send + Sync>>,
}

impl BotRuntimeRequirement {
    /// A plain requirement with just a summary.
    pub fn summary(summary: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            rule: None,
            remember: None,
            requirements: None,
            auto_would_judge: false,
            preapproved: false,
            plan: None,
            evidence: None,
            on_allow: None,
            allow_from_list: None,
            revalidate: None,
        }
    }
}

/// A rich policy decision (`BotPolicyDecision`).
#[allow(
    clippy::large_enum_variant,
    reason = "a decision is built once per call; boxing the requirement would only add an allocation"
)]
#[derive(Clone)]
pub enum BotRuntimePolicyDecision {
    /// Allowed, possibly with an approval requirement.
    Allow {
        /// Approval requirement, if any.
        approval: Option<BotRuntimeRequirement>,
    },
    /// Hand this call to the person.
    HandOff {
        /// The rule.
        rule: BotHandoffRule,
        /// What the call was about to do.
        summary: String,
        /// The card's title.
        action: String,
        /// The card's reason.
        why: String,
        /// An https page to open.
        open: Option<HandoffOpenUrl>,
        /// Browser tab identity.
        browser_target: Option<BrowserApprovalTarget>,
    },
    /// Refused with a reason.
    Block {
        /// The words the model reads.
        reason: String,
    },
}

impl BotRuntimePolicyDecision {
    /// Allowed with no approval.
    pub fn allow() -> Self {
        Self::Allow { approval: None }
    }

    /// Allowed with an approval requirement.
    pub fn ask(requirement: BotRuntimeRequirement) -> Self {
        Self::Allow { approval: Some(requirement) }
    }

    /// Refused with a reason.
    pub fn block(reason: impl Into<String>) -> Self {
        Self::Block { reason: reason.into() }
    }
}

/// The live facts of one call handed to a rich policy checker (`BotToolCallCheck`).
#[derive(Clone, Default)]
pub struct BotRuntimeToolCheck {
    /// The tool.
    pub tool_name: String,
    /// Host-owned call id.
    pub call_id: String,
    /// Arguments.
    pub args: Value,
    /// Abort signal.
    pub signal: Option<BotSignal>,
    /// Request ids of the run.
    pub request_ids: Vec<Option<String>>,
    /// Stable host-owned input identities.
    pub authorization_ids: Option<Vec<String>>,
    /// Owner provenance.
    pub owner: Option<BotApprovalOwner>,
    /// Execution id.
    pub execution_id: Option<String>,
    /// Host-owned durable task id.
    pub task_id: Option<String>,
    /// Skip plan coverage.
    pub skip_plan_coverage: bool,
    /// Skip allow-list matching.
    pub skip_allow_list: bool,
    /// Pure ordinary-approval evidence probe.
    pub approval_probe: bool,
    /// Whether every input of the run is an accepted routine.
    pub has_routine_inputs: Option<Arc<dyn Fn() -> BoxFuture<Result<bool, String>> + Send + Sync>>,
    /// The owner's own words in the run (`ownerRequest`).
    pub owner_request: Option<Arc<dyn Fn() -> BoxFuture<Result<Option<String>, String>> + Send + Sync>>,
    /// Every tool whose result the conversation has committed (`contextToolNames`).
    pub context_tool_names: Option<Arc<dyn Fn() -> BoxFuture<Result<Vec<String>, String>> + Send + Sync>>,
    /// Live owner fence.
    pub assert_current: Option<BotRuntimeAssertCurrent>,
}

/// A settled rule hand-off, as the host records it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotRuleHandoffRecord {
    /// The Bot.
    pub bot_id: String,
    /// Entry kind.
    pub kind: String,
    /// Outcome.
    pub outcome: String,
    /// Action.
    pub action: String,
    /// Note.
    pub note: Option<String>,
    /// Tool call id.
    pub tool_call_id: String,
    /// Rule id.
    pub rule_id: String,
    /// Rule label.
    pub rule_label: String,
}

impl BotRuleHandoffRecord {
    /// The transcript row details.
    pub fn details(&self) -> BotHandoffResultDetails {
        BotHandoffResultDetails {
            kind: BotHandoffKind::Action,
            outcome: if self.outcome == BotHandoffOutcome::Done.as_str() {
                BotHandoffOutcome::Done
            } else {
                BotHandoffOutcome::Skipped
            },
            action: self.action.clone(),
            note: self.note.clone(),
            origin: None,
            tool_call_id: Some(self.tool_call_id.clone()),
            rule: Some(BotHandoffRule { id: self.rule_id.clone(), label: self.rule_label.clone() }),
        }
    }
}

/// One page of a context tool-name scan (`ContextEntryScan`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContextToolScanPage {
    /// Entries in order.
    pub items: Vec<ContextToolEntry>,
    /// Cursor of the next page.
    pub next: Option<u64>,
}

/// One entry the tool-name scan reads.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextToolEntry {
    /// Entry id.
    pub id: u64,
    /// The model messages, as committed JSON.
    pub model: Vec<Value>,
}

/// A scan mark: the last entry read and every tool result name up to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextToolNamesMark {
    /// Last entry id read.
    pub through: Option<u64>,
    /// Tool names seen.
    pub names: Vec<String>,
}

/// `scanContextToolNames`: continue from `known` when its own entry is still there,
/// otherwise start over.
pub async fn scan_context_tool_names<F, Fut>(
    scan: F,
    known: Option<ContextToolNamesMark>,
) -> Result<ContextToolNamesMark, String>
where
    F: Fn(Option<u64>, Option<u64>) -> Fut,
    Fut: Future<Output = Result<ContextToolScanPage, String>>,
{
    let run = |mark: Option<ContextToolNamesMark>| {
        let scan = &scan;
        async move {
            let mut names: Vec<String> = Vec::new();
            if let Some(mark) = &mark {
                names.extend(mark.names.iter().cloned());
            }
            let mut through = mark.as_ref().and_then(|mark| mark.through);
            let mut cursor: Option<u64> = None;
            let mut first = true;
            loop {
                let page = scan(mark.as_ref().and_then(|mark| mark.through), cursor).await?;
                if first
                    && let Some(mark) = &mark
                    && let Some(through) = mark.through
                    && page.items.first().map(|entry| entry.id) != Some(through)
                {
                    return Ok::<Option<ContextToolNamesMark>, String>(None);
                }
                first = false;
                for entry in &page.items {
                    if let Some(mark) = &mark
                        && let Some(mark_through) = mark.through
                        && entry.id <= mark_through
                    {
                        continue;
                    }
                    for message in &entry.model {
                        if message.get("role").and_then(Value::as_str) == Some("toolResult")
                            && let Some(name) = message.get("toolName").and_then(Value::as_str)
                            && !names.iter().any(|existing| existing == name)
                        {
                            names.push(name.to_owned());
                        }
                    }
                    through = Some(entry.id);
                }
                cursor = page.next;
                if cursor.is_none() {
                    break;
                }
            }
            Ok(Some(ContextToolNamesMark { through, names }))
        }
    };
    if let Some(mark) = known.clone()
        && let Some(found) = run(Some(mark)).await?
    {
        return Ok(found);
    }
    let fresh = run(None).await?.unwrap_or(ContextToolNamesScanEmpty::empty());
    Ok(fresh)
}

struct ContextToolNamesScanEmpty;

impl ContextToolNamesScanEmpty {
    fn empty() -> ContextToolNamesMark {
        ContextToolNamesMark { through: None, names: Vec::new() }
    }
}

/// Told of a finished call that declared a connector app: the Bot, the call id, the result's details
/// and the run's request ids. It must not block; an app is extra and never fails the call.
pub type BotRuntimeToolFinishedFn = Arc<dyn Fn(&str, &str, &Value, &[Option<String>]) + Send + Sync>;

/// Rich dependencies matching `BotExtensionDeps` for production and integration hosts.
#[derive(Clone)]
pub struct BotExtensionRuntimeConfig {
    /// Owning Bot id.
    pub bot_id: String,
    /// Bot display name.
    pub bot_name: Option<String>,
    /// Nobody can answer a card.
    pub unattended: bool,
    /// Withhold `browser_*` until disclosed.
    pub disclose_browser_tools: bool,
    /// Clock (ms).
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Fixed-per-refresh sections.
    pub system_sections: Option<ExtensionSystemSectionsFn>,
    /// Memory section.
    pub memory_section: Option<ExtensionMemorySectionFn>,
    /// Per-input prompt tail.
    pub prompt_tail: Option<ExtensionPromptTailFn>,
    /// Offered tools for this refresh; absent keeps registry tools external (legacy path).
    pub current_tools: Option<BotRuntimeCurrentToolsFn>,
    /// Optional notes emitted by `load_tools` the first time a named on-demand tool is loaded.
    pub on_demand_load_notes: HashMap<String, Vec<aiden_chat_orchestration::prompt::OnDemandLoadNote>>,
    /// Whether a plan can cover a call, so every check carries the run's host input identities
    /// (`planAdmissionAvailable`).
    pub plan_coverage: bool,
    /// Policy check.
    pub check_policy: BotRuntimePolicyChecker,
    /// Turn ingress check.
    pub turn_allows: Option<Arc<dyn Fn(&str, &[Option<String>]) -> bool + Send + Sync>>,
    /// Turn refusal text.
    pub turn_refusal: Option<Arc<dyn Fn(&str, &[Option<String>]) -> String + Send + Sync>>,
    /// Approval cards.
    pub request_approval: BotRuntimeRequestApprovalFn,
    /// Approval settlement.
    pub settle_approval: Option<BotRuntimeSettleApprovalFn>,
    /// Hand-off cards.
    pub request_handoff: Option<ExtensionHandoffFn>,
    /// Hand-off row recorder.
    pub record_handoff: Option<BotRuntimeRecordHandoffFn>,
    /// Readmit on the first request.
    pub readmit: Option<BotRuntimeReadmitFn>,
    /// Image input capability.
    pub image_input: Option<BotRuntimeImageInputFn>,
    /// Spending limits.
    pub spending: Option<BotSpendingHooks>,
    /// Hooks.
    pub hooks: Option<BotHookDeps>,
    /// A finished call that declared a connector app, with the run's request ids (`toolFinished`).
    pub tool_finished: Option<BotRuntimeToolFinishedFn>,
    /// After a final reply.
    pub after_reply: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    /// Peer reply observation.
    pub peer_reply:
        Option<Arc<dyn Fn(String, AssistantMessage, String) -> BoxFuture<Result<(), String>> + Send + Sync>>,
    /// Before compaction.
    pub before_compact: Option<
        Arc<
            dyn Fn(String, String, bool, Option<DurableConversation>) -> BoxFuture<Result<Option<String>, String>>
                + Send
                + Sync,
        >,
    >,
    /// Owner snapshot reader override.
    pub run_owner_reader: Option<BotRuntimeRunOwnerReader>,
}

#[derive(Clone)]
struct RuntimeHookClient {
    bot_id: String,
    scopes: Vec<BotHookScope>,
    cwd: String,
    dispatcher: Option<Arc<dyn Fn() -> Arc<dyn BotHookDispatcher> + Send + Sync>>,
    report: Option<Arc<dyn Fn(&str, &[String]) + Send + Sync>>,
    unavailable: Option<String>,
}

impl RuntimeHookClient {
    fn dispatcher(&self) -> Arc<dyn BotHookDispatcher> {
        match &self.dispatcher {
            Some(dispatcher) => dispatcher(),
            None => Arc::new(EmptyHookDispatcher),
        }
    }

    fn has(&self, event: BotHookEvent, tool_name: Option<&str>) -> bool {
        if self.unavailable.is_some() {
            return self.dispatcher().has_hooks(event, &self.scopes, tool_name);
        }
        match &self.dispatcher {
            Some(dispatcher) => dispatcher().has_hooks(event, &self.scopes, tool_name),
            None => false,
        }
    }

    async fn dispatch(
        &self,
        event: BotHookEvent,
        mut payload: BotHookPayload,
        idempotency_key: Option<String>,
        signal: Option<BotSignal>,
    ) -> Option<BotHookOutcome> {
        let tool_name = payload.aiden_tool_name.clone();
        if !self.has(event, tool_name.as_deref()) {
            return None;
        }
        payload.hook_event_name = Some(event);
        payload.session_id = self.bot_id.clone();
        payload.cwd = self.cwd.clone();
        let result = if let Some(error) = &self.unavailable {
            Err(format!("the Bot's folder could not be read ({error})"))
        } else {
            self.dispatcher()
                .dispatch(
                    event,
                    payload,
                    BotHookDispatchContext {
                        scopes: self.scopes.clone(),
                        cwd: self.cwd.clone(),
                        session_id: self.bot_id.clone(),
                        idempotency_key,
                        signal,
                        report_async: None,
                    },
                )
                .await
        };
        let outcome = match result {
            Ok(outcome) => Some(outcome),
            Err(error) => hook_dispatch_failure(event, &error),
        };
        let lines = hook_notice_lines(outcome.as_ref());
        if !lines.is_empty()
            && let Some(report) = &self.report
        {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| report(&self.bot_id, &lines)));
        }
        outcome
    }
}

struct EmptyHookDispatcher;

#[async_trait::async_trait]
impl BotHookDispatcher for EmptyHookDispatcher {
    async fn dispatch(
        &self,
        _event: BotHookEvent,
        _payload: BotHookPayload,
        _context: BotHookDispatchContext,
    ) -> Result<BotHookOutcome, String> {
        Ok(BotHookOutcome::default())
    }

    fn has_hooks(&self, _event: BotHookEvent, _scopes: &[BotHookScope], _tool_name: Option<&str>) -> bool {
        false
    }
}

#[derive(Clone)]
struct ExecutedApproval {
    id: String,
    authorization_fingerprint: String,
    cache_key: String,
}

/// What let one tool call start, checked again right before its effect (`executionApprovals`).
#[derive(Clone)]
enum ExecutionAuthorization {
    /// Covered by the person's plan.
    Plan(BotRuntimePlanCover),
    /// Allowed on a card, for exactly these arguments.
    Approved { authorization_fingerprint: String, args_fingerprint: String },
}

type PublicationProbe = Arc<dyn Fn() -> BoxFuture<Result<(), String>> + Send + Sync>;

struct NestedContext {
    api: ToolExecutionApi,
    conversation: DurableConversation,
    signal: BotSignal,
    seq: usize,
}

struct Runtime {
    config: BotExtensionRuntimeConfig,
    registry: DurableRegistry,
    sections: Mutex<Option<Vec<String>>>,
    prompt_tails: Mutex<VecDeque<(String, String)>>,
    declined: Mutex<DeclinedActions>,
    admitted: Mutex<bool>,
    admission_failure: Mutex<Option<BotReadmission>>,
    hook_client: Mutex<Option<RuntimeHookClient>>,
    session_start: Mutex<String>,
    session_context: Mutex<Option<(String, String)>>,
    stop_continuations: Mutex<VecDeque<(String, u32)>>,
    context_marks: Mutex<HashMap<String, ContextToolNamesMark>>,
    executed_approvals: Mutex<HashMap<String, ExecutedApproval>>,
    /// Keyed by conversation and tool task.
    execution_authorizations: Mutex<HashMap<String, ExecutionAuthorization>>,
    processed_assistant: Mutex<HashSet<String>>,
    conversations: Mutex<HashMap<String, DurableConversation>>,
    nested: Mutex<HashMap<String, NestedContext>>,
    current_candidates: Mutex<Vec<BotToolCandidate>>,
    scriptable: Mutex<Vec<String>>,
    on_demand_names: Mutex<HashSet<String>>,
    on_demand_tools: Mutex<Option<aiden_chat_orchestration::prompt::OnDemandTools>>,
    withheld_tools: Mutex<HashSet<String>>,
    identity_lock: Mutex<()>,
    publication_probes: Mutex<HashMap<String, (Arc<Mutex<Option<PublicationProbe>>>, Arc<AtomicBool>)>>,
}

impl Runtime {
    fn now(&self) -> i64 {
        match &self.config.now {
            Some(now) => now(),
            None => aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()),
        }
    }

    fn remember_conversation(&self, conversation: &DurableConversation) {
        lock(&self.conversations).insert(conversation.id().to_owned(), conversation.clone());
    }

    async fn read_run_owner(
        &self,
        conversation: &DurableConversation,
        stage: &str,
    ) -> Result<Option<Vec<RunInput>>, String> {
        if let Some(reader) = &self.config.run_owner_reader {
            let views = reader(conversation, stage).await?;
            Ok(views.map(|views| views.into_iter().map(RunInputView::into_run_input).collect()))
        } else {
            Ok(Some(run_inputs(conversation)?))
        }
    }

    async fn owner(&self, conversation: &DurableConversation, stage: &str) -> Result<Vec<RunInput>, String> {
        Ok(self.read_run_owner(conversation, stage).await?.unwrap_or_default())
    }

    fn expired(&self, owner: &[RunInput]) -> bool {
        let now = self.now();
        let past = |message: &BotMessageInputMetadata| i64::try_from(message.deadline).map_or(true, |at| at <= now);
        owner.iter().any(|input| input.message.as_ref().map_or(true, |message| message.as_ref().is_some_and(past)))
    }

    async fn assert_live(&self, conversation: &DurableConversation, expected: &[RunInput]) -> Result<(), String> {
        let owner = self.owner(conversation, "tool").await?;
        if owner.is_empty() {
            return Err(NO_INPUT.to_owned());
        }
        if self.expired(&owner) {
            return Err(EXPIRED.to_owned());
        }
        if owner != expected {
            return Err("This tool's owning inputs changed. Ask again.".to_owned());
        }
        Ok(())
    }

    fn refresh_admitted(&self) -> bool {
        *lock(&self.admitted)
    }

    async fn hooks(&self) -> Option<RuntimeHookClient> {
        let deps = self.config.hooks.as_ref()?;
        if let Some(existing) = lock(&self.hook_client).clone() {
            return Some(existing);
        }
        let scopes = vec![BotHookScope::Global, BotHookScope::Bot { bot_id: self.config.bot_id.clone() }];
        let client = match (deps.cwd)(&self.config.bot_id).await {
            Ok(cwd) => {
                let client = RuntimeHookClient {
                    bot_id: self.config.bot_id.clone(),
                    scopes,
                    cwd,
                    dispatcher: deps.dispatcher.clone(),
                    report: deps.report.clone(),
                    unavailable: None,
                };
                *lock(&self.hook_client) = Some(client.clone());
                client
            }
            Err(error) => RuntimeHookClient {
                bot_id: self.config.bot_id.clone(),
                scopes,
                cwd: String::new(),
                dispatcher: deps.dispatcher.clone(),
                report: deps.report.clone(),
                unavailable: Some(error),
            },
        };
        Some(client)
    }

    async fn pre_tool_hook(
        &self,
        call: &RuntimeCall,
        request_ids: &[Option<String>],
    ) -> Result<Option<PreToolHookMemo>, String> {
        let Some(client) = self.hooks().await else { return Ok(None) };
        if let Some(stored) = call.api.read_memo(PRE_TOOL_HOOK_MEMO).map_err(|error| error.to_string())?
            && !stored.is_null()
        {
            if let Ok(memo) = serde_json::from_value::<PreToolHookMemo>(stored) {
                return Ok(Some(memo));
            }
        }
        if !client.has(BotHookEvent::PreToolUse, Some(&call.tool_name)) {
            return Ok(None);
        }
        let outcome = client
            .dispatch(
                BotHookEvent::PreToolUse,
                hook_tool_payload(&call.tool_name, &call.arguments, Some(&call.call_id)),
                Some(format!("PreToolUse:bot:{}:{}", self.config.bot_id, call.call_id)),
                Some(call.signal.clone()),
            )
            .await;
        if call.signal.aborted() {
            return Err("The turn stopped before the hook answered.".to_owned());
        }
        let mut answer = PreToolHookMemo {
            kind: "none".to_owned(),
            text: None,
            context: outcome.as_ref().and_then(|outcome| outcome.additional_context.clone()),
        };
        if let Some(outcome) = &outcome {
            if outcome.decision == Some(BotHookDecision::Deny) {
                answer =
                    PreToolHookMemo { kind: "block".to_owned(), text: Some(hook_block_text(outcome)), context: None };
            } else if outcome.decision == Some(BotHookDecision::Ask) {
                let attended = self.config.hooks.as_ref().is_some_and(|deps| (deps.attended)(request_ids));
                answer = if attended {
                    PreToolHookMemo {
                        kind: "ask".to_owned(),
                        text: Some(hook_ask_text(outcome)),
                        context: outcome.additional_context.clone(),
                    }
                } else {
                    PreToolHookMemo {
                        kind: "block".to_owned(),
                        text: Some(format!("{} No one is here to approve it on this turn.", hook_block_text(outcome))),
                        context: None,
                    }
                };
            }
        }
        let saved = call
            .api
            .memo(PRE_TOOL_HOOK_MEMO, serde_json::to_value(&answer).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
        serde_json::from_value(saved).map(Some).map_err(|error| error.to_string())
    }

    async fn hook_additions(
        &self,
        call_id: &str,
        tool_name: &str,
        arguments: &Value,
        output: &[Value],
        is_error: bool,
        api: &ToolExecutionApi,
        signal: &BotSignal,
    ) -> Option<String> {
        let client = self.hooks().await?;
        let pre_context = api
            .read_memo(PRE_TOOL_HOOK_MEMO)
            .ok()
            .flatten()
            .and_then(|value| serde_json::from_value::<PreToolHookMemo>(value).ok())
            .and_then(|memo| memo.context);
        let mut stored = api
            .read_memo(POST_TOOL_HOOK_MEMO)
            .ok()
            .flatten()
            .and_then(|value| serde_json::from_value::<HookTextMemo>(value).ok());
        if stored.is_none() && client.has(BotHookEvent::PostToolUse, Some(tool_name)) {
            let text = output
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            let mut payload = hook_tool_payload(tool_name, arguments, Some(call_id));
            payload.tool_response = Some(json!({ "content": text, "is_error": is_error }));
            let outcome = client
                .dispatch(
                    BotHookEvent::PostToolUse,
                    payload,
                    Some(format!("PostToolUse:bot:{}:{}", self.config.bot_id, call_id)),
                    Some(signal.clone()),
                )
                .await;
            let memo = HookTextMemo { text: hook_post_tool_additions(outcome.as_ref()) };
            if let Ok(saved) = api.memo(POST_TOOL_HOOK_MEMO, serde_json::to_value(&memo).unwrap_or(Value::Null)) {
                stored = serde_json::from_value(saved).ok();
            } else {
                stored = Some(memo);
            }
        }
        let mut additions = Vec::new();
        if let Some(context) = pre_context {
            additions.push(context);
        }
        if let Some(text) = stored.and_then(|memo| memo.text) {
            additions.push(text);
        }
        let additions: Vec<String> = additions.into_iter().filter(|text| !text.is_empty()).collect();
        if additions.is_empty() { None } else { Some(additions.join("\n\n")) }
    }

    async fn context_tool_names(&self, conversation: &DurableConversation) -> Result<Vec<String>, String> {
        let conv_id = conversation.id().to_owned();
        let known = lock(&self.context_marks).get(&conv_id).cloned();
        let page = conversation.entries(EntryScanOrder::Ascending, 100_000, None).map_err(|e| e.to_string())?;
        let items: Vec<ContextToolEntry> =
            page.items.into_iter().map(|entry| ContextToolEntry { id: entry.id, model: entry.model }).collect();
        let scan = |min_entry_id: Option<u64>, cursor: Option<u64>| {
            let items = items.clone();
            async move {
                let visible: Vec<ContextToolEntry> =
                    items.into_iter().filter(|entry| min_entry_id.is_none_or(|min| entry.id >= min)).collect();
                let total = visible.len();
                let from = cursor.unwrap_or(0) as usize;
                let end = (from + 500).min(total);
                let page_items = visible.get(from..end).map(<[ContextToolEntry]>::to_vec).unwrap_or_default();
                Ok(ContextToolScanPage { items: page_items, next: (end < total).then_some(end as u64) })
            }
        };
        let mark = scan_context_tool_names(scan, known).await?;
        {
            let mut marks = lock(&self.context_marks);
            com_mark(&mut marks, conv_id, mark.clone());
        }
        Ok(mark.names)
    }

    fn remember_decline(&self, run: &str, action: String) {
        lock(&self.declined).insert(run, action);
    }

    fn halt_stop_contractions(&self, run_key: &str) -> Option<u32> {
        let mut map = lock(&self.stop_continuations);
        let existing = map.iter().find(|(key, _)| key == run_key).map(|(_, count)| *count);
        match existing {
            Some(count) => Some(count),
            None => {
                map.push_back((run_key.to_owned(), 0));
                Some(0)
            }
        }
    }

    fn bump_stop_continuations(&self, run_key: &str) -> u32 {
        let mut map = lock(&self.stop_continuations);
        if let Some((_, count)) = map.iter_mut().find(|(key, _)| key == run_key) {
            *count += 1;
            let value = *count;
            return value;
        }
        map.push_back((run_key.to_owned(), 1));
        while map.len() > MAX_COUNTED_STOP_RUNS {
            map.pop_front();
        }
        1
    }

    fn clear_stop_continuations(&self, run_key: &str) {
        lock(&self.stop_continuations).retain(|(key, _)| key != run_key);
    }
}

fn com_mark(marks: &mut HashMap<String, ContextToolNamesMark>, conv_id: String, mark: ContextToolNamesMark) {
    marks.remove(&conv_id);
    marks.insert(conv_id, mark);
    while marks.len() > CONTEXT_TOOL_NAMES_KEPT {
        if let Some(first) = marks.keys().next().cloned() {
            marks.remove(&first);
        }
    }
}

/// A call being checked by the rich runtime.
#[derive(Clone)]
struct RuntimeCall {
    conversation: DurableConversation,
    api: ToolExecutionApi,
    call_id: String,
    tool_name: String,
    arguments: Value,
    signal: BotSignal,
    owner: Vec<RunInput>,
    request_ids: Vec<Option<String>>,
    nested: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreToolHookMemo {
    kind: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    context: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HookTextMemo {
    #[serde(default)]
    text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalSettlementMemo {
    id: String,
    authorization_fingerprint: String,
    result: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalAttemptMemo {
    wait_id: String,
    tool_call_id: String,
    summary: String,
    kind: String,
    rule: Option<String>,
    authorization_fingerprint: String,
}

fn hook_tool_payload(tool_name: &str, arguments: &Value, tool_use_id: Option<&str>) -> BotHookPayload {
    let mut payload = BotHookPayload::new(BotHookEvent::PreToolUse);
    payload.tool_name = Some(tool_name.to_owned());
    payload.aiden_tool_name = Some(tool_name.to_owned());
    payload.tool_input = Some(arguments.clone());
    payload.tool_use_id = tool_use_id.map(str::to_owned);
    payload
}

fn hash_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn settlement_to_value(settlement: &BotApprovalSettlement) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(hint) = &settlement.hint {
        out.insert("hint".to_owned(), Value::String(hint.clone()));
    }
    if let Some(publication) = &settlement.publication {
        out.insert(
            "publication".to_owned(),
            json!({
                "target": to_serde(&aiden_approvals::rules::bot_target_value(&publication.target)),
                "ruleId": publication.rule_id,
                "consentRevision": publication.consent_revision,
            }),
        );
    }
    Value::Object(out)
}

fn settlement_from_value(value: &Value) -> BotApprovalSettlement {
    let hint = value.get("hint").and_then(Value::as_str).map(str::to_owned);
    let publication = value.get("publication").and_then(|publication| {
        let target = publication
            .get("target")
            .and_then(|target| aiden_approvals::rules::normalize_bot_target(&to_aiden(target)))?;
        Some(BotAllowListRelease {
            target,
            rule_id: publication.get("ruleId")?.as_str()?.to_owned(),
            consent_revision: publication.get("consentRevision")?.as_str()?.to_owned(),
        })
    });
    BotApprovalSettlement { hint, publication }
}

/// The durable task of a script's `seq`th call. The top bit keeps it apart from every task of the
/// transcript, whose memos must never be read as this call's.
fn nested_task_id(parent: u64, seq: u64) -> u64 {
    (1 << 63) | (parent << 20) | seq
}

/// The settled result of a script's call, kept so a replayed script reads it instead of calling again.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NestedResultMemo {
    /// The tool and arguments it answers.
    call: String,
    is_error: bool,
    output: Vec<Value>,
    #[serde(default)]
    details: Option<Value>,
}

fn nested_error(text: impl Into<String>) -> CodemodeToolOutcome {
    CodemodeToolOutcome { result: AgentToolResult::text(text), is_error: true }
}

fn authorization_key(api: &ToolExecutionApi) -> String {
    format!("{}\u{0}{}", api.conversation_id, api.task_id)
}

fn approval_hash(value: &Value) -> String {
    hash_hex(&canonical_json_string(value))
}

fn ordinary_evidence(
    requirement: &BotRuntimeRequirement,
    execution_id: &str,
    tool_name: &str,
    args: &Value,
    owner: &BotApprovalOwner,
    request_ids: &[Option<String>],
) -> BotRuntimeApprovalEvidence {
    if let Some(evidence) = &requirement.evidence {
        return evidence.clone();
    }
    let owner_value = json!({
        "runId": owner.run_id,
        "inputs": owner.inputs,
    });
    let mut object = serde_json::Map::new();
    object.insert("version".to_owned(), json!("host-approval-v1"));
    object.insert("executionId".to_owned(), json!(execution_id));
    object.insert("toolName".to_owned(), json!(tool_name));
    object.insert("args".to_owned(), args.clone());
    object.insert("owner".to_owned(), owner_value);
    object.insert("requestIds".to_owned(), json!(request_ids));
    if let Some(rule) = &requirement.rule {
        object.insert("rule".to_owned(), json!(rule.id));
    }
    if let Some(remember) = &requirement.remember {
        object.insert("target".to_owned(), to_serde(&aiden_approvals::rules::bot_target_value(&remember.target)));
    }
    let fingerprint = approval_hash(&Value::Object(object));
    BotRuntimeApprovalEvidence { requirements_fingerprint: fingerprint.clone(), authorization_fingerprint: fingerprint }
}

fn script_handoff_block(tool_name: &str) -> String {
    format!(
        "A rule hands {tool_name} to the person. Call {tool_name} directly, not from codemode, so they get the card."
    )
}

/// Pi Durable rejects a schema-less nested call whose result is an error; the VM prelude resolves every
/// result object, so wrap `tools` to restore that rejection for scripts.
fn wrap_codemode_error_results(mut args: Value) -> Value {
    const PREAMBLE: &str = "(function(){ const raw = tools; const wrapped = Object.create(null); for (const tool of ALL_TOOLS) { const name = tool.name; const fn = raw[name]; if (typeof fn === 'function') { wrapped[name] = (...callArgs) => Promise.resolve(fn(...callArgs)).then((result) => { if (result && result.isError === true && result.structuredContent === undefined) { const text = Array.isArray(result.content) ? result.content.filter((block) => block && block.type === 'text').map((block) => block.text).join('\\n') : ''; throw new Error(text || ('Tool ' + name + ' failed')); } return result; }); } } tools = wrapped; })();\n";
    if let Some(code) = args.get("code").and_then(Value::as_str) {
        let wrapped = format!("{PREAMBLE}{code}");
        if let Some(object) = args.as_object_mut() {
            object.insert("code".to_owned(), Value::String(wrapped));
        }
    }
    args
}

fn without_tools_by(messages: Vec<Value>, withheld: impl Fn(&str) -> bool) -> Vec<Value> {
    messages
        .into_iter()
        .map(|message| {
            if message.get("role").and_then(Value::as_str) != Some("system") {
                return message;
            }
            let Some(tools) = message.get("toolsAdded").and_then(Value::as_array) else { return message };
            let kept: Vec<Value> = tools
                .iter()
                .filter(|tool| !tool.get("name").and_then(Value::as_str).is_some_and(&withheld))
                .cloned()
                .collect();
            let mut next = message;
            if let Some(object) = next.as_object_mut() {
                object.insert("toolsAdded".to_owned(), Value::Array(kept));
            }
            next
        })
        .collect()
}

/// For a request over wire `messages`: on-demand tool names that are still held back
/// (neither loaded via `load_tools` nor called directly in the transcript) (`withheldUntilLoaded`).
fn withheld_on_demand_in_values(messages: &[Value], on_demand: &HashSet<String>) -> HashSet<String> {
    let mut used = HashSet::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(parts) = message.get("content").and_then(Value::as_array) else { continue };
        for part in parts {
            if part.get("type").and_then(Value::as_str) != Some("toolCall") {
                continue;
            }
            let Some(name) = part.get("name").and_then(Value::as_str) else { continue };
            if name == aiden_chat_orchestration::prompt::LOAD_TOOLS_TOOL_NAME {
                let Some(names) = part.get("arguments").and_then(|a| a.get("names")).and_then(Value::as_array) else {
                    continue;
                };
                for entry in names {
                    if let Some(target) = entry.as_str()
                        && on_demand.contains(target)
                    {
                        used.insert(target.to_owned());
                    }
                }
            } else if on_demand.contains(name) {
                used.insert(name.to_owned());
            }
        }
    }
    on_demand.iter().filter(|name| !used.contains(*name)).cloned().collect()
}

fn tool_result_messages_from_values(messages: &[Value]) -> Vec<aiden_agent_core::AgentMessage> {
    let mut out = Vec::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("toolResult") {
            continue;
        }
        let tool_call_id = message.get("toolCallId").and_then(Value::as_str).unwrap_or_default().to_owned();
        let tool_name = message.get("toolName").and_then(Value::as_str).unwrap_or_default().to_owned();
        let is_error = message.get("isError").and_then(Value::as_bool).unwrap_or(false);
        let timestamp = message.get("timestamp").and_then(Value::as_f64).unwrap_or(0.0);
        let content: Vec<aiden_pi_ai::Content> = message
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|part| {
                if part.get("type").and_then(Value::as_str) == Some("text") {
                    part.get("text").and_then(Value::as_str).map(aiden_pi_ai::Content::text)
                } else {
                    None
                }
            })
            .collect();
        out.push(aiden_agent_core::AgentMessage::ToolResult(aiden_agent_core::AgentToolResultMessage {
            tool_call_id,
            tool_name,
            content,
            details: None,
            usage: None,
            is_error,
            duration_ms: None,
            timestamp,
        }));
    }
    out
}

impl Runtime {
    fn rnow_uuid() -> String {
        crate::error::random_uuid()
    }

    fn declined_contains(&self, run: &str, action: &str) -> bool {
        lock(&self.declined).contains(run, action)
    }

    /// The Bot's own tools, which the prompt sections describe. Not codemode: a Bot's connection tools are
    /// declared, so their guidance belongs in the prompt rather than behind a script.
    fn offered_tool_names(&self) -> Vec<String> {
        lock(&self.current_candidates).iter().map(|candidate| candidate.tool.name().to_owned()).collect()
    }

    fn installed_tool_names(&self) -> Vec<String> {
        let mut names = self.offered_tool_names();
        if !lock(&self.scriptable).is_empty()
            && !names.iter().any(|name| name == crate::bot_extension::BOT_CODEMODE_TOOL_NAME)
        {
            names.push(crate::bot_extension::BOT_CODEMODE_TOOL_NAME.to_owned());
        }
        names
    }

    fn run_input_ids_sync(
        &self,
        conversation: &DurableConversation,
        owner: &[RunInput],
    ) -> Result<Vec<String>, String> {
        if owner.is_empty() {
            return Err(NO_INPUT.to_owned());
        }
        if owner.iter().all(|input| input.request_id.is_some()) {
            return Ok(owner.iter().filter_map(|input| input.request_id.clone()).collect());
        }
        let _guard = lock(&self.identity_lock);
        let mut identities: HashMap<String, String> = HashMap::new();
        let entries = conversation.entries(EntryScanOrder::Ascending, 100_000, None).map_err(|e| e.to_string())?;
        for entry in entries.items {
            if entry.kind != BOT_INPUT_IDENTITY_ENTRY {
                continue;
            }
            let Some(data) = &entry.data else { continue };
            let Some(object) = data.as_object() else { continue };
            let Some(submission_id) = object.get("submissionId").and_then(Value::as_str) else { continue };
            let Some(entry_id) = object.get("entryId").and_then(Value::as_str) else { continue };
            let Some(identity) = object.get("identity").and_then(Value::as_str) else { continue };
            let valid = identity
                .strip_prefix("input:")
                .is_some_and(|rest| rest.len() == 36 && rest.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
            if valid {
                identities.insert(format!("{submission_id}\u{0}{entry_id}"), identity.to_owned());
            }
        }
        let mut ids = Vec::with_capacity(owner.len());
        for input in owner {
            if let Some(request_id) = &input.request_id {
                ids.push(request_id.clone());
                continue;
            }
            let Some(entry_id) = input.entry_id else {
                return Err("This input has no committed entry.".to_owned());
            };
            let key = format!("{}\u{0}{entry_id}", input.submission_id);
            let identity = match identities.get(&key) {
                Some(identity) => identity.clone(),
                None => {
                    let identity = format!("input:{}", Self::rnow_uuid());
                    conversation
                        .append_entry(
                            BOT_INPUT_IDENTITY_ENTRY,
                            Some(json!({
                                "submissionId": input.submission_id.to_string(),
                                "entryId": entry_id.to_string(),
                                "identity": identity,
                            })),
                            Vec::new(),
                        )
                        .map_err(|e| e.to_string())?;
                    identities.insert(key, identity.clone());
                    identity
                }
            };
            ids.push(identity);
        }
        Ok(ids)
    }

    fn has_routine_inputs_sync(
        &self,
        conversation: &DurableConversation,
        request_ids: &[Option<String>],
    ) -> Result<bool, String> {
        if request_ids.is_empty() {
            return Ok(false);
        }
        for key in request_ids {
            let Some(key) = key else { return Ok(false) };
            if key.starts_with(crate::bot_tool_policy::BOT_CHAT_ENDING_REQUEST_PREFIX) {
                return Ok(false);
            }
            let Some(record) = conversation.submission_by_request(key).map_err(|e| e.to_string())? else {
                return Ok(false);
            };
            if record.sub_type != "input" {
                return Ok(false);
            }
            let Some(entry_id) = record.entry else { return Ok(false) };
            let Some(entry) = conversation.entry_by_id(entry_id).map_err(|e| e.to_string())? else {
                return Ok(false);
            };
            if entry.kind != BOT_ROUTINE_INPUT_KIND {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn owner_request_sync(
        &self,
        conversation: &DurableConversation,
        owner: &[RunInput],
    ) -> Result<Option<String>, String> {
        use crate::bot_owner_request::{BotRunInputForJudge, owner_request_of};
        let mut inputs = Vec::with_capacity(owner.len());
        for input in owner {
            let Some(entry_id) = input.entry_id else { return Ok(None) };
            let Some(entry) = conversation.entry_by_id(entry_id).map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            let mut texts = Vec::new();
            for message in &entry.model {
                if message.get("role").and_then(Value::as_str) != Some("user") {
                    continue;
                }
                match message.get("content") {
                    Some(Value::String(text)) => texts.push(text.clone()),
                    Some(Value::Array(parts)) => {
                        for part in parts {
                            if part.get("type").and_then(Value::as_str) == Some("text")
                                && let Some(text) = part.get("text").and_then(Value::as_str)
                            {
                                texts.push(text.to_owned());
                            }
                        }
                    }
                    _ => {}
                }
            }
            inputs.push(BotRunInputForJudge {
                request_id: input.request_id.clone(),
                kind: entry.kind.clone(),
                data: entry.data.clone(),
                text: texts.join("\n\n"),
            });
        }
        Ok(owner_request_of(&inputs))
    }

    async fn policy_check(
        self: &Arc<Self>,
        call: &RuntimeCall,
        owner: &[RunInput],
        execution_id: &str,
        authorization_ids: Option<Vec<String>>,
        skip_plan: bool,
        skip_allow_list: bool,
        approval_probe: bool,
    ) -> BotRuntimePolicyDecision {
        let runtime = Arc::clone(self);
        let owner_for_assert = owner.to_vec();
        let assert_conversation = call.conversation.clone();
        let assert_current: BotRuntimeAssertCurrent = Arc::new(move || {
            let runtime = Arc::clone(&runtime);
            let conversation = assert_conversation.clone();
            let owner = owner_for_assert.clone();
            Box::pin(async move { runtime.assert_live(&conversation, &owner).await })
        });
        let routine_conversation = call.conversation.clone();
        let routine_ids = call.request_ids.clone();
        let routine_runtime = Arc::clone(self);
        let has_routine_inputs: Arc<dyn Fn() -> BoxFuture<Result<bool, String>> + Send + Sync> =
            Arc::new(move || -> BoxFuture<Result<bool, String>> {
                let runtime = Arc::clone(&routine_runtime);
                let conversation = routine_conversation.clone();
                let request_ids = routine_ids.clone();
                Box::pin(async move { runtime.has_routine_inputs_sync(&conversation, &request_ids) })
            });
        let request_conversation = call.conversation.clone();
        let request_owner = owner.to_vec();
        let request_runtime = Arc::clone(self);
        let owner_request: Arc<dyn Fn() -> BoxFuture<Result<Option<String>, String>> + Send + Sync> =
            Arc::new(move || -> BoxFuture<Result<Option<String>, String>> {
                let runtime = Arc::clone(&request_runtime);
                let conversation = request_conversation.clone();
                let owner = request_owner.clone();
                Box::pin(async move { runtime.owner_request_sync(&conversation, &owner) })
            });
        let context_conversation = call.conversation.clone();
        let context_runtime = Arc::clone(self);
        let context_tool_names: Arc<dyn Fn() -> BoxFuture<Result<Vec<String>, String>> + Send + Sync> =
            Arc::new(move || -> BoxFuture<Result<Vec<String>, String>> {
                let runtime = Arc::clone(&context_runtime);
                let conversation = context_conversation.clone();
                Box::pin(async move { runtime.context_tool_names(&conversation).await })
            });
        let check = BotRuntimeToolCheck {
            tool_name: call.tool_name.clone(),
            call_id: call.call_id.clone(),
            args: call.arguments.clone(),
            signal: Some(call.signal.clone()),
            request_ids: call.request_ids.clone(),
            authorization_ids,
            owner: Some(approval_owner(owner)),
            execution_id: Some(execution_id.to_owned()),
            task_id: Some(call.api.task_id.to_string()),
            skip_plan_coverage: skip_plan,
            skip_allow_list,
            approval_probe,
            has_routine_inputs: Some(has_routine_inputs),
            owner_request: Some(owner_request),
            context_tool_names: Some(context_tool_names),
            assert_current: Some(assert_current),
        };
        match (self.config.check_policy)(check).await {
            Ok(decision) => decision,
            Err(reason) => BotRuntimePolicyDecision::Block { reason },
        }
    }

    async fn request_approval_outcome(&self, request: BotApprovalRequest) -> Result<BotApprovalDecision, String> {
        (self.config.request_approval)(request).await
    }

    async fn hand_off_runtime(
        self: &Arc<Self>,
        call: &RuntimeCall,
        rule: BotHandoffRule,
        summary: String,
        action: String,
        why: String,
        open: Option<HandoffOpenUrl>,
        browser_target: Option<BrowserApprovalTarget>,
    ) -> Result<String, String> {
        let Some(request_handoff) = &self.config.request_handoff else {
            return Ok(rule_unattended_block(&rule.label));
        };
        let page = browser_target.as_ref().map(|page| json!([page.workspace_id, page.tab_id, page.document_revision]));
        let mut candidate = json!({
            "waitId": Self::rnow_uuid(),
            "toolCallId": call.call_id,
            "summary": summary,
            "kind": "handoff",
            "rule": rule.id,
        });
        if let Some(page) = &page {
            candidate["browserDocument"] = page.clone();
        }
        let saved = call.api.memo(APPROVAL_MEMO, candidate).map_err(|error| error.to_string())?;
        let wait_id = saved["waitId"].as_str().ok_or_else(|| "This approval could not be read.".to_owned())?.to_owned();
        let same_page = saved.get("browserDocument") == page.as_ref();
        let answer = request_handoff(BotRuleHandoffRequest {
            bot_id: self.config.bot_id.clone(),
            wait_id,
            tool_call_id: call.call_id.clone(),
            action: action.clone(),
            why,
            rule: rule.clone(),
            open: open.filter(|open| is_bot_handoff_open_url(&open.url)),
            browser_target: browser_target.filter(|_| same_page),
            signal: Some(call.signal.clone()),
        })
        .await?;
        let memo = HandoffAnswerMemo {
            outcome: answer.outcome.as_str().to_owned(),
            note: answer.note,
            summary,
            action,
            rule_id: rule.id,
            rule_label: rule.label,
        };
        let memo_value = serde_json::to_value(&memo).map_err(|error| error.to_string())?;
        let saved = call.api.memo(HANDOFF_ANSWER_MEMO, memo_value).map_err(|error| error.to_string())?;
        let saved: HandoffAnswerMemo = serde_json::from_value(saved).map_err(|error| error.to_string())?;
        Ok(self.apply_handoff_runtime(call, &saved).await)
    }

    async fn apply_handoff_runtime(self: &Arc<Self>, call: &RuntimeCall, answered: &HandoffAnswerMemo) -> String {
        let record = BotRuleHandoffRecord {
            bot_id: self.config.bot_id.clone(),
            kind: "action".to_owned(),
            outcome: answered.outcome.clone(),
            action: answered.action.clone(),
            note: answered.note.clone(),
            tool_call_id: call.call_id.clone(),
            rule_id: answered.rule_id.clone(),
            rule_label: answered.rule_label.clone(),
        };
        if let Some(record_handoff) = &self.config.record_handoff {
            let _ = record_handoff(record, call.conversation.clone()).await;
        } else {
            let _ = record_rule_handoff_entry(&call.conversation, &record.details());
        }
        answered.block()
    }

    async fn fresh_requirement(
        self: &Arc<Self>,
        call: &RuntimeCall,
        owner: &[RunInput],
        execution_id: &str,
        approval: &BotRuntimeRequirement,
    ) -> Result<Option<BotRuntimeRequirement>, String> {
        self.assert_live(&call.conversation, owner).await?;
        if let Some(revalidate) = &approval.revalidate {
            return revalidate().await;
        }
        let decision = self.policy_check(call, owner, execution_id, None, true, true, true).await;
        match decision {
            BotRuntimePolicyDecision::Allow { approval } => Ok(approval),
            _ => Ok(None),
        }
    }

    async fn attempt_memo(
        &self,
        call: &RuntimeCall,
        approval: &BotRuntimeRequirement,
        evidence: &BotRuntimeApprovalEvidence,
    ) -> Result<ApprovalAttemptMemo, String> {
        let key = format!("aiden.approval.attempt:{}", evidence.authorization_fingerprint);
        let candidate = json!({
            "waitId": Self::rnow_uuid(),
            "toolCallId": call.call_id,
            "summary": approval.summary,
            "kind": "approval",
            "rule": approval.rule.as_ref().map(|rule| rule.id.clone()),
            "authorizationFingerprint": evidence.authorization_fingerprint,
        });
        let saved = call.api.memo(&key, candidate).map_err(|error| error.to_string())?;
        serde_json::from_value(saved).map_err(|error| error.to_string())
    }

    async fn ask_for_hook(
        self: &Arc<Self>,
        summary: &str,
        call: &RuntimeCall,
        execution_id: &str,
        owner: &[RunInput],
        request_ids: &[Option<String>],
    ) -> Result<Option<String>, String> {
        if call.api.read_memo(HOOK_ASK_ALLOWED_MEMO).map_err(|e| e.to_string())?.and_then(|v| v.as_bool()) == Some(true)
        {
            return Ok(None);
        }
        let requirement = BotRuntimeRequirement::summary(summary);
        let fingerprint = ordinary_evidence(
            &requirement,
            execution_id,
            &call.tool_name,
            &call.arguments,
            &approval_owner(owner),
            request_ids,
        );
        let candidate = json!({
            "waitId": Self::rnow_uuid(),
            "toolCallId": call.call_id,
            "summary": summary,
            "kind": "approval",
            "rule": null,
            "authorizationFingerprint": fingerprint.authorization_fingerprint,
        });
        let saved = call.api.memo(HOOK_ASK_MEMO, candidate).map_err(|e| e.to_string())?;
        let memo: ApprovalAttemptMemo = serde_json::from_value(saved).map_err(|e| e.to_string())?;
        let runtime = Arc::clone(self);
        let conversation = call.conversation.clone();
        let owner_clone = owner.to_vec();
        let assert_current: AssertCurrent = Arc::new(move || {
            let runtime = Arc::clone(&runtime);
            let conversation = conversation.clone();
            let owner = owner_clone.clone();
            Box::pin(async move { runtime.assert_live(&conversation, &owner).await.map_err(BotError::new) })
        });
        let mut request = BotApprovalRequest::new(
            &self.config.bot_id,
            &memo.wait_id,
            &memo.tool_call_id,
            &call.tool_name,
            summary,
            &fingerprint.authorization_fingerprint,
        );
        request.owner = Some(approval_owner(owner));
        request.signal = Some(call.signal.clone());
        request.assert_current = Some(assert_current);
        let answer = self.request_approval_outcome(request).await?;
        if answer.id != memo.wait_id || answer.authorization_fingerprint != fingerprint.authorization_fingerprint {
            return Ok(Some("This approval decision belongs to another authorization attempt.".to_owned()));
        }
        if answer.answer == BotApprovalAnswer::Deny {
            return Ok(Some(match answer.source {
                BotApprovalSource::Expiry => "The approval window expired. Nobody approved this action.".to_owned(),
                _ => DECLINED.to_owned(),
            }));
        }
        call.api.memo(HOOK_ASK_ALLOWED_MEMO, json!(true)).map_err(|e| e.to_string())?;
        Ok(None)
    }

    async fn authorize(self: &Arc<Self>, call: RuntimeCall) -> Result<(), String> {
        self.authorize_attempt(call, false, 0).await
    }

    async fn authorize_attempt(
        self: &Arc<Self>,
        call: RuntimeCall,
        skip_plan: bool,
        attempt: usize,
    ) -> Result<(), String> {
        if attempt >= MAX_APPROVAL_ATTEMPTS {
            return Err("This action's approval requirements kept changing. Ask again.".to_owned());
        }
        let execution_id =
            match call.api.memo(BOT_EXECUTION_ID_MEMO, json!(Self::rnow_uuid())).map_err(|e| e.to_string())? {
                Value::String(value) => value,
                _ => Self::rnow_uuid(),
            };
        call.api.memo(NESTED_EXECUTION_MEMO, json!(call.nested)).map_err(|e| e.to_string())?;
        let task_key = call.api.task_id.to_string();
        let authorization_key = authorization_key(&call.api);
        lock(&self.executed_approvals).remove(&task_key);
        lock(&self.execution_authorizations).remove(&authorization_key);
        let owner = self.owner(&call.conversation, "tool").await?;
        if owner.is_empty() {
            return Err(NO_INPUT.to_owned());
        }
        if self.expired(&owner) {
            return Err(EXPIRED.to_owned());
        }
        if let Some(answered) = call.api.read_memo(HANDOFF_ANSWER_MEMO).map_err(|e| e.to_string())? {
            let answered: HandoffAnswerMemo = serde_json::from_value(answered).map_err(|e| e.to_string())?;
            return Err(self.apply_handoff_runtime(&call, &answered).await);
        }
        let request_ids: Vec<Option<String>> = owner.iter().map(|input| input.request_id.clone()).collect();
        if let Some(refusal) = self.turn_refusal(&call.tool_name, &request_ids) {
            return Err(refusal);
        }
        if call.tool_name == crate::bot_extension::BOT_CODEMODE_TOOL_NAME && !lock(&self.scriptable).is_empty() {
            return Ok(());
        }
        // Loading only declares installed tools; each loaded tool is checked when called.
        if call.tool_name == aiden_chat_orchestration::prompt::LOAD_TOOLS_TOOL_NAME
            && !lock(&self.on_demand_names).is_empty()
        {
            return Ok(());
        }
        let mut call = call;
        call.owner = owner.clone();
        call.request_ids = request_ids.clone();
        let mut authorization_ids =
            if self.config.plan_coverage { Some(self.run_input_ids_sync(&call.conversation, &owner)?) } else { None };
        let mut decision =
            self.policy_check(&call, &owner, &execution_id, authorization_ids.clone(), skip_plan, false, false).await;
        if authorization_ids.is_none()
            && let BotRuntimePolicyDecision::Allow { approval: Some(requirement) } = &decision
            && requirement.evidence.is_some()
            && !requirement.preapproved
        {
            // An ordinary approval carries host identity even when no plan port exists.
            let ids = self.run_input_ids_sync(&call.conversation, &owner)?;
            authorization_ids = Some(ids.clone());
            decision = self.policy_check(&call, &owner, &execution_id, Some(ids), true, false, false).await;
        }
        let current_owner = self.owner(&call.conversation, "tool").await?;
        if self.expired(&current_owner) {
            return Err("This Bot message expired.".to_owned());
        }
        let approval_requirement = match decision {
            BotRuntimePolicyDecision::Block { reason } => return Err(reason),
            BotRuntimePolicyDecision::HandOff { rule, summary, action, why, open, browser_target } => {
                if call.nested {
                    return Err(script_handoff_block(&call.tool_name));
                }
                return Err(self.hand_off_runtime(&call, rule, summary, action, why, open, browser_target).await?);
            }
            BotRuntimePolicyDecision::Allow { approval } => approval,
        };
        let hook_answer = self.pre_tool_hook(&call, &request_ids).await?;
        if let Some(answer) = &hook_answer {
            if answer.kind == "block" {
                return Err(answer.text.clone().unwrap_or_else(|| "Blocked by a hook.".to_owned()));
            }
            if answer.kind == "ask" {
                let summary = answer.text.clone().unwrap_or_else(|| "A hook asks for your approval.".to_owned());
                if let Some(block) = self.ask_for_hook(&summary, &call, &execution_id, &owner, &request_ids).await? {
                    return Err(block);
                }
            }
            self.assert_live(&call.conversation, &owner).await?;
            let current =
                self.policy_check(&call, &owner, &execution_id, authorization_ids.clone(), true, true, true).await;
            match current {
                BotRuntimePolicyDecision::Block { reason } => return Err(reason),
                BotRuntimePolicyDecision::HandOff { .. } => {
                    return Box::pin(self.authorize_attempt(call.clone(), true, attempt + 1)).await;
                }
                BotRuntimePolicyDecision::Allow { approval: current_approval } => {
                    let go_ahead = approval_requirement.as_ref().is_some_and(|approval| {
                        approval.preapproved && approval.plan.is_none() && approval.requirements.is_none()
                    });
                    let decision_approval_missing = approval_requirement.is_none();
                    let current_has_approval = current_approval.is_some();
                    let current_lost_go_ahead =
                        go_ahead && current_approval.as_ref().is_none_or(|current| !current.preapproved);
                    if decision_approval_missing && current_has_approval || current_lost_go_ahead {
                        return Box::pin(self.authorize_attempt(call.clone(), true, attempt + 1)).await;
                    }
                }
            }
        }
        let Some(mut approval) = approval_requirement else {
            return Ok(());
        };
        if approval.preapproved {
            self.assert_live(&call.conversation, &owner).await?;
            if let Some(on_allow) = &approval.on_allow {
                on_allow().await?;
            }
            self.assert_live(&call.conversation, &owner).await?;
            // Recorded last, so a call blocked above never leaves its permit behind.
            if let Some(plan) = approval.plan.take() {
                lock(&self.execution_authorizations).insert(authorization_key, ExecutionAuthorization::Plan(plan));
            }
            return Ok(());
        }
        let evidence_of = |requirement: &BotRuntimeRequirement| {
            ordinary_evidence(
                requirement,
                &execution_id,
                &call.tool_name,
                &call.arguments,
                &approval_owner(&owner),
                &request_ids,
            )
        };
        let decline_run = format!(
            "{}\u{0}{}",
            call.conversation.id(),
            owner.iter().map(|input| input.submission_id.to_string()).collect::<Vec<_>>().join(",")
        );
        let decline_key = format!(
            "{}\u{0}{}\u{0}{}",
            call.tool_name,
            approval.summary,
            serde_json::to_string(&call.arguments).unwrap_or_else(|_| "null".to_owned())
        );
        if self.declined_contains(&decline_run, &decline_key) {
            return Err(DECLINED.to_owned());
        }
        let mut memo = self.attempt_memo(&call, &approval, &evidence_of(&approval)).await?;
        let mut fingerprint = evidence_of(&approval).authorization_fingerprint;
        let mut release_proof: Option<BotAllowListRelease> = None;
        let mut release_approval: Option<BotRuntimeRequirement> = None;
        let captured_requirements = approval.requirements.clone();
        let captured_remember = approval.remember.clone();
        let runtime_for_request = Arc::clone(self);
        let conversation_for_assert = call.conversation.clone();
        let owner_for_assert = owner.clone();
        let assert_current: AssertCurrent = Arc::new(move || {
            let runtime = Arc::clone(&runtime_for_request);
            let conversation = conversation_for_assert.clone();
            let owner = owner_for_assert.clone();
            Box::pin(async move { runtime.assert_live(&conversation, &owner).await.map_err(BotError::new) })
        });
        let always = captured_remember.as_ref().and_then(|remember| {
            (remember.offer.is_some() && approval.rule.is_none()).then(|| crate::bot_approvals::BotApprovalOffer {
                key: bot_approval_rule_key(&remember.target),
                count: remember.offer.unwrap_or(0),
            })
        });
        let allow_list = match (&captured_requirements, &captured_remember, &approval.rule) {
            (Some(requirements), Some(_remember), None) => Some(crate::bot_approvals::BotApprovalAllowList {
                target: requirements.target.clone(),
                requirements_fingerprint: requirements.requirements_fingerprint.clone(),
                consent_revision: requirements.consent_revision.clone(),
            }),
            _ => None,
        };
        let prepared_slot =
            Arc::new(Mutex::new(None::<(BotRuntimeRequirement, ApprovalAttemptMemo, BotAllowListRelease)>));
        let prepare_allow_list_release = {
            let runtime = Arc::clone(self);
            let call_clone = call.clone();
            let owner_clone = owner.clone();
            let execution_clone = execution_id.clone();
            let request_ids_clone = request_ids.clone();
            let approval_clone = approval.clone();
            let memo_clone = memo.clone();
            let prepared_slot = Arc::clone(&prepared_slot);
            match (&captured_requirements, &captured_remember, &approval.rule) {
                (Some(requirements), Some(_), None) => {
                    let captured_requirements = requirements.clone();
                    Some(Arc::new(
                        move |grant: BotAllowListRelease| -> BoxFuture<BotResult<Option<BotApprovalDecision>>> {
                            let runtime = Arc::clone(&runtime);
                            let call = call_clone.clone();
                            let owner = owner_clone.clone();
                            let execution_id = execution_clone.clone();
                            let request_ids = request_ids_clone.clone();
                            let captured_requirements = captured_requirements.clone();
                            let approval = approval_clone.clone();
                            let memo = memo_clone.clone();
                            let prepared_slot = Arc::clone(&prepared_slot);
                            Box::pin(async move {
                                let current = runtime
                                    .fresh_requirement(&call, &owner, &execution_id, &approval)
                                    .await
                                    .map_err(BotError::new)?;
                                let Some(current) = current else { return Ok(None) };
                                let Some(proof) = current.requirements.clone() else { return Ok(None) };
                                if current.rule.is_some()
                                    || proof.requirements_fingerprint != captured_requirements.requirements_fingerprint
                                    || proof.consent_revision != grant.consent_revision
                                    || proof.matched_rule_id.as_deref() != Some(grant.rule_id.as_str())
                                    || bot_approval_rule_key(&proof.target) != bot_approval_rule_key(&grant.target)
                                {
                                    return Ok(None);
                                }
                                let evidence = ordinary_evidence(
                                    &current,
                                    &execution_id,
                                    &call.tool_name,
                                    &call.arguments,
                                    &approval_owner(&owner),
                                    &request_ids,
                                );
                                let replacement =
                                    runtime.attempt_memo(&call, &current, &evidence).await.map_err(BotError::new)?;
                                if replacement.wait_id == memo.wait_id {
                                    return Ok(None);
                                }
                                runtime.assert_live(&call.conversation, &owner).await.map_err(BotError::new)?;
                                *prepared_slot.lock().unwrap_or_else(PoisonError::into_inner) =
                                    Some((current, replacement.clone(), grant));
                                Ok(Some(BotApprovalDecision {
                                    id: replacement.wait_id,
                                    authorization_fingerprint: evidence.authorization_fingerprint,
                                    answer: BotApprovalAnswer::Allow,
                                    source: BotApprovalSource::AllowList,
                                }))
                            })
                        },
                    ) as PrepareAllowListRelease)
                }
                _ => None,
            }
        };
        let mut request = BotApprovalRequest::new(
            &self.config.bot_id,
            &memo.wait_id,
            &memo.tool_call_id,
            &call.tool_name,
            &approval.summary,
            &fingerprint,
        );
        request.arguments_hash = Some(approval_hash(&json!({ "toolName": call.tool_name, "args": call.arguments })));
        request.run_hash = Some(approval_hash(&json!(decline_run)));
        request.owner = Some(approval_owner(&owner));
        request.signal = Some(call.signal.clone());
        request.assert_current = Some(assert_current);
        request.always = always;
        request.auto_would_judge = approval.auto_would_judge;
        request.allow_list = allow_list;
        request.prepare_allow_list_release = prepare_allow_list_release;
        let answer = self.request_approval_outcome(request).await?;
        if answer.source == BotApprovalSource::AllowList {
            let selected = lock(&prepared_slot).clone();
            if let Some((prepared_approval, replacement_memo, grant)) = selected
                && answer.id == replacement_memo.wait_id
            {
                let expected = evidence_of(&prepared_approval).authorization_fingerprint;
                if answer.authorization_fingerprint == expected {
                    release_approval = Some(prepared_approval.clone());
                    approval = prepared_approval;
                    memo = replacement_memo;
                    release_proof = Some(grant);
                    fingerprint = expected;
                }
            }
        }
        if answer.id != memo.wait_id || answer.authorization_fingerprint != fingerprint {
            return Err("This approval decision belongs to another authorization attempt.".to_owned());
        }
        let settlement_owner = self.owner(&call.conversation, "tool").await?;
        if self.expired(&settlement_owner) {
            return Err("This Bot message expired. The approval window ended.".to_owned());
        }
        let cache_key = format!("aiden.approval.settled:{}:{}", answer.id, answer.authorization_fingerprint);
        let mut settlement = BotApprovalSettlement::default();
        if let (Some(captured_remember), Some(settle)) =
            (captured_remember.clone(), self.config.settle_approval.clone())
        {
            let mut cache: Option<ApprovalSettlementMemo> = call
                .api
                .read_memo(&cache_key)
                .map_err(|e| e.to_string())?
                .and_then(|value| serde_json::from_value(value).ok());
            if let Some(cached) = &cache
                && (cached.id != answer.id || cached.authorization_fingerprint != answer.authorization_fingerprint)
            {
                return Err("This approval settlement belongs to another authorization attempt.".to_owned());
            }
            if cache.is_none() {
                let may_publish =
                    answer.source == BotApprovalSource::Person && answer.answer == BotApprovalAnswer::AllowAlways;
                let expected_fingerprint = answer.authorization_fingerprint.clone();
                let publication_requirements = {
                    let runtime = Arc::clone(self);
                    let call = call.clone();
                    let owner = owner.clone();
                    let execution_id = execution_id.clone();
                    let approval = approval.clone();
                    move || {
                        let runtime = Arc::clone(&runtime);
                        let call = call.clone();
                        let owner = owner.clone();
                        let execution_id = execution_id.clone();
                        let approval = approval.clone();
                        let expected_fingerprint = expected_fingerprint.clone();
                        async move {
                            runtime.assert_live(&call.conversation, &owner).await?;
                            let current = runtime.fresh_requirement(&call, &owner, &execution_id, &approval).await?;
                            runtime.assert_live(&call.conversation, &owner).await?;
                            Ok::<Option<BotRuntimeRequirement>, String>(current.filter(|current| {
                                ordinary_evidence(
                                    current,
                                    &execution_id,
                                    &call.tool_name,
                                    &call.arguments,
                                    &approval_owner(&owner),
                                    &call.request_ids,
                                )
                                .authorization_fingerprint
                                    == expected_fingerprint
                            }))
                        }
                    }
                };
                if may_publish && publication_requirements().await?.is_none() {
                    return Box::pin(self.authorize_attempt(call.clone(), true, attempt + 1)).await;
                }
                let publication_changed = Arc::new(AtomicBool::new(false));
                let validation_context = if may_publish {
                    let runtime = Arc::clone(self);
                    let call_validation = call.clone();
                    let owner_validation = owner.clone();
                    let execution_validation = execution_id.clone();
                    let approval_validation = approval.clone();
                    let captured_for_validation = captured_requirements.clone();
                    let publication_changed = Arc::clone(&publication_changed);
                    let inner_probe: PublicationProbe = {
                        let runtime = Arc::clone(&runtime);
                        let call = call_validation.clone();
                        let owner = owner_validation.clone();
                        let execution_id = execution_validation.clone();
                        let approval = approval_validation.clone();
                        let captured = captured_for_validation.clone();
                        Arc::new(move || -> BoxFuture<Result<(), String>> {
                            let runtime = Arc::clone(&runtime);
                            let call = call.clone();
                            let owner = owner.clone();
                            let execution_id = execution_id.clone();
                            let approval = approval.clone();
                            let captured = captured.clone();
                            Box::pin(async move {
                                let current = runtime.fresh_requirement(&call, &owner, &execution_id, &approval).await;
                                let current = match current {
                                    Ok(Some(current)) => current,
                                    Ok(None) => {
                                        return Err("This action's approval requirements changed before publication. Ask again.".to_owned());
                                    }
                                    Err(error) => return Err(error),
                                };
                                let Some(requirements) = current.requirements.as_ref() else {
                                    return Err(
                                        "This action's approval requirements changed before publication. Ask again."
                                            .to_owned(),
                                    );
                                };
                                let Some(captured) = captured.as_ref() else {
                                    return Err(
                                        "This action's approval requirements changed before publication. Ask again."
                                            .to_owned(),
                                    );
                                };
                                if current.rule.is_some()
                                    || requirements.authorization_fingerprint != captured.authorization_fingerprint
                                {
                                    return Err(
                                        "This action's approval requirements changed before publication. Ask again."
                                            .to_owned(),
                                    );
                                }
                                Ok(())
                            })
                        })
                    };
                    let probe = Arc::new(Mutex::new(Some(inner_probe)));
                    let active_probe = Arc::clone(&probe);
                    let publication_changed_for_validate = Arc::clone(&publication_changed);
                    let validate: AssertCurrent = Arc::new(move || {
                        let active = lock(&active_probe).clone();
                        let publication_changed = Arc::clone(&publication_changed_for_validate);
                        Box::pin(async move {
                            let Some(validate) = active else {
                                return Err(BotError::new("This approval publication validation is no longer active."));
                            };
                            match validate().await {
                                Ok(()) => Ok(()),
                                Err(error) => {
                                    publication_changed.store(true, Ordering::SeqCst);
                                    Err(BotError::new(error))
                                }
                            }
                        })
                    });
                    // Retain the probe cell in runtime state so revocation clears it.
                    lock(&self.publication_probes)
                        .insert(cache_key.clone(), (Arc::clone(&probe), Arc::clone(&publication_changed)));
                    Some(BotApprovalSettlementContext { validate_publication: Some(validate) })
                } else {
                    None
                };
                let requirements = if release_proof.is_some() {
                    release_approval.as_ref().unwrap_or(&approval).requirements.clone()
                } else {
                    captured_requirements.clone()
                };
                let hint_eligible = !settlement_owner.iter().any(|input| {
                    matches!(
                        bot_message_turn_of(input.request_id.as_deref()),
                        BotMessageTurnKind::Message { .. } | BotMessageTurnKind::Reply { .. }
                    )
                });
                let input = BotApprovalSettlementInput {
                    bot_id: self.config.bot_id.clone(),
                    hint_eligible: Some(hint_eligible),
                    remember: captured_remember,
                    requirements,
                    decision: answer.clone(),
                };
                let outcome = settle(input.clone(), validation_context.clone()).await;
                let pub_changed = publication_changed.load(Ordering::SeqCst);
                self.revoke_publication_probe(&cache_key);
                match outcome {
                    Ok(result) => {
                        let stored = ApprovalSettlementMemo {
                            id: answer.id.clone(),
                            authorization_fingerprint: answer.authorization_fingerprint.clone(),
                            result: settlement_to_value(&result),
                        };
                        let saved = call
                            .api
                            .memo(&cache_key, serde_json::to_value(&stored).unwrap_or(Value::Null))
                            .map_err(|e| e.to_string())?;
                        let cached: ApprovalSettlementMemo =
                            serde_json::from_value(saved).map_err(|e| e.to_string())?;
                        cache = Some(cached);
                    }
                    Err(error) => {
                        if pub_changed {
                            return Box::pin(self.authorize_attempt(call.clone(), true, attempt + 1)).await;
                        }
                        return Err(error);
                    }
                }
            }
            if let Some(cached) = cache {
                settlement = settlement_from_value(&cached.result);
            }
        }
        if answer.answer == BotApprovalAnswer::Deny {
            if answer.source == BotApprovalSource::Person {
                self.remember_decline(&decline_run, decline_key);
            }
            return Err(match answer.source {
                BotApprovalSource::Expiry => "The approval window expired. Nobody approved this action.".to_owned(),
                BotApprovalSource::Person => DECLINED.to_owned(),
                BotApprovalSource::AllowList => "This action was not approved.".to_owned(),
            });
        }
        let current = self.fresh_requirement(&call, &owner, &execution_id, &approval).await;
        let publication = release_proof.or(settlement.publication);
        let current = current.ok().flatten();
        let same =
            current.as_ref().is_some_and(|current| evidence_of(current).authorization_fingerprint == fingerprint);
        let own_publication = current.as_ref().is_some_and(|current| {
            let Some(requirements) = &current.requirements else { return false };
            let Some(publication) = &publication else { return false };
            if !(answer.source == BotApprovalSource::AllowList || answer.answer == BotApprovalAnswer::AllowAlways) {
                return false;
            }
            let expected_fingerprint = release_approval
                .as_ref()
                .and_then(|approval| approval.requirements.as_ref())
                .or(captured_requirements.as_ref())
                .map(|requirements| requirements.requirements_fingerprint.as_str());
            Some(requirements.requirements_fingerprint.as_str()) == expected_fingerprint
                && requirements.consent_revision == publication.consent_revision
                && requirements.matched_rule_id.as_deref() == Some(publication.rule_id.as_str())
                && bot_approval_rule_key(&requirements.target) == bot_approval_rule_key(&publication.target)
        });
        let Some(current) = current else {
            return Box::pin(self.authorize_attempt(call.clone(), true, attempt + 1)).await;
        };
        if !same && !own_publication {
            return Box::pin(self.authorize_attempt(call.clone(), true, attempt + 1)).await;
        }
        let binding: Result<(), String> = async {
            self.assert_live(&call.conversation, &owner).await?;
            if answer.source == BotApprovalSource::AllowList
                && let Some(publication) = &publication
            {
                let allow_from_list = current
                    .allow_from_list
                    .as_ref()
                    .ok_or_else(|| "This remembered approval is no longer available.".to_owned())?;
                allow_from_list(publication.clone()).await?;
            } else if let Some(on_allow) = &current.on_allow {
                on_allow().await?;
            }
            self.assert_live(&call.conversation, &owner).await?;
            let after_binding = match &current.revalidate {
                Some(revalidate) => revalidate().await?,
                None => Some(current.clone()),
            };
            let Some(after_binding) = after_binding else {
                return Err("__reauth__".to_owned());
            };
            if evidence_of(&after_binding).authorization_fingerprint != evidence_of(&current).authorization_fingerprint
            {
                return Err("__reauth__".to_owned());
            }
            call.api.memo(EXECUTION_APPROVAL_MEMO, json!(true)).map_err(|e| e.to_string())?;
            lock(&self.execution_authorizations).insert(
                authorization_key.clone(),
                ExecutionAuthorization::Approved {
                    authorization_fingerprint: evidence_of(&current).authorization_fingerprint,
                    args_fingerprint: approval_hash(&call.arguments),
                },
            );
            lock(&self.executed_approvals).insert(
                task_key.clone(),
                ExecutedApproval {
                    id: answer.id.clone(),
                    authorization_fingerprint: answer.authorization_fingerprint.clone(),
                    cache_key: cache_key.clone(),
                },
            );
            Ok(())
        }
        .await;
        match binding {
            Ok(()) => Ok(()),
            Err(error) if error == "__reauth__" => {
                Box::pin(self.authorize_attempt(call.clone(), true, attempt + 1)).await
            }
            Err(error) => {
                lock(&self.executed_approvals).remove(&task_key);
                lock(&self.execution_authorizations).remove(&authorization_key);
                Err(error)
            }
        }
    }

    /// The evidence an ordinary card for this call would carry now (`currentExecutionApproval`).
    async fn current_execution_evidence(self: &Arc<Self>, call: &RuntimeCall) -> Result<Option<String>, String> {
        let owner = self.owner(&call.conversation, "tool").await?;
        let execution_id = call.api.read_memo(BOT_EXECUTION_ID_MEMO).map_err(|error| error.to_string())?;
        let Some(execution_id) = execution_id.as_ref().and_then(Value::as_str) else { return Ok(None) };
        if owner.is_empty() || self.expired(&owner) {
            return Ok(None);
        }
        let mut call = call.clone();
        call.owner.clone_from(&owner);
        call.request_ids = owner.iter().map(|input| input.request_id.clone()).collect();
        let ids = self.run_input_ids_sync(&call.conversation, &owner)?;
        let decision = self.policy_check(&call, &owner, execution_id, Some(ids), true, true, true).await;
        let BotRuntimePolicyDecision::Allow { approval: Some(requirement) } = decision else { return Ok(None) };
        if requirement.preapproved {
            return Ok(None);
        }
        let evidence = ordinary_evidence(
            &requirement,
            execution_id,
            &call.tool_name,
            &call.arguments,
            &approval_owner(&owner),
            &call.request_ids,
        );
        Ok(Some(evidence.authorization_fingerprint))
    }

    /// Whether what let this call start still holds for it as it stands now.
    async fn authorization_holds(
        self: &Arc<Self>,
        call: &RuntimeCall,
        authorization: &ExecutionAuthorization,
    ) -> Result<bool, String> {
        Ok(match authorization {
            ExecutionAuthorization::Plan(plan) => {
                (plan.operation)(&call.arguments).as_deref() == Some(plan.permit.operation_fingerprint.as_str())
                    && match &plan.rules_current {
                        Some(rules_current) => rules_current().await,
                        None => true,
                    }
            }
            ExecutionAuthorization::Approved { authorization_fingerprint, args_fingerprint } => {
                *args_fingerprint == approval_hash(&call.arguments)
                    && self.current_execution_evidence(call).await?.as_ref() == Some(authorization_fingerprint)
            }
        })
    }

    /// The last gate before an effect (`admitEffect`): the turn still owns the call, and what allowed it
    /// still stands. `NotAdmitted` makes the fence ask ordinary policy once more.
    async fn admit_effect(self: &Arc<Self>, call: &RuntimeCall, start: BotPlanStart) -> BotPlanAdmit {
        match self.admit_checked_effect(call, start).await {
            Ok(admitted) => admitted,
            Err(error) => BotPlanAdmit::Admitted(Err(error)),
        }
    }

    async fn admit_checked_effect(
        self: &Arc<Self>,
        call: &RuntimeCall,
        start: BotPlanStart,
    ) -> Result<BotPlanAdmit, String> {
        let owner = self.owner(&call.conversation, "tool").await?;
        if owner.is_empty() {
            return Err(NO_INPUT.to_owned());
        }
        let request_ids: Vec<Option<String>> = owner.iter().map(|input| input.request_id.clone()).collect();
        if let Some(refusal) = self.turn_refusal(&call.tool_name, &request_ids) {
            return Err(refusal);
        }
        let runtime = Arc::clone(self);
        let signal = call.signal.clone();
        let guarded: BotPlanStart = Arc::new(move || {
            // Admission can take a while: a Bot message may expire during it.
            if let Err(error) = signal.check() {
                let error = error.message().to_owned();
                return Box::pin(async move { Err(error) });
            }
            if runtime.expired(&owner) {
                return Box::pin(async { Err(EXPIRED.to_owned()) });
            }
            start()
        });
        let authorization = lock(&self.execution_authorizations).get(&authorization_key(&call.api)).cloned();
        let Some(authorization) = authorization else { return Ok(BotPlanAdmit::Admitted(guarded().await)) };
        if !self.authorization_holds(call, &authorization).await? {
            return Ok(BotPlanAdmit::NotAdmitted);
        }
        Ok(match authorization {
            ExecutionAuthorization::Plan(plan) => match plan.port {
                Some(port) => port.admit(plan.permit, guarded).await,
                None => BotPlanAdmit::NotAdmitted,
            },
            ExecutionAuthorization::Approved { .. } => BotPlanAdmit::Admitted(guarded().await),
        })
    }

    /// Why this turn may not use the tool at all, if it may not.
    fn turn_refusal(&self, tool_name: &str, request_ids: &[Option<String>]) -> Option<String> {
        let turn_allows = self.config.turn_allows.as_ref()?;
        if turn_allows(tool_name, request_ids) {
            return None;
        }
        Some(match &self.config.turn_refusal {
            Some(refusal) => refusal(tool_name, request_ids),
            None => "This tool is not available on this turn.".to_owned(),
        })
    }

    fn revoke_publication_probe(&self, cache_key: &str) {
        if let Some((probe, _)) = lock(&self.publication_probes).remove(cache_key) {
            *lock(&probe) = None;
        }
    }

    async fn settled_hint(&self, task_key: &str, api: &ToolExecutionApi) -> Option<String> {
        let executed = lock(&self.executed_approvals).remove(task_key)?;
        let cache = api.read_memo(&executed.cache_key).ok().flatten()?;
        let cache: ApprovalSettlementMemo = serde_json::from_value(cache).ok()?;
        if cache.id != executed.id || cache.authorization_fingerprint != executed.authorization_fingerprint {
            return None;
        }
        cache.result.get("hint").and_then(Value::as_str).map(str::to_owned)
    }
}

fn requirement_of(assembly: &BotToolAssembly, approval: BotAssemblyApproval) -> BotRuntimeRequirement {
    let plan = match (approval.plan_permit, approval.plan_operation) {
        (Some(permit), operation) => Some(BotRuntimePlanCover {
            permit,
            // A permit whose operation cannot be read again covers nothing.
            operation: operation.unwrap_or_else(|| Arc::new(|_| None)),
            rules_current: approval.plan_rules_current,
            port: assembly.plan_port(),
        }),
        (None, _) => None,
    };
    let revalidate = approval.revalidate.map(|revalidate| {
        let assembly = assembly.clone();
        Arc::new(move || -> BoxFuture<Result<Option<BotRuntimeRequirement>, String>> {
            let revalidate = Arc::clone(&revalidate);
            let assembly = assembly.clone();
            Box::pin(async move { Ok(revalidate().await.map(|approval| requirement_of(&assembly, approval))) })
        }) as Arc<dyn Fn() -> BoxFuture<Result<Option<BotRuntimeRequirement>, String>> + Send + Sync>
    });
    BotRuntimeRequirement {
        summary: approval.summary,
        rule: approval.rule,
        remember: approval.remember,
        requirements: approval.requirements,
        auto_would_judge: approval.auto_would_judge,
        preapproved: approval.preapproved,
        plan,
        evidence: approval.evidence.map(
            |BotAssemblyEvidence { requirements_fingerprint, authorization_fingerprint }| BotRuntimeApprovalEvidence {
                requirements_fingerprint,
                authorization_fingerprint,
            },
        ),
        on_allow: approval.on_allow,
        allow_from_list: approval.allow_from_list,
        revalidate,
    }
}

/// Whether the run in scope serves a peer Bot's request (`botPeerIngress`), whatever its inputs say.
fn ambient_peer_ingress(bot_id: &str) -> bool {
    crate::bot_execution_scope::bot_execution_scope(Some(bot_id))
        .is_some_and(|scope| scope.claim.request_id.starts_with("peer:"))
}

impl BotRuntimeToolCheck {
    /// The same call as the Bot's tool assembly reads it.
    pub fn into_assembly_call(self, bot_id: &str) -> BotAssemblyCall {
        BotAssemblyCall {
            execution_id: self.execution_id,
            task_id: self.task_id,
            call_id: self.call_id,
            args: self.args,
            signal: self.signal,
            request_ids: Some(self.request_ids),
            authorization_ids: self.authorization_ids,
            owner: self.owner,
            skip_plan_coverage: self.skip_plan_coverage,
            skip_allow_list: self.skip_allow_list,
            approval_probe: self.approval_probe,
            ambient_peer_ingress: ambient_peer_ingress(bot_id),
            assert_current: self.assert_current,
            has_routine_inputs: self.has_routine_inputs,
            owner_request: self.owner_request,
            context_tool_names: self.context_tool_names,
        }
    }
}

impl BotRuntimePolicyDecision {
    /// What the assembly decided, with the plan port that can admit a covered effect.
    pub fn from_assembly(assembly: &BotToolAssembly, decision: BotAssemblyPolicyDecision) -> Self {
        if !decision.allowed {
            return Self::block(decision.reason.unwrap_or_else(|| "This action isn't allowed.".to_owned()));
        }
        if let Some(handoff) = decision.handoff {
            return Self::HandOff {
                rule: handoff.rule,
                summary: handoff.summary,
                action: handoff.action,
                why: handoff.why,
                open: handoff.open,
                browser_target: handoff.browser_target,
            };
        }
        Self::Allow { approval: decision.approval.map(|approval| requirement_of(assembly, approval)) }
    }
}

/// [`BotExtensionRuntimeConfig::check_policy`] over the Bot's tool assembly.
pub fn assembly_policy_checker(bot_id: impl Into<String>, assembly: BotToolAssembly) -> BotRuntimePolicyChecker {
    let bot_id = bot_id.into();
    Arc::new(move |check: BotRuntimeToolCheck| {
        let assembly = assembly.clone();
        let bot_id = bot_id.clone();
        Box::pin(async move {
            let tool_name = check.tool_name.clone();
            let call = check.into_assembly_call(&bot_id);
            let decision = assembly.check_policy(&bot_id, &tool_name, Some(&call)).await;
            Ok(BotRuntimePolicyDecision::from_assembly(&assembly, decision))
        })
    })
}

impl BotExtensionRuntimeConfig {
    /// A configuration whose tools, policy and ingress come from the Bot's tool assembly.
    ///
    /// Plans, remembered approvals, rules and the Auto judge are ports of the assembly. The caller adds the
    /// host parts: hand-offs, settlement, sections, readmission, image input, spending and hooks.
    pub fn for_assembly(
        bot_id: impl Into<String>,
        assembly: &BotToolAssembly,
        request_approval: BotRuntimeRequestApprovalFn,
    ) -> Self {
        let bot_id = bot_id.into();
        let mut config =
            Self::new(bot_id.clone(), assembly_policy_checker(bot_id.clone(), assembly.clone()), request_approval);
        config.plan_coverage = assembly.plan_port().is_some();
        let ingress_bot = bot_id.clone();
        config.turn_allows = Some(Arc::new(move |tool_name, request_ids| {
            let ids: Vec<Option<&str>> = request_ids.iter().map(Option::as_deref).collect();
            bot_ingress_allows_tool_with_peer(tool_name, &ids, ambient_peer_ingress(&ingress_bot))
        }));
        let refusal_bot = bot_id.clone();
        config.turn_refusal = Some(Arc::new(move |tool_name, request_ids| {
            let ids: Vec<Option<&str>> = request_ids.iter().map(Option::as_deref).collect();
            bot_ingress_refusal_with_peer(tool_name, &ids, ambient_peer_ingress(&refusal_bot))
        }));
        let assembly = assembly.clone();
        config.current_tools = Some(Arc::new(move || {
            let assembly = assembly.clone();
            let bot_id = bot_id.clone();
            Box::pin(async move {
                let entries = assembly.current_tools(&bot_id, &BotAssemblyTurnContext::default()).await?;
                Ok(entries.iter().map(crate::bot_tool_assembly::BotToolEntry::to_candidate).collect())
            })
        }));
        config
    }

    /// Minimal configuration with the required callbacks.
    pub fn new(
        bot_id: impl Into<String>,
        check_policy: BotRuntimePolicyChecker,
        request_approval: BotRuntimeRequestApprovalFn,
    ) -> Self {
        Self {
            bot_id: bot_id.into(),
            bot_name: None,
            unattended: false,
            disclose_browser_tools: false,
            now: None,
            system_sections: None,
            memory_section: None,
            prompt_tail: None,
            current_tools: None,
            on_demand_load_notes: HashMap::new(),
            plan_coverage: false,
            check_policy,
            turn_allows: None,
            turn_refusal: None,
            request_approval,
            settle_approval: None,
            request_handoff: None,
            record_handoff: None,
            readmit: None,
            image_input: None,
            spending: None,
            hooks: None,
            tool_finished: None,
            after_reply: None,
            peer_reply: None,
            before_compact: None,
            run_owner_reader: None,
        }
    }
}

fn candidate_script_callable(candidate: &BotToolCandidate) -> bool {
    let name = candidate.tool.name();
    if name == BOT_CODEMODE_TOOL_NAME {
        return false;
    }
    candidate.mcp || is_pi_codemode_callable(candidate.tool.as_ref()) || BOT_SCRIPT_LOOKUPS.contains(&name)
}

struct ScriptableAgentTool {
    name: String,
    description: String,
    parameters: aiden_json::Value,
}

#[async_trait::async_trait]
impl AgentTool for ScriptableAgentTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    fn codemode(&self) -> Option<bool> {
        Some(true)
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: aiden_json::Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Err(ToolFailure(format!("Tool '{}' runs through codemode.", self.name)))
    }
}

struct RuntimeCodemodeHost {
    runtime: Arc<Runtime>,
}

impl PiCodemodeHost for RuntimeCodemodeHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        let scriptable = lock(&self.runtime.scriptable).clone();
        lock(&self.runtime.current_candidates)
            .iter()
            .filter(|candidate| scriptable.contains(&candidate.tool.name().to_owned()))
            .map(|candidate| {
                Arc::new(ScriptableAgentTool {
                    name: candidate.tool.name().to_owned(),
                    description: candidate.tool.description().to_owned(),
                    parameters: candidate.tool.parameters().clone(),
                }) as Arc<dyn AgentTool>
            })
            .collect()
    }

    fn execute_tool(
        &self,
        parent_tool_call_id: String,
        name: String,
        args: aiden_json::Value,
        signal: CancelSignal,
    ) -> CodemodeExecuteFuture {
        let runtime = Arc::clone(&self.runtime);
        let args = to_serde(&args);
        Box::pin(async move { runtime.execute_nested(&parent_tool_call_id, &name, args, signal).await })
    }
}

fn agent_result_to_tool_result(
    result: AgentToolResult,
    details: Option<Value>,
    terminate: bool,
) -> ToolExecutionResult {
    let output: Vec<Value> =
        result.content.iter().map(|content| serde_json::to_value(content).unwrap_or(Value::Null)).collect();
    ToolExecutionResult {
        output,
        details,
        is_error: result.is_error.unwrap_or(false),
        usage: result.usage.as_ref().and_then(|usage| serde_json::to_value(usage).ok()),
        control: (terminate || result.terminate == Some(true))
            .then_some(crate::durable_harness::ToolExecutionControl { terminate: true }),
    }
}

fn tool_result_to_agent_result(result: ToolExecutionResult) -> AgentToolResult {
    let content: Vec<aiden_pi_ai::Content> = result
        .output
        .iter()
        .map(|part| {
            aiden_json::from_value::<aiden_pi_ai::Content>(to_aiden(part))
                .unwrap_or_else(|_| aiden_pi_ai::Content::text(part.to_string()))
        })
        .collect();
    AgentToolResult {
        content,
        details: result.details.as_ref().map(to_aiden),
        structured_content: None,
        usage: result.usage.as_ref().and_then(|usage| serde_json::from_value(usage.clone()).ok()),
        terminate: result.control.as_ref().map(|control| control.terminate),
        is_error: Some(result.is_error),
    }
}

impl Runtime {
    async fn refresh(self: &Arc<Self>) -> Result<(), String> {
        if let Some(load) = self.config.current_tools.clone() {
            let mut candidates = load().await?;
            // Rarely used tools are installed but declared only once loaded (`createOnDemandTools`).
            let admitted: Vec<aiden_chat_orchestration::prompt::AdmittedTool> = candidates
                .iter()
                .map(|candidate| {
                    let tool = aiden_chat_orchestration::prompt::AdmittedTool::new(Arc::clone(&candidate.tool));
                    match self.config.on_demand_load_notes.get(candidate.tool.name()) {
                        Some(notes) if !notes.is_empty() => {
                            aiden_chat_orchestration::prompt::declare_on_demand_load_notes(tool, notes.clone())
                        }
                        _ => tool,
                    }
                })
                .collect();
            let loading = aiden_chat_orchestration::prompt::create_on_demand_tools(
                &admitted,
                &aiden_chat_orchestration::prompt::default_on_demand_tool_names(),
            );
            let on_demand: HashSet<String> = loading
                .as_ref()
                .map(|loaded| loaded.on_demand.iter().map(|tool| tool.name().to_owned()).collect())
                .unwrap_or_default();
            *lock(&self.on_demand_names) = on_demand;
            *lock(&self.on_demand_tools) = loading.clone();
            if let Some(loaded) = loading {
                candidates.push(BotToolCandidate::new(loaded.loader.tool, Some(crate::tools::BotToolReplay::Safe)));
            }
            let scriptable: Vec<String> =
                if candidates.iter().any(|candidate| candidate.tool.name() == BOT_CODEMODE_TOOL_NAME) {
                    Vec::new()
                } else {
                    candidates
                        .iter()
                        .filter(|candidate| candidate_script_callable(candidate))
                        .map(|candidate| candidate.tool.name().to_owned())
                        .collect()
                };
            *lock(&self.current_candidates) = candidates.clone();
            *lock(&self.scriptable) = scriptable.clone();
            let mut tools: Vec<DurableTool> =
                candidates.into_iter().map(|candidate| self.build_durable_tool(candidate)).collect();
            if !scriptable.is_empty() && !tools.iter().any(|tool| tool.name == BOT_CODEMODE_TOOL_NAME) {
                let host: Arc<dyn PiCodemodeHost> = Arc::new(RuntimeCodemodeHost { runtime: Arc::clone(self) });
                let codemode_tool = create_pi_codemode_tool(host);
                let runtime = Arc::clone(self);
                tools.push(DurableTool {
                    name: BOT_CODEMODE_TOOL_NAME.to_owned(),
                    description: codemode_tool.description().to_owned(),
                    parameters: to_serde(codemode_tool.parameters()),
                    replay: ToolReplay::Safe,
                    execution_mode: None,
                    prepare_arguments: None,
                    execute: Arc::new(move |args, api, signal| {
                        let runtime = Arc::clone(&runtime);
                        let codemode_tool = Arc::clone(&codemode_tool);
                        Box::pin(async move { runtime.execute_codemode(codemode_tool, args, api, signal).await })
                    }),
                });
            }
            self.registry.replace_extension(DurableExtension { name: "aiden-bot".to_owned(), tools });
        }
        if let Some(resolver) = self.config.system_sections.clone() {
            let names = self.offered_tool_names();
            let resolved: Vec<String> = resolver(&names).await?.into_iter().take(BOT_SECTION_KEYS.len() - 1).collect();
            *lock(&self.sections) = Some(resolved);
        }
        Ok(())
    }

    fn build_durable_tool(self: &Arc<Self>, candidate: BotToolCandidate) -> DurableTool {
        let name = candidate.tool.name().to_owned();
        let description = candidate.tool.description().to_owned();
        let parameters = to_serde(candidate.tool.parameters());
        let execution_mode = candidate.tool.execution_mode().map(|mode| format!("{mode:?}"));
        let replay = effective_tool_replay(&candidate);
        let runtime = Arc::clone(self);
        let candidate = Arc::new(candidate);
        DurableTool {
            name,
            description,
            parameters,
            replay,
            execution_mode,
            prepare_arguments: None,
            execute: Arc::new(move |args, api, signal| {
                let runtime = Arc::clone(&runtime);
                let candidate = Arc::clone(&candidate);
                Box::pin(async move { runtime.execute_offered_tool(candidate, args, api, signal).await })
            }),
        }
    }

    async fn execute_offered_tool(
        self: &Arc<Self>,
        candidate: Arc<BotToolCandidate>,
        args: Value,
        api: ToolExecutionApi,
        signal: BotSignal,
    ) -> Result<ToolExecutionResult, String> {
        let conversation = lock(&self.conversations).get(&api.conversation_id).cloned();
        let Some(conversation) = conversation else {
            return Err("The Bot conversation is unavailable.".to_owned());
        };
        let signal_for_active = signal.clone();
        let ids_api = api.clone();
        let memo_api = api.clone();
        let read_api = api.clone();
        let append_api = api.clone();
        let entries_api = api.clone();
        let full_entries_api = api.clone();
        let runtime_ids = Arc::clone(self);
        let conversation_ids = conversation.clone();
        let call = BotToolCall {
            call_id: api.call_id.clone(),
            task_id: Some(api.task_id.to_string()),
            signal: signal.clone(),
            assert_run_active: Some(Arc::new(move || {
                if signal_for_active.aborted() {
                    Err(BotError::Aborted(signal_for_active.reason_or("The owning Bot run is no longer active.")))
                } else {
                    Ok(())
                }
            })),
            run_request_ids: Some(Arc::new(move || Ok(ids_api.run_request_ids()))),
            run_input_ids: Some(Arc::new(move || {
                let owner = run_inputs(&conversation_ids).map_err(BotError::new)?;
                runtime_ids.run_input_ids_sync(&conversation_ids, &owner).map_err(BotError::new)
            })),
            read_memo: Some(Arc::new(move |name| {
                read_api.read_memo(name).map_err(|error| BotError::new(error.to_string()))
            })),
            memo: Some(Arc::new(move |name, candidate| {
                memo_api.memo(name, candidate).map_err(|error| BotError::new(error.to_string()))
            })),
            append_entry: Some(Arc::new(move |kind, data| {
                append_api.append_entry(kind, data).map(|_| ()).map_err(|error| BotError::new(error.to_string()))
            })),
            entries: Some(Arc::new(move || crate::tool_adapter::call_entries(&entries_api))),
            full_entries: Some(Arc::new(move || crate::tool_adapter::call_full_entries(&full_entries_api))),
        };
        let nested = api
            .read_memo(NESTED_EXECUTION_MEMO)
            .map_err(|error| error.to_string())?
            .is_some_and(|nested| nested == Value::Bool(true));
        let runtime_call = RuntimeCall {
            conversation,
            api: api.clone(),
            call_id: api.call_id.clone(),
            tool_name: candidate.tool.name().to_owned(),
            arguments: args.clone(),
            signal: signal.clone(),
            owner: Vec::new(),
            request_ids: Vec::new(),
            nested,
        };
        let hooks = BotPlanExecutionHooks {
            admit_effect: Some(Arc::new({
                let runtime = Arc::clone(self);
                let call = runtime_call.clone();
                move |start| {
                    let runtime = Arc::clone(&runtime);
                    let call = call.clone();
                    Box::pin(async move { runtime.admit_effect(&call, start).await })
                }
            })),
            reauthorize: Some(Arc::new({
                let runtime = Arc::clone(self);
                move || {
                    let runtime = Arc::clone(&runtime);
                    let call = runtime_call.clone();
                    Box::pin(async move { runtime.authorize_attempt(call, true, 0).await })
                }
            })),
        };
        let bound = candidate.bind_call(call);
        let cancel = CancelSignal::new();
        let cancelled = cancel.clone();
        let listener = signal.add_listener(move || cancelled.cancel());
        let outcome = with_execution_hooks(
            hooks,
            bound.execute(&api.call_id, to_aiden_object(args.clone()), cancel, ToolUpdates::new()),
        )
        .await;
        signal.remove_listener(listener);
        lock(&self.execution_authorizations).remove(&authorization_key(&api));
        let task_key = api.task_id.to_string();
        let result = match outcome {
            Ok(agent_result) => {
                let is_error = agent_result.is_error.unwrap_or(false);
                let details = agent_result.details.as_ref().map(to_serde);
                if !is_error
                    && let Some(finished) = &self.config.tool_finished
                    && let Some(details) =
                        details.as_ref().filter(|details| mcp_app_capture_token(Some(details)).is_some())
                {
                    finished(&self.config.bot_id, &api.call_id, details, &api.run_request_ids());
                }
                let mut output: Vec<Value> =
                    agent_result.content.iter().map(|part| serde_json::to_value(part).unwrap_or(Value::Null)).collect();
                let hook_additions = self
                    .hook_additions(&api.call_id, candidate.tool.name(), &args, &output, is_error, &api, &signal)
                    .await;
                let hint = if is_error { None } else { self.settled_hint(&task_key, &api).await };
                if let Some(text) = hook_additions {
                    output.push(json!({ "type": "text", "text": text }));
                }
                if let Some(hint) = hint {
                    output.push(json!({ "type": "text", "text": format!("\n\n{hint}") }));
                }
                let usage = agent_result.usage.as_ref().and_then(|usage| serde_json::to_value(usage).ok());
                Ok(ToolExecutionResult {
                    output,
                    details,
                    is_error,
                    usage,
                    control: agent_result
                        .terminate
                        .map(|terminate| crate::durable_harness::ToolExecutionControl { terminate }),
                })
            }
            Err(failure) => Err(failure.0),
        };
        lock(&self.executed_approvals).remove(&task_key);
        result
    }

    async fn execute_codemode(
        self: &Arc<Self>,
        codemode_tool: Arc<dyn AgentTool>,
        args: Value,
        api: ToolExecutionApi,
        signal: BotSignal,
    ) -> Result<ToolExecutionResult, String> {
        let conversation = lock(&self.conversations).get(&api.conversation_id).cloned();
        let Some(conversation) = conversation else {
            return Err("The Bot conversation is unavailable.".to_owned());
        };
        lock(&self.nested).insert(
            api.call_id.clone(),
            NestedContext { api: api.clone(), conversation, signal: signal.clone(), seq: 0 },
        );
        let cancel = CancelSignal::new();
        let cancelled = cancel.clone();
        let listener = signal.add_listener(move || cancelled.cancel());
        let args = wrap_codemode_error_results(args);
        let outcome = codemode_tool.execute(&api.call_id, to_aiden_object(args), cancel, ToolUpdates::new()).await;
        signal.remove_listener(listener);
        lock(&self.nested).remove(&api.call_id);
        match outcome {
            Ok(result) => {
                let is_error = result.is_error.unwrap_or(false);
                Ok(agent_result_to_tool_result(result, None, false).with_is_error(is_error))
            }
            Err(failure) => Ok(ToolExecutionResult {
                output: vec![json!({ "type": "text", "text": failure.0 })],
                is_error: true,
                ..ToolExecutionResult::default()
            }),
        }
    }

    async fn execute_nested(
        self: &Arc<Self>,
        parent_tool_call_id: &str,
        name: &str,
        args: Value,
        _cancel: CancelSignal,
    ) -> CodemodeToolOutcome {
        let context = {
            let mut nested = lock(&self.nested);
            let Some(context) = nested.get_mut(parent_tool_call_id) else {
                return CodemodeToolOutcome {
                    result: AgentToolResult::text("The codemode script is no longer active."),
                    is_error: true,
                };
            };
            context.seq += 1;
            let seq = context.seq;
            let mut api = context.api.clone();
            api.call_id = format!("{parent_tool_call_id}/c{seq}");
            api.task_id = nested_task_id(context.api.task_id, seq as u64);
            (api, context.conversation.clone(), context.signal.clone())
        };
        let (nested_api, conversation, signal) = context;
        let candidate = lock(&self.current_candidates).iter().find(|candidate| candidate.tool.name() == name).cloned();
        let Some(candidate) = candidate else {
            return CodemodeToolOutcome {
                result: AgentToolResult::text(format!("Tool '{name}' is not available.")),
                is_error: true,
            };
        };
        let identity = approval_hash(&json!({ "toolName": name, "args": args }));
        // A crash or a pause replays the whole script: a call that settled answers as it did, and an unsafe
        // one that had started may have had its effect, so it never runs twice.
        let settled = match nested_api.read_memo(NESTED_RESULT_MEMO) {
            Ok(settled) => settled.map(serde_json::from_value::<NestedResultMemo>),
            Err(error) => return nested_error(error.to_string()),
        };
        match settled {
            Some(Ok(settled)) if settled.call == identity => {
                let result = ToolExecutionResult {
                    output: settled.output,
                    details: settled.details,
                    is_error: settled.is_error,
                    ..ToolExecutionResult::default()
                };
                return CodemodeToolOutcome { is_error: result.is_error, result: tool_result_to_agent_result(result) };
            }
            Some(_) => return nested_error("This script changed while it was interrupted. Run it again."),
            None => {}
        }
        match nested_api.read_memo(TOOL_STARTED_MEMO) {
            Ok(None) => {}
            Ok(Some(_)) if effective_tool_replay(&candidate) == ToolReplay::Safe => {}
            Ok(Some(_)) => return nested_error(TOOL_INTERRUPTED),
            Err(error) => return nested_error(error.to_string()),
        }
        let result = self.run_nested(candidate, args, nested_api.clone(), conversation, signal.clone()).await;
        // Stopped or paused mid-call: nothing settled.
        if !signal.aborted() {
            let memo = NestedResultMemo {
                call: identity,
                is_error: result.is_error,
                output: result.output.clone(),
                details: result.details.clone(),
            };
            let saved = serde_json::to_value(&memo)
                .map_err(|error| error.to_string())
                .and_then(|memo| nested_api.memo(NESTED_RESULT_MEMO, memo).map_err(|error| error.to_string()));
            if let Err(error) = saved {
                return nested_error(error);
            }
        }
        CodemodeToolOutcome { is_error: result.is_error, result: tool_result_to_agent_result(result) }
    }

    async fn run_nested(
        self: &Arc<Self>,
        candidate: BotToolCandidate,
        args: Value,
        api: ToolExecutionApi,
        conversation: DurableConversation,
        signal: BotSignal,
    ) -> ToolExecutionResult {
        let outcome = async {
            let owner = self.owner(&conversation, "tool").await?;
            let call = RuntimeCall {
                conversation,
                api: api.clone(),
                call_id: api.call_id.clone(),
                tool_name: candidate.tool.name().to_owned(),
                arguments: args.clone(),
                signal: signal.clone(),
                request_ids: owner.iter().map(|input| input.request_id.clone()).collect(),
                owner,
                nested: true,
            };
            self.authorize(call).await?;
            signal.check().map_err(|error| error.message().to_owned())?;
            api.memo(TOOL_STARTED_MEMO, Value::Bool(true)).map_err(|error| error.to_string())?;
            self.execute_offered_tool(Arc::new(candidate), args, api, signal).await
        };
        outcome.await.unwrap_or_else(|error| ToolExecutionResult {
            output: vec![json!({ "type": "text", "text": error })],
            is_error: true,
            ..ToolExecutionResult::default()
        })
    }

    async fn start_session(&self, conversation: &DurableConversation, request: &DurableModelRequest) {
        let state = lock(&self.session_start).clone();
        if state == "done" {
            return;
        }
        let source = if state == "compact" {
            "compact"
        } else if request
            .messages
            .iter()
            .any(|message| message.get("role").and_then(Value::as_str) == Some("assistant"))
        {
            "resume"
        } else {
            "startup"
        };
        *lock(&self.session_start) = "done".to_owned();
        let Some(client) = self.hooks().await else { return };
        if !client.has(BotHookEvent::SessionStart, None) {
            return;
        }
        let mut payload = BotHookPayload::new(BotHookEvent::SessionStart);
        payload.source = Some(source.to_owned());
        let outcome = client
            .dispatch(
                BotHookEvent::SessionStart,
                payload,
                Some(format!("SessionStart:bot:{}:{}", self.config.bot_id, conversation.id())),
                None,
            )
            .await;
        let text = hook_context_text(outcome.as_ref().and_then(|outcome| outcome.additional_context.as_deref()));
        *lock(&self.session_context) = text.map(|text| (run_key_of(conversation), text));
    }

    async fn record_assistant_responses(
        &self,
        conversation: &DurableConversation,
        request_ids: &[Option<String>],
        entries: &[EntryRecord],
    ) {
        let Some(spending) = self.config.spending.clone() else { return };
        for entry in entries {
            if entry.kind != ASSISTANT_ENTRY_KIND {
                continue;
            }
            let key = format!("{}:{}", conversation.id(), entry.id);
            if lock(&self.processed_assistant).contains(&key) {
                continue;
            }
            if let Some(message_json) = entry.model.first()
                && let Ok(message) = serde_json::from_value::<AssistantMessage>(message_json.clone())
            {
                let _ = (spending.record)(&self.config.bot_id, request_ids, &message).await;
            }
            lock(&self.processed_assistant).insert(key);
        }
    }

    async fn sections_text(&self, index: usize) -> Result<Option<String>, String> {
        let cached = lock(&self.sections).clone();
        let list = match cached {
            Some(list) => list,
            None => {
                let Some(resolver) = &self.config.system_sections else { return Ok(None) };
                let names = self.offered_tool_names();
                let resolved: Vec<String> =
                    resolver(&names).await?.into_iter().take(BOT_SECTION_KEYS.len() - 1).collect();
                *lock(&self.sections) = Some(resolved.clone());
                resolved
            }
        };
        Ok(list.get(index).filter(|text| !text.is_empty()).cloned())
    }

    async fn before_request(
        self: &Arc<Self>,
        conversation: DurableConversation,
        mut request: DurableModelRequest,
        entries: Vec<EntryRecord>,
    ) -> Result<DurableModelRequest, String> {
        self.remember_conversation(&conversation);
        let conv_id = conversation.id().to_owned();
        let owner_opt = self.read_run_owner(&conversation, "request").await?;
        let owner = owner_opt.clone().unwrap_or_default();
        let message_expired = self.expired(&owner);
        if message_expired
            && owner
                .iter()
                .all(|input| input.message.is_err() || is_bot_message_request_id(input.request_id.as_deref()))
        {
            return Err("This Bot message expired.".to_owned());
        }
        if !self.refresh_admitted() {
            if let Some(readmit) = self.config.readmit.clone() {
                match readmit(&self.config.bot_id).await {
                    Ok(readmission) => {
                        if !readmission.ok {
                            *lock(&self.admission_failure) = Some(readmission.clone());
                            let message = if readmission.reason.as_deref() == Some("bot_missing") {
                                "This Bot no longer exists."
                            } else {
                                "This Bot's access changed. Review it in Settings."
                            };
                            return Err(message.to_owned());
                        }
                        *lock(&self.admission_failure) = None;
                    }
                    Err(error) => return Err(error),
                }
            }
            *lock(&self.admitted) = true;
        }
        self.start_session(&conversation, &request).await;
        let request_ids: Vec<Option<String>> = owner.iter().map(|input| input.request_id.clone()).collect();
        if self.config.spending.is_some() {
            self.record_assistant_responses(&conversation, &request_ids, &entries).await;
        }
        let no_owner = owner_opt.is_none() || owner.is_empty();
        if message_expired || no_owner {
            lock(&self.withheld_tools).insert(conv_id.clone());
        } else {
            lock(&self.withheld_tools).remove(&conv_id);
        }
        if let Some(spending) = self.config.spending.clone() {
            let refusal = (spending.refusal)(&self.config.bot_id, &request_ids).await.unwrap_or(None);
            if let Some(refusal) = refusal {
                return Err(refusal);
            }
        }
        let mut messages = if message_expired || no_owner {
            without_tools_by(request.messages.clone(), |_| true)
        } else {
            request.messages.clone()
        };
        if self.config.disclose_browser_tools && !entries_disclosed_browser(&entries) {
            request.tool_names.retain(|name| !is_browser_tool_name(name));
            messages = without_tools_by(messages, is_browser_tool_name);
        }
        let on_demand = lock(&self.on_demand_names).clone();
        if !on_demand.is_empty() {
            if let Some(controller) = lock(&self.on_demand_tools).clone() {
                let agent_messages = tool_result_messages_from_values(&messages);
                let _ = controller.prepare(&agent_messages, &[]);
            }
            let withheld = withheld_on_demand_in_values(&messages, &on_demand);
            if !withheld.is_empty() {
                request.tool_names.retain(|name| !withheld.contains(name));
                messages = without_tools_by(messages, |name| withheld.contains(name));
            }
        }
        if message_expired || no_owner {
            request.tool_names.clear();
        }
        // Images are cut in batches, shared with workspace chats, so earlier messages stay
        // byte-identical between cuts. A text-only Bot keeps its references to the person's images.
        if let Some(image_input) = &self.config.image_input
            && !image_input(&self.config.bot_id).await?
        {
            with_image_references(&mut messages);
        }
        messages = crate::durable_harness::trim_request_images(messages);
        messages = without_removed_memory(messages);
        if let Some(prompt_tail) = self.config.prompt_tail.clone() {
            if let Some(latest_key) = messages.iter().rev().find_map(prompt_tail_key) {
                let already = lock(&self.prompt_tails).iter().any(|(key, _)| key == &latest_key);
                if !already {
                    let names = self.installed_tool_names();
                    let tail = prompt_tail(&names).await?;
                    let mut tails = lock(&self.prompt_tails);
                    if !tails.iter().any(|(key, _)| key == &latest_key) {
                        tails.push_back((latest_key, tail));
                        while tails.len() > MAX_PROMPT_TAILS {
                            tails.pop_front();
                        }
                    }
                }
            }
            let snapshot: Vec<(String, String)> = lock(&self.prompt_tails).iter().cloned().collect();
            messages = messages
                .into_iter()
                .map(|message| {
                    let tail = prompt_tail_key(&message)
                        .and_then(|key| snapshot.iter().find(|(k, _)| k == &key).map(|(_, value)| value.as_str()));
                    match tail {
                        Some(text) if !text.is_empty() => with_appended_text(message, text),
                        _ => message,
                    }
                })
                .collect();
        }
        if let Some((context_key, context_text)) = lock(&self.session_context).clone() {
            if context_key == run_key_of(&conversation) {
                if let Some(index) =
                    messages.iter().rposition(|message| message.get("role").and_then(Value::as_str) == Some("user"))
                {
                    let message = messages.remove(index);
                    messages.insert(index, with_appended_text(message, &context_text));
                }
            } else {
                *lock(&self.session_context) = None;
            }
        }
        let final_owner = self.read_run_owner(&conversation, "request").await?.unwrap_or_default();
        let final_expired = self.expired(&final_owner);
        if final_expired
            && final_owner
                .iter()
                .all(|input| input.message.is_err() || is_bot_message_request_id(input.request_id.as_deref()))
        {
            return Err("This Bot message expired.".to_owned());
        }
        if final_expired || final_owner.is_empty() {
            request.tool_names.clear();
            messages = without_tools_by(messages, |_| true);
            lock(&self.withheld_tools).insert(conv_id);
        }
        request.messages = messages;
        Ok(request)
    }

    async fn after_turn(self: &Arc<Self>, conversation: DurableConversation, _submission_id: u64, status: String) {
        self.remember_conversation(&conversation);
        let owner = self.owner(&conversation, "tool").await.unwrap_or_default();
        let request_ids: Vec<Option<String>> = owner.iter().map(|input| input.request_id.clone()).collect();
        if self.config.spending.is_some()
            && let Ok(page) = conversation.entries(EntryScanOrder::Ascending, 100_000, None)
        {
            self.record_assistant_responses(&conversation, &request_ids, &page.items).await;
        }
        if status == "done"
            && let Some(after_reply) = self.config.after_reply.clone()
        {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| after_reply(&self.config.bot_id)));
        }
    }

    async fn before_tool(
        self: &Arc<Self>,
        conversation: DurableConversation,
        tool_call: aiden_pi_ai::types::ToolCall,
        arguments: Value,
        api: ToolExecutionApi,
        signal: BotSignal,
    ) -> Result<BeforeToolCallDecision, String> {
        self.remember_conversation(&conversation);
        let conv_id = conversation.id().to_owned();
        if lock(&self.withheld_tools).contains(&conv_id) {
            return Ok(BeforeToolCallDecision::Block(format!("Tool '{}' is not available.", tool_call.name)));
        }
        let owner = match self.read_run_owner(&conversation, "tool").await {
            Ok(Some(owner)) => owner,
            Ok(None) => Vec::new(),
            Err(error) => return Ok(BeforeToolCallDecision::Block(error)),
        };
        let request_ids = owner.iter().map(|input| input.request_id.clone()).collect();
        let call = RuntimeCall {
            conversation,
            api,
            call_id: tool_call.id,
            tool_name: tool_call.name,
            arguments,
            signal,
            owner,
            request_ids,
            nested: false,
        };
        Ok(match self.authorize(call).await {
            Ok(()) => BeforeToolCallDecision::Allow,
            Err(reason) => BeforeToolCallDecision::Block(reason),
        })
    }

    fn install_sections(self: &Arc<Self>, registry: &DurableRegistry) {
        if self.config.system_sections.is_none() && self.config.memory_section.is_none() {
            return;
        }
        let mut durable = Vec::with_capacity(BOT_SECTION_KEYS.len());
        for (index, &key) in BOT_SECTION_KEYS.iter().enumerate() {
            let runtime = Arc::clone(self);
            let section_key = key.to_owned();
            durable.push(DurableSection {
                key: section_key.clone(),
                resolve: Arc::new({
                    let section_key = section_key.clone();
                    move || {
                        let runtime = Arc::clone(&runtime);
                        let section_key = section_key.clone();
                        Box::pin(async move {
                            if section_key == MEMORY_SECTION_KEY {
                                let Some(resolver) = runtime.config.memory_section.clone() else { return Ok(None) };
                                let memory_offered =
                                    runtime.installed_tool_names().iter().any(|name| name == MEMORY_TOOL_NAME);
                                let text = resolver(memory_offered).await?;
                                return Ok(if text.is_empty() { None } else { Some(text) });
                            }
                            runtime.sections_text(index).await
                        })
                    }
                }),
            });
        }
        registry.set_sections(durable);
    }
}

fn run_key_of(conversation: &DurableConversation) -> String {
    format!(
        "{}\u{0}{}",
        conversation.id(),
        conversation.running_inputs().iter().map(u64::to_string).collect::<Vec<_>>().join(",")
    )
}

impl ToolExecutionResult {
    fn with_is_error(mut self, is_error: bool) -> Self {
        self.is_error = is_error;
        self
    }
}

/// Handle to a rich Bot extension runtime.
#[derive(Clone)]
pub struct BotExtensionRuntimeHandle {
    runtime: Arc<Runtime>,
}

impl BotExtensionRuntimeHandle {
    /// Re-read the Bot's sections and tools for the next turn.
    pub async fn refresh(&self) -> Result<(), String> {
        self.runtime.refresh().await
    }

    /// The readmission failure that stopped the latest request, if any.
    pub fn admission_failure(&self) -> Option<BotReadmission> {
        lock(&self.runtime.admission_failure).clone()
    }

    /// Wrap a model provider with the Bot's Stop hooks (the extension's `onYield`).
    pub fn wrap_model_provider(&self, models: Arc<dyn DurableModelProvider>) -> Arc<dyn DurableModelProvider> {
        Arc::new(BotExtensionModelProvider { runtime: Arc::clone(&self.runtime), models })
    }

    /// Run the Bot's PreCompact hooks and `beforeCompact` port before compaction.
    pub async fn before_compact(&self, reason: &str, conversation: Option<&DurableConversation>) -> Option<String> {
        self.runtime.before_compact(reason, conversation).await
    }

    /// Compact a conversation after running the Bot's PreCompact hooks (`CompactionTask.beforeCompact`).
    pub async fn compact_with_hooks(&self, conversation: &DurableConversation, reason: &str) -> Result<u64, String> {
        let _ = self.before_compact(reason, Some(conversation)).await;
        conversation.compact().map_err(|error| error.to_string())
    }
}

impl Runtime {
    async fn before_compact(&self, reason: &str, conversation: Option<&DurableConversation>) -> Option<String> {
        if let Some(client) = self.hooks().await {
            let mut payload = BotHookPayload::new(BotHookEvent::PreCompact);
            payload.trigger = Some(if reason == "manual" { "manual" } else { "auto" }.to_owned());
            payload.extra.insert("aiden_reason".to_owned(), Value::String(reason.to_owned()));
            let key = format!(
                "PreCompact:bot:{}:{}",
                self.config.bot_id,
                conversation.map_or_else(|| "global".to_owned(), |conversation| conversation.id().to_owned())
            );
            if client.has(BotHookEvent::PreCompact, None) {
                let client_clone = client.clone();
                tokio::spawn(async move {
                    let _ = client_clone.dispatch(BotHookEvent::PreCompact, payload, Some(key), None).await;
                });
            }
            if *lock(&self.session_start) == "done" {
                *lock(&self.session_start) = "compact".to_owned();
            }
        }
        let before_compact = self.config.before_compact.clone()?;
        let memory_offered = self.installed_tool_names().iter().any(|name| name == MEMORY_TOOL_NAME);
        before_compact(self.config.bot_id.clone(), reason.to_owned(), memory_offered, conversation.cloned())
            .await
            .ok()
            .flatten()
    }
}

struct BotExtensionModelProvider {
    runtime: Arc<Runtime>,
    models: Arc<dyn DurableModelProvider>,
}

impl DurableModelProvider for BotExtensionModelProvider {
    fn generate(&self, request: DurableModelRequest, signal: BotSignal) -> BoxFuture<Result<AssistantMessage, String>> {
        self.generate_streaming(request, signal, Arc::new(|_| {}))
    }

    fn generate_streaming(
        &self,
        request: DurableModelRequest,
        signal: BotSignal,
        partial: crate::durable_harness::DurablePartialSink,
    ) -> BoxFuture<Result<AssistantMessage, String>> {
        let runtime = Arc::clone(&self.runtime);
        let models = Arc::clone(&self.models);
        Box::pin(async move {
            let run_key = format!(
                "{}\u{0}{}",
                request.conversation_id,
                prompt_tail_key_value(request.messages.last()).unwrap_or_default()
            );
            let mut current_request = request;
            let mut continuation_count = runtime.halt_stop_contractions(&run_key).unwrap_or(0);
            loop {
                let message =
                    models.generate_streaming(current_request.clone(), signal.clone(), Arc::clone(&partial)).await?;
                if message.stop_reason != aiden_pi_ai::types::StopReason::Stop {
                    runtime.clear_stop_continuations(&run_key);
                    return Ok(message);
                }
                let Some(client) = runtime.hooks().await else {
                    return Ok(message);
                };
                if !client.has(BotHookEvent::Stop, None) {
                    return Ok(message);
                }
                if continuation_count >= MAX_STOP_HOOK_CONTINUATIONS {
                    runtime.clear_stop_continuations(&run_key);
                    return Ok(message);
                }
                if signal.aborted() {
                    runtime.clear_stop_continuations(&run_key);
                    return Ok(message);
                }
                let mut payload = BotHookPayload::new(BotHookEvent::Stop);
                payload.stop_hook_active = Some(continuation_count > 0);
                let outcome = client
                    .dispatch(
                        BotHookEvent::Stop,
                        payload,
                        Some(format!("Stop:bot:{}:{}:{}", runtime.config.bot_id, run_key, continuation_count)),
                        Some(signal.clone()),
                    )
                    .await;
                if signal.aborted() {
                    runtime.clear_stop_continuations(&run_key);
                    return Ok(message);
                }
                let Some(continuation) = hook_stop_continuation(outcome.as_ref()) else {
                    runtime.clear_stop_continuations(&run_key);
                    return Ok(message);
                };
                continuation_count = runtime.bump_stop_continuations(&run_key);
                let mut assistant_json = serde_json::to_value(&message).unwrap_or_else(|_| json!({}));
                if let Some(object) = assistant_json.as_object_mut() {
                    object.insert("role".to_owned(), Value::String("assistant".to_owned()));
                }
                current_request.messages.push(assistant_json);
                current_request.messages.push(json!({
                    "role": "user",
                    "content": [{ "type": "text", "text": continuation }],
                    "timestamp": 0,
                }));
            }
        })
    }
}

fn prompt_tail_key_value(message: Option<&Value>) -> Option<String> {
    message.and_then(prompt_tail_key)
}

struct BotMemoryAgentTool {
    declaration: aiden_bots::memory::transcript::ToolDeclaration,
    parameters: aiden_json::Value,
    tool: Arc<dyn aiden_bots::memory::transcript::MemoryTool>,
}

#[async_trait::async_trait]
impl AgentTool for BotMemoryAgentTool {
    fn name(&self) -> &str {
        &self.declaration.name
    }
    fn description(&self) -> &str {
        &self.declaration.description
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: aiden_json::Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let params = serde_json::json!(to_serde(&aiden_json::Value::Object(arguments)));
        let signal = aiden_bots::memory::transcript::CancelSignal::new();
        let output =
            self.tool.execute(tool_call_id, &params, &signal).map_err(|error| ToolFailure(error.to_string()))?;
        let content: Vec<aiden_pi_ai::Content> = output
            .content
            .into_iter()
            .map(|part| match part {
                aiden_bots::memory::transcript::ContentPart::Text { text } => aiden_pi_ai::Content::text(text),
                aiden_bots::memory::transcript::ContentPart::Thinking { thinking } => {
                    aiden_pi_ai::Content::text(thinking)
                }
                aiden_bots::memory::transcript::ContentPart::ToolCall { name, .. } => aiden_pi_ai::Content::text(name),
            })
            .collect();
        let details = serde_json::to_value(&output.details).ok().map(|value| to_aiden(&value));
        Ok(AgentToolResult { content, details, is_error: Some(output.is_error), ..AgentToolResult::default() })
    }
}

/// Adapt the `bot_memory` memory tool into an [`AgentTool`] candidate.
pub fn bot_memory_agent_tool(
    bot_id: impl Into<String>,
    memory: Arc<dyn aiden_bots::memory::service::BotMemoryAccess>,
) -> Arc<dyn AgentTool> {
    let tool = aiden_bots::memory::tool::create_bot_memory_tool(
        bot_id,
        memory,
        aiden_bots::memory::tool::BotMemoryToolOptions::new(),
    );
    let declaration = tool.declaration();
    let parameters = to_aiden(&declaration.parameters);
    Arc::new(BotMemoryAgentTool { declaration, parameters, tool })
}

/// Install the rich Bot extension runtime onto `registry`.
pub async fn install_bot_extension_runtime(
    registry: &DurableRegistry,
    config: BotExtensionRuntimeConfig,
) -> Result<BotExtensionRuntimeHandle, String> {
    let runtime = Arc::new(Runtime {
        config,
        registry: registry.clone(),
        sections: Mutex::new(None),
        prompt_tails: Mutex::new(VecDeque::new()),
        declined: Mutex::new(DeclinedActions::default()),
        admitted: Mutex::new(false),
        admission_failure: Mutex::new(None),
        hook_client: Mutex::new(None),
        session_start: Mutex::new("pending".to_owned()),
        session_context: Mutex::new(None),
        stop_continuations: Mutex::new(VecDeque::new()),
        context_marks: Mutex::new(HashMap::new()),
        executed_approvals: Mutex::new(HashMap::new()),
        execution_authorizations: Mutex::new(HashMap::new()),
        processed_assistant: Mutex::new(HashSet::new()),
        conversations: Mutex::new(HashMap::new()),
        nested: Mutex::new(HashMap::new()),
        current_candidates: Mutex::new(Vec::new()),
        scriptable: Mutex::new(Vec::new()),
        on_demand_names: Mutex::new(HashSet::new()),
        on_demand_tools: Mutex::new(None),
        withheld_tools: Mutex::new(HashSet::new()),
        identity_lock: Mutex::new(()),
        publication_probes: Mutex::new(HashMap::new()),
    });
    runtime.refresh().await?;
    runtime.install_sections(registry);
    let requests = Arc::clone(&runtime);
    registry.on_before_request(Arc::new(move |conversation, request, entries| {
        let runtime = Arc::clone(&requests);
        Box::pin(async move { runtime.before_request(conversation, request, entries).await })
    }));
    let tools = Arc::clone(&runtime);
    registry.on_before_tool_call(Arc::new(move |conversation, tool_call, arguments, api, signal| {
        let runtime = Arc::clone(&tools);
        Box::pin(async move { runtime.before_tool(conversation, tool_call, arguments, api, signal).await })
    }));
    let turns = Arc::clone(&runtime);
    registry.on_after_turn(Arc::new(move |conversation, submission_id, status| {
        let runtime = Arc::clone(&turns);
        Box::pin(async move { runtime.after_turn(conversation, submission_id, status).await })
    }));
    Ok(BotExtensionRuntimeHandle { runtime })
}
