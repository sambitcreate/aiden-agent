//! `main/services/pi-runtime-events.ts`: the canonical, renderer-safe Pi runtime event stream:
//! a closed projection of agent events, a pure critical reducer, and an event channel whose
//! observers are best-effort and can never delay or fail the run.
//!
//! The channel is executor-agnostic: observer work runs on an injected [`Spawn`], and
//! [`PiRuntimeEventChannel::settle_observers`] is a plain future.

use std::collections::{BTreeSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use aiden_json::{Object, Value};

use crate::js::num;

/// `PI_RUNTIME_EVENT_VERSION`.
pub const PI_RUNTIME_EVENT_VERSION: u32 = 1;
/// Observer events kept while observers lag; older ones drop first.
pub const MAX_PENDING_OBSERVER_EVENTS: usize = 256;

/// `PiRuntimeLane`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PiRuntimeLane {
    /// `foreground`.
    Foreground,
    /// `child`.
    Child,
}

/// `PiRuntimeIdentity`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PiRuntimeIdentity {
    /// Run id.
    pub run_id: String,
    /// Session (chat) id.
    pub session_id: String,
    /// Lane.
    pub lane: PiRuntimeLane,
    /// Parent run of a child lane.
    pub parent_run_id: Option<String>,
}

/// `PiRuntimeAgentEvent`: tool arguments and results, reasoning, diagnostics and errors stay
/// private.
#[derive(Debug, Clone, PartialEq)]
pub enum PiRuntimeAgentEvent {
    /// `agent_start`.
    AgentStart,
    /// `agent_end`.
    AgentEnd,
    /// `turn_start`.
    TurnStart,
    /// `turn_end`.
    TurnEnd {
        /// The turn message's role.
        message_role: String,
        /// How many tool results the turn produced.
        tool_result_count: usize,
    },
    /// `message_start`.
    MessageStart {
        /// Role.
        message_role: String,
        /// An assistant message's stop reason.
        stop_reason: Option<String>,
    },
    /// `message_end`.
    MessageEnd {
        /// Role.
        message_role: String,
        /// An assistant message's stop reason.
        stop_reason: Option<String>,
    },
    /// `message_update`.
    MessageUpdate {
        /// The assistant stream event type (`text_delta`, `thinking_delta`, ...).
        update: String,
        /// Content block index.
        content_index: Option<f64>,
        /// Public assistant prose only.
        delta: Option<String>,
        /// `done` / `error` reason.
        reason: Option<String>,
    },
    /// `tool_execution_start`.
    ToolExecutionStart {
        /// Tool call id.
        tool_call_id: String,
        /// Tool name.
        tool_name: String,
    },
    /// `tool_execution_update`.
    ToolExecutionUpdate {
        /// Tool call id.
        tool_call_id: String,
        /// Tool name.
        tool_name: String,
    },
    /// `tool_execution_end`.
    ToolExecutionEnd {
        /// Tool call id.
        tool_call_id: String,
        /// Tool name.
        tool_name: String,
        /// Whether the tool failed.
        is_error: bool,
    },
}

fn string_at(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

/// `projectPiRuntimeAgentEvent` over a raw Pi `AgentEvent`; `None` for an unknown type.
pub fn project_pi_runtime_agent_event(event: &Value) -> Option<PiRuntimeAgentEvent> {
    let message_role = || event.get("message").map_or_else(String::new, |message| string_at(message, "role"));
    let stop_reason = || {
        let message = event.get("message")?;
        (message.get("role").and_then(Value::as_str) == Some("assistant"))
            .then(|| message.get("stopReason").and_then(Value::as_str).map(str::to_owned))
            .flatten()
    };
    let tool = || (string_at(event, "toolCallId"), string_at(event, "toolName"));
    Some(match event.get("type")?.as_str()? {
        "agent_start" => PiRuntimeAgentEvent::AgentStart,
        "agent_end" => PiRuntimeAgentEvent::AgentEnd,
        "turn_start" => PiRuntimeAgentEvent::TurnStart,
        "turn_end" => PiRuntimeAgentEvent::TurnEnd {
            message_role: message_role(),
            tool_result_count: event.get("toolResults").and_then(Value::as_array).map_or(0, Vec::len),
        },
        "message_start" => {
            PiRuntimeAgentEvent::MessageStart { message_role: message_role(), stop_reason: stop_reason() }
        }
        "message_end" => PiRuntimeAgentEvent::MessageEnd { message_role: message_role(), stop_reason: stop_reason() },
        "message_update" => {
            let update = event.get("assistantMessageEvent")?;
            let kind = string_at(update, "type");
            PiRuntimeAgentEvent::MessageUpdate {
                content_index: update.get("contentIndex").and_then(Value::as_f64),
                delta: (kind == "text_delta").then(|| string_at(update, "delta")),
                reason: (kind == "done" || kind == "error")
                    .then(|| update.get("reason").and_then(Value::as_str).map(str::to_owned))
                    .flatten(),
                update: kind,
            }
        }
        "tool_execution_start" => {
            let (tool_call_id, tool_name) = tool();
            PiRuntimeAgentEvent::ToolExecutionStart { tool_call_id, tool_name }
        }
        "tool_execution_update" => {
            let (tool_call_id, tool_name) = tool();
            PiRuntimeAgentEvent::ToolExecutionUpdate { tool_call_id, tool_name }
        }
        "tool_execution_end" => {
            let (tool_call_id, tool_name) = tool();
            PiRuntimeAgentEvent::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                is_error: event.get("isError") == Some(&Value::Bool(true)),
            }
        }
        _ => return None,
    })
}

impl PiRuntimeAgentEvent {
    /// The wire `type`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::AgentStart => "agent_start",
            Self::AgentEnd => "agent_end",
            Self::TurnStart => "turn_start",
            Self::TurnEnd { .. } => "turn_end",
            Self::MessageStart { .. } => "message_start",
            Self::MessageEnd { .. } => "message_end",
            Self::MessageUpdate { .. } => "message_update",
            Self::ToolExecutionStart { .. } => "tool_execution_start",
            Self::ToolExecutionUpdate { .. } => "tool_execution_update",
            Self::ToolExecutionEnd { .. } => "tool_execution_end",
        }
    }

    /// The projection as JSON, in TS key order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("type", Value::from(self.kind()));
        match self {
            Self::AgentStart | Self::AgentEnd | Self::TurnStart => {}
            Self::TurnEnd { message_role, tool_result_count } => {
                out.insert("messageRole", Value::from(message_role.as_str()));
                out.insert("toolResultCount", Value::from(*tool_result_count));
            }
            Self::MessageStart { message_role, stop_reason } | Self::MessageEnd { message_role, stop_reason } => {
                out.insert("messageRole", Value::from(message_role.as_str()));
                if let Some(reason) = stop_reason {
                    out.insert("stopReason", Value::from(reason.as_str()));
                }
            }
            Self::MessageUpdate { update, content_index, delta, reason } => {
                out.insert("update", Value::from(update.as_str()));
                if let Some(index) = content_index {
                    out.insert("contentIndex", num(*index));
                }
                if let Some(delta) = delta {
                    out.insert("delta", Value::from(delta.as_str()));
                }
                if let Some(reason) = reason {
                    out.insert("reason", Value::from(reason.as_str()));
                }
            }
            Self::ToolExecutionStart { tool_call_id, tool_name }
            | Self::ToolExecutionUpdate { tool_call_id, tool_name } => {
                out.insert("toolCallId", Value::from(tool_call_id.as_str()));
                out.insert("toolName", Value::from(tool_name.as_str()));
            }
            Self::ToolExecutionEnd { tool_call_id, tool_name, is_error } => {
                out.insert("toolCallId", Value::from(tool_call_id.as_str()));
                out.insert("toolName", Value::from(tool_name.as_str()));
                out.insert("isError", Value::Bool(*is_error));
            }
        }
        Value::Object(out)
    }
}

/// `run_start.input`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunInput {
    /// `append-and-run`.
    AppendAndRun,
    /// `continue-durable-tail`.
    ContinueDurableTail,
}

/// `retry.reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RetryReason {
    /// `provider`.
    Provider,
    /// `overflow`.
    Overflow,
}

/// `run_end.outcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunOutcome {
    /// `completed`.
    Completed,
    /// `app_cancelled`.
    AppCancelled,
    /// `provider_failed`.
    ProviderFailed,
    /// `host_failed`.
    HostFailed,
}

/// The `run_end` payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEnd {
    /// Outcome.
    pub outcome: RunOutcome,
    /// Attempts made.
    pub attempts: u32,
    /// Failure reason.
    pub reason: Option<String>,
}

/// `PiRuntimeEventPayload`.
#[derive(Debug, Clone, PartialEq)]
pub enum PiRuntimeEventPayload {
    /// `run_start`.
    RunStart {
        /// How the run began.
        input: RunInput,
    },
    /// `agent_event`.
    AgentEvent {
        /// The projected event.
        event: PiRuntimeAgentEvent,
        /// Whether the message is durable in the session journal.
        durable: bool,
    },
    /// `retry`.
    Retry {
        /// The attempt about to start.
        attempt: u32,
        /// Attempt limit.
        max_attempts: u32,
        /// Why.
        reason: RetryReason,
        /// Backoff.
        delay_ms: f64,
    },
    /// `run_end`.
    RunEnd(RunEnd),
}

/// `{ id, index }` of the current turn.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TurnRef {
    /// `<runId>:turn:<index>`.
    pub id: String,
    /// Zero-based turn index.
    pub index: u32,
}

/// `PiRuntimeEventEnvelope`.
#[derive(Debug, Clone, PartialEq)]
pub struct PiRuntimeEventEnvelope {
    /// [`PI_RUNTIME_EVENT_VERSION`].
    pub version: u32,
    /// The run's identity.
    pub identity: PiRuntimeIdentity,
    /// Contiguous from 1.
    pub sequence: u64,
    /// Attempt.
    pub attempt: u32,
    /// Current turn.
    pub turn: Option<TurnRef>,
    /// Epoch milliseconds.
    pub timestamp: f64,
    /// Payload.
    pub payload: PiRuntimeEventPayload,
}

/// `phase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimePhase {
    /// No run yet.
    Idle,
    /// A run is live.
    Running,
    /// The run ended.
    Settled,
}

/// `PiRuntimeEventState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiRuntimeEventState {
    /// Last reduced sequence.
    pub last_sequence: u64,
    /// Phase.
    pub phase: RuntimePhase,
    /// Attempt of the last event.
    pub attempt: u32,
    /// Current turn index (`-1` before the first turn).
    pub turn_index: i64,
    /// Durable messages seen.
    pub durable_message_count: u64,
    /// Tool calls started and not yet ended.
    pub active_tool_calls: BTreeSet<String>,
    /// The `run_end` payload once settled.
    pub outcome: Option<RunEnd>,
}

/// `initialPiRuntimeEventState`.
pub fn initial_pi_runtime_event_state() -> PiRuntimeEventState {
    PiRuntimeEventState {
        last_sequence: 0,
        phase: RuntimePhase::Idle,
        attempt: 0,
        turn_index: -1,
        durable_message_count: 0,
        active_tool_calls: BTreeSet::new(),
        outcome: None,
    }
}

/// A reducer rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeEventError {
    /// A sequence gap.
    #[error("Pi runtime event sequence is not contiguous.")]
    NotContiguous,
    /// A second `run_start` while running.
    #[error("Pi runtime run start was duplicated.")]
    DuplicateRunStart,
}

/// `reducePiRuntimeEventState`: the pure critical reducer. Projection observers never own this
/// state.
pub fn reduce_pi_runtime_event_state(
    state: &PiRuntimeEventState,
    envelope: &PiRuntimeEventEnvelope,
) -> Result<PiRuntimeEventState, RuntimeEventError> {
    if envelope.sequence != state.last_sequence + 1 {
        return Err(RuntimeEventError::NotContiguous);
    }
    let mut next = PiRuntimeEventState { last_sequence: envelope.sequence, attempt: envelope.attempt, ..state.clone() };
    match &envelope.payload {
        PiRuntimeEventPayload::RunStart { .. } => {
            if state.phase == RuntimePhase::Running {
                return Err(RuntimeEventError::DuplicateRunStart);
            }
            next.phase = RuntimePhase::Running;
            next.turn_index = -1;
            next.active_tool_calls.clear();
            next.outcome = None;
        }
        PiRuntimeEventPayload::AgentEvent { event, durable } => match event {
            PiRuntimeAgentEvent::TurnStart => next.turn_index += 1,
            PiRuntimeAgentEvent::ToolExecutionStart { tool_call_id, .. } => {
                next.active_tool_calls.insert(tool_call_id.clone());
            }
            PiRuntimeAgentEvent::ToolExecutionEnd { tool_call_id, .. } => {
                next.active_tool_calls.remove(tool_call_id);
            }
            PiRuntimeAgentEvent::MessageEnd { .. } if *durable => next.durable_message_count += 1,
            _ => {}
        },
        PiRuntimeEventPayload::Retry { .. } => {}
        PiRuntimeEventPayload::RunEnd(end) => {
            next.phase = RuntimePhase::Settled;
            next.active_tool_calls.clear();
            next.outcome = Some(end.clone());
        }
    }
    Ok(next)
}

/// A boxed observer future.
pub type ObserverFuture = Pin<Box<dyn Future<Output = Result<(), ObserverError>> + Send>>;
/// An observer failure (reported, never propagated).
pub type ObserverError = Box<dyn std::error::Error + Send + Sync>;
/// `PiRuntimeEventObserver`: receives its own copy of each envelope.
pub type PiRuntimeEventObserver = Arc<dyn Fn(PiRuntimeEventEnvelope, AbortSignal) -> ObserverFuture + Send + Sync>;

/// Spawns detached observer work.
pub trait Spawn: Send + Sync {
    /// Runs `task` to completion in the background.
    fn spawn(&self, task: Pin<Box<dyn Future<Output = ()> + Send + 'static>>);
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct SignalInner {
    aborted: AtomicBool,
    wakers: Mutex<Vec<Waker>>,
}

/// A cooperative abort signal (`AbortSignal`).
#[derive(Clone, Default)]
pub struct AbortSignal {
    inner: Arc<SignalInner>,
}

impl std::fmt::Debug for AbortSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AbortSignal").field("aborted", &self.aborted()).finish()
    }
}

impl AbortSignal {
    /// Whether the signal fired.
    pub fn aborted(&self) -> bool {
        self.inner.aborted.load(Ordering::SeqCst)
    }

    fn abort(&self) {
        self.inner.aborted.store(true, Ordering::SeqCst);
        for waker in lock(&self.inner.wakers).drain(..) {
            waker.wake();
        }
    }

    /// Resolves once the signal fires.
    pub fn cancelled(&self) -> impl Future<Output = ()> + Send + 'static {
        let signal = self.clone();
        std::future::poll_fn(move |cx: &mut Context<'_>| {
            if signal.aborted() {
                return Poll::Ready(());
            }
            lock(&signal.inner.wakers).push(cx.waker().clone());
            if signal.aborted() { Poll::Ready(()) } else { Poll::Pending }
        })
    }
}

struct QueuedEvent {
    envelope: PiRuntimeEventEnvelope,
    observers: Vec<PiRuntimeEventObserver>,
}

struct Shared {
    observers: Vec<(u64, PiRuntimeEventObserver)>,
    next_observer: u64,
    queue: VecDeque<QueuedEvent>,
    draining: bool,
    idle_wakers: Vec<Waker>,
}

/// Reports observer failures.
pub type ObserverErrorFn = Arc<dyn Fn(&ObserverError) + Send + Sync>;
/// The channel clock in epoch milliseconds.
pub type ChannelNowFn = Box<dyn FnMut() -> f64 + Send>;

/// `PiRuntimeEventChannel`: the canonical event channel. The reducer runs synchronously first;
/// ordered observers are cloned, best-effort, and cannot delay or fail the run.
pub struct PiRuntimeEventChannel {
    identity: PiRuntimeIdentity,
    state: PiRuntimeEventState,
    sequence: u64,
    attempt: u32,
    turn_index: i64,
    shared: Arc<Mutex<Shared>>,
    abort: AbortSignal,
    on_observer_error: ObserverErrorFn,
    now: ChannelNowFn,
    spawner: Arc<dyn Spawn>,
}

impl std::fmt::Debug for PiRuntimeEventChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PiRuntimeEventChannel")
            .field("identity", &self.identity)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Unsubscribes an observer.
#[derive(Debug)]
pub struct ObserverHandle {
    id: u64,
}

impl PiRuntimeEventChannel {
    /// A channel for one run. `identity` is copied, so later changes to the caller's value never
    /// reach the events.
    pub fn new(
        identity: &PiRuntimeIdentity,
        on_observer_error: ObserverErrorFn,
        now: ChannelNowFn,
        spawner: Arc<dyn Spawn>,
    ) -> Self {
        Self {
            identity: identity.clone(),
            state: initial_pi_runtime_event_state(),
            sequence: 0,
            attempt: 0,
            turn_index: -1,
            shared: Arc::new(Mutex::new(Shared {
                observers: Vec::new(),
                next_observer: 0,
                queue: VecDeque::new(),
                draining: false,
                idle_wakers: Vec::new(),
            })),
            abort: AbortSignal::default(),
            on_observer_error,
            now,
            spawner,
        }
    }

    /// The run's identity.
    pub fn identity(&self) -> &PiRuntimeIdentity {
        &self.identity
    }

    /// `observe`: adds an observer; pass the handle to [`Self::unobserve`] to remove it.
    pub fn observe(&self, observer: PiRuntimeEventObserver) -> ObserverHandle {
        let mut shared = lock(&self.shared);
        shared.next_observer += 1;
        let id = shared.next_observer;
        shared.observers.push((id, observer));
        ObserverHandle { id }
    }

    /// Removes an observer.
    pub fn unobserve(&self, handle: &ObserverHandle) {
        lock(&self.shared).observers.retain(|(id, _)| *id != handle.id);
    }

    /// `setAttempt`.
    pub fn set_attempt(&mut self, attempt: u32) {
        self.attempt = attempt;
    }

    /// `emit`: stamps, reduces and queues one event for observers. Fails only when the reducer
    /// rejects it (a duplicated run start).
    pub fn emit(&mut self, payload: PiRuntimeEventPayload) -> Result<PiRuntimeEventEnvelope, RuntimeEventError> {
        match &payload {
            PiRuntimeEventPayload::RunStart { .. } => self.turn_index = -1,
            PiRuntimeEventPayload::AgentEvent { event: PiRuntimeAgentEvent::TurnStart, .. } => self.turn_index += 1,
            _ => {}
        }
        self.sequence += 1;
        let turn = u32::try_from(self.turn_index)
            .ok()
            .map(|index| TurnRef { id: format!("{}:turn:{index}", self.identity.run_id), index });
        let envelope = PiRuntimeEventEnvelope {
            version: PI_RUNTIME_EVENT_VERSION,
            identity: self.identity.clone(),
            sequence: self.sequence,
            attempt: self.attempt,
            turn,
            timestamp: (self.now)(),
            payload,
        };
        self.state = reduce_pi_runtime_event_state(&self.state, &envelope)?;
        let start = {
            let mut shared = lock(&self.shared);
            let observers: Vec<PiRuntimeEventObserver> =
                shared.observers.iter().map(|(_, observer)| Arc::clone(observer)).collect();
            if observers.is_empty() {
                false
            } else {
                if shared.queue.len() >= MAX_PENDING_OBSERVER_EVENTS {
                    shared.queue.pop_front();
                }
                shared.queue.push_back(QueuedEvent { envelope: envelope.clone(), observers });
                true
            }
        };
        if start {
            self.start_observer_drain();
        }
        Ok(envelope)
    }

    /// `snapshot`: a copy of the reduced state.
    pub fn snapshot(&self) -> PiRuntimeEventState {
        self.state.clone()
    }

    /// `settleObservers`: resolves once every queued observer call finished.
    pub fn settle_observers(&self) -> impl Future<Output = ()> + Send + 'static {
        let shared = Arc::clone(&self.shared);
        let drain = self.drain_starter();
        std::future::poll_fn(move |cx: &mut Context<'_>| {
            let mut guard = lock(&shared);
            if !guard.draining {
                if guard.queue.is_empty() {
                    return Poll::Ready(());
                }
                drop(guard);
                drain();
                guard = lock(&shared);
                if !guard.draining && guard.queue.is_empty() {
                    return Poll::Ready(());
                }
            }
            guard.idle_wakers.push(cx.waker().clone());
            Poll::Pending
        })
    }

    /// `close`: aborts passive observer work and drops queued events.
    pub fn close(&self) {
        self.abort.abort();
        let mut shared = lock(&self.shared);
        shared.observers.clear();
        shared.queue.clear();
    }

    fn drain_starter(&self) -> impl Fn() + Send + 'static {
        let shared = Arc::clone(&self.shared);
        let abort = self.abort.clone();
        let on_error = Arc::clone(&self.on_observer_error);
        let spawner = Arc::clone(&self.spawner);
        move || start_drain(&shared, &abort, &on_error, &spawner)
    }

    fn start_observer_drain(&self) {
        start_drain(&self.shared, &self.abort, &self.on_observer_error, &self.spawner);
    }
}

fn start_drain(shared: &Arc<Mutex<Shared>>, abort: &AbortSignal, on_error: &ObserverErrorFn, spawner: &Arc<dyn Spawn>) {
    {
        let mut guard = lock(shared);
        if guard.draining || guard.queue.is_empty() {
            return;
        }
        guard.draining = true;
    }
    let task_shared = Arc::clone(shared);
    let task_abort = abort.clone();
    let task_error = Arc::clone(on_error);
    let task_spawner = Arc::clone(spawner);
    spawner.spawn(Box::pin(async move {
        while !task_abort.aborted() {
            let next = lock(&task_shared).queue.pop_front();
            let Some(next) = next else { break };
            for observer in &next.observers {
                if let Err(error) = observer(next.envelope.clone(), task_abort.clone()).await {
                    task_error(&error);
                }
            }
        }
        let wakers = {
            let mut guard = lock(&task_shared);
            guard.draining = false;
            std::mem::take(&mut guard.idle_wakers)
        };
        start_drain(&task_shared, &task_abort, &task_error, &task_spawner);
        for waker in wakers {
            waker.wake();
        }
    }));
}

/// Wraps a synchronous observer.
pub fn sync_observer(
    observer: impl Fn(PiRuntimeEventEnvelope, AbortSignal) -> Result<(), ObserverError> + Send + Sync + 'static,
) -> PiRuntimeEventObserver {
    Arc::new(move |envelope, signal| {
        let result = observer(envelope, signal);
        Box::pin(async move { result })
    })
}
