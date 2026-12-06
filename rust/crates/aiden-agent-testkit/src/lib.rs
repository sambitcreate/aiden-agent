//! Agent test support (dev-only): `FauxModel` over aiden-pi-ai's faux provider, fake tools,
//! an event recorder, an in-memory journal, and fakes for the model runtime, usage, spending,
//! limits and memory ports. Deterministic: fake clock, sequential ids, no network.

#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test support")]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, FakeClock, IdSource, SequentialIds};
use aiden_generation_core::contracts::{
    LimitNotice, LimitsPort, MemoryFact, MemoryFactsPort, MemoryScope, PortError, ResponseSpend, SpendingPort,
    SpendingState, SpendingStatusView, TurnUsageRecord, UsageOwner, UsagePort,
};
use aiden_json::{Object, Value};
use aiden_pi_ai::faux::{faux_assistant_message, faux_model, faux_text, faux_tool_call, stream_reply};
use aiden_pi_ai::{AbortHandle, AssistantMessage, AssistantMessageEvent, Content, Message, Model, StopReason};
use async_trait::async_trait;
use tokio::sync::Notify;

use aiden_agent_core::{
    AgentError, AgentEvent, AgentListener, AgentMessage, AgentTool, AgentToolResult, AssistantEventStream,
    CancelSignal, StreamFn, StreamRequest, ToolFailure, ToolUpdates,
};
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_runtime::{CompletionRequest, ModelRuntimePort};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The fixed test epoch (2026-01-01T00:00:00Z).
pub const TEST_EPOCH_MS: i64 = 1_767_225_600_000;

/// A fake clock at [`TEST_EPOCH_MS`].
pub fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(TEST_EPOCH_MS))
}

/// Sequential ids.
pub fn ids() -> Arc<SequentialIds> {
    Arc::new(SequentialIds::new(1, 1))
}

/// A user text message.
pub fn user(text: &str) -> AgentMessage {
    AgentMessage::user_text(text, TEST_EPOCH_MS as f64)
}

/// `fauxAssistantMessage(text)`.
pub fn text_reply(text: &str) -> AssistantMessage {
    faux_assistant_message(vec![faux_text(text)], StopReason::Stop, 0.0)
}

/// A reply with `stop_reason`.
pub fn reply(text: &str, stop_reason: StopReason) -> AssistantMessage {
    let content = if text.is_empty() { Vec::new() } else { vec![faux_text(text)] };
    faux_assistant_message(content, stop_reason, 0.0)
}

/// An error reply.
pub fn error_reply(text: &str, error: &str) -> AssistantMessage {
    let mut message = reply(text, StopReason::Error);
    message.error_message = Some(error.to_owned());
    message
}

/// A tool-call reply.
pub fn tool_reply(calls: &[(&str, &str, Value)]) -> AssistantMessage {
    let content = calls
        .iter()
        .map(|(id, name, args)| faux_tool_call(id, name, args.as_object().cloned().unwrap_or_default()))
        .collect();
    faux_assistant_message(content, StopReason::ToolUse, 0.0)
}

/// A model with a context window.
pub fn model_with_window(context_window: f64) -> Model {
    Model { context_window, max_tokens: (context_window / 4.0).floor().max(256.0), ..faux_model() }
}

/// Builds a reply from the request transcript.
pub type ReplyBuilder = Box<dyn Fn(&[Message]) -> AssistantMessage + Send + Sync>;

/// One scripted step.
pub enum FauxStep {
    /// A fixed reply.
    Reply(AssistantMessage),
    /// A reply built from the request.
    Build(ReplyBuilder),
    /// A reply held until `gate` is notified (or the run is cancelled).
    Gated(Arc<Notify>, AssistantMessage),
    /// A stream that starts, sends `text`, then never finishes until cancelled.
    Hang(String),
}

impl From<AssistantMessage> for FauxStep {
    fn from(message: AssistantMessage) -> Self {
        Self::Reply(message)
    }
}

#[derive(Default)]
struct FauxState {
    steps: VecDeque<FauxStep>,
    calls: usize,
    requests: Vec<Vec<Message>>,
    completions: Vec<CompletionRequest>,
    completion_identities: Vec<(Option<String>, Option<aiden_pi_ai::CacheRetention>)>,
    summaries: VecDeque<AssistantMessage>,
}

/// `createFauxCore`: scripted replies for the loop and for summaries.
#[derive(Clone)]
pub struct FauxModel {
    model: Model,
    state: Arc<Mutex<FauxState>>,
    clock: Arc<dyn Clock>,
}

impl FauxModel {
    /// A faux model with `steps`.
    pub fn new(steps: Vec<FauxStep>) -> Self {
        Self::with_model(faux_model(), steps)
    }

    /// A faux model over `model`.
    pub fn with_model(model: Model, steps: Vec<FauxStep>) -> Self {
        Self {
            model,
            state: Arc::new(Mutex::new(FauxState { steps: steps.into(), ..FauxState::default() })),
            clock: clock(),
        }
    }

    /// Replies from fixed messages.
    pub fn replies(replies: Vec<AssistantMessage>) -> Self {
        Self::new(replies.into_iter().map(FauxStep::Reply).collect())
    }

    /// Use `clock` for timestamps.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The model.
    pub fn model(&self) -> Model {
        self.model.clone()
    }

    /// `state.callCount`.
    pub fn call_count(&self) -> usize {
        lock(&self.state).calls
    }

    /// `getPendingResponseCount()`.
    pub fn pending(&self) -> usize {
        lock(&self.state).steps.len()
    }

    /// Append a step.
    pub fn push(&self, step: FauxStep) {
        lock(&self.state).steps.push_back(step);
    }

    /// The transcripts each request carried.
    pub fn requests(&self) -> Vec<Vec<Message>> {
        lock(&self.state).requests.clone()
    }

    /// Queue summary replies for `complete`.
    pub fn set_summaries(&self, replies: Vec<AssistantMessage>) {
        lock(&self.state).summaries = replies.into();
    }

    /// The summary requests.
    pub fn completions(&self) -> Vec<CompletionRequest> {
        lock(&self.state).completions.clone()
    }

    /// Each summary request's `sessionId` and `cacheRetention`, for requests sent through
    /// [`ModelRuntimePort::complete_with_identity`] (`(None, None)` for a plain `complete`).
    pub fn completion_identities(&self) -> Vec<(Option<String>, Option<aiden_pi_ai::CacheRetention>)> {
        lock(&self.state).completion_identities.clone()
    }

    fn stamp(&self, mut message: AssistantMessage) -> AssistantMessage {
        message.api = self.model.api.clone();
        message.provider = self.model.provider.clone();
        message.model = self.model.id.clone();
        message.timestamp = self.clock.now_ms() as f64 + lock(&self.state).calls as f64;
        message
    }
}

fn aborted(model: &Model, partial: Vec<Content>, now: f64) -> AssistantMessageEvent {
    let mut message = AssistantMessage::pending(model, now);
    message.content = partial;
    message.stop_reason = StopReason::Aborted;
    message.error_message = Some("Request was aborted".to_owned());
    AssistantMessageEvent::Error { reason: StopReason::Aborted, error: message }
}

#[async_trait]
impl StreamFn for FauxModel {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let step = {
            let mut state = lock(&self.state);
            state.calls += 1;
            state.requests.push(request.messages.clone());
            state.steps.pop_front()
        };
        let now = self.clock.now_ms() as f64;
        let abort = AbortHandle::new();
        if request.signal.is_cancelled() {
            abort.abort();
        }
        let events: Vec<AssistantMessageEvent> = match step {
            None => {
                let mut error = AssistantMessage::pending(&self.model, now);
                error.stop_reason = StopReason::Error;
                error.error_message = Some("No more faux responses queued".to_owned());
                vec![AssistantMessageEvent::Error { reason: StopReason::Error, error }]
            }
            Some(FauxStep::Reply(message)) => stream_reply(&self.stamp(message), &abort, now),
            Some(FauxStep::Build(build)) => stream_reply(&self.stamp(build(&request.messages)), &abort, now),
            Some(FauxStep::Gated(gate, message)) => {
                tokio::select! {
                    () = gate.notified() => {}
                    () = request.signal.cancelled() => abort.abort(),
                }
                stream_reply(&self.stamp(message), &abort, now)
            }
            Some(FauxStep::Hang(text)) => {
                let model = self.model.clone();
                let signal = request.signal.clone();
                let head = vec![
                    AssistantMessageEvent::Start,
                    AssistantMessageEvent::TextStart { content_index: 0 },
                    AssistantMessageEvent::TextDelta { content_index: 0, delta: text.clone() },
                ];
                let tail = futures_util::stream::once(async move {
                    signal.cancelled().await;
                    aborted(&model, vec![faux_text(&text)], now)
                });
                return Ok(Box::pin(futures_util::StreamExt::chain(futures_util::stream::iter(head), tail)));
            }
        };
        Ok(Box::pin(futures_util::stream::iter(events)))
    }
}

#[async_trait]
impl ModelRuntimePort for FauxModel {
    fn stream_fn(&self) -> Arc<dyn StreamFn> {
        Arc::new(self.clone())
    }

    async fn complete(&self, request: CompletionRequest) -> Result<AssistantMessage, AgentError> {
        self.complete_with_identity(request, None, None).await
    }

    async fn complete_with_identity(
        &self,
        request: CompletionRequest,
        session_id: Option<String>,
        cache_retention: Option<aiden_pi_ai::CacheRetention>,
    ) -> Result<AssistantMessage, AgentError> {
        let next = {
            let mut state = lock(&self.state);
            state.completions.push(request.clone());
            state.completion_identities.push((session_id, cache_retention));
            state.summaries.pop_front()
        };
        Ok(match next {
            Some(message) => self.stamp(message),
            None => {
                let mut error = AssistantMessage::pending(&self.model, self.clock.now_ms() as f64);
                error.stop_reason = StopReason::Error;
                error.error_message = Some("No more faux responses queued".to_owned());
                error
            }
        })
    }
}

/// A tool body.
pub type ToolBody = Arc<dyn Fn(&Object) -> Result<AgentToolResult, ToolFailure> + Send + Sync>;

/// A fake tool with a closure body and an optional gate.
pub struct FakeTool {
    name: String,
    parameters: Value,
    mode: Option<aiden_tools::seam::ExecutionMode>,
    replay: Option<aiden_tools::seam::ReplayPolicy>,
    body: ToolBody,
    calls: Arc<Mutex<Vec<Object>>>,
    gate: Option<Arc<Notify>>,
    started: Arc<Notify>,
    wait_for_cancel: bool,
}

impl FakeTool {
    /// A tool returning `text`.
    pub fn text(name: &str, text: &str) -> Self {
        let text = text.to_owned();
        Self::new(name, Arc::new(move |_| Ok(AgentToolResult::text(text.clone()))))
    }

    /// A tool with `body`.
    pub fn new(name: &str, body: ToolBody) -> Self {
        Self {
            name: name.to_owned(),
            parameters: aiden_json::json!({ "type": "object", "properties": {} }),
            mode: None,
            replay: None,
            body,
            calls: Arc::new(Mutex::new(Vec::new())),
            gate: None,
            started: Arc::new(Notify::new()),
            wait_for_cancel: false,
        }
    }

    /// Sets the schema.
    pub fn with_parameters(mut self, parameters: Value) -> Self {
        self.parameters = parameters;
        self
    }

    /// Declares sequential execution.
    pub fn sequential(mut self) -> Self {
        self.mode = Some(aiden_tools::seam::ExecutionMode::Sequential);
        self
    }

    /// Declares the tool's replay policy (`declarePiRuntimeReplay`).
    pub fn with_replay(mut self, replay: aiden_tools::seam::ReplayPolicy) -> Self {
        self.replay = Some(replay);
        self
    }

    /// Holds each call until `gate` is notified.
    pub fn gated(mut self, gate: Arc<Notify>) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Holds each call until the run is cancelled.
    pub fn until_cancelled(mut self) -> Self {
        self.wait_for_cancel = true;
        self
    }

    /// Notified when a call starts.
    pub fn started(&self) -> Arc<Notify> {
        self.started.clone()
    }

    /// Arguments of every call.
    pub fn calls(&self) -> Arc<Mutex<Vec<Object>>> {
        self.calls.clone()
    }
}

#[async_trait]
impl AgentTool for FakeTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        "A fake tool."
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        self.mode
    }
    fn replay(&self) -> Option<aiden_tools::seam::ReplayPolicy> {
        self.replay
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        lock(&self.calls).push(arguments.clone());
        self.started.notify_waiters();
        self.started.notify_one();
        if let Some(gate) = &self.gate {
            tokio::select! {
                () = gate.notified() => {}
                () = signal.cancelled() => {}
            }
        }
        if self.wait_for_cancel {
            signal.cancelled().await;
        }
        (self.body)(&arguments)
    }
}

/// Records agent events by kind.
#[derive(Clone, Default)]
pub struct Recorder(Arc<Mutex<Vec<AgentEvent>>>);

impl Recorder {
    /// Every event.
    pub fn events(&self) -> Vec<AgentEvent> {
        lock(&self.0).clone()
    }

    /// Event kinds in order.
    pub fn kinds(&self) -> Vec<&'static str> {
        lock(&self.0).iter().map(AgentEvent::kind).collect()
    }
}

#[async_trait]
impl AgentListener for Recorder {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        lock(&self.0).push(event.clone());
        Ok(())
    }
}

/// An in-memory journal with a fake clock and sequential ids.
pub fn memory_session(id: &str) -> Arc<MemorySession> {
    let clock: Arc<dyn Clock> = clock();
    let ids: Arc<dyn IdSource> = ids();
    Arc::new(MemorySession::new(id, clock, ids))
}

/// Records usage.
#[derive(Default)]
pub struct FakeUsage(pub Mutex<Vec<TurnUsageRecord>>);

impl UsagePort for FakeUsage {
    fn record_turn(&self, record: &TurnUsageRecord) -> Result<(), PortError> {
        lock(&self.0).push(record.clone());
        Ok(())
    }
}

/// Records spend.
#[derive(Default)]
pub struct FakeSpending(pub Mutex<Vec<ResponseSpend>>);

impl SpendingPort for FakeSpending {
    fn record_response(&self, spend: &ResponseSpend) -> Result<(), PortError> {
        lock(&self.0).push(spend.clone());
        Ok(())
    }
    fn allow_more(&self, owner: &UsageOwner, extra_usd: f64) -> Result<SpendingStatusView, PortError> {
        Ok(SpendingStatusView {
            owner: owner.clone(),
            period: "chat".to_owned(),
            limit_usd: 0.0,
            extra_usd,
            spent_usd: 0.0,
            state: SpendingState::Under,
            period_start: None,
            period_end: None,
        })
    }
    fn has_dispatch_receipt(&self, dispatch_id: &str) -> bool {
        lock(&self.0).iter().any(|s| s.dispatch_id == dispatch_id)
    }
}

/// Admits or refuses every turn.
#[derive(Default)]
pub struct FakeLimits(pub Mutex<Option<LimitNotice>>);

impl LimitsPort for FakeLimits {
    fn check_admission(&self, _owner: &UsageOwner, _provider_id: &str, _model: &str) -> Option<LimitNotice> {
        lock(&self.0).clone()
    }
}

/// Fixed memory facts.
#[derive(Default)]
pub struct FakeMemory(pub Vec<MemoryFact>);

impl MemoryFactsPort for FakeMemory {
    fn facts(&self, _scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
        Ok(self.0.clone())
    }
}

/// A shared trace of `name:start` / `name:end` lines.
pub type Trace = Arc<Mutex<Vec<String>>>;

/// A tool that records `name:start` and `name:end`, optionally waits on a gate or yields once
/// in between, and tracks how many calls run at once.
pub struct TraceTool {
    name: String,
    parameters: Value,
    trace: Trace,
    gate: Option<Arc<Notify>>,
    yields: bool,
    running: Arc<Mutex<(usize, usize)>>,
}

impl TraceTool {
    /// A tool tracing into `trace`.
    pub fn new(name: &str, trace: Trace) -> Self {
        Self {
            name: name.to_owned(),
            parameters: aiden_json::json!({ "type": "object", "properties": {} }),
            trace,
            gate: None,
            yields: false,
            running: Arc::new(Mutex::new((0, 0))),
        }
    }

    /// Waits for `gate` between start and end.
    pub fn gated(mut self, gate: Arc<Notify>) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Yields to the scheduler once between start and end (`setImmediate`).
    pub fn yielding(mut self) -> Self {
        self.yields = true;
        self
    }

    /// The most calls that ran at once.
    pub fn peak(&self) -> Arc<Mutex<(usize, usize)>> {
        self.running.clone()
    }
}

#[async_trait]
impl AgentTool for TraceTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.name
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        lock(&self.trace).push(format!("{}:start", self.name));
        {
            let mut running = lock(&self.running);
            running.0 += 1;
            running.1 = running.1.max(running.0);
        }
        if let Some(gate) = &self.gate {
            tokio::select! {
                () = gate.notified() => {}
                () = signal.cancelled() => {}
            }
        }
        if self.yields {
            tokio::task::yield_now().await;
        }
        lock(&self.running).0 -= 1;
        lock(&self.trace).push(format!("{}:end", self.name));
        Ok(AgentToolResult::text("ok"))
    }
}

/// The text blocks of an LLM message joined with "".
pub fn llm_text(message: &Message) -> String {
    match message {
        Message::User(m) => m.content.text(""),
        Message::Assistant(m) => aiden_agent_core::message::assistant_text(m, ""),
        Message::ToolResult(m) => m
            .content
            .iter()
            .filter_map(|c| if let Content::Text(t) = c { Some(t.text.as_str()) } else { None })
            .collect(),
        Message::System(_) => String::new(),
    }
}

/// The text of an agent message (`messageText`).
pub fn message_text(message: &AgentMessage) -> String {
    message.to_llm().map(|m| llm_text(&m)).unwrap_or_default()
}
