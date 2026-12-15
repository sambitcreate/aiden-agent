//! The `aiden-bot` durable extension (`main/services/bot-runtime/bot-extension.ts`).
//!
//! It stands between the model and every effect of a Bot turn: no model request and no tool call runs
//! for an expired or unverified Bot message, a call is checked against the Bot's current access, its
//! rules and the approval gate, and a card the person must answer keeps its identity across a restart.
//!
//! Not here yet: folder hooks, codemode, remembered approvals and the Auto judge.

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_approvals::gate::PlanCover;
use aiden_bots::file_tool_router::BOT_FILE_TOOL_NAMES;
use aiden_bots::memory::prompt::bot_memory_section_removed_from;
use aiden_bots::messages::shared::{BotMessageTurnKind, bot_message_turn_of, is_bot_message_request_id};
use aiden_bots::rules::types::BotRule;
use aiden_browser::policies::is_browser_tool_name;
use aiden_mcp::identity::has_mcp_agent_tool_name_shape;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bot_approval_tallies::{BotApprovalAnswer, BotApprovalDecision, BotApprovalSource};
use crate::bot_approvals::BotApprovalOwner;
use crate::bot_call_decision::{BotCallDecision, BotCallFacts, decide_bot_call};
use crate::bot_handoffs::{BotRuleHandoffRequest, record_rule_handoff_entry};
use crate::bot_input_entry::{BOT_MESSAGE_INPUT_KIND, BotMessageInputMetadata};
use crate::bot_tool_assembly::canonical_json_string;
use crate::bot_tool_policy::BOT_BROWSER_GATEWAY_TOOL;
use crate::contracts::{
    BotHandoffAnswer, BotHandoffKind, BotHandoffOutcome, BotHandoffResultDetails, BotHandoffRule, HandoffOpenUrl,
    handoff_skipped_text, is_bot_handoff_open_url, rule_handoff_done_block, rule_unattended_block,
};
use crate::durable_harness::{
    BeforeToolCallDecision, DurableConversation, DurableRegistry, DurableSection, EntryRecord, TOOL_RESULT_ENTRY_KIND,
    ToolExecutionApi,
};
use crate::error::BotSignal;
use crate::tools::{BotLiveApproval, BotToolCallCheck};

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
/// Durable entry kind storing host-assigned unnamed input identities.
pub const BOT_INPUT_IDENTITY_ENTRY: &str = "aiden.bot-input-identity";
/// The card a rule opened for this call.
const APPROVAL_MEMO: &str = "aiden.approval";
/// The person's answer to it, applied as answered whatever the rules say later.
const HANDOFF_ANSWER_MEMO: &str = "aiden.handoff.answer";
/// How often a call is decided again because its card went stale while it waited.
const MAX_DECISIONS: usize = 4;
/// Runs whose declined actions are remembered.
const DECLINED_RUNS_KEPT: usize = 64;

const NO_INPUT: &str = "This tool is not available without an active input.";
const EXPIRED: &str = "This Bot message expired. No further actions can run.";
const NOBODY_APPROVED: &str = "The approval window expired. Nobody approved this action.";
const DECLINED: &str = "The person declined this action.";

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
