//! A run's Auto-mode approval inputs, shared by desktop and `aiden serve` turns.
//!
//! Ports the per-run pieces of `main/services/llm-client.ts`: the Auto judge (`runApprovalJudge`,
//! built on first use on the chat's model or the approval model named in Advanced), the run's
//! taint (`RunTaint`: outside content in the run makes a call to a site or connector the person
//! never named a "new destination") and the owner's request the judge reads
//! (`approvalRequestText`). The gate itself stays with the host's [`ApprovalPolicy`]
//! (`crate::service::ApprovalPolicy::review_in_run`): this module only answers its questions.
//!
//! Everything fails closed: no model, a model that can't be resolved, an error, a timeout, an
//! abort or an unsure reply all defer to the person's card (`ApprovalJudge`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use aiden_agent_core::{AgentMessage, CancelSignal};
use aiden_agent_runtime::{CompletionRequest, ModelRuntimePort};
use aiden_approvals::approval_judge::{
    ApprovalJudge, ApprovalJudgeComplete, ApprovalJudgeInput, ApprovalJudgeRequest, approval_judge_action,
};
use aiden_approvals::coordinator::{AbortSignal, tool_call_approval_effect};
use aiden_approvals::gate::JudgeVerdict;
use aiden_approvals::run_taint::{
    RunTaint, RunTaintCall, RunTaintHistoryEntry, RunTaintMessage, RunTaintTranscriptMessage,
    message_brings_outside_content, owner_request_text, run_taint_history_entry_of, run_taint_history_of_messages,
    run_taint_person_text, without_data_fences,
};
use aiden_approvals::workspace_tool_approval::ConnectorFacts;
use aiden_core::{Clock, IdSource};
use aiden_json::{Object, Value};
use aiden_pi_ai::{AssistantMessage, CacheRetention, Content, Message, MessageContent, Model, StopReason, UserMessage};

use crate::usage::{ResponseCostStatus, ResponseUsage, ResponseUsageStatus, UsageRecorder};
use aiden_generation_core::contracts::{ResponseSpend, SpendingPort, UsageOwner};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What the approval policy may ask the run while it reviews one call.
pub trait RunApprovalPort: Send + Sync {
    /// `runJudgeAvailable({ harnessProvider, leadRequestTrusted })`: this run can ask the judge.
    fn judge_available(&self) -> bool;
    /// `runTaint.isNewDestination(taintCall)`.
    fn is_new_destination(&self, tool_name: &str, args: &Object) -> bool;
    /// One judged call (blocking; bounded by the judge's timeout). Anything but a clear pass is
    /// [`JudgeVerdict::Defer`].
    fn judge(&self, tool_name: &str, tool_call_id: &str, args: &Object, summary: &str) -> JudgeVerdict;
    /// The connector (MCP) facts of a connection's tool: its real remote name and declared
    /// `readOnlyHint` (`calledMcp`, `declaredReadOnlyHint`), so a connector's write is
    /// consequential. `None` for every other tool.
    fn connector(&self, _tool_name: &str) -> Option<ConnectorFacts> {
        None
    }
    /// The call's `PreToolUse` hooks' verdict (`workspaceGateInput.hook`): `Ask` gives this one
    /// action its own card, `Allow` stands in for a remembered approval. `None` (the default)
    /// when no hook answered.
    // NOTE R-hooksgoals: additive, defaulted.
    fn hook_verdict(&self) -> Option<aiden_approvals::workspace_tool_approval::WorkspaceHook> {
        None
    }
}

/// A run nobody can judge and nothing taints: the v0.1 behaviour (`review` without a run).
pub struct NoRunApproval;

impl RunApprovalPort for NoRunApproval {
    fn judge_available(&self) -> bool {
        false
    }

    fn is_new_destination(&self, _tool_name: &str, _args: &Object) -> bool {
        false
    }

    fn judge(&self, _tool_name: &str, _tool_call_id: &str, _args: &Object, _summary: &str) -> JudgeVerdict {
        JudgeVerdict::Defer
    }
}

/// Builds the judge's model completion the first time a call is judged; `None` when no model
/// can judge (every judged call then shows its card).
pub type JudgeCompleteFactory = Box<dyn Fn() -> Option<Arc<dyn ApprovalJudgeComplete>> + Send + Sync>;

#[derive(Default)]
struct TaintState {
    taint: Option<RunTaint>,
    /// How much of the loop's context was read; `None` before the first read.
    seen: Option<usize>,
}

/// One run's approval state.
pub struct RunApproval {
    person_text: Vec<String>,
    store_history: Vec<RunTaintHistoryEntry>,
    request: String,
    judge_available: bool,
    taint: Mutex<TaintState>,
    judge: OnceLock<Arc<ApprovalJudge>>,
    complete: JudgeCompleteFactory,
    timeout_ms: Option<u64>,
    connectors: HashMap<String, RunConnectorTool>,
    /// Connection tools of servers admitted after the run started (`lateMcpDiscovery.tools()`).
    late_connectors: Option<LateConnectors>,
    /// `leadTaintedRun`: a lead whose own run held outside content wrote in this started chat, so
    /// this run holds outside content from its start.
    lead_tainted_run: AtomicBool,
    /// `!leadTaintedRequest` (`judgeTrusted()`): the Auto judge may pass a call on the request.
    lead_request_trusted: AtomicBool,
    /// `onOutside`: outside content entered the run.
    on_outside: Option<OnOutside>,
}

/// Hears that outside content entered a run; may be called more than once.
pub type OnOutside = Arc<dyn Fn() + Send + Sync>;

/// The run's late connection tools, read on every lookup.
pub type LateConnectors = Arc<dyn Fn() -> HashMap<String, RunConnectorTool> + Send + Sync>;

/// One connection tool of the run (`mcpAgentToolIdentity` + `declaredReadOnlyHint`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunConnectorTool {
    /// The configured server (connector) id.
    pub server_id: String,
    /// The raw remote tool name.
    pub remote_name: String,
    /// The declared `readOnlyHint`, when it is a boolean.
    pub read_only_hint: Option<bool>,
}

/// `taintCall`: the connector is the called tool's MCP server (`calledMcp.serverId`).
fn taint_call(run: &RunApproval, tool_name: &str, args: &Object) -> RunTaintCall {
    RunTaintCall {
        tool_name: tool_name.to_owned(),
        args: Some(Value::Object(args.clone())),
        connector_id: run.connector_tool(tool_name).map(|tool| tool.server_id),
    }
}

/// A saved chat message (`ChatMessage` JSON) as taint and the approval request read it.
pub fn run_taint_message_of(message: &Value) -> Option<RunTaintMessage> {
    let object = message.as_object()?;
    Some(RunTaintMessage {
        role: object.get("role").and_then(Value::as_str).unwrap_or_default().to_owned(),
        content: object.get("content").and_then(Value::as_str).unwrap_or_default().to_owned(),
        // `notice === undefined`: a present `null` is still a notice.
        notice: object.get("notice").cloned(),
        from_lead_chat: object.get("fromLeadChat") == Some(&Value::Bool(true)),
        grabbed_elements: object.get("grabbedElements").and_then(Value::as_array).cloned().unwrap_or_default(),
    })
}

fn transcript_of(message: &AgentMessage) -> RunTaintTranscriptMessage {
    match message {
        AgentMessage::ToolResult(result) => RunTaintTranscriptMessage {
            role: "toolResult".to_owned(),
            tool_name: Some(result.tool_name.clone()),
            details: result.details.clone(),
        },
        other => RunTaintTranscriptMessage { role: other.role().to_owned(), tool_name: None, details: None },
    }
}

fn user_text(message: &AgentMessage) -> Option<String> {
    match message {
        AgentMessage::User(user) => Some(user.content.text("\n")),
        _ => None,
    }
}

/// Whether a tool result or a summary in the context is outside content.
fn brought_outside(message: &AgentMessage) -> bool {
    user_text(message).is_none()
        && RunTaint::new(&[], &[run_taint_history_entry_of(&transcript_of(message))], None, None).tainted()
}

impl RunApproval {
    /// A run over the chat's saved messages (`generationChat.messages`), whose last user message
    /// is this turn's request (`currentUser`).
    pub fn new(chat_messages: &[Value], complete: JudgeCompleteFactory) -> Self {
        let messages: Vec<RunTaintMessage> = chat_messages.iter().filter_map(run_taint_message_of).collect();
        let current = messages.iter().rev().find(|message| message.role == "user");
        Self {
            // No started chats before v0.4: the lead's words are the person's (`judgeTrusted()`).
            person_text: run_taint_person_text(&messages, true),
            store_history: run_taint_history_of_messages(&messages),
            request: owner_request_text(&messages, current, None),
            judge_available: true,
            taint: Mutex::new(TaintState::default()),
            judge: OnceLock::new(),
            complete,
            timeout_ms: None,
            connectors: HashMap::new(),
            late_connectors: None,
            lead_tainted_run: AtomicBool::new(false),
            lead_request_trusted: AtomicBool::new(true),
            on_outside: None,
        }
    }

    /// `startedChatRunTrust(startedChatLink)` (Phase 5): a started chat whose lead's run held
    /// outside content starts tainted, and while it still answers the lead the Auto judge can't
    /// pass a call on the lead's word (`runJudgeAvailable({ leadRequestTrusted })`), nor do the
    /// lead's words count as the person's (`runTaintPersonText({ leadWordsTrusted })`).
    #[must_use]
    pub fn with_started_chat_trust(
        mut self,
        chat_messages: &[Value],
        trust: crate::child_chats::service::StartedChatRunTrust,
    ) -> Self {
        if !trust.judge_trusted {
            let messages: Vec<RunTaintMessage> = chat_messages.iter().filter_map(run_taint_message_of).collect();
            self.person_text = run_taint_person_text(&messages, false);
            self.lead_request_trusted = AtomicBool::new(false);
        }
        if trust.tainted {
            self.lead_tainted_run = AtomicBool::new(true);
        }
        self
    }

    /// `new RunTaint({ onOutside })`, told at once when the run already starts with outside content.
    #[must_use]
    pub fn with_on_outside(mut self, on_outside: OnOutside) -> Self {
        if self.tainted() {
            on_outside();
        }
        self.on_outside = Some(on_outside);
        self
    }

    /// `leadChatInput`: the lead steered or queued a message into this run while its own run held
    /// outside content, so this one does too from now on, and the judge no longer takes its word.
    pub fn lead_chat_input(&self) {
        self.lead_tainted_run.store(true, Ordering::SeqCst);
        self.lead_request_trusted.store(false, Ordering::SeqCst);
        self.mark_outside();
    }

    /// `runJudgeAvailable({ harnessProvider, leadRequestTrusted: judgeTrusted() })`.
    pub fn judge_available(&self) -> bool {
        self.judge_available && self.lead_request_trusted.load(Ordering::SeqCst)
    }

    /// The run's starting taint over `history` (`if (leadTaintedRun) runTaint.markOutside()`).
    fn start_taint(&self, history: &[RunTaintHistoryEntry]) -> RunTaint {
        let mut taint = RunTaint::new(&self.person_text, history, None, self.on_outside.clone());
        if self.lead_tainted_run.load(Ordering::SeqCst) {
            taint.mark_outside();
        }
        taint
    }

    /// Connection tools of servers admitted after the run started, read on every lookup.
    #[must_use]
    pub fn with_late_connectors(mut self, late: LateConnectors) -> Self {
        self.late_connectors = Some(late);
        self
    }

    /// `isConnectorTool(name)`: the run's connection tool named `tool_name`, late ones included.
    fn connector_tool(&self, tool_name: &str) -> Option<RunConnectorTool> {
        if let Some(tool) = self.connectors.get(tool_name) {
            return Some(tool.clone());
        }
        self.late_connectors.as_ref().and_then(|late| late().remove(tool_name))
    }

    /// A goal round works toward the objective the person set
    /// (`ownerRequestText(messages, currentUser, { goalObjective })`): the judge reads that, not the
    /// person's last ordinary message.
    #[must_use]
    pub fn with_goal_objective(mut self, chat_messages: &[Value], objective: Option<&str>) -> Self {
        if objective.is_some() {
            let messages: Vec<RunTaintMessage> = chat_messages.iter().filter_map(run_taint_message_of).collect();
            let current = messages.iter().rev().find(|message| message.role == "user");
            self.request = owner_request_text(&messages, current, objective);
        }
        self
    }

    /// The run's connection tools, by model-facing name.
    #[must_use]
    pub fn with_connectors(mut self, connectors: HashMap<String, RunConnectorTool>) -> Self {
        self.connectors = connectors;
        self
    }

    /// The judge's per-call timeout (`createApprovalJudge({ timeoutMs })`).
    #[must_use]
    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = Some(timeout_ms);
        self
    }

    /// `harnessProvider`: an agent harness's run has no model that can judge.
    #[must_use]
    pub fn with_judge_available(mut self, available: bool) -> Self {
        self.judge_available = available;
        self
    }

    /// The owner's request the judge reads.
    pub fn request(&self) -> &str {
        &self.request
    }

    /// Reads the loop's context before a call is reviewed. The first read builds the run's taint
    /// from the saved chat and the model context (`runTaintHistoryOfRun`); later reads add what
    /// arrived since: tool results that bring outside content, summaries, and steering messages
    /// (their sites count as the person's, unless they carry outside content).
    pub fn observe_context(&self, messages: &[AgentMessage]) {
        let mut guard = lock(&self.taint);
        let state = &mut *guard;
        let taint = state.taint.get_or_insert_with(|| self.start_taint(&self.store_history));
        // What the first read finds is history, whose person's words `person_text` holds already.
        let steered = state.seen.is_some();
        // A compaction rewrote the context: what it folded away is outside content (a summary).
        let start = state.seen.filter(|seen| *seen <= messages.len()).unwrap_or(0);
        for message in &messages[start..] {
            if let Some(content) = user_text(message) {
                let user = RunTaintMessage { role: "user".to_owned(), content, ..RunTaintMessage::default() };
                if message_brings_outside_content(&user) {
                    taint.mark_outside();
                } else if steered {
                    taint.add_person_text(&without_data_fences(&user.content));
                }
            } else if brought_outside(message) {
                taint.mark_outside();
            }
        }
        state.seen = Some(messages.len());
    }

    /// Reads what a model request is about to send. A run that calls no further tool is never
    /// reviewed again, and its reply may still quote what its history or its last results brought
    /// (`runTaintHistoryOfRun` at the start, `toolResultSaysOutside` as a call ends).
    pub fn observe_request(&self, messages: &[AgentMessage]) {
        if !self.tainted() && messages.iter().any(brought_outside) {
            self.mark_outside();
        }
    }

    /// `runTaint.observeRunning(taintCall)`: the call is about to run.
    pub fn observe_running(&self, tool_name: &str, args: &Object) {
        let mut state = lock(&self.taint);
        if state.taint.is_none() {
            state.taint = Some(self.start_taint(&self.store_history));
        }
        if let Some(taint) = state.taint.as_mut() {
            taint.observe_running(&taint_call(self, tool_name, args));
        }
    }

    /// `runTaint.markOutside()`.
    pub fn mark_outside(&self) {
        let mut state = lock(&self.taint);
        if state.taint.is_none() {
            state.taint = Some(self.start_taint(&self.store_history));
        }
        if let Some(taint) = state.taint.as_mut() {
            taint.mark_outside();
        }
    }

    /// Whether outside content has entered the run.
    pub fn tainted(&self) -> bool {
        lock(&self.taint).taint.as_ref().is_some_and(RunTaint::tainted)
            || self.store_history.iter().any(|entry| entry.outside)
            || self.lead_tainted_run.load(Ordering::SeqCst)
    }

    fn judge_instance(&self) -> Arc<ApprovalJudge> {
        self.judge.get_or_init(|| Arc::new(ApprovalJudge::new((self.complete)(), self.timeout_ms))).clone()
    }

    /// The port for one call, aborted through `abort` (the run's signal).
    pub fn for_call(self: &Arc<Self>, abort: AbortSignal) -> CallRunApproval {
        CallRunApproval { run: self.clone(), abort, hook: None }
    }
}

/// [`RunApproval`] for one reviewed call.
pub struct CallRunApproval {
    run: Arc<RunApproval>,
    abort: AbortSignal,
    hook: Option<aiden_approvals::workspace_tool_approval::WorkspaceHook>,
}

impl CallRunApproval {
    /// The call's `PreToolUse` hooks' verdict ([`RunApprovalPort::hook_verdict`]).
    #[must_use]
    pub fn with_hook(mut self, hook: Option<aiden_approvals::workspace_tool_approval::WorkspaceHook>) -> Self {
        self.hook = hook;
        self
    }
}

impl RunApprovalPort for CallRunApproval {
    fn hook_verdict(&self) -> Option<aiden_approvals::workspace_tool_approval::WorkspaceHook> {
        self.hook
    }

    fn judge_available(&self) -> bool {
        self.run.judge_available()
    }

    fn is_new_destination(&self, tool_name: &str, args: &Object) -> bool {
        let state = lock(&self.run.taint);
        let Some(taint) = state.taint.as_ref() else {
            // Never observed: build the run's starting taint from the saved chat alone.
            drop(state);
            let taint = self.run.start_taint(&self.run.store_history);
            return taint.is_new_destination(&taint_call(&self.run, tool_name, args));
        };
        taint.is_new_destination(&taint_call(&self.run, tool_name, args))
    }

    fn judge(&self, tool_name: &str, tool_call_id: &str, args: &Object, summary: &str) -> JudgeVerdict {
        let args_value = Value::Object(args.clone());
        let input = ApprovalJudgeInput {
            effect: tool_call_approval_effect(tool_name, Some(&args_value), None)
                .unwrap_or_else(|| format!("{tool_name}\u{0}{tool_call_id}")),
            action: approval_judge_action(tool_name, Some(&args_value), summary),
            request: self.run.request.clone(),
            job: None,
        };
        let verdict = self.run.judge_instance().judge(&input, Some(&self.abort));
        if verdict.pass { JudgeVerdict::Pass } else { JudgeVerdict::Defer }
    }

    fn connector(&self, tool_name: &str) -> Option<ConnectorFacts> {
        self.run
            .connector_tool(tool_name)
            .map(|tool| ConnectorFacts { remote_name: tool.remote_name, read_only_hint: tool.read_only_hint })
    }
}

/// Where a judge call's usage and spend go (`ApprovalJudgeAccounting`).
pub struct JudgeAccounting {
    /// The usage list.
    pub recorder: Arc<dyn UsageRecorder>,
    /// The run's spending limit.
    pub spending: Option<Arc<dyn SpendingPort>>,
    /// Whose spend it is.
    pub owner: UsageOwner,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
}

/// `approvalJudgeComplete(runtime, accounting)` over the app's model runtime: one tool-free
/// request with no prompt cache, run on the tokio runtime `handle` from the judge's own thread.
pub struct RuntimeJudgeComplete {
    /// The real provider path (`ModelRuntimePort::complete_with_identity`).
    pub runtime: Arc<dyn ModelRuntimePort>,
    /// The judge model.
    pub model: Model,
    /// Whether its provider runs on this Mac (`isLocalModelProvider`).
    pub local: bool,
    /// Accounting.
    pub accounting: JudgeAccounting,
    /// The runtime the request runs on.
    pub handle: tokio::runtime::Handle,
}

fn reply_text(message: &AssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|content| match content {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

impl RuntimeJudgeComplete {
    /// `unreportedUsageRecord({ source: "approval-judge", status })`.
    fn record_unreported(&self, status: ResponseUsageStatus) {
        let model = &self.model;
        self.accounting.recorder.record(&ResponseUsage {
            timestamp: self.accounting.clock.now_ms() as f64,
            source: "approval-judge".to_owned(),
            provider_id: model.provider.clone(),
            model_id: model.id.clone(),
            model_label: if model.name.is_empty() { model.id.clone() } else { model.name.clone() },
            local: self.local,
            status,
            tokens: None,
            cost_status: if self.local { ResponseCostStatus::NotApplicable } else { ResponseCostStatus::Unavailable },
            cost_usd: None,
        });
    }

    /// `countSpend(message)` + `recordUsage(assistantUsageRecord({ source: "approval-judge" }))`.
    fn account(&self, message: &AssistantMessage) {
        let now = self.accounting.clock.now_ms() as f64;
        if let Some(spending) = &self.accounting.spending {
            let spend = ResponseSpend {
                owner: self.accounting.owner.clone(),
                provider_id: message.provider.clone(),
                model: message.model.clone(),
                cost_usd: message.usage.cost.total,
                dispatch_id: self.accounting.ids.uuid(),
                at: now,
            };
            // A failed spending write must not fail the judge; the usage record still lands.
            if spending.record_response(&spend).is_err() {}
        }
        self.accounting.recorder.record(&ResponseUsage::from_assistant(
            message,
            &self.model,
            self.local,
            "approval-judge",
            now,
        ));
    }
}

impl ApprovalJudgeComplete for RuntimeJudgeComplete {
    fn complete(&self, request: &ApprovalJudgeRequest, signal: &AbortSignal) -> Result<String, String> {
        let cancel = CancelSignal::new();
        let listener = signal.add_listener({
            let cancel = cancel.clone();
            move || cancel.cancel()
        });
        if signal.aborted() {
            cancel.cancel();
        }
        let completion = CompletionRequest {
            model: self.model.clone(),
            system_prompt: request.system_prompt.clone(),
            messages: vec![Message::User(UserMessage {
                content: MessageContent::Blocks(vec![Content::text(request.prompt.clone())]),
                timestamp: self.accounting.clock.now_ms() as f64,
            })],
            max_tokens: f64::from(request.max_tokens),
            // `model-complete.ts`: `temperature: 0`, so a re-asked call can be compared with the
            // first. `maxRetries: 0` is structural here: this one-off call never enters the run's
            // provider retry policy and asks the provider exactly once (a failed or aborted
            // request is recorded and returned, never retried).
            temperature: Some(0.0),
            reasoning: None,
            signal: cancel.clone(),
        };
        // `oneOffCallOptions`: a call that runs once never writes a prompt cache.
        let outcome =
            self.handle.block_on(self.runtime.complete_with_identity(completion, None, Some(CacheRetention::None)));
        signal.remove_listener(listener);
        let message = match outcome {
            Ok(message) => message,
            Err(error) => {
                self.record_unreported(if signal.aborted() || cancel.is_cancelled() {
                    ResponseUsageStatus::Cancelled
                } else {
                    ResponseUsageStatus::Failed
                });
                return Err(error.0);
            }
        };
        self.account(&message);
        if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
            return Err(message.error_message.clone().filter(|text| !text.is_empty()).unwrap_or_else(|| {
                format!(
                    "The approval judge {}.",
                    if message.stop_reason == StopReason::Aborted { "aborted" } else { "error" }
                )
            }));
        }
        Ok(reply_text(&message))
    }
}
