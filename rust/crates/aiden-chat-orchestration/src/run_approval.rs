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
    seen: usize,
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
}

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
fn taint_call(connectors: &HashMap<String, RunConnectorTool>, tool_name: &str, args: &Object) -> RunTaintCall {
    RunTaintCall {
        tool_name: tool_name.to_owned(),
        args: Some(Value::Object(args.clone())),
        connector_id: connectors.get(tool_name).map(|tool| tool.server_id.clone()),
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

fn history_of_context(messages: &[AgentMessage]) -> Vec<RunTaintHistoryEntry> {
    let mut history: Vec<RunTaintHistoryEntry> =
        messages.iter().map(|message| run_taint_history_entry_of(&transcript_of(message))).collect();
    let users: Vec<RunTaintMessage> = messages
        .iter()
        .filter_map(user_text)
        .map(|content| RunTaintMessage { role: "user".to_owned(), content, ..RunTaintMessage::default() })
        .collect();
    history.extend(run_taint_history_of_messages(&users));
    history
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
        }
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
        let Some(taint) = state.taint.as_mut() else {
            let mut history = self.store_history.clone();
            history.extend(history_of_context(messages));
            state.taint = Some(RunTaint::new(&self.person_text, &history, None, None));
            state.seen = messages.len();
            return;
        };
        // A compaction rewrote the context: what it folded away is outside content (a summary).
        let start = if messages.len() < state.seen { 0 } else { state.seen };
        for message in &messages[start..] {
            if let Some(content) = user_text(message) {
                let user = RunTaintMessage { role: "user".to_owned(), content, ..RunTaintMessage::default() };
                if message_brings_outside_content(&user) {
                    taint.mark_outside();
                } else {
                    taint.add_person_text(&without_data_fences(&user.content));
                }
                continue;
            }
            let entry = run_taint_history_entry_of(&transcript_of(message));
            if entry.outside || RunTaint::new(&[], &[entry], None, None).tainted() {
                taint.mark_outside();
            }
        }
        state.seen = messages.len();
    }

    /// `runTaint.observeRunning(taintCall)`: the call is about to run.
    pub fn observe_running(&self, tool_name: &str, args: &Object) {
        let mut state = lock(&self.taint);
        if state.taint.is_none() {
            state.taint = Some(RunTaint::new(&self.person_text, &self.store_history, None, None));
        }
        if let Some(taint) = state.taint.as_mut() {
            taint.observe_running(&taint_call(&self.connectors, tool_name, args));
        }
    }

    /// `runTaint.markOutside()`.
    pub fn mark_outside(&self) {
        let mut state = lock(&self.taint);
        if state.taint.is_none() {
            state.taint = Some(RunTaint::new(&self.person_text, &self.store_history, None, None));
        }
        if let Some(taint) = state.taint.as_mut() {
            taint.mark_outside();
        }
    }

    /// Whether outside content has entered the run.
    pub fn tainted(&self) -> bool {
        lock(&self.taint).taint.as_ref().is_some_and(RunTaint::tainted)
            || self.store_history.iter().any(|entry| entry.outside)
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
        self.run.judge_available
    }

    fn is_new_destination(&self, tool_name: &str, args: &Object) -> bool {
        let state = lock(&self.run.taint);
        let Some(taint) = state.taint.as_ref() else {
            // Never observed: build the run's starting taint from the saved chat alone.
            drop(state);
            let taint = RunTaint::new(&self.run.person_text, &self.run.store_history, None, None);
            return taint.is_new_destination(&taint_call(&self.run.connectors, tool_name, args));
        };
        taint.is_new_destination(&taint_call(&self.run.connectors, tool_name, args))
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
            .connectors
            .get(tool_name)
            .map(|tool| ConnectorFacts { remote_name: tool.remote_name.clone(), read_only_hint: tool.read_only_hint })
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
