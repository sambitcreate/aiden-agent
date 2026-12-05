//! `GenerationService`: one per process. It admits turns (busy chats and usage or spending
//! limits through [`LimitsPort`]), builds a managed [`RuntimeHarness`] per turn over the chat's
//! journal and the compaction coordinator, gates tool calls through the approval policy and the
//! rule book, projects the run into [`GenerationEvent`]s for its owner, and settles the turn.
//! Commands arrive as [`AgentCommand`]s, through [`GenerationService::handle`] or the
//! [`CommandSender`] of [`GenerationService::start`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use aiden_agent_core::{
    AgentError, AgentEvent, AgentHooks, AgentListener, AgentMessage, AgentTool, BeforeToolCallContext,
    BeforeToolCallResult, CancelSignal, ToolExecution, tool_declaration,
};
use aiden_agent_runtime::cut_off::MAX_CUT_OFF_CONTINUATIONS;
use aiden_agent_runtime::{
    Accounting, AppendEach, ContinueEvent, Durability, HarnessOptions, HostFaultKind, ModelRuntimePort, OutcomeKind,
    QueueReceipt, RetryEvent, RunCallbacks, RunInput, RunOptions, RuntimeHarness, SessionPort, TerminalOutcome,
};
use aiden_approvals::coordinator::{ApprovalOutcome as GateOutcome, tool_approval_block_reason};
use aiden_approvals::rules::{RuleMatch, ToolApprovalRuleBook, ToolApprovalRuleTarget};
use aiden_compaction::{Coordinator, CoordinatorOptions, DEFAULT_COMPACTION_SETTINGS, ProviderRetry};
use aiden_core::{Clock, IdSource};
use aiden_generation_core::contracts::{
    AgentCommand, AgentCommandError, ApprovalDecision, ApprovalOutcome, ApprovalPrompt, CancelOrigin, GenerationEnd,
    GenerationEvent, GenerationEventBody, GenerationOwner, LimitsPort, RunInputMode, SpendingPort, StartReceipt,
    StartTurnParams, StatusPhase, ToolPhase, UsageOwner, UsagePort,
};
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::{JsString, Object, Value};
use aiden_pi_ai::{AssistantMessageEvent, MessageContent, Model, SystemMessage};
use aiden_protocol::GenerationCancellationOrigin;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};

use crate::projection::{
    Accumulated, Deployment, TurnStart, reconcile_terminal_assistant_projection, should_expose_reasoning, utf16_len,
};

/// The visible text when a turn cannot be built.
pub const START_FAILED: &str = "The response could not start. Try again.";
/// The visible text when queued input is refused.
pub const INPUT_REFUSED: &str = "The response is not accepting input right now.";
/// `decideGenerationTerminal` `{ kind: "empty" }`: a completed run with no visible output.
pub const EMPTY_RESPONSE: &str = "The model returned an empty response. Try again.";

/// Resolves a chat's provider and model.
pub trait ModelCatalog: Send + Sync {
    /// The model and where its provider runs, or `None` when it is not configured.
    fn resolve(&self, provider_id: &str, model: &str) -> Option<(Model, Deployment)>;
}

/// The tools a chat's turn may call.
pub trait ToolCatalog: Send + Sync {
    /// Tools for one turn of `chat_id`.
    fn tools(&self, chat_id: &str) -> Vec<Arc<dyn AgentTool>>;
}

/// The system prompt of a turn.
pub trait PromptSource: Send + Sync {
    /// The assembled prompt for `chat_id`.
    fn system_prompt(&self, chat_id: &str, model: &Model) -> String;
}

/// Opens a chat's journal.
pub trait SessionFactory: Send + Sync {
    /// The chat's journal.
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String>;
}

/// Where generation events go (the desktop window, Remote's SSE journal, `aiden serve`).
pub trait GenerationSink: Send + Sync {
    /// One event.
    fn emit(&self, event: GenerationEvent);
}

/// What one approval card asks.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalAsk {
    /// One-line summary.
    pub summary: String,
    /// `ToolApprovalDetails`.
    pub details: Option<Value>,
    /// Offered scopes; `None` is once only.
    pub scopes: Option<Vec<ToolApprovalScope>>,
    /// The exact-action rule a remembered grant records.
    pub rule_target: Option<ToolApprovalRuleTarget>,
}

/// The approval policy's verdict for one call.
#[derive(Debug, Clone, PartialEq)]
pub enum ApprovalNeed {
    /// Run it.
    Allow,
    /// Ask the person.
    Ask(Box<ApprovalAsk>),
}

/// Decides which calls need the person (the gate's Ask and Never-ask modes).
pub trait ApprovalPolicy: Send + Sync {
    /// The verdict for `tool_name` with `args`.
    fn review(&self, chat_id: &str, tool_name: &str, args: &Object) -> ApprovalNeed;
}

/// Everything the service runs on.
pub struct ServiceDeps {
    /// Model streams and summaries.
    pub runtime: Arc<dyn ModelRuntimePort>,
    /// Models.
    pub models: Arc<dyn ModelCatalog>,
    /// Tools.
    pub tools: Arc<dyn ToolCatalog>,
    /// System prompts.
    pub prompts: Arc<dyn PromptSource>,
    /// Approval policy.
    pub approvals: Arc<dyn ApprovalPolicy>,
    /// Remembered grants.
    pub rules: Option<Arc<ToolApprovalRuleBook>>,
    /// Admission limits.
    pub limits: Arc<dyn LimitsPort>,
    /// Per-turn usage.
    pub usage: Option<Arc<dyn UsagePort>>,
    /// Per-response spend.
    pub spending: Option<Arc<dyn SpendingPort>>,
    /// Journals.
    pub sessions: Arc<dyn SessionFactory>,
    /// Events.
    pub sink: Arc<dyn GenerationSink>,
    /// Provider retries.
    pub provider_retry: ProviderRetry,
    /// Whether a local model's reasoning is shown (`showLocalModelReasoning`).
    pub show_local_model_reasoning: Option<bool>,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
}

struct Live {
    chat_id: String,
    owner: GenerationOwner,
    harness: RuntimeHarness,
    cancellation: Option<GenerationCancellationOrigin>,
}

struct PendingApproval {
    stream_id: String,
    owner: GenerationOwner,
    offered: Vec<ToolApprovalScope>,
    reply: oneshot::Sender<ApprovalDecision>,
}

struct Inner {
    deps: ServiceDeps,
    live: Mutex<HashMap<String, Live>>,
    approvals: Mutex<HashMap<String, PendingApproval>>,
    thinking: Mutex<HashMap<String, Option<String>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The generation service. Cheap to clone.
#[derive(Clone)]
pub struct GenerationService(Arc<Inner>);

/// Sends commands to a started service.
#[derive(Clone)]
pub struct CommandSender(mpsc::UnboundedSender<AgentCommand>);

impl CommandSender {
    /// Queues `command`; `false` once the service stopped.
    pub fn send(&self, command: AgentCommand) -> bool {
        self.0.send(command).is_ok()
    }
}

impl GenerationService {
    /// A service over `deps`.
    pub fn new(deps: ServiceDeps) -> Self {
        Self(Arc::new(Inner {
            deps,
            live: Mutex::new(HashMap::new()),
            approvals: Mutex::new(HashMap::new()),
            thinking: Mutex::new(HashMap::new()),
        }))
    }

    /// Starts the command loop on the current tokio runtime.
    pub fn start(&self) -> CommandSender {
        let (tx, mut rx) = mpsc::unbounded_channel::<AgentCommand>();
        let service = self.clone();
        tokio::spawn(async move {
            while let Some(command) = rx.recv().await {
                service.handle(command);
            }
        });
        CommandSender(tx)
    }

    /// Whether `chat_id` has a live turn.
    pub fn is_busy(&self, chat_id: &str) -> bool {
        lock(&self.0.live).values().any(|live| live.chat_id == chat_id)
    }

    /// Handles one command. Turns run on the current tokio runtime.
    pub fn handle(&self, command: AgentCommand) {
        match command {
            AgentCommand::StartTurn { stream_id, owner, params, reply } => {
                reply(self.start_turn(stream_id, owner, *params))
            }
            AgentCommand::RunInput { stream_id, owner, mode, text, reply } => {
                reply(self.run_input(&stream_id, &owner, mode, text));
            }
            AgentCommand::Cancel { stream_id, owner, origin } => self.cancel(&stream_id, &owner, origin),
            AgentCommand::Approve { approval_id, owner, decision, reply } => {
                reply(self.approve(&approval_id, &owner, decision))
            }
            AgentCommand::SetThinkingLevel { chat_id, level, reply, .. } => {
                lock(&self.0.thinking).insert(chat_id, level);
                reply(Ok(()));
            }
        }
    }

    fn start_turn(
        &self,
        stream_id: String,
        owner: GenerationOwner,
        params: StartTurnParams,
    ) -> Result<StartReceipt, AgentCommandError> {
        let deps = &self.0.deps;
        if self.is_busy(&params.chat_id) || lock(&self.0.live).contains_key(&stream_id) {
            return Err(AgentCommandError::Busy);
        }
        let usage_owner = UsageOwner::Chat(params.chat_id.clone());
        if let Some(notice) = deps.limits.check_admission(&usage_owner, &params.provider_id, &params.model) {
            return Err(AgentCommandError::Limited(notice));
        }
        let Some((model, deployment)) = deps.models.resolve(&params.provider_id, &params.model) else {
            return Err(AgentCommandError::Failed(START_FAILED.to_owned()));
        };
        let session =
            deps.sessions.open(&params.chat_id).map_err(|_| AgentCommandError::Failed(START_FAILED.to_owned()))?;
        let thinking_level = params
            .thinking_level
            .clone()
            .or_else(|| lock(&self.0.thinking).get(&params.chat_id).cloned().flatten())
            .unwrap_or_else(|| "off".to_owned());
        let coordinator = Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: deps.runtime.clone(),
            model: model.clone(),
            thinking_level: Some(thinking_level.clone()),
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: deps.provider_retry,
            clock: deps.clock.clone(),
            ids: deps.ids.clone(),
            on_event: None,
        })
        .map_err(AgentCommandError::Failed)?;
        let tools = deps.tools.tools(&params.chat_id);
        let now = deps.clock.now_ms() as f64;
        let system = AgentMessage::System(SystemMessage {
            content: MessageContent::Text(deps.prompts.system_prompt(&params.chat_id, &model)),
            sections: None,
            tools_added: (!tools.is_empty()).then(|| tools.iter().map(|t| tool_declaration(t.as_ref())).collect()),
            tools_removed: None,
            timestamp: now,
        });
        let journal = session.clone();
        let hooks = Arc::new(ServiceHooks {
            service: Arc::downgrade(&self.0),
            stream_id: stream_id.clone(),
            chat_id: params.chat_id.clone(),
            owner: owner.clone(),
        });
        let harness = RuntimeHarness::new(HarnessOptions {
            model: model.clone(),
            thinking_level,
            tools,
            messages: vec![system.clone()],
            stream: deps.runtime.stream_fn(),
            host: hooks,
            extensions: Vec::new(),
            spending_limit_reached: None,
            on_fault: None,
            durability: Some(Durability {
                session,
                compaction: Arc::new(coordinator),
                append_messages: Arc::new(AppendEach),
                effects: None,
            }),
            accounting: match (&deps.usage, &deps.spending) {
                (Some(usage), Some(spending)) => {
                    Some(Accounting { usage: usage.clone(), spending: spending.clone(), owner: usage_owner })
                }
                _ => None,
            },
            tool_execution: ToolExecution::Parallel,
            clock: deps.clock.clone(),
            ids: deps.ids.clone(),
        });
        let expose = should_expose_reasoning(deployment, deps.show_local_model_reasoning);
        let projector = Arc::new(Projector::new(
            self.0.deps.sink.clone(),
            owner.clone(),
            stream_id.clone(),
            expose,
            deps.clock.clone(),
        ));
        harness.agent().subscribe(projector.clone());
        lock(&self.0.live).insert(
            stream_id.clone(),
            Live {
                chat_id: params.chat_id.clone(),
                owner: owner.clone(),
                harness: harness.clone(),
                cancellation: None,
            },
        );
        let input = AgentMessage::user_text(String::from(params.content), now);
        let service = self.clone();
        let receipt_stream = stream_id.clone();
        tokio::spawn(async move {
            // Earlier turns replay from the journal behind the fresh system prompt.
            if let Ok(context) = journal.build_context().await {
                let mut messages = vec![system];
                messages.extend(context.messages.into_iter().filter(|m| !matches!(m, AgentMessage::System(_))));
                harness.agent().set_messages(messages);
            }
            let options = RunOptions {
                callbacks: projector.clone(),
                max_cut_off_continuations: MAX_CUT_OFF_CONTINUATIONS,
                max_stop_continuations: 0,
            };
            // This stream owns a fresh harness, so a busy or unconfigured refusal is an invariant
            // fault rather than a second run.
            let outcome = harness
                .run_managed(RunInput::AppendAndRun { message: input, following: Vec::new() }, options)
                .await
                .unwrap_or(TerminalOutcome {
                    kind: OutcomeKind::HostFailed(HostFaultKind::Invariant),
                    final_message: None,
                    final_message_was_abandoned: false,
                    attempts: 0,
                    provider_failure: None,
                });
            service.settle(&stream_id, &owner, &projector, &outcome);
        });
        Ok(StartReceipt { stream_id: receipt_stream })
    }

    fn settle(&self, stream_id: &str, owner: &GenerationOwner, projector: &Projector, outcome: &TerminalOutcome) {
        let live = lock(&self.0.live).remove(stream_id);
        let pending: Vec<String> = lock(&self.0.approvals)
            .iter()
            .filter(|(_, p)| p.stream_id == stream_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in pending {
            lock(&self.0.approvals).remove(&id);
        }
        let accumulated = projector.accumulated();
        let cancelled = outcome.kind == OutcomeKind::AppCancelled;
        let origin =
            cancelled.then(|| live.and_then(|l| l.cancellation).unwrap_or(GenerationCancellationOrigin::UserStop));
        let origin_wire =
            origin.and_then(|o| aiden_json::to_value(&o).ok()).and_then(|v| v.as_str().map(str::to_owned));
        let status = match outcome.kind {
            OutcomeKind::Completed => "completed",
            OutcomeKind::AppCancelled => "cancelled",
            OutcomeKind::ProviderFailed(_) | OutcomeKind::HostFailed(_) => "failed",
        };
        let (timeline, snapshot, steps) = projector.finish_timeline(status, origin_wire.as_deref());
        let end = GenerationEnd {
            content: Some(JsString::from(accumulated.full.as_str())),
            reasoning: (!accumulated.reasoning.is_empty()).then(|| JsString::from(accumulated.reasoning.as_str())),
            timeline,
            cancelled,
            cancellation_origin: origin,
            provider_failure: outcome.provider_failure.as_ref().map(|f| f.to_value()),
            timeline_snapshot: Some(snapshot),
            ..GenerationEnd::default()
        };
        // `decideGenerationTerminal`: the closed copy, never the provider's raw error body (that
        // stays in diagnostics); a completed run with nothing visible is an empty response.
        let body = match outcome.kind {
            OutcomeKind::Completed if accumulated.full.trim().is_empty() && steps == 0 => {
                GenerationEventBody::Error { message: EMPTY_RESPONSE.to_owned(), end }
            }
            OutcomeKind::Completed | OutcomeKind::AppCancelled => GenerationEventBody::Done(end),
            OutcomeKind::ProviderFailed(reason) => GenerationEventBody::Error {
                message: aiden_generation_core::settlement::provider_failure_message(Some(reason.as_str())).to_owned(),
                end,
            },
            OutcomeKind::HostFailed(_) => GenerationEventBody::Error {
                message: aiden_generation_core::settlement::HOST_FAILURE_MESSAGE.to_owned(),
                end,
            },
        };
        self.0.deps.sink.emit(GenerationEvent { owner: owner.clone(), stream_id: stream_id.to_owned(), body });
    }

    fn run_input(
        &self,
        stream_id: &str,
        owner: &GenerationOwner,
        mode: RunInputMode,
        text: JsString,
    ) -> Result<(), AgentCommandError> {
        let harness = {
            let live = lock(&self.0.live);
            let Some(entry) = live.get(stream_id) else {
                return Err(AgentCommandError::Failed(INPUT_REFUSED.to_owned()));
            };
            if &entry.owner != owner {
                return Err(AgentCommandError::NotOwner);
            }
            entry.harness.clone()
        };
        let message = AgentMessage::user_text(String::from(text), self.0.deps.clock.now_ms() as f64);
        let receipt = match mode {
            RunInputMode::Steer => harness.queue_steer(message),
            RunInputMode::FollowUp => harness.queue_follow_up(message),
        };
        match receipt {
            QueueReceipt::Accepted(_) => Ok(()),
            QueueReceipt::Rejected(_) => Err(AgentCommandError::Failed(INPUT_REFUSED.to_owned())),
        }
    }

    fn cancel(&self, stream_id: &str, owner: &GenerationOwner, origin: CancelOrigin) {
        let harness = {
            let mut live = lock(&self.0.live);
            let Some(entry) = live.get_mut(stream_id) else { return };
            // A lifecycle Stop is owner-independent; a person's Stop must come from the owner.
            if matches!(origin, CancelOrigin::UserStop) && &entry.owner != owner {
                return;
            }
            // First writer wins.
            entry.cancellation.get_or_insert(match origin {
                CancelOrigin::UserStop => GenerationCancellationOrigin::UserStop,
                CancelOrigin::Lifecycle(origin) => origin,
            });
            entry.harness.clone()
        };
        harness.abort();
    }

    fn approve(&self, approval_id: &str, owner: &GenerationOwner, decision: ApprovalDecision) -> bool {
        let mut approvals = lock(&self.0.approvals);
        match approvals.get(approval_id) {
            Some(pending) if &pending.owner == owner => {}
            _ => return false,
        }
        let Some(pending) = approvals.remove(approval_id) else { return false };
        drop(approvals);
        // Only an offered scope is honored; anything else is once.
        let decision = match decision {
            ApprovalDecision::Allow { scope } if !pending.offered.contains(&scope) => {
                ApprovalDecision::Allow { scope: ToolApprovalScope::Once }
            }
            other => other,
        };
        pending.reply.send(decision).is_ok()
    }

    fn emit(&self, owner: &GenerationOwner, stream_id: &str, body: GenerationEventBody) {
        self.0.deps.sink.emit(GenerationEvent { owner: owner.clone(), stream_id: stream_id.to_owned(), body });
    }
}

/// The turn's host hooks: the approval gate before each call.
struct ServiceHooks {
    service: Weak<Inner>,
    stream_id: String,
    chat_id: String,
    owner: GenerationOwner,
}

#[async_trait]
impl AgentHooks for ServiceHooks {
    async fn before_tool_call(
        &self,
        call: BeforeToolCallContext<'_>,
        signal: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        let Some(inner) = self.service.upgrade() else {
            return Err(AgentError::new("The generation service stopped."));
        };
        let service = GenerationService(inner);
        let deps = &service.0.deps;
        let ApprovalNeed::Ask(ask) = deps.approvals.review(&self.chat_id, &call.tool_call.name, call.args) else {
            return Ok(None);
        };
        if let (Some(rules), Some(target)) = (&deps.rules, &ask.rule_target)
            && rules.match_rule(&self.chat_id, target).ok().flatten().is_some()
        {
            return Ok(None);
        }
        let approval_id = deps.ids.uuid();
        let (tx, rx) = oneshot::channel();
        let offered = ask.scopes.clone().unwrap_or_else(|| vec![ToolApprovalScope::Once]);
        lock(&service.0.approvals).insert(
            approval_id.clone(),
            PendingApproval { stream_id: self.stream_id.clone(), owner: self.owner.clone(), offered, reply: tx },
        );
        service.emit(
            &self.owner,
            &self.stream_id,
            GenerationEventBody::Approval(ApprovalPrompt {
                approval_id: approval_id.clone(),
                tool_call_id: call.tool_call.id.clone(),
                tool_name: call.tool_call.name.clone(),
                summary: JsString::from(ask.summary.as_str()),
                details: ask.details.clone(),
                preview: None,
                reading: None,
                scopes: ask.scopes.clone(),
                auto_would_judge: false,
            }),
        );
        let decision = tokio::select! {
            decision = rx => decision.ok(),
            () = signal.cancelled() => None,
        };
        lock(&service.0.approvals).remove(&approval_id);
        let outcome = match decision {
            Some(ApprovalDecision::Allow { scope }) => {
                let remembered = match scope {
                    ToolApprovalScope::Chat => Some(RuleMatch::Chat),
                    ToolApprovalScope::Workspace | ToolApprovalScope::Always => Some(RuleMatch::Always),
                    ToolApprovalScope::Once => None,
                };
                if let (Some(rules), Some(target), Some(scope)) = (&deps.rules, &ask.rule_target, remembered) {
                    // A grant that cannot be remembered still allows this call.
                    rules.grant(scope, &self.chat_id, target, None).ok();
                }
                ApprovalOutcome::Allowed
            }
            Some(ApprovalDecision::Deny) => ApprovalOutcome::Denied,
            None => ApprovalOutcome::Cancelled,
        };
        service.emit(&self.owner, &self.stream_id, GenerationEventBody::ApprovalWithdrawn { approval_id, outcome });
        if outcome == ApprovalOutcome::Allowed {
            return Ok(None);
        }
        service.emit(
            &self.owner,
            &self.stream_id,
            GenerationEventBody::Tool { phase: ToolPhase::Blocked, tool_name: call.tool_call.name.clone() },
        );
        let reason = match outcome {
            ApprovalOutcome::Denied => tool_approval_block_reason(GateOutcome::Denied, false),
            _ => tool_approval_block_reason(GateOutcome::Cancelled, false),
        };
        Ok(Some(BeforeToolCallResult::block(reason)))
    }
}

#[derive(Default)]
struct ProjectorState {
    accumulated: Accumulated,
    turn_start: TurnStart,
    turn_has_text: bool,
    continues_cut_off: bool,
}

/// Projects agent events into generation events, with the text and reasoning reconcile.
struct Projector {
    sink: Arc<dyn GenerationSink>,
    owner: GenerationOwner,
    stream_id: String,
    expose_reasoning: bool,
    clock: Arc<dyn Clock>,
    state: Mutex<ProjectorState>,
    /// The run's v3 timeline (tool and thinking steps), saved with the reply.
    timeline: Mutex<GenerationTimelineProjector>,
}

impl Projector {
    fn new(
        sink: Arc<dyn GenerationSink>,
        owner: GenerationOwner,
        stream_id: String,
        expose_reasoning: bool,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let now = clock.clone();
        let timeline = GenerationTimelineProjector::new(
            stream_id.clone(),
            // The final snapshot is saved with the reply; live `chat:timeline` events are later.
            Box::new(|_| {}),
            Box::new(move || now.now_ms() as f64),
        );
        Self {
            sink,
            owner,
            stream_id,
            expose_reasoning,
            clock,
            state: Mutex::new(ProjectorState::default()),
            timeline: Mutex::new(timeline),
        }
    }

    /// `finish(status, cancellationOrigin)` on the run's timeline: the snapshot to save, or
    /// `None` when there is nothing to keep (no steps and a completed run, as `persistAssistant`
    /// skips it).
    fn finish_timeline(&self, status: &'static str, origin: Option<&str>) -> (Option<Value>, Value, usize) {
        let mut timeline = lock(&self.timeline);
        let snapshot = timeline.finish(status, origin);
        let steps = timeline.step_count();
        ((steps > 0 || status != "completed").then(|| snapshot.clone()), snapshot, steps)
    }

    fn emit(&self, body: GenerationEventBody) {
        self.sink.emit(GenerationEvent { owner: self.owner.clone(), stream_id: self.stream_id.clone(), body });
    }

    fn accumulated(&self) -> Accumulated {
        lock(&self.state).accumulated.clone()
    }
}

#[async_trait]
impl AgentListener for Projector {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        match event {
            AgentEvent::MessageStart { message: AgentMessage::Assistant(_) } => {
                lock(&self.timeline).begin_assistant_message();
                let mut state = lock(&self.state);
                state.turn_start = TurnStart {
                    full: utf16_len(&state.accumulated.full),
                    reasoning: utf16_len(&state.accumulated.reasoning),
                };
                state.turn_has_text = false;
            }
            AgentEvent::MessageUpdate { assistant_message_event, .. } => match assistant_message_event {
                AssistantMessageEvent::TextDelta { delta, .. } => {
                    let streamed = {
                        let mut state = lock(&self.state);
                        let mut streamed = String::new();
                        if !state.turn_has_text && !state.continues_cut_off {
                            // A new turn's prose joins after a paragraph break, as the reconcile does.
                            streamed = crate::projection::assistant_turn_text_separator(&state.accumulated.full, delta);
                        }
                        if !delta.is_empty() {
                            state.turn_has_text = true;
                        }
                        streamed.push_str(delta);
                        state.accumulated.full.push_str(&streamed);
                        streamed
                    };
                    self.emit(GenerationEventBody::Delta { delta: JsString::from(streamed.as_str()), reset: false });
                }
                AssistantMessageEvent::ThinkingStart { .. } => lock(&self.timeline).thinking_started(),
                AssistantMessageEvent::ThinkingEnd { .. } => lock(&self.timeline).thinking_ended(),
                AssistantMessageEvent::ThinkingDelta { delta, .. } if self.expose_reasoning => {
                    lock(&self.state).accumulated.reasoning.push_str(delta);
                    self.emit(GenerationEventBody::ReasoningDelta { delta: JsString::from(delta.as_str()) });
                }
                _ => {}
            },
            AgentEvent::MessageEnd { message: AgentMessage::Assistant(message) } => {
                let projection = {
                    let mut state = lock(&self.state);
                    let projection = reconcile_terminal_assistant_projection(
                        &state.accumulated,
                        state.turn_start,
                        message,
                        self.expose_reasoning,
                        state.continues_cut_off,
                    );
                    state.continues_cut_off = false;
                    state.accumulated =
                        Accumulated { full: projection.full.clone(), reasoning: projection.reasoning.clone() };
                    projection
                };
                if projection.changed {
                    self.emit(GenerationEventBody::Delta {
                        delta: JsString::from(projection.full.as_str()),
                        reset: true,
                    });
                }
            }
            AgentEvent::ToolExecutionStart { tool_call_id, tool_name, args } => {
                let offset = utf16_len(&lock(&self.state).accumulated.full) as f64;
                {
                    let mut timeline = lock(&self.timeline);
                    timeline.set_content_offset(offset);
                    timeline.tool_started(tool_call_id, tool_name, Some(args));
                    timeline.tool_running(tool_call_id);
                }
                self.emit(GenerationEventBody::Tool { phase: ToolPhase::Call, tool_name: tool_name.clone() });
            }
            AgentEvent::ToolExecutionEnd { tool_call_id, tool_name, is_error, .. } => {
                let status = if *is_error { "failed" } else { "completed" };
                lock(&self.timeline).tool_finished(tool_call_id, status, None, false);
                let phase = if *is_error { ToolPhase::Error } else { ToolPhase::Result };
                self.emit(GenerationEventBody::Tool { phase, tool_name: tool_name.clone() });
            }
            _ => {}
        }
        Ok(())
    }
}

#[async_trait]
impl RunCallbacks for Projector {
    async fn on_retry(&self, event: RetryEvent) -> Result<(), AgentError> {
        let mut retry = Object::new();
        retry.insert("attempt", Value::from(f64::from(event.attempt)));
        retry.insert("maxAttempts", Value::from(f64::from(event.max_attempts)));
        retry.insert("retryAt", Value::from(self.clock.now_ms() as f64 + event.delay_ms));
        let mut fields = Object::new();
        fields.insert("retry", Value::Object(retry));
        self.emit(GenerationEventBody::Status { phase: StatusPhase::Retrying, fields });
        Ok(())
    }

    async fn on_continue(&self, _event: ContinueEvent) -> Result<(), AgentError> {
        lock(&self.state).continues_cut_off = true;
        Ok(())
    }
}
