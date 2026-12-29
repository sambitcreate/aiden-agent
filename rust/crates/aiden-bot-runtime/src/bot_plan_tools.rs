//! The `propose_plan` and `plan_step` tools for Bot turns (`main/services/bot-runtime/bot-plan-tools.ts`).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_bots::messages::shared::{BotMessageTurnKind, bot_message_turn_of};
use aiden_bots::plans::authority::BotPlanAuthority;
use aiden_bots::plans::model::{
    BOT_PLAN_LIMITS, BOT_PLAN_MAX_MS, BOT_PLAN_STEP_TOOL_NAME, BOT_PROPOSE_PLAN_TOOL_NAME, BotPlanDecision,
    BotPlanItem, BotPlanProposal, BotPlanStatus, BotPlanValidation, BotPlanView, without_bot_handoff_controls,
};
use aiden_bots::plans::plans::{BotPlanRequest, BotPlanRequestResult, BotPlanStepMark, BotPlanStepOutcome, BotPlans};
use aiden_bots::plans::ports::{BotPlanAccessPort, PlanAccessGrant, WaitingAnnouncement};
use aiden_bots::plans::runtime::{PlanError, PlanSignal};
use aiden_bots::plans::store::is_bot_plan_proposal;
use aiden_json::Object;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bot_tool_policy::bot_ingress_allows_tool;
use crate::error::{BotError, BotResult, now_ms, random_uuid};
use crate::tools::{BotToolCall, BotToolCandidate, BotToolReplay, arguments_to_serde, text_result, to_aiden};

/// `BOT_PLAN_MEMO`.
pub const BOT_PLAN_MEMO: &str = "aiden.plan";

const DESCRIPTION: &str = "Ask the person to approve a whole task at once instead of one card per step. Use it before a task that will need several approvals. `steps` are plain sentences the person reads, never commands or code. `covers` lists exactly what may run without asking: connected-app actions that change things (`connector`, with the exact tool names), clicks and typing on one site (`site`), folders (`files`), the shell in your folder (`shell`), and Ask first rules by their name (`rule`). Anything not covered still asks on its own card. Passwords, codes, money and Computer Use on the person's Mac are never covered. Wait for the answer. After approval, call plan_step as you finish each step.";
const ENDED: &str = "This plan has ended. Ask again for a new task.";
const UNAVAILABLE: &str =
    "The authoritative Bot message delivery is unavailable. This plan didn't start. Ask again in a new task.";

/// `BotPlanToolDeps.validate`.
pub type BotPlanValidateFn =
    Arc<dyn Fn(&str, &Value, Option<&BotToolCall>) -> BotResult<BotPlanValidation> + Send + Sync>;
/// `BotPlanToolDeps.botName`.
pub type BotPlanBotNameFn = Arc<dyn Fn(&str) -> BotResult<Option<String>> + Send + Sync>;
/// `now`.
pub type BotPlanNowFn = Arc<dyn Fn() -> i64 + Send + Sync>;

/// The plans operations the tools call (`Pick<BotPlans, "request" | "markStep" | "grantFreshAccess" | "respond" | "current">`).
pub trait BotPlanToolPlansPort: Send + Sync {
    /// `request`.
    fn request(&self, request: BotPlanRequest) -> BotResult<BotPlanRequestResult>;
    /// `grantFreshAccess`.
    fn grant_fresh_access(
        &self,
        bot_id: &str,
        plan_id: &str,
        apply: Box<dyn FnOnce() -> Result<(), PlanError> + Send>,
    ) -> BotResult<bool>;
    /// `respond`.
    fn respond(&self, bot_id: &str, plan_id: &str, decision: BotPlanDecision) -> BotResult<()>;
    /// `markStep`.
    fn mark_step(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        step: i64,
        status: BotPlanStepMark,
    ) -> BotResult<BotPlanStepOutcome>;
    /// `current`.
    fn current(&self, bot_id: &str, plan_id: Option<&str>) -> BotResult<Option<BotPlanView>>;
}

/// A port over the real `BotPlans` service.
#[derive(Clone)]
pub struct BotPlansToolPort {
    plans: Arc<BotPlans>,
}

impl BotPlansToolPort {
    /// Wrap the real plans service.
    pub fn new(plans: Arc<BotPlans>) -> Self {
        Self { plans }
    }
}

impl BotPlanToolPlansPort for BotPlansToolPort {
    fn request(&self, request: BotPlanRequest) -> BotResult<BotPlanRequestResult> {
        self.plans.request(request).wait().map_err(BotError::from)
    }

    fn grant_fresh_access(
        &self,
        bot_id: &str,
        plan_id: &str,
        apply: Box<dyn FnOnce() -> Result<(), PlanError> + Send>,
    ) -> BotResult<bool> {
        self.plans.grant_fresh_access(bot_id, plan_id, apply).wait().map_err(BotError::from)
    }

    fn respond(&self, bot_id: &str, plan_id: &str, decision: BotPlanDecision) -> BotResult<()> {
        self.plans.respond(bot_id, plan_id, decision).wait().map(|_| ()).map_err(BotError::from)
    }

    fn mark_step(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        step: i64,
        status: BotPlanStepMark,
    ) -> BotResult<BotPlanStepOutcome> {
        self.plans.mark_step(bot_id, request_ids, step, status).wait().map_err(BotError::from)
    }

    fn current(&self, bot_id: &str, plan_id: Option<&str>) -> BotResult<Option<BotPlanView>> {
        self.plans.current(bot_id, plan_id).wait().map_err(BotError::from)
    }
}

/// The Bot-turn port the tools read (`BotPlanBotTurnPort`).
pub trait BotPlanToolBotTurns: Send + Sync {
    /// The Bot that originated a joined input, when one did.
    fn origin_of(&self, request_ids: &[Option<String>]) -> Option<String>;
    /// Announce that a Bot is waiting on a plan card.
    fn announce_waiting(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        what: &str,
        wait_id: &str,
    ) -> BotResult<Option<WaitingAnnouncement>>;
}

impl<T: aiden_bots::plans::ports::BotPlanBotTurnPort + 'static> BotPlanToolBotTurns for T {
    fn origin_of(&self, request_ids: &[Option<String>]) -> Option<String> {
        <Self as aiden_bots::plans::ports::BotPlanBotTurnPort>::origin_of(self, request_ids)
    }

    fn announce_waiting(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        what: &str,
        wait_id: &str,
    ) -> BotResult<Option<WaitingAnnouncement>> {
        Ok(<Self as aiden_bots::plans::ports::BotPlanBotTurnPort>::announce_waiting(
            self,
            bot_id,
            request_ids,
            what,
            wait_id,
        ))
    }
}

/// `BotPlanToolDeps`.
#[derive(Clone)]
pub struct BotPlanToolDeps {
    /// `Pick<BotPlans, ...>`.
    pub plans: Arc<dyn BotPlanToolPlansPort>,
    /// Validate and capture the proposal.
    pub validate: BotPlanValidateFn,
    /// Folder scope and one-use grants.
    pub access: Option<Arc<dyn BotPlanAccessPort>>,
    /// Authoritative Bot delivery.
    pub bot_turns: Option<Arc<dyn BotPlanToolBotTurns>>,
    /// Bot display name.
    pub bot_name: BotPlanBotNameFn,
    /// Time source.
    pub now: Option<BotPlanNowFn>,
}

impl BotPlanToolDeps {
    fn clock_now(&self) -> i64 {
        self.now.as_ref().map_or_else(now_ms, |now| now())
    }
}

/// Convert a tool-adapter call to the plans authority's call shape.
pub fn plan_tool_call(call: &BotToolCall) -> aiden_bots::plans::domain::BotToolCall {
    let signal = PlanSignal::new();
    if call.signal.aborted() {
        signal.abort();
    } else {
        let target = signal.clone();
        let source = call.signal.clone();
        call.signal.add_listener(move || {
            if !target.aborted() {
                target.abort();
            }
            let _ = &source;
        });
    }
    let mut plan_call = aiden_bots::plans::domain::BotToolCall::new(call.call_id.clone(), signal);
    plan_call.task_id = call.task_id.clone();
    if let Some(check) = call.assert_run_active.clone() {
        plan_call.assert_run_active =
            Some(Arc::new(move || check().map_err(|error| PlanError::new(error.message().to_owned()))));
    }
    if let Some(run_input_ids) = call.run_input_ids.clone() {
        plan_call.run_input_ids =
            Some(Arc::new(move || run_input_ids().map_err(|error| PlanError::new(error.message().to_owned()))));
    }
    if let Some(run_request_ids) = call.run_request_ids.clone() {
        plan_call.run_request_ids =
            Some(Arc::new(move || run_request_ids().map_err(|error| PlanError::new(error.message().to_owned()))));
    }
    plan_call
}

/// A validation closure backed by the real `BotPlanAuthority`.
pub fn bot_plan_validate_with_authority(authority: Arc<BotPlanAuthority>) -> BotPlanValidateFn {
    Arc::new(move |bot_id, input, call| {
        let plan_call = call.map(plan_tool_call);
        authority.validate(bot_id, input, plan_call.as_ref()).map_err(BotError::from)
    })
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned()),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            let parts: Vec<String> = entries
                .into_iter()
                .map(|(key, entry)| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_owned()),
                        canonical_json(entry)
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn input_hash(value: &Value) -> String {
    let digest = Sha256::digest(canonical_json(value).as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn nonempty_ids(ids: &[String]) -> bool {
    let unique: HashSet<&String> = ids.iter().collect();
    !ids.is_empty()
        && ids.len() <= 256
        && ids.iter().all(|id| !id.trim().is_empty() && id.chars().count() <= 256)
        && unique.len() == ids.len()
}

fn valid_plan_id(plan_id: &str) -> bool {
    let count = plan_id.chars().count();
    (1..=64).contains(&count) && plan_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn memo_invalid() -> BotError {
    BotError::new("The saved plan identity is unavailable. Ask again in a new task.")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanMemo {
    plan_id: String,
    input_hash: String,
    tool_call_id: String,
    task_id: String,
    request_ids: Vec<String>,
    proposal: BotPlanProposal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<String>,
}

fn memo_of(value: &Value) -> BotResult<PlanMemo> {
    let Some(record) = value.as_object() else { return Err(memo_invalid()) };
    if !value.is_object() || value.is_array() {
        return Err(memo_invalid());
    }
    let plan_id =
        record.get("planId").and_then(Value::as_str).filter(|id| valid_plan_id(id)).ok_or_else(memo_invalid)?;
    if !record.get("inputHash").is_some_and(Value::is_string)
        || !record.get("toolCallId").is_some_and(Value::is_string)
        || !record.get("taskId").is_some_and(Value::is_string)
    {
        return Err(memo_invalid());
    }
    let Some(request_ids_value) = record.get("requestIds").and_then(Value::as_array) else {
        return Err(memo_invalid());
    };
    let mut request_ids = Vec::with_capacity(request_ids_value.len());
    for id in request_ids_value {
        let Some(id) = id.as_str() else { return Err(memo_invalid()) };
        request_ids.push(id.to_owned());
    }
    if !nonempty_ids(&request_ids) {
        return Err(memo_invalid());
    }
    let Some(proposal_value) = record.get("proposal") else { return Err(memo_invalid()) };
    let Ok(proposal) = serde_json::from_value::<BotPlanProposal>(proposal_value.clone()) else {
        return Err(memo_invalid());
    };
    if !is_bot_plan_proposal(&proposal) {
        return Err(memo_invalid());
    }
    let from = match record.get("from") {
        None => None,
        Some(Value::String(from)) => Some(from.clone()),
        Some(_) => return Err(memo_invalid()),
    };
    Ok(PlanMemo {
        plan_id: plan_id.to_owned(),
        input_hash: record.get("inputHash").and_then(Value::as_str).unwrap_or("").to_owned(),
        tool_call_id: record.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_owned(),
        task_id: record.get("taskId").and_then(Value::as_str).unwrap_or("").to_owned(),
        request_ids,
        proposal,
        from,
    })
}

fn current_run(call: &BotToolCall, tool: &str) -> BotResult<(Vec<Option<String>>, Vec<String>)> {
    if call.signal.aborted() {
        return Err(BotError::Aborted(call.signal.reason_or("The operation was aborted.")));
    }
    if call.assert_run_active.is_none() || call.run_request_ids.is_none() || call.run_input_ids.is_none() {
        return Err(BotError::new("The owning Bot run is unavailable."));
    }
    call.assert_active()?;
    let raw = call.request_ids()?;
    let refs: Vec<Option<&str>> = raw.iter().map(|id| id.as_deref()).collect();
    if !bot_ingress_allows_tool(tool, &refs) {
        return Err(BotError::new("Plans are off for this Bot turn."));
    }
    let ids = call.input_ids()?;
    if !nonempty_ids(&ids) || ids.len() != raw.len() {
        return Err(BotError::new("The owning Bot input identities are unavailable."));
    }
    if call.signal.aborted() {
        return Err(BotError::Aborted(call.signal.reason_or("The operation was aborted.")));
    }
    Ok((raw, ids))
}

fn message_from(raw: &[Option<String>]) -> Option<String> {
    raw.iter().find_map(|id| match bot_message_turn_of(id.as_deref()) {
        BotMessageTurnKind::Message { from_bot_id, .. } => Some(from_bot_id),
        _ => None,
    })
}

fn result(text: impl Into<String>, is_error: bool) -> AgentToolResult {
    if is_error {
        AgentToolResult {
            content: vec![aiden_pi_ai::Content::text(text.into())],
            details: None,
            is_error: Some(true),
            ..AgentToolResult::default()
        }
    } else {
        text_result(text)
    }
}

fn failure(error: BotError) -> ToolFailure {
    ToolFailure(error.message().to_owned())
}

fn fail(message: impl Into<String>) -> ToolFailure {
    ToolFailure(message.into())
}

struct SchemaTool {
    name: &'static str,
    label: &'static str,
    description: &'static str,
    parameters: aiden_json::Value,
    message: &'static str,
}

#[async_trait::async_trait]
impl AgentTool for SchemaTool {
    fn name(&self) -> &str {
        self.name
    }
    fn label(&self) -> &str {
        self.label
    }
    fn description(&self) -> &str {
        self.description
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        Some(aiden_tools::seam::ExecutionMode::Sequential)
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Err(fail(self.message))
    }
}

struct BoundProposeTool {
    bot_id: String,
    deps: BotPlanToolDeps,
    call: BotToolCall,
    parameters: aiden_json::Value,
}

#[async_trait::async_trait]
impl AgentTool for BoundProposeTool {
    fn name(&self) -> &str {
        BOT_PROPOSE_PLAN_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Propose a plan"
    }
    fn description(&self) -> &str {
        DESCRIPTION
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        Some(aiden_tools::seam::ExecutionMode::Sequential)
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let input = arguments_to_serde(&arguments);
        execute_propose(&self.bot_id, &self.deps, &self.call, input).await.map_err(failure)
    }
}

async fn stop_active_plan(deps: &BotPlanToolDeps, bot_id: &str, plan_id: &str) -> BotResult<Option<BotPlanView>> {
    let current = deps.plans.current(bot_id, Some(plan_id))?;
    if let Some(view) = &current
        && view.plan_id == plan_id
        && view.status == BotPlanStatus::Active
    {
        let _ = deps.plans.respond(bot_id, plan_id, BotPlanDecision::Stop);
    }
    Ok(current)
}

async fn execute_propose(
    bot_id: &str,
    deps: &BotPlanToolDeps,
    call: &BotToolCall,
    input: Value,
) -> BotResult<AgentToolResult> {
    let clock = || deps.clock_now();
    let mut run = current_run(call, BOT_PROPOSE_PLAN_TOOL_NAME)?;
    if call.read_memo.is_none() || call.task_id.as_deref().filter(|task| !task.is_empty()).is_none() {
        return Err(BotError::new("The owning Bot task memo is unavailable."));
    }
    let task_id = call.task_id.clone().unwrap_or_default();
    let arguments_hash = input_hash(&input);
    let message = message_from(&run.0);
    if let Some(from_bot_id) = &message {
        let Some(bot_turns) = &deps.bot_turns else {
            return Err(BotError::new("The authoritative Bot delivery port is unavailable."));
        };
        if bot_turns.origin_of(&run.0).as_deref() != Some(from_bot_id.as_str()) {
            return Err(BotError::new("The authoritative Bot delivery port is unavailable."));
        }
    }
    let saved = call.read_memo_value(BOT_PLAN_MEMO)?;
    let memo = if let Some(saved) = saved {
        memo_of(&saved)?
    } else {
        let validated = (deps.validate)(bot_id, &input, Some(call))?;
        let proposal = match validated {
            BotPlanValidation::Ok(proposal) => proposal,
            BotPlanValidation::Err(problems) => return Err(BotError::new(problems.join("\n"))),
        };
        let from = if let Some(from_bot_id) = &message {
            let name = (deps.bot_name)(from_bot_id)?.unwrap_or_else(|| from_bot_id.clone());
            let cleaned = without_bot_handoff_controls(&name);
            let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
            let from: String = collapsed.trim().chars().take(120).collect();
            if from.is_empty() { None } else { Some(from) }
        } else {
            None
        };
        let candidate = PlanMemo {
            plan_id: random_uuid(),
            input_hash: arguments_hash.clone(),
            tool_call_id: call.call_id.clone(),
            task_id: task_id.clone(),
            request_ids: run.1.clone(),
            proposal,
            from,
        };
        let candidate_value = serde_json::to_value(&candidate).map_err(|error| BotError::new(error.to_string()))?;
        let stored = call.require_memo(BOT_PLAN_MEMO, candidate_value)?;
        memo_of(&stored)?
    };
    if memo.input_hash != arguments_hash || memo.task_id != task_id || memo.tool_call_id != call.call_id {
        return Err(BotError::new("The plan replay arguments or task identity changed."));
    }
    let proposal = memo.proposal.clone();
    let deadline_text = || format!("Nobody approved “{}” in time, so it didn't start.", proposal.title);
    let expired_result = || async {
        let approved_saved = call.read_memo_value(&format!("{BOT_PLAN_MEMO}.approved"))?;
        let approved = approved_saved
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|record| record.get("approved"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let current = stop_active_plan(deps, bot_id, &memo.plan_id).await?;
        let ended = approved
            || current
                .as_ref()
                .is_some_and(|view| view.plan_id == memo.plan_id && view.status != BotPlanStatus::Pending);
        Ok::<_, BotError>(result(if ended { ENDED.to_owned() } else { deadline_text() }, false))
    };
    let unavailable_result = || async {
        let _ = stop_active_plan(deps, bot_id, &memo.plan_id).await?;
        Ok::<_, BotError>(result(UNAVAILABLE, true))
    };
    run = current_run(call, BOT_PROPOSE_PLAN_TOOL_NAME)?;
    if !memo.request_ids.iter().any(|id| run.1.contains(id)) {
        return Err(BotError::new("The plan's owning run ended. Ask again for a new task."));
    }
    let mut window: Option<WaitingAnnouncement> = None;
    if message_from(&run.0).is_some() {
        let Some(bot_turns) = &deps.bot_turns else {
            return unavailable_result().await;
        };
        match bot_turns.announce_waiting(bot_id, &run.0, &proposal.title, &memo.plan_id) {
            Ok(Some(announcement)) => window = Some(announcement),
            Ok(None) | Err(_) => return unavailable_result().await,
        }
    }
    let expected_deadline = window.map_or(Value::Null, |announcement| json!(announcement.deadline));
    if call.memo.is_none() {
        return Err(BotError::new("The owning Bot task memo is unavailable."));
    }
    let saved_window =
        call.memo_value(&format!("{BOT_PLAN_MEMO}.deadline"), json!({ "deadline": expected_deadline.clone() }))?;
    let saved_deadline = saved_window.as_object().and_then(|record| record.get("deadline"));
    if saved_deadline != Some(&expected_deadline) {
        let _ = stop_active_plan(deps, bot_id, &memo.plan_id).await?;
        return Ok(result("The plan's Bot delivery deadline changed. Ask again in a new task.", true));
    }
    let deadline: Option<i64> = window.map(|announcement| announcement.deadline);
    if window.is_some_and(|announcement| announcement.expired) || deadline.is_some_and(|deadline| clock() >= deadline) {
        return expired_result().await;
    }
    let combined = PlanSignal::new();
    if call.signal.aborted() {
        combined.abort();
    } else {
        let target = combined.clone();
        let source = call.signal.clone();
        call.signal.add_listener(move || {
            if !target.aborted() {
                target.abort();
            }
            let _ = &source;
        });
    }
    let deadline_value = deadline;
    let request = BotPlanRequest {
        bot_id: bot_id.to_owned(),
        plan_id: memo.plan_id.clone(),
        tool_call_id: memo.tool_call_id.clone(),
        proposal: proposal.clone(),
        request_ids: memo.request_ids.clone(),
        from: memo.from.clone(),
        deadline,
        signal: Some(combined.clone()),
    };
    current_run(call, BOT_PROPOSE_PLAN_TOOL_NAME)?;
    if deadline.is_some_and(|deadline| clock() >= deadline) {
        return expired_result().await;
    }
    let plans_for_request = Arc::clone(&deps.plans);
    let request_handle = tokio::task::spawn_blocking(move || plans_for_request.request(request));
    tokio::pin!(request_handle);
    enum Outcome {
        Answer(BotResult<BotPlanRequestResult>),
        Deadline,
        Aborted,
    }
    let outcome = if let Some(deadline) = deadline_value {
        let wait_ms = u64::try_from(deadline - clock()).unwrap_or(0);
        tokio::select! {
            biased;
            joined = &mut request_handle => {
                let answer = joined
                    .map_err(|error| BotError::new(error.to_string()))
                    .and_then(|result| result);
                Outcome::Answer(answer)
            }
            _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => Outcome::Deadline,
            _ = call.signal.cancelled() => Outcome::Aborted,
        }
    } else {
        tokio::select! {
            biased;
            joined = &mut request_handle => {
                let answer = joined
                    .map_err(|error| BotError::new(error.to_string()))
                    .and_then(|result| result);
                Outcome::Answer(answer)
            }
            _ = call.signal.cancelled() => Outcome::Aborted,
        }
    };
    match outcome {
        Outcome::Deadline => {
            combined.abort();
            let _ = deps.plans.respond(bot_id, &memo.plan_id, BotPlanDecision::NotNow);
            let current = deps.plans.current(bot_id, Some(&memo.plan_id))?;
            if current.as_ref().is_some_and(|view| view.plan_id == memo.plan_id && view.status == BotPlanStatus::Active)
            {
                let _ = deps.plans.respond(bot_id, &memo.plan_id, BotPlanDecision::Stop);
                return Ok(result(ENDED, false));
            }
            Ok(result(deadline_text(), false))
        }
        Outcome::Aborted => {
            combined.abort();
            let _ = deps.plans.respond(bot_id, &memo.plan_id, BotPlanDecision::NotNow);
            Err(BotError::Aborted(call.signal.reason_or("The operation was aborted.")))
        }
        Outcome::Answer(answer) => {
            let answer = answer?;
            let approved = matches!(answer, BotPlanRequestResult::Approved { .. });
            let approved_fresh = matches!(answer, BotPlanRequestResult::Approved { fresh: true, .. });
            let approved_expires_at = match answer {
                BotPlanRequestResult::Approved { expires_at, .. } => expires_at,
                _ => 0,
            };
            if approved {
                if call.memo.is_none() {
                    return Err(BotError::new("The owning Bot task memo is unavailable."));
                }
                let _ = call.memo_value(&format!("{BOT_PLAN_MEMO}.approved"), json!({ "approved": true }))?;
            }
            if call.signal.aborted() {
                return Err(BotError::Aborted(call.signal.reason_or("The operation was aborted.")));
            }
            if deadline.is_some_and(|deadline| clock() >= deadline) {
                if approved {
                    let _ = deps.plans.respond(bot_id, &memo.plan_id, BotPlanDecision::Stop);
                    return Ok(result(ENDED, false));
                }
                return Ok(result(deadline_text(), false));
            }
            if !approved {
                if answer.status() == "declined" {
                    return Ok(result(
                        format!(
                            "The person said Not now to “{}”. Don't start it. Ask what they'd like instead.",
                            proposal.title
                        ),
                        false,
                    ));
                }
                return Ok(result(ENDED, false));
            }
            let folder = proposal.items.iter().find_map(|item| match item {
                BotPlanItem::Files { path, access, grant: true, .. } => Some((path.clone(), *access)),
                _ => None,
            });
            let mut grant_missing = false;
            if let Some((path, access)) = &folder
                && approved_fresh
            {
                let Some(access_port) = deps.access.clone() else {
                    let _ = deps.plans.respond(bot_id, &memo.plan_id, BotPlanDecision::Stop);
                    return Ok(result(
                        "Outside-folder access is unavailable. Use request_access to ask for access again.",
                        true,
                    ));
                };
                let Some(folder_auth) = proposal.authorization.folder.clone() else {
                    let _ = deps.plans.respond(bot_id, &memo.plan_id, BotPlanDecision::Stop);
                    return Ok(result(
                        "Outside-folder access is unavailable. Use request_access to ask for access again.",
                        true,
                    ));
                };
                let call_for_apply = call.clone();
                let bot_id_for_apply = bot_id.to_owned();
                let memo_request_ids = memo.request_ids.clone();
                let plan_id_for_apply = memo.plan_id.clone();
                let path_for_apply = path.clone();
                let access_for_apply = *access;
                let combined_for_apply = combined.clone();
                let deadline_for_apply = deadline;
                let apply: Box<dyn FnOnce() -> Result<(), PlanError> + Send> = Box::new(move || {
                    let current = current_run(&call_for_apply, BOT_PROPOSE_PLAN_TOOL_NAME)
                        .map_err(|error| PlanError::new(error.message().to_owned()))?;
                    if !memo_request_ids.iter().any(|id| current.1.contains(id)) || combined_for_apply.aborted() {
                        return Err(PlanError::new("This plan's owning run ended."));
                    }
                    let expires_at = approved_expires_at.min(deadline_for_apply.unwrap_or(i64::MAX));
                    let grant = PlanAccessGrant {
                        path: path_for_apply.clone(),
                        access: access_for_apply,
                        request_ids: memo_request_ids.clone(),
                        plan_id: plan_id_for_apply.clone(),
                        expires_at,
                        authorization: folder_auth.clone(),
                    };
                    access_port.allow_once(&bot_id_for_apply, grant)
                });
                match deps.plans.grant_fresh_access(bot_id, &memo.plan_id, apply) {
                    Ok(granted) => grant_missing = !granted,
                    Err(_) => {
                        if call.signal.aborted() {
                            return Err(BotError::Aborted(call.signal.reason_or("The operation was aborted.")));
                        }
                        return Err(BotError::new(
                            "This plan's outside-folder access changed. Use request_access to ask for access again.",
                        ));
                    }
                }
            }
            let (_, current_run_ids) = current_run(call, BOT_PROPOSE_PLAN_TOOL_NAME)?;
            if !memo.request_ids.iter().any(|id| current_run_ids.contains(id)) {
                return Err(BotError::new("The plan's owning run ended."));
            }
            let current = deps.plans.current(bot_id, Some(&memo.plan_id))?;
            if call.signal.aborted() {
                return Err(BotError::Aborted(call.signal.reason_or("The operation was aborted.")));
            }
            if deadline.is_some_and(|deadline| clock() >= deadline) {
                return Ok(result(ENDED, false));
            }
            let active = current
                .as_ref()
                .filter(|view| view.plan_id == memo.plan_id && view.status == BotPlanStatus::Active)
                .and_then(|view| view.expires_at)
                .filter(|expires_at| clock() < *expires_at);
            let Some(expires_at) = active else {
                return Ok(result(ENDED, false));
            };
            if grant_missing {
                let _ = deps.plans.respond(bot_id, &memo.plan_id, BotPlanDecision::Stop);
                return Ok(result(
                    "This plan couldn't install its outside-folder access. Use request_access to ask for access again.",
                    true,
                ));
            }
            let lifetime = if approved_fresh && expires_at - clock() >= BOT_PLAN_MAX_MS - 1000 {
                "for the next 60 minutes"
            } else {
                "until this task ends or the plan's original deadline"
            };
            let recovery = if folder.is_some() && !approved_fresh {
                " Stored approval does not restore temporary outside-folder access. If that folder is unavailable, use request_access again."
            } else {
                ""
            };
            Ok(result(
                format!(
                    "The person approved “{}”. Covered steps run without asking {lifetime} or until an item's limit is used; anything else still asks. Call plan_step after each step.{recovery}",
                    proposal.title
                ),
                false,
            ))
        }
    }
}

struct BoundStepTool {
    bot_id: String,
    deps: BotPlanToolDeps,
    call: BotToolCall,
    parameters: aiden_json::Value,
}

#[async_trait::async_trait]
impl AgentTool for BoundStepTool {
    fn name(&self) -> &str {
        BOT_PLAN_STEP_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Mark a plan step"
    }
    fn description(&self) -> &str {
        "Mark an approved plan's step done or skipped. Use its step number, from 1 to 10. Repeating the same mark is safe."
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        Some(aiden_tools::seam::ExecutionMode::Sequential)
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let input = arguments_to_serde(&arguments);
        let Some(record) = input.as_object() else {
            return Err(fail("Give a step from 1 to 10 and status done or skipped."));
        };
        if record.keys().any(|key| key != "step" && key != "status") {
            return Err(fail("Give a step from 1 to 10 and status done or skipped."));
        }
        let step = match record.get("step") {
            Some(Value::Number(number)) => number
                .as_i64()
                .or_else(|| number.as_f64().filter(|value| value.fract() == 0.0).map(|value| value as i64)),
            _ => None,
        };
        let status = record.get("status").and_then(Value::as_str);
        let (Some(step), Some(status)) = (step, status) else {
            return Err(fail("Give a step from 1 to 10 and status done or skipped."));
        };
        if !(1..=BOT_PLAN_LIMITS.steps as i64).contains(&step) || !matches!(status, "done" | "skipped") {
            return Err(fail("Give a step from 1 to 10 and status done or skipped."));
        }
        let run = current_run(&self.call, BOT_PLAN_STEP_TOOL_NAME).map_err(failure)?;
        let mark = if status == "done" { BotPlanStepMark::Done } else { BotPlanStepMark::Skipped };
        // A plan belongs to the run's host identities: an unnamed input has no request id to match.
        let ids: Vec<_> = run.1.into_iter().map(Some).collect();
        let outcome = self.deps.plans.mark_step(&self.bot_id, &ids, step, mark).map_err(failure)?;
        if self.call.signal.aborted() {
            return Err(fail(self.call.signal.reason_or("The operation was aborted.")));
        }
        let text = match outcome {
            BotPlanStepOutcome::Finished => "All steps are marked; the plan has ended.".to_owned(),
            BotPlanStepOutcome::NoPlan => "No approved plan is running in this turn.".to_owned(),
            BotPlanStepOutcome::NoStep => format!("This plan has no step {step}."),
            BotPlanStepOutcome::AlreadyDone => format!("Step {step} was already marked done."),
            BotPlanStepOutcome::AlreadySkipped => format!("Step {step} was already marked skipped."),
            BotPlanStepOutcome::Marked => format!("Step {step} marked {status}."),
        };
        Ok(result(text, false))
    }
}

fn action(max: i64) -> Value {
    json!({ "type": "string", "minLength": 1, "maxLength": max })
}

fn propose_parameters() -> Value {
    let limits = BOT_PLAN_LIMITS;
    let max = json!({ "type": "integer", "minimum": 1, "maximum": limits.max_ceiling });
    json!({
        "type": "object",
        "properties": {
            "title": { "type": "string", "minLength": 1, "maxLength": limits.title_chars },
            "why": { "type": "string", "minLength": 1, "maxLength": limits.why_chars },
            "steps": {
                "type": "array",
                "minItems": 1,
                "maxItems": limits.steps,
                "items": {
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "minLength": 1, "maxLength": limits.step_chars }
                    },
                    "required": ["text"],
                    "additionalProperties": false
                }
            },
            "covers": {
                "type": "array",
                "minItems": 1,
                "maxItems": limits.covers,
                "items": {
                    "anyOf": [
                        {
                            "type": "object",
                            "properties": {
                                "connector": action(limits.action_chars as i64),
                                "action": action(limits.action_chars as i64),
                                "tools": {
                                    "type": "array",
                                    "minItems": 1,
                                    "maxItems": limits.tools_per_item,
                                    "uniqueItems": true,
                                    "items": { "type": "string", "minLength": 1, "maxLength": 256 }
                                },
                                "max": max
                            },
                            "required": ["connector", "action", "tools"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "site": { "type": "string", "minLength": 1, "maxLength": 2048 },
                                "action": { "type": "string", "const": "browse" },
                                "max": max
                            },
                            "required": ["site", "action"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "files": { "type": "string", "minLength": 1, "maxLength": 4096 },
                                "action": {
                                    "anyOf": [
                                        { "type": "string", "const": "read" },
                                        { "type": "string", "const": "write" }
                                    ]
                                }
                            },
                            "required": ["files", "action"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "shell": { "type": "string", "const": "bot_home" }
                            },
                            "required": ["shell"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "rule": { "type": "string", "minLength": 1, "maxLength": 200 },
                                "max": max
                            },
                            "required": ["rule"],
                            "additionalProperties": false
                        }
                    ]
                }
            }
        },
        "required": ["title", "why", "steps", "covers"],
        "additionalProperties": false
    })
}

fn step_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "step": { "type": "integer", "minimum": 1, "maximum": BOT_PLAN_LIMITS.steps },
            "status": {
                "anyOf": [{ "type": "string", "const": "done" }, { "type": "string", "const": "skipped" }]
            }
        },
        "required": ["step", "status"],
        "additionalProperties": false
    })
}

/// `proposePlanCandidate`.
pub fn propose_plan_candidate(bot_id: &str, deps: BotPlanToolDeps) -> BotToolCandidate {
    let parameters = propose_parameters();
    let schema_parameters = to_aiden(&parameters);
    let schema = Arc::new(SchemaTool {
        name: BOT_PROPOSE_PLAN_TOOL_NAME,
        label: "Propose a plan",
        description: DESCRIPTION,
        parameters: schema_parameters,
        message: "A plan needs the Bot's live task.",
    });
    let bot_id = bot_id.to_owned();
    let deps_for_bind = deps;
    let parameters_for_bind = to_aiden(&parameters);
    BotToolCandidate {
        tool: schema,
        replay: Some(BotToolReplay::Safe),
        mcp: false,
        bind: Some(Arc::new(move |call| {
            Arc::new(BoundProposeTool {
                bot_id: bot_id.clone(),
                deps: deps_for_bind.clone(),
                call,
                parameters: parameters_for_bind.clone(),
            }) as Arc<dyn AgentTool>
        })),
        interactive: true,
    }
}

/// `planStepCandidate`.
pub fn plan_step_candidate(bot_id: &str, deps: BotPlanToolDeps) -> BotToolCandidate {
    let parameters = step_parameters();
    let schema_parameters = to_aiden(&parameters);
    let schema = Arc::new(SchemaTool {
        name: BOT_PLAN_STEP_TOOL_NAME,
        label: "Mark a plan step",
        description: "Mark an approved plan's step done or skipped. Use its step number, from 1 to 10. Repeating the same mark is safe.",
        parameters: schema_parameters,
        message: "A plan step needs the Bot's live task.",
    });
    let bot_id = bot_id.to_owned();
    let deps_for_bind = deps;
    let parameters_for_bind = to_aiden(&parameters);
    BotToolCandidate {
        tool: schema,
        replay: Some(BotToolReplay::Safe),
        mcp: false,
        bind: Some(Arc::new(move |call| {
            Arc::new(BoundStepTool {
                bot_id: bot_id.clone(),
                deps: deps_for_bind.clone(),
                call,
                parameters: parameters_for_bind.clone(),
            }) as Arc<dyn AgentTool>
        })),
        interactive: false,
    }
}
