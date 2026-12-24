//! The child agent of a helper run, as TS `SubagentRuntimeRegistry.create` builds it
//! (`main/services/subagents/child-agent-runtime.ts`): a [`RuntimeHarness`] with
//! `durability.compaction` over its own in-memory Pi session (`createInMemoryPiSession`),
//! `transformContext = createGenerationContextTransform(contextOptions)`, the forked transcript as
//! `durability.initialMessages`, and the run's `beforeToolCall` /
//! `prepareNextTurnWithContext` / `finishTurn` host hooks.
//!
//! [`SubagentChildHarness`] is the [`SubagentChildSession`] `runSubagentChild` drives: it maps
//! the harness's Pi events to [`SubagentChildEvent`]s, `prompt` is
//! `agent.runManaged({ kind: "append-and-run" })`, steering is `agent.queueSteer`, and cancel is
//! `agent.abort()`. Compaction summaries go through the host's model runtime with the host's
//! accounting (`createPiCompactionModels(childRuntime, recordUsage, beforeSendRefusal)`), so a
//! helper's summaries count toward and are refused by its chat's spending cap.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::{
    AgentContext, AgentError, AgentEvent, AgentHooks, AgentListener, AgentMessage, AgentTool, AgentToolResult,
    AssistantEventStream, BeforeToolCallContext, BeforeToolCallResult, CancelSignal, CompletedTurn, StreamFn,
    StreamRequest, ToolExecution, ToolFailure, ToolUpdates, TurnAction, TurnUpdate,
};
use aiden_agent_runtime::harness_context::{GenerationContextOptions, GenerationContextTransform};
use aiden_agent_runtime::side_call_prefix::{
    SideCallPrefix, SideCallPrefixLedger, SideCallPrefixLedgerSettings, SideCallPrefixStream,
};
use aiden_agent_runtime::{
    AppendEach, AppendMessages, CompletionRequest, ContinuationRequest, Durability, HarnessExtras, HarnessOptions,
    JournalErrorCallback, MemorySession, ModelRuntimePort, OutcomeKind, QueueReceipt, RunInput, RunOptions,
    RuntimeHarness, SessionPort, TerminalOutcome,
};
use aiden_compaction::engine::{CompactionSettings, DEFAULT_COMPACTION_SETTINGS};
use aiden_compaction::summary_runtime::{
    AccountedSummaryRuntime, SummaryAccounting, SummaryRefusal, SummaryRequestMeta, SummaryRuntimePort,
};
use aiden_compaction::{Coordinator, CoordinatorOptions, ProviderRetry};
use aiden_core::{Clock, IdSource};
use aiden_generation_core::compaction::{
    CompactionEngine, CompactionModel, CompactionModelOverrides, configured_compaction_reserve_tokens,
    resolve_compaction_model_budget,
};
use aiden_generation_core::runtime_events::{PiRuntimeIdentity, PiRuntimeLane};
use aiden_json::{Object, Value};
use aiden_pi_ai::{AssistantMessage, AssistantMessageEvent, Content, MessageContent, Model, StopReason, SystemMessage};
use aiden_subagents::child_runtime::{
    AssembledChildTool, SubagentBeforeToolCallFn, SubagentChildContentBlock, SubagentChildDeltaKind,
    SubagentChildEvent, SubagentChildEventListener, SubagentChildMessage, SubagentChildMessageUsage,
    SubagentChildPromptOutcome, SubagentChildSession, SubagentNextTurnContext, SubagentPrepareNextTurnFn,
    validate_and_sanitize_child_guidance,
};
use async_trait::async_trait;
use futures_util::future::BoxFuture;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn to_aj(value: &serde_json::Value) -> Value {
    aiden_json::parse(&value.to_string()).unwrap_or(Value::Null)
}

fn to_sj(value: &Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(serde_json::Value::Null)
}

/// `childIdentity(groupId, requestedChildId)`: `child-<nonce>` and `subagent:<group>:<nonce>`.
pub fn child_identity(group_id: &str, requested_child_id: Option<&str>, ids: &dyn IdSource) -> (String, String) {
    let nonce = requested_child_id
        .map(|id| id.strip_prefix("child-").unwrap_or(id).to_owned())
        .filter(|nonce| !nonce.is_empty())
        .unwrap_or_else(|| ids.uuid());
    (format!("child-{nonce}"), format!("subagent:{group_id}:{nonce}"))
}

/// One assembled child tool as a Pi [`AgentTool`] (the child's `tools`).
struct ChildTool {
    tool: AssembledChildTool,
    parameters: Value,
    /// A cached fork keeps the parent declaration's `constrainedSampling` (TS
    /// `buildCachedForkTools`), so the child's tools stay byte-identical on the wire.
    constrained_sampling: Option<Value>,
}

#[async_trait]
impl AgentTool for ChildTool {
    fn name(&self) -> &str {
        &self.tool.name
    }

    fn label(&self) -> &str {
        &self.tool.label
    }

    fn description(&self) -> &str {
        &self.tool.description
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn constrained_sampling(&self) -> Option<Value> {
        self.constrained_sampling.clone()
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.tool.invoke(tool_call_id, to_sj(&Value::Object(arguments))).await.map_err(ToolFailure)
    }
}

/// A [`SummaryRuntimePort`] over the child's model runtime, keeping the summary's own request
/// identity and cache retention (`completeSimple(model, context, { sessionId, cacheRetention })`).
struct RuntimeSummary(Arc<dyn ModelRuntimePort>);

#[async_trait]
impl SummaryRuntimePort for RuntimeSummary {
    async fn complete_summary(
        &self,
        request: CompletionRequest,
        meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        let retention = meta.cache_retention.map(aiden_compaction::CacheRetention::to_pi);
        self.0.complete_with_identity(request, meta.session_id, retention).await
    }

    async fn complete_continuation(&self, request: ContinuationRequest) -> Result<AssistantMessage, AgentError> {
        self.0.complete_continuation(request).await
    }
}

/// TS `cachedForkStreamOptions(forkPrefix, requestOptions)` on every child request of a
/// cache-preserving "full" fork: the parent's session id and reasoning replace the child's own,
/// retention is forced to "short" and the request never continues a server-side chain.
struct CachedForkStream {
    inner: Arc<dyn StreamFn>,
    prefix: SideCallPrefix,
}

#[async_trait]
impl StreamFn for CachedForkStream {
    async fn stream(&self, mut request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let replay = &self.prefix.options;
        if let Some(session_id) = &replay.session_id {
            request.session_id = Some(session_id.clone());
        }
        if let Some(reasoning) = replay.reasoning.as_ref().filter(|r| !r.is_empty()) {
            request.reasoning = Some(reasoning.clone());
        }
        // `cacheRetention: "short"` and `disableContinuation: true`, whatever the child asked.
        request.cache_retention = Some(aiden_pi_ai::CacheRetention::Short);
        request.disable_continuation = true;
        self.inner.stream(request).await
    }
}

/// What TS `SubagentChildSpec` + the registry's options give one child.
pub struct SubagentChildHarnessSpec {
    /// `sessionId` (`subagent:<group>:<nonce>`): the child's journal and provider session.
    pub session_id: String,
    /// `identity.runId` (`spec.runId ?? childId`).
    pub run_id: String,
    /// `identity.parentRunId` (`spec.authority.generationId`).
    pub parent_run_id: String,
    /// The admitted model (`childRuntime.model`).
    pub model: Model,
    /// `spec.thinkingLevel`.
    pub thinking_level: String,
    /// `spec.systemPrompt`.
    pub system_prompt: String,
    /// `spec.tools`.
    pub tools: Vec<AssembledChildTool>,
    /// `spec.initialMessages`: the already-sanitized, child-owned fork transcript.
    pub initial_messages: Vec<AgentMessage>,
    /// `spec.beforeToolCall`.
    pub before_tool_call: Option<SubagentBeforeToolCallFn>,
    /// `spec.prepareNextTurnWithContext` (+ `finishTurn` once the report turn is prepared).
    pub prepare_next_turn: Option<SubagentPrepareNextTurnFn>,
    /// The child's provider transport (`agentOptions.streamFn`, already wrapped by the host's
    /// usage-limit wait and spending meter).
    pub stream: Arc<dyn StreamFn>,
    /// The model runtime its compaction summaries use (`createPiCompactionModels(childRuntime)`).
    pub runtime: Arc<dyn ModelRuntimePort>,
    /// `spec.compactionModelOverrides`, captured at admission.
    pub compaction_overrides: Option<CompactionModelOverrides>,
    /// `spec.compactionEngine`.
    pub compaction_engine: CompactionEngine,
    /// `recordUsage(message)` of every finished summary: the chat's spending meter and the
    /// `compaction` usage record.
    pub summary_accounting: Option<SummaryAccounting>,
    /// `beforeSendRefusal`: the chat cap, checked before every summary request.
    pub summary_refusal: Option<SummaryRefusal>,
    /// `appendSessionMessages` failure-injection seam (production: the shared Pi append).
    pub append_messages: Option<Arc<dyn AppendMessages>>,
    /// `onPiJournalError`.
    pub on_journal_error: Option<JournalErrorCallback>,
    /// Provider retries of the compaction coordinator.
    pub provider_retry: ProviderRetry,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
    /// TS `!spec.transformRuntime`: the child's compactions continue its own last request, as a
    /// chat's do (a per-child side-call prefix ledger on its stream and `cachedPrefix` on its
    /// compaction coordinator). A Bot helper keeps none, as a Bot chat keeps none.
    pub keeps_prefix: bool,
    /// TS `spec.cachedForkPrefix`: the warm parent prefix of a cache-preserving "full" fork;
    /// every child request replays the parent's prefix-shaping options.
    pub cached_fork_prefix: Option<SideCallPrefix>,
}

#[derive(Default)]
struct TurnState {
    /// TS `finishTurn: reportingWarning ? end`: set once the reserved report turn is prepared.
    end_after_turn: bool,
}

/// The child's host hooks. `transformContext` (`createGenerationContextTransform`) is the
/// harness's own `context_transform` extra, which also records emergency checkpoints.
struct ChildHooks {
    before_tool_call: Option<SubagentBeforeToolCallFn>,
    prepare_next_turn: Option<SubagentPrepareNextTurnFn>,
    turn: Arc<Mutex<TurnState>>,
    clock: Arc<dyn Clock>,
}

#[async_trait]
impl AgentHooks for ChildHooks {
    async fn before_tool_call(
        &self,
        call: BeforeToolCallContext<'_>,
        _signal: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        let Some(before) = self.before_tool_call.as_ref() else { return Ok(None) };
        let decision =
            before(call.tool_call.id.clone(), call.tool_call.name.clone(), to_sj(&Value::Object(call.args.clone())))
                .await;
        Ok(decision.filter(|decision| decision.block).map(|decision| {
            BeforeToolCallResult::block(decision.reason.unwrap_or_else(|| "Tool call was blocked.".to_owned()))
        }))
    }

    async fn finish_turn(
        &self,
        _turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnAction>, AgentError> {
        Ok(lock(&self.turn).end_after_turn.then_some(TurnAction::End))
    }

    async fn prepare_next_turn(
        &self,
        turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        let Some(prepare) = self.prepare_next_turn.as_ref() else { return Ok(None) };
        let tool_names: Vec<String> = turn.context.tools.iter().map(|tool| tool.name().to_owned()).collect();
        let Some(prepared) = prepare(SubagentNextTurnContext { tool_names }).await.map_err(AgentError::new)? else {
            return Ok(None);
        };
        if prepared.end_after_turn {
            lock(&self.turn).end_after_turn = true;
        }
        let tools: Vec<Arc<dyn AgentTool>> = turn
            .context
            .tools
            .iter()
            .filter(|tool| prepared.tool_names.iter().any(|n| n == tool.name()))
            .cloned()
            .collect();
        let messages = prepared
            .appended_user_message
            .map(|text| vec![AgentMessage::user_text(text, self.clock.now_ms() as f64)])
            .unwrap_or_default();
        Ok(Some(TurnUpdate {
            context: Some(AgentContext { messages: turn.context.messages.clone(), tools }),
            messages,
            model: None,
            thinking_level: None,
        }))
    }
}

/// `reportedTokens(usage)`: positive integer fields, `None` when the provider reported nothing.
fn reported_child_usage(usage: &aiden_pi_ai::Usage) -> Option<SubagentChildMessageUsage> {
    let positive = |v: f64| if v.is_finite() && v > 0.0 { v.floor() as u64 } else { 0 };
    let input = positive(usage.input);
    let output = positive(usage.output);
    let cache_read = positive(usage.cache_read);
    let cache_write = positive(usage.cache_write);
    let reported = positive(usage.total_tokens) > 0
        || input > 0
        || output > 0
        || cache_read > 0
        || cache_write > 0
        || usage.reasoning.is_some_and(|r| positive(r) > 0);
    reported.then_some(SubagentChildMessageUsage {
        input,
        output,
        cache_read,
        cache_write,
        cost_total: Some(usage.cost.total),
    })
}

/// One assistant message as the child runner reads it.
pub fn child_message(message: &AssistantMessage) -> SubagentChildMessage {
    let content = message
        .content
        .iter()
        .filter_map(|block| match block {
            Content::Text(t) => Some(SubagentChildContentBlock::Text { text: t.text.clone(), text_signature: None }),
            Content::Thinking(t) => {
                Some(SubagentChildContentBlock::Thinking { thinking: t.thinking.clone(), thinking_signature: None })
            }
            Content::ToolCall(call) => Some(SubagentChildContentBlock::ToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: to_sj(&Value::Object(call.arguments.clone())),
            }),
            _ => None,
        })
        .collect();
    let stop_reason = match message.stop_reason {
        StopReason::Stop | StopReason::Pending | StopReason::Deferred => "stop",
        StopReason::Length => "length",
        StopReason::ToolUse => "toolUse",
        StopReason::Error => "error",
        StopReason::Aborted => "aborted",
    };
    SubagentChildMessage {
        role: "assistant".to_owned(),
        content,
        stop_reason: stop_reason.to_owned(),
        error_message: message.error_message.clone(),
        total_tokens: message.usage.total_tokens.max(0.0) as u64,
        timestamp: message.timestamp as i64,
        model: Some(message.model.clone()),
        usage: reported_child_usage(&message.usage),
    }
}

#[derive(Default)]
struct Shared {
    listeners: Mutex<Vec<SubagentChildEventListener>>,
    child_messages: Mutex<Vec<SubagentChildMessage>>,
}

impl Shared {
    fn emit(&self, event: SubagentChildEvent) {
        let listeners = lock(&self.listeners).clone();
        for listener in listeners {
            listener(event.clone());
        }
    }
}

/// The harness's Pi events as the child runner's [`SubagentChildEvent`]s.
struct EventBridge(Arc<Shared>);

#[async_trait]
impl AgentListener for EventBridge {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        let shared = &self.0;
        match event {
            AgentEvent::AgentStart => shared.emit(SubagentChildEvent::AgentStart),
            AgentEvent::TurnStart => shared.emit(SubagentChildEvent::TurnStart),
            AgentEvent::TurnEnd { message: AgentMessage::Assistant(message), .. } => {
                shared.emit(SubagentChildEvent::TurnEnd { message: child_message(message) });
            }
            AgentEvent::MessageStart { message: AgentMessage::Assistant(message) } => {
                shared.emit(SubagentChildEvent::MessageStart { message: child_message(message) });
            }
            AgentEvent::MessageUpdate { assistant_message_event, .. } => {
                let (kind, delta) = match assistant_message_event {
                    AssistantMessageEvent::TextDelta { delta, .. } => (SubagentChildDeltaKind::TextDelta, delta),
                    AssistantMessageEvent::ThinkingDelta { delta, .. } => {
                        (SubagentChildDeltaKind::ThinkingDelta, delta)
                    }
                    AssistantMessageEvent::ToolcallDelta { delta, .. } => {
                        (SubagentChildDeltaKind::ToolcallDelta, delta)
                    }
                    _ => return Ok(()),
                };
                shared.emit(SubagentChildEvent::MessageUpdate { kind, delta: delta.clone() });
            }
            AgentEvent::MessageEnd { message: AgentMessage::Assistant(message) } => {
                let message = child_message(message);
                lock(&shared.child_messages).push(message.clone());
                shared.emit(SubagentChildEvent::MessageEnd { message });
            }
            AgentEvent::ToolExecutionStart { tool_call_id, tool_name, args } => {
                shared.emit(SubagentChildEvent::ToolExecutionStart {
                    tool_call_id: tool_call_id.clone(),
                    tool_name: tool_name.clone(),
                    args: to_sj(args),
                });
            }
            AgentEvent::ToolExecutionEnd { tool_call_id, tool_name, is_error, .. } => {
                shared.emit(SubagentChildEvent::ToolExecutionEnd {
                    tool_call_id: tool_call_id.clone(),
                    tool_name: tool_name.clone(),
                    is_error: *is_error,
                });
            }
            _ => {}
        }
        Ok(())
    }
}

/// A live helper child: TS `SubagentRuntimeChild` over a `PiAgentRuntimeHarness`.
pub struct SubagentChildHarness {
    harness: RuntimeHarness,
    session: Arc<dyn SessionPort>,
    shared: Arc<Shared>,
    started: AtomicBool,
    cancelled: AtomicBool,
    clock: Arc<dyn Clock>,
    outcome: Mutex<Option<TerminalOutcome>>,
}

impl SubagentChildHarness {
    /// `registry.create(spec)`: builds the child's harness (nothing is sent until `prompt`).
    pub fn create(spec: SubagentChildHarnessSpec) -> Result<Arc<Self>, String> {
        let compaction_model = CompactionModel {
            provider: &spec.model.provider,
            id: &spec.model.id,
            context_window: spec.model.context_window,
        };
        let budget = resolve_compaction_model_budget(
            spec.compaction_overrides.as_ref(),
            &compaction_model,
            spec.compaction_engine,
        );
        let input_reserve_tokens = configured_compaction_reserve_tokens(
            spec.compaction_overrides.as_ref(),
            &compaction_model,
            spec.compaction_engine,
        );
        let settings = budget.map_or(DEFAULT_COMPACTION_SETTINGS, |budget| CompactionSettings {
            enabled: true,
            reserve_tokens: budget.reserve_tokens,
            keep_recent_tokens: budget.keep_recent_tokens,
        });
        let session: Arc<dyn SessionPort> =
            Arc::new(MemorySession::new(spec.session_id.clone(), spec.clock.clone(), spec.ids.clone()));
        let mut summary_runtime = AccountedSummaryRuntime::new(
            Arc::new(RuntimeSummary(spec.runtime.clone())),
            spec.summary_accounting.clone().unwrap_or_else(|| Arc::new(|_message| Box::pin(async {}))),
        );
        if let Some(refusal) = spec.summary_refusal.clone() {
            summary_runtime = summary_runtime.with_refusal(refusal);
        }
        let coordinator = Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: spec.runtime.clone(),
            model: spec.model.clone(),
            thinking_level: Some(spec.thinking_level.clone()),
            settings,
            provider_retry: spec.provider_retry,
            clock: spec.clock.clone(),
            ids: spec.ids.clone(),
            on_event: None,
        })?
        .with_engine_checked(spec.compaction_engine)?
        .with_shared_media_limits(&spec.session_id)
        .with_local_compiler(aiden_compaction::vcc::local_compiler(
            aiden_subagents::safe_text::sanitize_credential_text,
        ))
        .with_summary_runtime(Arc::new(summary_runtime));
        // One child, one session: its ledger holds only its own last request and goes with it.
        let prefixes = SideCallPrefixLedger::new(SideCallPrefixLedgerSettings {
            max_chats: Some(1),
            now: Some({
                let clock = spec.clock.clone();
                Arc::new(move || clock.now_ms() as f64)
            }),
            ttl_ms: None,
        });
        let coordinator = if spec.keeps_prefix {
            let ledger = prefixes.clone();
            let key = spec.session_id.clone();
            coordinator.with_cached_prefix(Arc::new(move || {
                let ledger = ledger.clone();
                let key = key.clone();
                Box::pin(async move { ledger.latest(&key).await })
            }))
        } else {
            coordinator
        };
        let mut stream = spec.stream;
        if let Some(prefix) = spec.cached_fork_prefix.clone() {
            stream = Arc::new(CachedForkStream { inner: stream, prefix });
        }
        if spec.keeps_prefix {
            stream = Arc::new(SideCallPrefixStream::new(stream, prefixes, spec.session_id.clone()));
        }
        let parent_declarations: Vec<aiden_pi_ai::Tool> = spec
            .cached_fork_prefix
            .as_ref()
            .map(|prefix| aiden_pi_ai::transcript::current_tools(&prefix.messages))
            .unwrap_or_default();
        let mut tools: Vec<Arc<dyn AgentTool>> = spec
            .tools
            .into_iter()
            .map(|tool| {
                let parameters = to_aj(&tool.parameters);
                let constrained_sampling = parent_declarations
                    .iter()
                    .find(|declared| declared.name == tool.name)
                    .and_then(|declared| declared.constrained_sampling.clone());
                Arc::new(ChildTool { tool, parameters, constrained_sampling }) as Arc<dyn AgentTool>
            })
            .collect();
        // A cached fork keeps the parent's exact declarations; any other child can recall its own history.
        if spec.cached_fork_prefix.is_none() {
            tools.push(Arc::new(aiden_compaction::vcc::RecallTool::new(
                session.clone(),
                aiden_subagents::safe_text::sanitize_credential_text,
            )));
        }
        // TS cached fork: the child extends the parent's request byte for byte, so the parent's
        // system head (its prompt and tool declarations) stays the child's head unchanged.
        let mut initial_messages = spec.initial_messages;
        let mut system_prompt = spec.system_prompt.clone();
        let mut parent_head: Option<SystemMessage> = None;
        if spec.cached_fork_prefix.is_some()
            && matches!(initial_messages.first(), Some(AgentMessage::System(_)))
            && let AgentMessage::System(head) = initial_messages.remove(0)
        {
            system_prompt = head.content.text("");
            parent_head = Some(head);
        }
        let mut context_options =
            GenerationContextOptions::for_model(&spec.model, system_prompt.clone(), tools.clone());
        context_options.compaction_reserve_tokens = input_reserve_tokens;
        context_options.media_limits = aiden_agent_runtime::CompactionPort::media_limits(&coordinator);
        let transform = GenerationContextTransform::new(context_options.clone());
        let now = spec.clock.now_ms() as f64;
        let declared: Vec<aiden_pi_ai::Tool> =
            tools.iter().map(|tool| aiden_agent_core::tool_declaration(tool.as_ref())).collect();
        let system = AgentMessage::System(parent_head.unwrap_or_else(|| SystemMessage {
            content: MessageContent::Text(system_prompt.clone()),
            sections: None,
            tools_added: (!declared.is_empty()).then_some(declared),
            tools_removed: None,
            timestamp: now,
        }));
        let hooks = Arc::new(ChildHooks {
            before_tool_call: spec.before_tool_call,
            prepare_next_turn: spec.prepare_next_turn,
            turn: Arc::default(),
            clock: spec.clock.clone(),
        });
        let extras = HarnessExtras {
            initial_messages,
            on_journal_error: spec.on_journal_error,
            context_transform: Some(transform),
            context_projection_options: Some(context_options),
            runtime_identity: Some(PiRuntimeIdentity {
                run_id: spec.run_id,
                session_id: spec.session_id,
                lane: PiRuntimeLane::Child,
                parent_run_id: Some(spec.parent_run_id),
            }),
            ..HarnessExtras::default()
        };
        let harness = RuntimeHarness::try_with_extras(
            HarnessOptions {
                model: spec.model,
                thinking_level: spec.thinking_level,
                tools,
                messages: vec![system],
                stream,
                host: hooks,
                extensions: Vec::new(),
                spending_limit_reached: None,
                on_fault: None,
                durability: Some(Durability {
                    session: session.clone(),
                    compaction: Arc::new(coordinator),
                    append_messages: spec.append_messages.unwrap_or_else(|| Arc::new(AppendEach)),
                    effects: None,
                }),
                accounting: None,
                tool_execution: ToolExecution::Parallel,
                clock: spec.clock.clone(),
                ids: spec.ids,
            },
            extras,
        )
        .map_err(|error| error.0)?;
        let shared = Arc::new(Shared::default());
        harness.subscribe(Arc::new(EventBridge(shared.clone())));
        Ok(Arc::new(Self {
            harness,
            session,
            shared,
            started: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            clock: spec.clock,
            outcome: Mutex::new(None),
        }))
    }

    /// The harness (TS `child.agent`).
    pub fn harness(&self) -> &RuntimeHarness {
        &self.harness
    }

    /// The child's journal (`createInMemoryPiSession(sessionId)`).
    pub fn session(&self) -> &Arc<dyn SessionPort> {
        &self.session
    }

    /// `agent.state.messages`.
    pub fn messages(&self) -> Vec<AgentMessage> {
        self.harness.state().messages
    }

    /// The last `prompt` outcome (`PiRuntimeTerminalOutcome`).
    pub fn terminal_outcome(&self) -> Option<TerminalOutcome> {
        lock(&self.outcome).clone()
    }

    /// `prompt(input)`: append the input and run the child to its terminal outcome.
    pub async fn run(&self, input: String) -> Result<TerminalOutcome, String> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err("Subagent task cancelled.".to_owned());
        }
        if self.started.swap(true, Ordering::SeqCst) {
            return Err("Subagent child has already started.".to_owned());
        }
        let message = AgentMessage::user_text(input, self.clock.now_ms() as f64);
        let outcome = self
            .harness
            .run_managed(RunInput::AppendAndRun { message, following: Vec::new() }, RunOptions::default())
            .await
            .map_err(|error| error.0)?;
        *lock(&self.outcome) = Some(outcome.clone());
        Ok(outcome)
    }

    /// TS `deliverLiveInstruction("steer", instruction)`: validated, sanitized, queued.
    pub fn queue_steer(&self, instruction: &str) -> Result<(), String> {
        if self.cancelled.load(Ordering::SeqCst) || !self.started.load(Ordering::SeqCst) {
            return Err("Subagent child is not active for guidance.".to_owned());
        }
        let safe = validate_and_sanitize_child_guidance(instruction)?;
        match self.harness.queue_steer(AgentMessage::user_text(safe, self.clock.now_ms() as f64)) {
            QueueReceipt::Accepted(_) => Ok(()),
            QueueReceipt::Rejected(reason) => {
                Err(format!("Subagent child could not accept steer guidance ({reason:?})."))
            }
        }
    }
}

impl SubagentChildSession for SubagentChildHarness {
    fn subscribe(&self, listener: SubagentChildEventListener) {
        lock(&self.shared.listeners).push(listener);
    }

    fn state_messages(&self) -> Vec<SubagentChildMessage> {
        lock(&self.shared.child_messages).clone()
    }

    fn prompt<'a>(&'a self, prompt: String) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.run(prompt).await.map(|_| ()) })
    }

    fn prompt_outcome<'a>(&'a self, prompt: String) -> BoxFuture<'a, Result<SubagentChildPromptOutcome, String>> {
        Box::pin(async move {
            let outcome = self.run(prompt).await?;
            Ok(match outcome.kind {
                OutcomeKind::Completed => SubagentChildPromptOutcome::Completed,
                OutcomeKind::AppCancelled => SubagentChildPromptOutcome::AppCancelled,
                OutcomeKind::ProviderFailed(_) => SubagentChildPromptOutcome::ProviderFailed,
                OutcomeKind::HostFailed(_) => SubagentChildPromptOutcome::HostFailed,
            })
        })
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.harness.abort();
    }

    fn steer(&self, instruction: String) {
        drop(self.queue_steer(&instruction));
    }
}
