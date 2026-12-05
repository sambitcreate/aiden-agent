//! `PiAgentRuntimeHarness` (`pi-agent-runtime-harness.ts`): the managed run around the Pi
//! agent. It gates the run, journals input and assistant tool plans before effects, retries
//! provider failures with growing waits, continues cut-off replies, honours Stop and quit,
//! bounds queued input, records effect evidence and closes every run with one terminal outcome.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use aiden_core::{Clock, IdSource};
use aiden_generation_core::contracts::{ResponseSpend, SpendingPort, TurnUsageRecord, UsageOwner, UsagePort};
use aiden_generation_core::managed_run::{
    PiManagedRunEvent, PiManagedRunState, QueueBlock, StopState, pi_managed_queue_block, transition_pi_managed_run,
};
use aiden_json::Value;
use aiden_pi_ai::{AssistantMessage, Content, Message, Model, StopReason};
use async_trait::async_trait;
use tokio::sync::watch;

use aiden_agent_core::{
    AfterToolCallContext, AfterToolCallResult, Agent, AgentError, AgentEvent, AgentHooks, AgentListener, AgentMessage,
    AgentOptions, AgentState, AgentTool, BeforeToolCallContext, BeforeToolCallResult, CancelSignal, CompletedTurn,
    QueueMode, RequestSnapshot, StreamFn, ToolExecution, TurnAction, TurnUpdate, convert_to_llm,
};

use crate::cut_off::{CutOffReason, cut_off_continuation_message, kept_cut_off_reply};
use crate::effects::{
    EffectOwner, EffectState, EffectStore, Lane, OperationState, PrepareEffect, Replay, StartOperation, terminal_digest,
};
use crate::ports::{CompactionFailure, CompactionPort, RuntimeExtension};
use crate::retry::PI_RUNTIME_MAX_ATTEMPTS;
use crate::session::SessionPort;
use crate::side_by_side::SideBySideTools;

/// `MAX_ACCEPTED_QUEUE_MESSAGES`.
pub const MAX_ACCEPTED_QUEUE_MESSAGES: usize = 32;
/// Blocked-call text when host preparation throws.
pub const HOST_PREPARE_FAILED: &str = "The host could not safely prepare this tool call.";
/// Blocked-call text when effect preparation cannot persist.
pub const EFFECT_PREPARE_FAILED: &str = "The tool effect could not be prepared durably.";
/// Result text when terminal effect evidence cannot persist.
pub const EFFECT_FINISH_FAILED: &str = "The tool effect completed, but its durable outcome could not be recorded.";
/// The fault message of a throwing turn extension.
pub const EXTENSION_TURN_FAULT: &str = "A Pi runtime turn extension failed.";
/// Thrown when a run, reset or queue drain overlaps an active run.
pub const HARNESS_BUSY: &str = "Pi runtime harness is busy.";
/// Thrown when a durable runtime is driven through `prompt`.
pub const DURABLE_NEEDS_RUN_MANAGED: &str = "Durable Pi runtimes must use runManaged().";

/// `PiRuntimeFailureReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureReason {
    /// `request-failed`.
    RequestFailed,
    /// `context-overflow`.
    ContextOverflow,
    /// `compaction-failed`.
    CompactionFailed,
    /// `output-limit`.
    OutputLimit,
    /// `interrupted`.
    Interrupted,
}

impl FailureReason {
    /// The wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RequestFailed => "request-failed",
            Self::ContextOverflow => "context-overflow",
            Self::CompactionFailed => "compaction-failed",
            Self::OutputLimit => "output-limit",
            Self::Interrupted => "interrupted",
        }
    }
}

/// `PiRuntimeHostFaultKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostFaultKind {
    /// `session`.
    Session,
    /// `compaction`.
    Compaction,
    /// `inference`.
    Inference,
    /// `lifecycle`.
    Lifecycle,
    /// `policy`.
    Policy,
    /// `invariant`.
    Invariant,
}

/// The terminal outcome's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutcomeKind {
    /// `completed`.
    Completed,
    /// `app_cancelled`.
    AppCancelled,
    /// `provider_failed`.
    ProviderFailed(FailureReason),
    /// `host_failed`.
    HostFailed(HostFaultKind),
}

/// `PiRuntimeTerminalOutcome`.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalOutcome {
    /// Kind.
    pub kind: OutcomeKind,
    /// The last assistant message (closed failure text for failures).
    pub final_message: Option<AssistantMessage>,
    /// Recovery removed the final message from the branch.
    pub final_message_was_abandoned: bool,
    /// Attempts made.
    pub attempts: u32,
    /// `providerFailureFromTerminalOutcome`, classified from the provider's own error before the
    /// final message is closed (`pi-agent-runtime-harness.ts`): only for `provider_failed`.
    pub provider_failure: Option<aiden_shared::provider_failure::ProviderFailureV1>,
}

/// Where a fault came from (`PiHarnessFault.source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultSource {
    /// `extension_finish_turn`.
    ExtensionFinishTurn,
    /// `extension_tool_call`.
    ExtensionToolCall,
    /// `host_tool_call`.
    HostToolCall,
    /// `session`.
    Session,
    /// `compaction`.
    Compaction,
    /// `lifecycle_subscriber`.
    LifecycleSubscriber,
}

impl FaultSource {
    /// The wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExtensionFinishTurn => "extension_finish_turn",
            Self::ExtensionToolCall => "extension_tool_call",
            Self::HostToolCall => "host_tool_call",
            Self::Session => "session",
            Self::Compaction => "compaction",
            Self::LifecycleSubscriber => "lifecycle_subscriber",
        }
    }
}

/// `PiHarnessFault`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessFault {
    /// Source.
    pub source: FaultSource,
    /// The extension, when one failed.
    pub extension_id: Option<String>,
    /// Private error text (never shown to the person).
    pub message: String,
}

/// A queue receipt (`PiRuntimeQueueReceipt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueReceipt {
    /// Accepted onto a queue.
    Accepted(QueueKind),
    /// Rejected.
    Rejected(QueueRejection),
}

/// Which queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueKind {
    /// `steer`.
    Steer,
    /// `follow-up`.
    FollowUp,
}

/// Why queued input was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueRejection {
    /// `not-active`.
    NotActive,
    /// `cancelled`.
    Cancelled,
    /// `invalid-message`.
    InvalidMessage,
    /// `capacity`.
    Capacity,
}

/// `runManaged` input.
#[allow(clippy::large_enum_variant, reason = "built once per run")]
#[derive(Debug, Clone)]
pub enum RunInput {
    /// `continue-durable-tail`.
    ContinueDurableTail,
    /// `append-and-run`.
    AppendAndRun {
        /// The visible input.
        message: AgentMessage,
        /// Host messages journaled after it.
        following: Vec<AgentMessage>,
    },
}

/// `PiRuntimeRetryEvent`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetryEvent {
    /// The attempt about to start.
    pub attempt: u32,
    /// Attempt limit.
    pub max_attempts: u32,
    /// Provider or overflow.
    pub overflow: bool,
    /// The wait.
    pub delay_ms: f64,
    /// A dropped stream's text is kept.
    pub keeps_partial: bool,
}

/// `PiRuntimeContinueEvent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContinueEvent {
    /// 1-based.
    pub continuation: u32,
    /// Cap.
    pub max_continuations: u32,
    /// Why.
    pub reason: CutOffReason,
}

/// `PiRuntimeStopEvent`.
#[derive(Debug, Clone)]
pub struct StopEvent {
    /// The finished reply.
    pub final_message: AssistantMessage,
    /// Stop continuations so far.
    pub continuations: u32,
    /// Cap.
    pub max_continuations: u32,
}

/// Host callbacks of one managed run (`PiRuntimeRunOptions`).
#[async_trait]
pub trait RunCallbacks: Send + Sync {
    /// `onRetry`.
    async fn on_retry(&self, _event: RetryEvent) -> Result<(), AgentError> {
        Ok(())
    }
    /// `onContinue`.
    async fn on_continue(&self, _event: ContinueEvent) -> Result<(), AgentError> {
        Ok(())
    }
    /// `onStop`: `Some(text)` keeps the run going with `text` as a host message.
    async fn on_stop(&self, _event: StopEvent) -> Result<Option<String>, AgentError> {
        Ok(None)
    }
}

/// No callbacks.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoCallbacks;

#[async_trait]
impl RunCallbacks for NoCallbacks {}

/// `runManaged` options.
#[derive(Clone)]
pub struct RunOptions {
    /// Callbacks.
    pub callbacks: Arc<dyn RunCallbacks>,
    /// `maxCutOffContinuations` (0 keeps the run's old behaviour).
    pub max_cut_off_continuations: u32,
    /// `maxStopContinuations` (0 never asks `on_stop`).
    pub max_stop_continuations: u32,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self { callbacks: Arc::new(NoCallbacks), max_cut_off_continuations: 0, max_stop_continuations: 0 }
    }
}

/// `appendMessages` adapter: how messages reach the journal.
#[async_trait]
pub trait AppendMessages: Send + Sync {
    /// Journal `messages` in order.
    async fn append(&self, session: &dyn SessionPort, messages: &[AgentMessage]) -> Result<(), AgentError>;
}

/// `appendPiMessages`: one entry per message.
#[derive(Debug, Clone, Copy, Default)]
pub struct AppendEach;

#[async_trait]
impl AppendMessages for AppendEach {
    async fn append(&self, session: &dyn SessionPort, messages: &[AgentMessage]) -> Result<(), AgentError> {
        for message in messages {
            session.append_message(message).await.map_err(|e| AgentError::new(e.0))?;
        }
        Ok(())
    }
}

/// Effect evidence for one chat.
#[derive(Clone)]
pub struct EffectBinding {
    /// The store.
    pub store: Arc<EffectStore>,
    /// The chat.
    pub chat_id: String,
}

/// `PiRuntimeSessionBinding`.
#[derive(Clone)]
pub struct Durability {
    /// Journal.
    pub session: Arc<dyn SessionPort>,
    /// Compaction coordinator.
    pub compaction: Arc<dyn CompactionPort>,
    /// Journal adapter.
    pub append_messages: Arc<dyn AppendMessages>,
    /// Effect evidence.
    pub effects: Option<EffectBinding>,
}

/// Usage and spend recording (D18).
#[derive(Clone)]
pub struct Accounting {
    /// Per-turn usage.
    pub usage: Arc<dyn UsagePort>,
    /// Per-response spend.
    pub spending: Arc<dyn SpendingPort>,
    /// Whose.
    pub owner: UsageOwner,
}

/// `onFault`.
pub type FaultReporter = Arc<dyn Fn(&HarnessFault) + Send + Sync>;

/// `PiAgentRuntimeHarnessOptions`.
pub struct HarnessOptions {
    /// Model.
    pub model: Model,
    /// Thinking level.
    pub thinking_level: String,
    /// Tools.
    pub tools: Vec<Arc<dyn AgentTool>>,
    /// Initial messages (system prefix and prior context).
    pub messages: Vec<AgentMessage>,
    /// Model stream.
    pub stream: Arc<dyn StreamFn>,
    /// Host hooks (finishTurn, beforeToolCall, afterToolCall, prepareNextTurnWithContext,
    /// transformContext). `convert_to_llm` defaults to the legacy harness conversion.
    pub host: Arc<dyn AgentHooks>,
    /// Built-in extensions.
    pub extensions: Vec<Arc<dyn RuntimeExtension>>,
    /// Ends the turn once a spending limit is reached.
    pub spending_limit_reached: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Fault reports.
    pub on_fault: Option<FaultReporter>,
    /// Durability for managed runs.
    pub durability: Option<Durability>,
    /// Usage and spend.
    pub accounting: Option<Accounting>,
    /// Batch scheduling.
    pub tool_execution: ToolExecution,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
}

#[derive(Debug, Clone)]
struct Queued {
    fingerprint: String,
    message: AgentMessage,
    delivered: bool,
}

#[derive(Default)]
struct RunScratch {
    pending_durable: Vec<AgentMessage>,
    last_assistant: Option<AssistantMessage>,
    run_assistants: Vec<AssistantMessage>,
    host_fault: Option<HostFaultKind>,
    policy_fault: bool,
    stopped_at_spending_limit: bool,
    turn_index: u32,
    run_id: String,
    operation_id: Option<String>,
    effects: BTreeMap<String, EffectOwner>,
}

struct Inner {
    agent: Agent,
    host: Arc<dyn AgentHooks>,
    extensions: Vec<Arc<dyn RuntimeExtension>>,
    spending_limit_reached: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    on_fault: Option<FaultReporter>,
    durability: Option<Durability>,
    accounting: Option<Accounting>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    run_state: Mutex<PiManagedRunState>,
    app_cancel_requested: Mutex<bool>,
    managed_signal: Mutex<Option<CancelSignal>>,
    queue: Mutex<Vec<Queued>>,
    scratch: Mutex<RunScratch>,
    faults: Mutex<Vec<HarnessFault>>,
    disposed: Mutex<bool>,
    last_outcome: Mutex<Option<TerminalOutcome>>,
    settled: Mutex<Option<watch::Receiver<bool>>>,
    /// `running || managedRunning`: one run at a time.
    busy: AtomicBool,
    side_by_side: SideBySideTools,
}

/// Why a durable flush did not land.
enum FlushError {
    /// Stop won the race against the journal write (`PiManagedCancellationError`).
    Cancelled,
    /// The journal refused the write.
    Failed(AgentError),
}

/// Clears the busy flag however the run ends.
struct BusyGuard<'a>(&'a AtomicBool);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// `waitForManagedPromise`: races `operation` against the run's Stop. `None` means Stop won
/// (or had already happened); the operation is dropped, never awaited past the Stop.
async fn managed<T>(signal: &CancelSignal, operation: impl Future<Output = T>) -> Option<T> {
    if signal.is_cancelled() {
        return None;
    }
    tokio::select! {
        value = operation => Some(value),
        () = signal.cancelled() => None,
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn fingerprint(message: &AgentMessage) -> String {
    aiden_json::to_string(&message.to_json())
}

/// `closedFailureMessage`: the assistant with its raw error replaced by closed text.
fn closed_failure_message(message: &AssistantMessage, text: &str) -> AssistantMessage {
    AssistantMessage { error_message: Some(text.to_owned()), ..message.clone() }
}

/// The managed harness. Cheap to clone.
#[derive(Clone)]
pub struct RuntimeHarness(Arc<Inner>);

impl RuntimeHarness {
    /// `new PiAgentRuntimeHarness(options)`.
    pub fn new(options: HarnessOptions) -> Self {
        let inner = Arc::new_cyclic(|weak: &Weak<Inner>| {
            let hooks = Arc::new(HarnessHooks(weak.clone()));
            let agent = Agent::new(AgentOptions {
                model: options.model,
                thinking_level: options.thinking_level,
                tools: options.tools,
                messages: options.messages,
                hooks,
                stream: options.stream,
                clock: options.clock.clone(),
                tool_execution: options.tool_execution,
                steering_mode: QueueMode::OneAtATime,
                follow_up_mode: QueueMode::OneAtATime,
                session_id: None,
            });
            agent.subscribe(Arc::new(HarnessListener(weak.clone())));
            Inner {
                agent,
                host: options.host,
                extensions: options.extensions,
                spending_limit_reached: options.spending_limit_reached,
                on_fault: options.on_fault,
                durability: options.durability,
                accounting: options.accounting,
                clock: options.clock,
                ids: options.ids,
                run_state: Mutex::new(PiManagedRunState::default()),
                app_cancel_requested: Mutex::new(false),
                managed_signal: Mutex::new(None),
                queue: Mutex::new(Vec::new()),
                scratch: Mutex::new(RunScratch::default()),
                faults: Mutex::new(Vec::new()),
                disposed: Mutex::new(false),
                last_outcome: Mutex::new(None),
                settled: Mutex::new(None),
                busy: AtomicBool::new(false),
                side_by_side: SideBySideTools::default(),
            }
        });
        Self(inner)
    }

    /// The agent's state.
    pub fn state(&self) -> AgentState {
        self.0.agent.state()
    }

    /// The agent.
    pub fn agent(&self) -> &Agent {
        &self.0.agent
    }

    /// Faults reported so far.
    pub fn faults(&self) -> Vec<HarnessFault> {
        lock(&self.0.faults).clone()
    }

    /// The run gate.
    pub fn run_state(&self) -> PiManagedRunState {
        *lock(&self.0.run_state)
    }

    fn advance(&self, event: PiManagedRunEvent) {
        let mut state = lock(&self.0.run_state);
        *state = transition_pi_managed_run(*state, event);
    }

    fn now(&self) -> f64 {
        self.0.clock.now_ms() as f64
    }

    fn report_fault(&self, fault: HarnessFault) {
        if let Some(on_fault) = &self.0.on_fault {
            on_fault(&fault);
        }
        lock(&self.0.faults).push(fault);
    }

    /// Claims the one-run slot, or reports the harness busy.
    fn claim(&self) -> Result<BusyGuard<'_>, AgentError> {
        self.0
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| BusyGuard(&self.0.busy))
            .map_err(|_| AgentError::new(HARNESS_BUSY))
    }

    fn ensure_idle(&self) -> Result<(), AgentError> {
        if self.0.busy.load(Ordering::SeqCst) { Err(AgentError::new(HARNESS_BUSY)) } else { Ok(()) }
    }

    fn cancelled(&self) -> bool {
        *lock(&self.0.app_cancel_requested)
            || lock(&self.0.managed_signal).as_ref().is_some_and(CancelSignal::is_cancelled)
    }

    /// `prompt(text)`: an unmanaged run. Fails when a policy or host fault closed it.
    pub async fn prompt(&self, text: &str) -> Result<(), AgentError> {
        if self.0.durability.is_some() {
            return Err(AgentError::new(DURABLE_NEEDS_RUN_MANAGED));
        }
        let busy = self.claim()?;
        let settlement = self.begin_settlement();
        let before = lock(&self.0.faults).len();
        lock(&self.0.scratch).host_fault = None;
        let ran = self.0.agent.prompt_text(text).await;
        self.0.agent.wait_for_idle().await;
        drop(busy);
        self.end_settlement(settlement);
        ran?;
        let faults = lock(&self.0.faults);
        match faults.get(before..).and_then(|f| f.first()) {
            Some(fault) => Err(AgentError::new(fault.message.clone())),
            None => Ok(()),
        }
    }

    /// `operationSettlement`: what `cancel_and_settle` waits on while a run is active.
    fn begin_settlement(&self) -> (watch::Sender<bool>, watch::Receiver<bool>) {
        let (done_tx, done_rx) = watch::channel(false);
        *lock(&self.0.settled) = Some(done_rx.clone());
        (done_tx, done_rx)
    }

    /// Settles the run and clears its handle, so a later Stop with no run reports no outcome.
    fn end_settlement(&self, (done_tx, done_rx): (watch::Sender<bool>, watch::Receiver<bool>)) {
        done_tx.send(true).ok();
        let mut settled = lock(&self.0.settled);
        if settled.as_ref().is_some_and(|current| current.same_channel(&done_rx)) {
            *settled = None;
        }
    }

    /// `abort()`: the person's Stop.
    pub fn abort(&self) {
        self.advance(PiManagedRunEvent::StopRequested);
        *lock(&self.0.app_cancel_requested) = true;
        if let Some(signal) = lock(&self.0.managed_signal).as_ref() {
            signal.cancel();
        }
        self.0.agent.abort();
    }

    /// `abortForShutdown()`: quitting; the run is recorded as interrupted.
    pub fn abort_for_shutdown(&self) {
        self.advance(PiManagedRunEvent::ShutdownRequested);
        self.abort();
    }

    /// `cancelAndSettle()`: Stop, then wait for the run to close. Returns its outcome.
    pub async fn cancel_and_settle(&self) -> Option<TerminalOutcome> {
        let had_run = lock(&self.0.settled).is_some();
        self.abort();
        let receiver = lock(&self.0.settled).clone();
        if let Some(mut receiver) = receiver {
            receiver.wait_for(|done| *done).await.ok();
        }
        self.0.agent.wait_for_idle().await;
        if had_run { lock(&self.0.last_outcome).clone() } else { None }
    }

    /// `reset()`. Fails while a run is active.
    pub fn reset(&self) -> Result<(), AgentError> {
        self.ensure_idle()?;
        self.advance(PiManagedRunEvent::Reset);
        *lock(&self.0.app_cancel_requested) = false;
        *lock(&self.0.last_outcome) = None;
        lock(&self.0.queue).clear();
        self.0.agent.reset()
    }

    /// `dispose()`.
    pub fn dispose(&self) {
        *lock(&self.0.disposed) = true;
        self.abort();
    }

    fn rejected(&self, message: &AgentMessage) -> Option<QueueRejection> {
        if let Some(block) = pi_managed_queue_block(&lock(&self.0.run_state), *lock(&self.0.disposed)) {
            return Some(match block {
                QueueBlock::NotActive => QueueRejection::NotActive,
                QueueBlock::Cancelled => QueueRejection::Cancelled,
            });
        }
        if !matches!(message, AgentMessage::User(_)) {
            return Some(QueueRejection::InvalidMessage);
        }
        if lock(&self.0.queue).iter().filter(|q| !q.delivered).count() >= MAX_ACCEPTED_QUEUE_MESSAGES {
            return Some(QueueRejection::Capacity);
        }
        None
    }

    /// `queueAdmissionBlocked()`: the receipt a queue call would refuse with, without
    /// consuming capacity.
    pub fn queue_admission_blocked(&self) -> Option<QueueRejection> {
        if let Some(block) = pi_managed_queue_block(&lock(&self.0.run_state), *lock(&self.0.disposed)) {
            return Some(match block {
                QueueBlock::NotActive => QueueRejection::NotActive,
                QueueBlock::Cancelled => QueueRejection::Cancelled,
            });
        }
        (lock(&self.0.queue).iter().filter(|q| !q.delivered).count() >= MAX_ACCEPTED_QUEUE_MESSAGES)
            .then_some(QueueRejection::Capacity)
    }

    fn accept(&self, message: AgentMessage, kind: QueueKind) -> QueueReceipt {
        if let Some(reason) = self.rejected(&message) {
            return QueueReceipt::Rejected(reason);
        }
        lock(&self.0.queue).push(Queued {
            fingerprint: fingerprint(&message),
            message: message.clone(),
            delivered: false,
        });
        match kind {
            QueueKind::Steer => self.0.agent.steer(message),
            QueueKind::FollowUp => self.0.agent.follow_up(message),
        }
        QueueReceipt::Accepted(kind)
    }

    /// `queueSteer(message)`.
    pub fn queue_steer(&self, message: AgentMessage) -> QueueReceipt {
        self.accept(message, QueueKind::Steer)
    }

    /// `queueFollowUp(message)`.
    pub fn queue_follow_up(&self, message: AgentMessage) -> QueueReceipt {
        self.accept(message, QueueKind::FollowUp)
    }

    /// `takeUndeliveredQueuedMessages()`: accepted input that never reached the model. Fails
    /// while a run is active.
    pub fn take_undelivered_queued_messages(&self) -> Result<Vec<AgentMessage>, AgentError> {
        self.ensure_idle()?;
        let mut queue = lock(&self.0.queue);
        let undelivered = queue.iter().filter(|q| !q.delivered).map(|q| q.message.clone()).collect();
        queue.clear();
        self.0.agent.clear_all_queues();
        Ok(undelivered)
    }

    /// `hasUndeliveredSteer()`.
    pub fn has_undelivered_queued(&self) -> bool {
        lock(&self.0.queue).iter().any(|q| !q.delivered)
    }

    /// `flushDurableMessages`: journals pending messages, racing the write against Stop in a
    /// managed run. A failed or cancelled batch stays pending ahead of newer messages.
    async fn flush_durable(&self) -> Result<(), FlushError> {
        let Some(durability) = &self.0.durability else {
            lock(&self.0.scratch).pending_durable.clear();
            return Ok(());
        };
        let pending = std::mem::take(&mut lock(&self.0.scratch).pending_durable);
        if pending.is_empty() {
            return Ok(());
        }
        let signal = lock(&self.0.managed_signal).clone();
        let write = durability.append_messages.append(durability.session.as_ref(), &pending);
        let appended = match &signal {
            Some(signal) => managed(signal, write).await,
            None => Some(write.await),
        };
        let restore = |batch: Vec<AgentMessage>| {
            let mut scratch = lock(&self.0.scratch);
            let newer = std::mem::take(&mut scratch.pending_durable);
            scratch.pending_durable = batch;
            scratch.pending_durable.extend(newer);
        };
        match appended {
            Some(Ok(())) => Ok(()),
            None => {
                restore(pending);
                self.0.agent.abort();
                Err(FlushError::Cancelled)
            }
            Some(Err(error)) => {
                restore(pending);
                lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Session);
                self.report_fault(HarnessFault {
                    source: FaultSource::Session,
                    extension_id: None,
                    message: error.0.clone(),
                });
                self.0.agent.abort();
                Err(FlushError::Failed(error))
            }
        }
    }

    /// The outcome of a flush that did not land: Stop wins as a cancellation, anything else
    /// is a session fault.
    async fn finish_flush_failure(
        &self,
        error: FlushError,
        final_message: Option<AssistantMessage>,
        attempts: u32,
    ) -> TerminalOutcome {
        match error {
            FlushError::Cancelled => self.finish(OutcomeKind::AppCancelled, final_message, false, attempts).await,
            FlushError::Failed(_) => {
                self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), final_message, false, attempts).await
            }
        }
    }

    fn live_messages(&self) -> Vec<AgentMessage> {
        self.0.agent.state().messages
    }

    fn install_messages(&self, messages: Vec<AgentMessage>) {
        let state = self.0.agent.state();
        let mut next: Vec<AgentMessage> =
            state.messages.iter().take_while(|m| matches!(m, AgentMessage::System(_))).cloned().collect();
        next.extend(messages.into_iter().filter(|m| !matches!(m, AgentMessage::System(_))));
        self.0.agent.set_messages(next);
    }

    async fn finish(
        &self,
        kind: OutcomeKind,
        final_message: Option<AssistantMessage>,
        abandoned: bool,
        attempts: u32,
    ) -> TerminalOutcome {
        let shutdown = lock(&self.0.run_state).shutdown_interrupted;
        self.advance(PiManagedRunEvent::ShutdownRecorded);
        let mut kind = kind;
        if let Err(error) = self.finish_effect_operation(match kind {
            OutcomeKind::Completed => OperationState::Completed,
            OutcomeKind::AppCancelled if shutdown => OperationState::Interrupted,
            OutcomeKind::AppCancelled => OperationState::AppCancelled,
            OutcomeKind::ProviderFailed(_) => OperationState::ProviderFailed,
            OutcomeKind::HostFailed(_) => OperationState::HostFailed,
        }) {
            self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error });
            kind = OutcomeKind::HostFailed(HostFaultKind::Session);
        }
        let provider_failure = match kind {
            OutcomeKind::ProviderFailed(reason) => {
                use aiden_shared::provider_failure as pf;
                Some(pf::provider_failure_from_terminal_outcome(&pf::ProviderFailedTerminalOutcome {
                    reason: match reason {
                        FailureReason::RequestFailed => pf::ProviderFailureReason::RequestFailed,
                        FailureReason::ContextOverflow => pf::ProviderFailureReason::ContextOverflow,
                        FailureReason::CompactionFailed => pf::ProviderFailureReason::CompactionFailed,
                        FailureReason::OutputLimit => pf::ProviderFailureReason::OutputLimit,
                        FailureReason::Interrupted => pf::ProviderFailureReason::Interrupted,
                    },
                    attempts: f64::from(attempts),
                    final_message: final_message.as_ref().map(|m| pf::FinalMessage {
                        stop_reason: Some(m.stop_reason.as_str().to_owned()),
                        error_message: m.error_message.clone(),
                    }),
                }))
            }
            _ => None,
        };
        let final_message = match (kind, final_message) {
            (OutcomeKind::Completed, message) => message,
            (_, None) => None,
            (OutcomeKind::AppCancelled, Some(m)) => {
                Some(closed_failure_message(&m, "The app cancelled the model operation."))
            }
            (OutcomeKind::HostFailed(_), Some(m)) => {
                Some(closed_failure_message(&m, "The local agent runtime failed."))
            }
            (OutcomeKind::ProviderFailed(_), Some(m)) => {
                Some(closed_failure_message(&m, "The provider did not complete the model operation."))
            }
        };
        self.record_turn_usage();
        let outcome =
            TerminalOutcome { kind, final_message, final_message_was_abandoned: abandoned, attempts, provider_failure };
        *lock(&self.0.last_outcome) = Some(outcome.clone());
        outcome
    }

    fn record_turn_usage(&self) {
        let Some(accounting) = &self.0.accounting else { return };
        let assistants = std::mem::take(&mut lock(&self.0.scratch).run_assistants);
        let Some(last) = assistants.last() else { return };
        let mut record = TurnUsageRecord {
            owner: accounting.owner.clone(),
            provider_id: last.provider.clone(),
            model: last.model.clone(),
            input_tokens: 0.0,
            output_tokens: 0.0,
            cache_read_tokens: 0.0,
            cache_write_tokens: 0.0,
            finished_at: self.now(),
        };
        for a in &assistants {
            record.input_tokens += a.usage.input;
            record.output_tokens += a.usage.output;
            record.cache_read_tokens += a.usage.cache_read;
            record.cache_write_tokens += a.usage.cache_write;
        }
        if let Err(error) = accounting.usage.record_turn(&record) {
            self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error.0 });
        }
    }

    fn start_effect_operation(&self, run_id: &str) -> Result<(), String> {
        let (Some(durability), Some(binding)) =
            (&self.0.durability, self.0.durability.as_ref().and_then(|d| d.effects.as_ref()))
        else {
            return Ok(());
        };
        let operation_id = self.0.ids.uuid();
        binding
            .store
            .start_operation(&StartOperation {
                operation_id: operation_id.clone(),
                run_id: run_id.to_owned(),
                session_id: durability.session.session_id(),
                chat_id: binding.chat_id.clone(),
                lane: Lane::Foreground,
                contribution_revision: 0,
            })
            .map_err(|e| e.to_string())?;
        lock(&self.0.scratch).operation_id = Some(operation_id);
        Ok(())
    }

    fn finish_effect_operation(&self, state: OperationState) -> Result<(), String> {
        let Some(binding) = self.0.durability.as_ref().and_then(|d| d.effects.as_ref()) else { return Ok(()) };
        let Some(operation_id) = lock(&self.0.scratch).operation_id.take() else { return Ok(()) };
        binding.store.finish_operation_closing(&operation_id, state).map(drop).map_err(|e| e.to_string())
    }

    /// `runManaged(input, options)`. Fails without touching the active run when another run
    /// is in progress, and when the harness has no durability.
    pub async fn run_managed(&self, input: RunInput, options: RunOptions) -> Result<TerminalOutcome, AgentError> {
        if self.0.durability.is_none() {
            return Err(AgentError::new("Pi runtime durability is not configured."));
        }
        let busy = self.claim()?;
        let settlement = self.begin_settlement();
        let outcome = self.run_managed_inner(input, &options).await;
        if lock(&self.0.scratch).operation_id.is_some()
            && let Err(error) = self.finish_effect_operation(OperationState::HostFailed)
        {
            self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error });
        }
        *lock(&self.0.managed_signal) = None;
        self.advance(PiManagedRunEvent::RunSettled);
        drop(busy);
        self.end_settlement(settlement);
        Ok(outcome)
    }

    async fn run_managed_inner(&self, input: RunInput, options: &RunOptions) -> TerminalOutcome {
        self.advance(PiManagedRunEvent::RunStarted);
        let signal = CancelSignal::new();
        *lock(&self.0.managed_signal) = Some(signal.clone());
        let stop_before_run = lock(&self.0.run_state).stop == StopState::Requested;
        *lock(&self.0.app_cancel_requested) = stop_before_run;
        if stop_before_run {
            signal.cancel();
        }
        let run_id = self.0.ids.uuid();
        *lock(&self.0.scratch) = RunScratch { run_id: run_id.clone(), ..RunScratch::default() };
        let mut attempts = 0u32;
        let mut continuations = 0u32;
        let mut stop_continuations = 0u32;
        let max_continuations = options.max_cut_off_continuations;
        if self.cancelled() {
            return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await;
        }
        let Some(durability) = self.0.durability.clone() else {
            return self.finish(OutcomeKind::HostFailed(HostFaultKind::Invariant), None, false, attempts).await;
        };
        if let Err(error) = self.start_effect_operation(&run_id) {
            self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error });
            return self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts).await;
        }
        // Seed the agent with the journal's context. Every host wait below races Stop.
        match managed(&signal, durability.session.build_context()).await {
            None => return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await,
            Some(Ok(context)) => self.install_messages(context.messages),
            Some(Err(error)) => {
                self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error.0 });
                return self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts).await;
            }
        }
        let live = self.live_messages();
        match managed(&signal, durability.compaction.prepare_for_prompt(&live)).await {
            None => return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await,
            Some(Ok(check)) => {
                if let Some(messages) = check.messages {
                    self.install_messages(messages);
                }
            }
            Some(Err(error)) => {
                self.report_fault(HarnessFault {
                    source: FaultSource::Compaction,
                    extension_id: None,
                    message: error.0,
                });
                return self.finish(OutcomeKind::HostFailed(HostFaultKind::Compaction), None, false, attempts).await;
            }
        }
        if let RunInput::AppendAndRun { message, following } = input {
            let mut journal = vec![message];
            journal.extend(following);
            match managed(&signal, durability.append_messages.append(durability.session.as_ref(), &journal)).await {
                None => return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await,
                Some(Ok(())) => {}
                Some(Err(error)) => {
                    self.report_fault(HarnessFault {
                        source: FaultSource::Session,
                        extension_id: None,
                        message: error.0,
                    });
                    return self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts).await;
                }
            }
            let mut messages = self.live_messages();
            messages.extend(journal);
            self.0.agent.set_messages(messages);
        }
        durability.compaction.begin_prompt();
        loop {
            attempts += 1;
            if self.cancelled() {
                let last = lock(&self.0.scratch).last_assistant.clone();
                return self.finish(OutcomeKind::AppCancelled, last, false, attempts - 1).await;
            }
            lock(&self.0.scratch).last_assistant = None;
            if let Err(error) = self.0.agent.continue_run().await {
                self.report_fault(HarnessFault {
                    source: FaultSource::LifecycleSubscriber,
                    extension_id: None,
                    message: error.0,
                });
                return self.finish(OutcomeKind::HostFailed(HostFaultKind::Lifecycle), None, false, attempts).await;
            }
            let host_fault = lock(&self.0.scratch).host_fault;
            if let Some(fault) = host_fault {
                let last = lock(&self.0.scratch).last_assistant.clone();
                if let Err(FlushError::Failed(_)) = self.flush_durable().await {
                    return self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), last, false, attempts).await;
                }
                return self.finish(OutcomeKind::HostFailed(fault), last, false, attempts).await;
            }
            if let Err(error) = self.flush_durable().await {
                let last = lock(&self.0.scratch).last_assistant.clone();
                let last = if matches!(error, FlushError::Cancelled) { last } else { None };
                return self.finish_flush_failure(error, last, attempts).await;
            }
            let Some(assistant) = lock(&self.0.scratch).last_assistant.clone() else {
                let kind = if self.cancelled() {
                    OutcomeKind::AppCancelled
                } else {
                    OutcomeKind::HostFailed(HostFaultKind::Invariant)
                };
                return self.finish(kind, None, false, attempts).await;
            };
            if lock(&self.0.scratch).stopped_at_spending_limit {
                if self.cancelled() {
                    return self.finish(OutcomeKind::AppCancelled, Some(assistant), false, attempts).await;
                }
                let kind = match assistant.stop_reason {
                    StopReason::Error => OutcomeKind::ProviderFailed(FailureReason::RequestFailed),
                    StopReason::Aborted => OutcomeKind::ProviderFailed(FailureReason::Interrupted),
                    StopReason::Length if kept_cut_off_reply(&assistant, CutOffReason::OutputLimit).is_none() => {
                        OutcomeKind::ProviderFailed(FailureReason::OutputLimit)
                    }
                    _ => OutcomeKind::Completed,
                };
                return self.finish(kind, Some(assistant), false, attempts).await;
            }
            let live = self.live_messages();
            let check = match managed(&signal, durability.compaction.check(&assistant, &live)).await {
                None => return self.finish(OutcomeKind::AppCancelled, Some(assistant), false, attempts).await,
                Some(Ok(check)) => check,
                Some(Err(error)) => {
                    self.report_fault(HarnessFault {
                        source: FaultSource::Compaction,
                        extension_id: None,
                        message: error.0,
                    });
                    return self
                        .finish(OutcomeKind::HostFailed(HostFaultKind::Compaction), None, false, attempts)
                        .await;
                }
            };
            if let Some(messages) = check.messages.clone() {
                self.install_messages(messages);
            }
            let abandoned = check.assistant_abandoned;
            match check.failure_code {
                Some(CompactionFailure::HostInference) => {
                    return self
                        .finish(OutcomeKind::HostFailed(HostFaultKind::Inference), Some(assistant), abandoned, attempts)
                        .await;
                }
                Some(CompactionFailure::HostPolicy) => {
                    return self
                        .finish(OutcomeKind::HostFailed(HostFaultKind::Policy), Some(assistant), abandoned, attempts)
                        .await;
                }
                _ => {}
            }
            if check.should_retry {
                let kept = if !check.compacted && continuations < max_continuations {
                    kept_cut_off_reply(&assistant, CutOffReason::Dropped)
                } else {
                    None
                };
                let retry = RetryEvent {
                    attempt: check.retry_attempt.unwrap_or(attempts + 1),
                    max_attempts: check.max_attempts.unwrap_or((attempts + 1).max(2)),
                    overflow: check.compacted,
                    delay_ms: check.retry_delay_ms.unwrap_or(0.0),
                    keeps_partial: kept.is_some(),
                };
                if retry.attempt > PI_RUNTIME_MAX_ATTEMPTS {
                    let reason = if check.failure_code == Some(CompactionFailure::ContextOverflow) {
                        FailureReason::ContextOverflow
                    } else {
                        FailureReason::RequestFailed
                    };
                    return self
                        .finish(OutcomeKind::ProviderFailed(reason), Some(assistant), abandoned, attempts)
                        .await;
                }
                if let Some(kept) = kept.clone()
                    && let Some(stopped) =
                        self.append_cut_off(vec![AgentMessage::Assistant(kept)], &assistant, attempts).await
                {
                    return stopped;
                }
                match managed(&signal, options.callbacks.on_retry(retry)).await {
                    None => return self.finish(OutcomeKind::AppCancelled, Some(assistant), abandoned, attempts).await,
                    Some(Ok(())) => {}
                    Some(Err(error)) => {
                        self.report_fault(HarnessFault {
                            source: FaultSource::LifecycleSubscriber,
                            extension_id: None,
                            message: error.0,
                        });
                        return self
                            .finish(
                                OutcomeKind::HostFailed(HostFaultKind::Lifecycle),
                                Some(assistant),
                                abandoned,
                                attempts,
                            )
                            .await;
                    }
                }
                if self.cancelled() {
                    return self.finish(OutcomeKind::AppCancelled, Some(assistant), abandoned, attempts).await;
                }
                if retry.delay_ms > 0.0 {
                    let wait = tokio::time::sleep(std::time::Duration::from_millis(retry.delay_ms as u64));
                    tokio::select! {
                        () = wait => {}
                        () = signal.cancelled() => {}
                    }
                }
                if self.cancelled() {
                    return self.finish(OutcomeKind::AppCancelled, Some(assistant), abandoned, attempts).await;
                }
                if kept.is_some() {
                    continuations += 1;
                    if let Some(stopped) = self
                        .continue_cut_off(
                            &signal,
                            continuations,
                            max_continuations,
                            CutOffReason::Dropped,
                            &assistant,
                            attempts,
                            options,
                        )
                        .await
                    {
                        return stopped;
                    }
                }
                attempts = retry.attempt - 1;
                continue;
            }
            if self.cancelled() {
                return self.finish(OutcomeKind::AppCancelled, Some(assistant), abandoned, attempts).await;
            }
            match check.failure_code {
                Some(CompactionFailure::SessionFailed) => {
                    let policy = lock(&self.0.scratch).policy_fault;
                    let kind = if policy { HostFaultKind::Policy } else { HostFaultKind::Session };
                    return self.finish(OutcomeKind::HostFailed(kind), Some(assistant), abandoned, attempts).await;
                }
                Some(CompactionFailure::UnsafeRollback) => {
                    return self
                        .finish(OutcomeKind::HostFailed(HostFaultKind::Session), Some(assistant), abandoned, attempts)
                        .await;
                }
                _ => {}
            }
            if !matches!(assistant.stop_reason, StopReason::Stop | StopReason::ToolUse)
                && self.requeue_after_terminal().await
            {
                attempts = 0;
                continue;
            }
            match assistant.stop_reason {
                StopReason::Error => {
                    let reason = match check.failure_code {
                        Some(CompactionFailure::ContextOverflow) => FailureReason::ContextOverflow,
                        Some(CompactionFailure::CompactionFailed) => FailureReason::CompactionFailed,
                        _ => FailureReason::RequestFailed,
                    };
                    return self
                        .finish(OutcomeKind::ProviderFailed(reason), Some(assistant), abandoned, attempts)
                        .await;
                }
                StopReason::Aborted => {
                    return self
                        .finish(
                            OutcomeKind::ProviderFailed(FailureReason::Interrupted),
                            Some(assistant),
                            abandoned,
                            attempts,
                        )
                        .await;
                }
                StopReason::Length => {
                    if continuations < max_continuations
                        && kept_cut_off_reply(&assistant, CutOffReason::OutputLimit).is_some()
                    {
                        continuations += 1;
                        if let Some(stopped) = self
                            .continue_cut_off(
                                &signal,
                                continuations,
                                max_continuations,
                                CutOffReason::OutputLimit,
                                &assistant,
                                attempts,
                                options,
                            )
                            .await
                        {
                            return stopped;
                        }
                        continue;
                    }
                    return self
                        .finish(
                            OutcomeKind::ProviderFailed(FailureReason::OutputLimit),
                            Some(assistant),
                            abandoned,
                            attempts,
                        )
                        .await;
                }
                StopReason::Stop if stop_continuations < options.max_stop_continuations && !self.cancelled() => {
                    let event = StopEvent {
                        final_message: assistant.clone(),
                        continuations: stop_continuations,
                        max_continuations: options.max_stop_continuations,
                    };
                    let Some(decision) = managed(&signal, options.callbacks.on_stop(event)).await else {
                        return self.finish(OutcomeKind::AppCancelled, Some(assistant), false, attempts).await;
                    };
                    if let Ok(Some(text)) = decision
                        && !self.cancelled()
                        && !text.trim().is_empty()
                    {
                        stop_continuations += 1;
                        let message = AgentMessage::user_text(text.trim(), self.now());
                        if let Some(stopped) = self.append_cut_off(vec![message], &assistant, attempts).await {
                            return stopped;
                        }
                        continue;
                    }
                }
                _ => {}
            }
            return self.finish(OutcomeKind::Completed, Some(assistant), false, attempts).await;
        }
    }

    async fn append_cut_off(
        &self,
        messages: Vec<AgentMessage>,
        final_message: &AssistantMessage,
        attempts: u32,
    ) -> Option<TerminalOutcome> {
        let mut live = self.live_messages();
        live.extend(messages.iter().cloned());
        self.0.agent.set_messages(live);
        lock(&self.0.scratch).pending_durable.extend(messages);
        if self.flush_durable().await.is_err() {
            let kind = if self.cancelled() {
                OutcomeKind::AppCancelled
            } else {
                OutcomeKind::HostFailed(lock(&self.0.scratch).host_fault.unwrap_or(HostFaultKind::Session))
            };
            return Some(self.finish(kind, Some(final_message.clone()), false, attempts).await);
        }
        None
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors continueCutOffReply's closure captures")]
    async fn continue_cut_off(
        &self,
        signal: &CancelSignal,
        continuation: u32,
        max_continuations: u32,
        reason: CutOffReason,
        final_message: &AssistantMessage,
        attempts: u32,
        options: &RunOptions,
    ) -> Option<TerminalOutcome> {
        let event = ContinueEvent { continuation, max_continuations, reason };
        match managed(signal, options.callbacks.on_continue(event)).await {
            None => {
                return Some(
                    self.finish(OutcomeKind::AppCancelled, Some(final_message.clone()), false, attempts).await,
                );
            }
            Some(Ok(())) => {}
            Some(Err(error)) => {
                self.report_fault(HarnessFault {
                    source: FaultSource::LifecycleSubscriber,
                    extension_id: None,
                    message: error.0,
                });
                return Some(
                    self.finish(
                        OutcomeKind::HostFailed(HostFaultKind::Lifecycle),
                        Some(final_message.clone()),
                        false,
                        attempts,
                    )
                    .await,
                );
            }
        }
        if self.cancelled() {
            return Some(self.finish(OutcomeKind::AppCancelled, Some(final_message.clone()), false, attempts).await);
        }
        self.append_cut_off(vec![cut_off_continuation_message(self.now())], final_message, attempts).await
    }

    /// `requeueAcceptedMessagesAfterTerminal`: accepted input survives a terminal provider
    /// error and runs next.
    async fn requeue_after_terminal(&self) -> bool {
        let undelivered: Vec<AgentMessage> = {
            let mut queue = lock(&self.0.queue);
            let out = queue.iter().filter(|q| !q.delivered).map(|q| q.message.clone()).collect::<Vec<_>>();
            for q in queue.iter_mut() {
                q.delivered = true;
            }
            out
        };
        if undelivered.is_empty() || self.cancelled() {
            return false;
        }
        self.0.agent.clear_all_queues();
        let mut live = self.live_messages();
        live.extend(undelivered.iter().cloned());
        self.0.agent.set_messages(live);
        lock(&self.0.scratch).pending_durable.extend(undelivered);
        lock(&self.0.scratch).last_assistant = None;
        self.flush_durable().await.is_ok()
    }

    fn on_event(&self, event: &AgentEvent) {
        match event {
            AgentEvent::AgentStart => self.advance(PiManagedRunEvent::AgentStarted),
            AgentEvent::TurnStart => lock(&self.0.scratch).turn_index += 1,
            AgentEvent::AgentEnd { .. } => self.advance(PiManagedRunEvent::QueueClosed),
            AgentEvent::MessageEnd { message } => {
                if let AgentMessage::User(_) = message {
                    let print = fingerprint(message);
                    if let Some(q) = lock(&self.0.queue).iter_mut().find(|q| !q.delivered && q.fingerprint == print) {
                        q.delivered = true;
                    }
                }
                if let AgentMessage::Assistant(assistant) = message {
                    if !matches!(assistant.stop_reason, StopReason::Stop | StopReason::ToolUse) {
                        self.advance(PiManagedRunEvent::QueueClosed);
                    }
                    let mut scratch = lock(&self.0.scratch);
                    scratch.last_assistant = Some(assistant.clone());
                    scratch.run_assistants.push(assistant.clone());
                    drop(scratch);
                    self.record_response_spend(assistant);
                }
                if self.0.durability.is_some() && !matches!(message, AgentMessage::System(_)) {
                    lock(&self.0.scratch).pending_durable.push(message.clone());
                }
            }
            _ => {}
        }
    }

    fn record_response_spend(&self, assistant: &AssistantMessage) {
        let Some(accounting) = &self.0.accounting else { return };
        let spend = ResponseSpend {
            owner: accounting.owner.clone(),
            provider_id: assistant.provider.clone(),
            model: assistant.model.clone(),
            cost_usd: assistant.usage.cost.total,
            dispatch_id: self.0.ids.uuid(),
            at: self.now(),
        };
        if let Err(error) = accounting.spending.record_response(&spend) {
            self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error.0 });
        }
    }

    async fn prepare_effect(&self, call: &BeforeToolCallContext<'_>) -> Result<(), String> {
        self.flush_durable().await.map_err(|e| match e {
            FlushError::Cancelled => "The app cancelled the model operation.".to_owned(),
            FlushError::Failed(error) => error.0,
        })?;
        let Some(binding) = self.0.durability.as_ref().and_then(|d| d.effects.as_ref()) else { return Ok(()) };
        let Some(durability) = &self.0.durability else { return Ok(()) };
        let (operation_id, run_id, turn_index) = {
            let scratch = lock(&self.0.scratch);
            (scratch.operation_id.clone(), scratch.run_id.clone(), scratch.turn_index)
        };
        let Some(operation_id) = operation_id else { return Ok(()) };
        let replay = match call.context.tool(&call.tool_call.name).and_then(|t| t.replay()) {
            Some(aiden_tools::seam::ReplayPolicy::Safe) => Replay::Safe,
            _ => Replay::Never,
        };
        let effect_id = self.0.ids.uuid();
        let operation = StartOperation {
            operation_id: operation_id.clone(),
            run_id: run_id.clone(),
            session_id: durability.session.session_id(),
            chat_id: binding.chat_id.clone(),
            lane: Lane::Foreground,
            contribution_revision: 0,
        };
        binding
            .store
            .prepare_effect(&PrepareEffect {
                operation,
                effect_id: effect_id.clone(),
                turn_id: format!("{run_id}:turn:{turn_index}"),
                tool_call_id: call.tool_call.id.clone(),
                tool_name: call.tool_call.name.clone(),
                replay,
                arguments: Value::Object(call.args.clone()),
            })
            .map_err(|e| e.to_string())?;
        let owner = EffectOwner { effect_id, operation_id, run_id, chat_id: binding.chat_id.clone() };
        binding.store.mark_dispatch_started(&owner).map_err(|e| e.to_string())?;
        lock(&self.0.scratch).effects.insert(call.tool_call.id.clone(), owner);
        Ok(())
    }

    fn finish_effect(&self, call: &AfterToolCallContext<'_>) -> Result<(), String> {
        let Some(binding) = self.0.durability.as_ref().and_then(|d| d.effects.as_ref()) else { return Ok(()) };
        let Some(owner) = lock(&self.0.scratch).effects.remove(&call.tool_call.id) else { return Ok(()) };
        let (state, label) = if call.is_error {
            (EffectState::RemoteError, "remote_error")
        } else {
            (EffectState::Completed, "completed")
        };
        binding.store.finish_effect(&owner, state, &terminal_digest(label)).map(drop).map_err(|e| e.to_string())
    }
}

struct HarnessListener(Weak<Inner>);

#[async_trait]
impl AgentListener for HarnessListener {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        if let Some(inner) = self.0.upgrade() {
            RuntimeHarness(inner).on_event(event);
        }
        Ok(())
    }
}

struct HarnessHooks(Weak<Inner>);

impl HarnessHooks {
    fn harness(&self) -> Result<RuntimeHarness, AgentError> {
        self.0.upgrade().map(RuntimeHarness).ok_or_else(|| AgentError::new("The Pi runtime harness was dropped."))
    }
}

#[async_trait]
impl AgentHooks for HarnessHooks {
    async fn convert_to_llm(&self, messages: &[AgentMessage]) -> Result<Vec<Message>, AgentError> {
        Ok(convert_to_llm(messages))
    }

    async fn transform_context(
        &self,
        messages: Vec<AgentMessage>,
        signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        self.harness()?.0.host.transform_context(messages, signal).await
    }

    async fn before_tool_call(
        &self,
        call: BeforeToolCallContext<'_>,
        signal: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        let harness = self.harness()?;
        match harness.0.host.before_tool_call(call, signal).await {
            Ok(Some(result)) if result.block => return Ok(Some(result)),
            Ok(_) => {}
            Err(error) => {
                harness.report_fault(HarnessFault {
                    source: FaultSource::HostToolCall,
                    extension_id: None,
                    message: error.0,
                });
                lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                lock(&harness.0.scratch).policy_fault = true;
                harness.0.agent.abort();
                return Ok(Some(BeforeToolCallResult::block(HOST_PREPARE_FAILED)));
            }
        }
        for extension in &harness.0.extensions {
            match extension.before_tool_call(call).await {
                Ok(Some(result)) if result.block => return Ok(Some(result)),
                Ok(_) => {}
                Err(error) => {
                    harness.report_fault(HarnessFault {
                        source: FaultSource::ExtensionToolCall,
                        extension_id: Some(extension.id().to_owned()),
                        message: error.0,
                    });
                    lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                    harness.0.agent.abort();
                    return Ok(Some(BeforeToolCallResult::block(HOST_PREPARE_FAILED)));
                }
            }
        }
        if harness.prepare_effect(&call).await.is_err() {
            // A Stop that won the journal race is a cancellation, not a session fault.
            if !harness.cancelled() {
                lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Session);
            }
            harness.0.agent.abort();
            return Ok(Some(BeforeToolCallResult {
                block: true,
                reason: Some(EFFECT_PREPARE_FAILED.to_owned()),
                terminate: true,
            }));
        }
        Ok(None)
    }

    async fn after_tool_call(
        &self,
        call: AfterToolCallContext<'_>,
        signal: &CancelSignal,
    ) -> Result<Option<AfterToolCallResult>, AgentError> {
        let harness = self.harness()?;
        if harness.finish_effect(&call).is_err() {
            lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Session);
            return Ok(Some(AfterToolCallResult {
                content: Some(vec![Content::text(EFFECT_FINISH_FAILED)]),
                is_error: Some(true),
                terminate: Some(true),
                ..AfterToolCallResult::default()
            }));
        }
        let mut patch = harness.0.host.after_tool_call(call, signal).await?;
        for extension in &harness.0.extensions {
            if let Some(next) = extension.after_tool_call(call).await? {
                patch = Some(next);
            }
        }
        Ok(patch)
    }

    async fn finish_turn(&self, turn: &CompletedTurn, signal: &CancelSignal) -> Result<Option<TurnAction>, AgentError> {
        let harness = self.harness()?;
        let host = harness.0.host.finish_turn(turn, signal).await?;
        if matches!(turn.message.stop_reason, StopReason::Error | StopReason::Aborted) {
            return Ok(host);
        }
        let mut end = false;
        for extension in &harness.0.extensions {
            match extension.finish_turn(turn).await {
                Ok(Some(TurnAction::End)) => end = true,
                Ok(_) => {}
                Err(error) => {
                    harness.report_fault(HarnessFault {
                        source: FaultSource::ExtensionFinishTurn,
                        extension_id: Some(extension.id().to_owned()),
                        message: error.0,
                    });
                    lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                    lock(&harness.0.scratch).policy_fault = true;
                    harness.0.agent.abort();
                    return Err(AgentError::new(EXTENSION_TURN_FAULT));
                }
            }
        }
        if harness.0.spending_limit_reached.as_ref().is_some_and(|reached| reached()) {
            lock(&harness.0.scratch).stopped_at_spending_limit = true;
            return Ok(Some(TurnAction::End));
        }
        Ok(if end { Some(TurnAction::End) } else { host })
    }

    async fn prepare_request(
        &self,
        request: &RequestSnapshot,
        signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        let harness = self.harness()?;
        let mut update = harness.0.host.prepare_request(request, signal).await?.unwrap_or_default();
        let mut context = update.context.take().unwrap_or_else(|| request.context.clone());
        context.tools = harness.0.side_by_side.apply(&context.tools);
        update.context = Some(context);
        Ok(Some(update))
    }

    async fn prepare_next_turn(
        &self,
        turn: &CompletedTurn,
        signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        let harness = self.harness()?;
        if let Some(fault) = lock(&harness.0.scratch).host_fault {
            return Err(AgentError::new(format!("host fault: {fault:?}")));
        }
        let update = harness.0.host.prepare_next_turn(turn, signal).await?;
        match harness.flush_durable().await {
            Ok(()) => Ok(update),
            Err(FlushError::Cancelled) => Err(AgentError::new("The app cancelled the model operation.")),
            Err(FlushError::Failed(error)) => Err(error),
        }
    }
}
