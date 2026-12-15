//! Deterministic in-process Bot session service and courier wiring:
//! the Rust counterpart of the real `createBotSessionService` + `createBotMessageCourier` +
//! `createBotMessageLedger` + `message_bot` stack exercised by `real-courier.test.ts`.
//!
//! Scripted turns make the whole pipeline deterministic without an async runtime or a provider:
//! a turn either completes at once, waits on a [`RealGate`], fails, or blocks on a tool until the
//! Bot is stopped. Every port the courier drives is real: the file ledger, the receipt/task
//! settlement watcher, approval waits, the transcript entry log and the delivery funnel.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::{IdSource, SequentialIds};

use super::approvals::BotApprovalRegistry;
use super::courier::{
    BotMessageCourier, BotMessageCourierDeps, BotMessageDeliveryInput, BotMessagePost, BotMessagePostResult,
    BotMessageTimer,
};
use super::ledger::{
    BotMessageDelivery, BotMessageLedger, BotMessageLedgerOptions, BotMessageLedgerUnavailable, BotMessageReceipt,
    BotMessageReserve, create_bot_message_ledger,
};
use super::roster::BotRosterEntry;
use super::sessions::{
    BotMessageSessions, BotReplyOutcome, BotReplyWait, BotSendInput, BotSendResult, BotSessionError, BotSessionState,
    BotTaskWait,
};
use super::shared::{BOT_MESSAGE_STATUS_ENTRY_KIND, BotMessageStatusEntryData};

/// A gate a scripted turn waits on before it completes.
#[derive(Default)]
pub struct RealGate {
    state: Mutex<GateState>,
}

#[derive(Default)]
struct GateState {
    released: bool,
    listeners: Vec<Box<dyn FnOnce() + Send>>,
}

impl RealGate {
    /// A closed gate.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the gate was released.
    pub fn is_released(&self) -> bool {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).released
    }

    /// Release the gate and run every waiter once.
    pub fn release(&self) {
        let listeners = {
            let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.released {
                return;
            }
            state.released = true;
            std::mem::take(&mut state.listeners)
        };
        for listener in listeners {
            listener();
        }
    }

    fn on_release(&self, listener: Box<dyn FnOnce() + Send>) {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.released {
            drop(state);
            listener();
            return;
        }
        state.listeners.push(listener);
    }
}

/// One scripted model turn.
#[derive(Clone)]
pub enum RealSessionStep {
    /// Final assistant message with this text.
    Reply {
        /// The answer text.
        text: String,
    },
    /// The turn fails with this error.
    Failed {
        /// The person-facing error.
        error: String,
    },
    /// The turn starts, then completes with `text` when `gate` is released.
    Gated {
        /// The gate.
        gate: Arc<RealGate>,
        /// The answer text once released.
        text: String,
    },
    /// The turn starts a tool that blocks until the Bot is stopped.
    BlockingTool,
}

impl RealSessionStep {
    /// An immediately completed answer.
    pub fn reply(text: impl Into<String>) -> Self {
        Self::Reply { text: text.into() }
    }

    /// An immediately failed turn.
    pub fn failed(error: impl Into<String>) -> Self {
        Self::Failed { error: error.into() }
    }

    /// A turn that completes with `text` when `gate` is released.
    pub fn gated(gate: &Arc<RealGate>, text: impl Into<String>) -> Self {
        Self::Gated { gate: Arc::clone(gate), text: text.into() }
    }

    /// A turn blocked on a tool until stopped.
    pub fn blocking_tool() -> Self {
        Self::BlockingTool
    }
}

/// One accepted courier send (`f.sends` in the real-courier test).
#[derive(Clone)]
pub struct RealSend {
    /// The Bot the turn belongs to.
    pub bot_id: String,
    /// The accepted send input.
    pub input: BotSendInput,
    /// The submission id.
    pub submission_id: String,
}

type StateListener = Arc<dyn Fn(&str) + Send + Sync>;
/// `resolveModel`: the Bot's model, `None` when it has none, or an error message.
pub type ModelResolver = Arc<dyn Fn(&str) -> Result<Option<String>, String> + Send + Sync>;
/// `spendingRefusal`: the refusal message, when this Bot is over budget.
pub type SpendingRefusal = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
/// The send wrapper a caller may install around courier sends.
pub type RealSendHook =
    Arc<dyn Fn(&RealSessionService, &str, &BotSendInput) -> Result<BotSendResult, BotSessionError> + Send + Sync>;

struct RealInner {
    scripts: Mutex<HashMap<String, VecDeque<RealSessionStep>>>,
    states: Mutex<HashMap<String, BotSessionState>>,
    submissions: Mutex<HashMap<(String, String), String>>,
    answers: Mutex<HashMap<String, BotReplyOutcome>>,
    waiters: Mutex<HashMap<String, BotReplyWait>>,
    calls: Mutex<HashMap<String, usize>>,
    entries: Mutex<HashMap<String, Vec<(String, aiden_json::Value)>>>,
    active_turns: Mutex<HashMap<String, String>>,
    listeners: Mutex<HashMap<u64, StateListener>>,
    next_listener: AtomicU64,
    task_waiters: Mutex<HashMap<String, Vec<BotTaskWait>>>,
    held_tasks: Mutex<HashSet<String>>,
    blocking_tool_executions: Mutex<HashMap<String, usize>>,
    person_tool_executions: Mutex<Vec<String>>,
    resolve_model: Mutex<Option<ModelResolver>>,
    spending_refusal: Mutex<Option<SpendingRefusal>>,
    send_hook: Mutex<Option<RealSendHook>>,
    ids: SequentialIds,
}

/// The deterministic in-process session service (`createBotSessionService`).
#[derive(Clone)]
pub struct RealSessionService {
    inner: Arc<RealInner>,
}

impl RealSessionService {
    /// Create the service from per-Bot scripted turns.
    pub fn new(scripts: Vec<(String, Vec<RealSessionStep>)>) -> Self {
        let mut map = HashMap::new();
        for (bot, steps) in scripts {
            map.insert(bot, VecDeque::from(steps));
        }
        Self {
            inner: Arc::new(RealInner {
                scripts: Mutex::new(map),
                states: Mutex::new(HashMap::new()),
                submissions: Mutex::new(HashMap::new()),
                answers: Mutex::new(HashMap::new()),
                waiters: Mutex::new(HashMap::new()),
                calls: Mutex::new(HashMap::new()),
                entries: Mutex::new(HashMap::new()),
                active_turns: Mutex::new(HashMap::new()),
                listeners: Mutex::new(HashMap::new()),
                next_listener: AtomicU64::new(1),
                task_waiters: Mutex::new(HashMap::new()),
                held_tasks: Mutex::new(HashSet::new()),
                blocking_tool_executions: Mutex::new(HashMap::new()),
                person_tool_executions: Mutex::new(Vec::new()),
                resolve_model: Mutex::new(None),
                spending_refusal: Mutex::new(None),
                send_hook: Mutex::new(None),
                ids: SequentialIds::new(11, 0),
            }),
        }
    }

    /// Install the model resolver (`resolveModel`).
    pub fn set_resolve_model(&self, resolver: ModelResolver) {
        *self.inner.resolve_model.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(resolver);
    }

    /// Install the spending refusal (`spendingRefusal`).
    pub fn set_spending_refusal(&self, refusal: SpendingRefusal) {
        *self.inner.spending_refusal.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(refusal);
    }

    /// Install the send wrapper used for admission-race tests.
    pub fn set_send_hook(&self, hook: Option<RealSendHook>) {
        *self.inner.send_hook.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = hook;
    }

    /// Subscribe to state changes; the returned closure removes the listener.
    pub fn subscribe(&self, listener: StateListener) -> Box<dyn FnOnce() + Send> {
        let id = self.inner.next_listener.fetch_add(1, Ordering::SeqCst);
        self.inner.listeners.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(id, listener);
        let inner = Arc::clone(&self.inner);
        Box::new(move || {
            inner.listeners.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
        })
    }

    fn notify_state(&self, bot_id: &str) {
        let listeners: Vec<StateListener> =
            self.inner.listeners.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).values().cloned().collect();
        for listener in listeners {
            listener(bot_id);
        }
    }

    fn set_state(&self, bot_id: &str, state: BotSessionState) {
        self.inner.states.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(bot_id.to_owned(), state);
    }

    /// A Bot's current state.
    pub fn state_of(&self, bot_id: &str) -> BotSessionState {
        self.inner
            .states
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(bot_id)
            .cloned()
            .unwrap_or(BotSessionState::Idle)
    }

    /// Model turns started for a Bot.
    pub fn calls(&self, bot_id: &str) -> usize {
        self.inner.calls.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(bot_id).copied().unwrap_or(0)
    }

    /// Transcript entries recorded for a Bot.
    pub fn entries(&self, bot_id: &str) -> Vec<(String, aiden_json::Value)> {
        self.inner
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(bot_id)
            .cloned()
            .unwrap_or_default()
    }

    /// The Bot message status entries recorded for a Bot.
    pub fn status_entries(&self, bot_id: &str) -> Vec<BotMessageStatusEntryData> {
        self.entries(bot_id)
            .into_iter()
            .filter(|(kind, _)| kind == BOT_MESSAGE_STATUS_ENTRY_KIND)
            .filter_map(|(_, value)| serde_json::from_value(serde_json::Value::from(&value)).ok())
            .collect()
    }

    /// Blocking tool executions recorded for a Bot.
    pub fn blocking_tool_executions(&self, bot_id: &str) -> usize {
        self.inner
            .blocking_tool_executions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(bot_id)
            .copied()
            .unwrap_or(0)
    }

    /// Person tool executions recorded by the admission-race hook, as their input text.
    pub fn person_tool_executions(&self) -> Vec<String> {
        self.inner.person_tool_executions.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// Hold a durable tool task open until [`Self::release_task`].
    pub fn hold_task(&self, task_id: &str) {
        self.inner.held_tasks.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(task_id.to_owned());
    }

    /// Settle a held durable tool task.
    pub fn release_task(&self, task_id: &str, settled: bool) {
        self.inner.held_tasks.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(task_id);
        let waiters = self
            .inner
            .task_waiters
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(task_id)
            .unwrap_or_default();
        for waiter in waiters {
            waiter(settled);
        }
    }

    /// A fresh UUID-shaped id from the service's id source.
    pub fn new_uuid(&self) -> String {
        self.inner.ids.uuid()
    }

    /// The outcome a completed turn settled with, when it already has one.
    pub fn outcome_of(&self, submission_id: &str) -> Option<BotReplyOutcome> {
        self.inner.answers.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(submission_id).cloned()
    }

    /// Start a person turn (`runtime.send`).
    pub fn runtime_send(&self, bot_id: &str, input: &BotSendInput) -> Result<BotSendResult, BotSessionError> {
        self.send_turn(bot_id, input)
    }

    fn check_availability(&self, bot_id: &str) -> Result<(), BotSessionError> {
        if let Some(resolver) = self.inner.resolve_model.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
        {
            match resolver(bot_id) {
                Ok(Some(_)) => {}
                Ok(None) => return Err(BotSessionError::reason("needs_model", "The Bot has no model.")),
                Err(message) => return Err(BotSessionError::reason("model_error", message)),
            }
        }
        if let Some(refusal) =
            self.inner.spending_refusal.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
            && let Some(message) = refusal(bot_id)
        {
            return Err(BotSessionError::reason("spending_limit", message));
        }
        Ok(())
    }

    fn next_submission(&self) -> String {
        self.inner.ids.uuid()
    }

    fn pop_step(&self, bot_id: &str) -> RealSessionStep {
        self.inner
            .scripts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_mut(bot_id)
            .and_then(|queue| queue.pop_front())
            .unwrap_or_else(|| RealSessionStep::Reply { text: String::new() })
    }

    fn send_turn(&self, bot_id: &str, input: &BotSendInput) -> Result<BotSendResult, BotSessionError> {
        let key = (bot_id.to_owned(), input.request_id.clone());
        if let Some(existing) =
            self.inner.submissions.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&key).cloned()
        {
            return Ok(BotSendResult { submission_id: existing, deduped: true });
        }
        self.check_availability(bot_id)?;
        let state = self.state_of(bot_id);
        if !matches!(state, BotSessionState::Idle) {
            return Err(BotSessionError::reason("bot_busy", "The Bot is busy."));
        }
        let submission_id = self.next_submission();
        self.inner
            .submissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key, submission_id.clone());
        *self
            .inner
            .calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(bot_id.to_owned())
            .or_insert(0) += 1;
        let step = self.pop_step(bot_id);
        match step {
            RealSessionStep::Reply { text } => {
                self.complete(bot_id, &submission_id, BotReplyOutcome::Completed { text });
            }
            RealSessionStep::Failed { error } => {
                self.complete(bot_id, &submission_id, BotReplyOutcome::Failed { error });
            }
            RealSessionStep::Gated { gate, text } => {
                self.inner
                    .active_turns
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(bot_id.to_owned(), submission_id.clone());
                self.set_state(bot_id, BotSessionState::Running { submission_id: submission_id.clone() });
                self.notify_state(bot_id);
                let service = self.clone();
                let callback_bot = bot_id.to_owned();
                let callback_submission = submission_id.clone();
                gate.on_release(Box::new(move || {
                    service.complete(&callback_bot, &callback_submission, BotReplyOutcome::Completed { text });
                }));
            }
            RealSessionStep::BlockingTool => {
                self.inner
                    .active_turns
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(bot_id.to_owned(), submission_id.clone());
                *self
                    .inner
                    .blocking_tool_executions
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .entry(bot_id.to_owned())
                    .or_insert(0) += 1;
                self.set_state(bot_id, BotSessionState::Running { submission_id: submission_id.clone() });
                self.notify_state(bot_id);
            }
        }
        Ok(BotSendResult { submission_id, deduped: false })
    }

    fn complete(&self, bot_id: &str, submission_id: &str, outcome: BotReplyOutcome) {
        {
            let mut active = self.inner.active_turns.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if active.get(bot_id).map(String::as_str) == Some(submission_id) {
                active.remove(bot_id);
            }
        }
        self.set_state(bot_id, BotSessionState::Idle);
        self.inner
            .answers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(submission_id.to_owned(), outcome.clone());
        let waiter = self.inner.waiters.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(submission_id);
        self.notify_state(bot_id);
        if let Some(done) = waiter {
            done(outcome);
        }
    }

    /// Stop a Bot's running turn (`runtime.stop`): the submission settles as interrupted.
    pub fn stop(&self, bot_id: &str) {
        let active =
            self.inner.active_turns.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(bot_id).cloned();
        if let Some(submission_id) = active {
            self.complete(bot_id, &submission_id, BotReplyOutcome::Interrupted { settled: true });
        }
    }

    /// Start a competing person turn with a tool call (the admission-race hook).
    pub fn start_competing_turn(
        &self,
        bot_id: &str,
        request_id: &str,
        gate: &Arc<RealGate>,
        tool_text: &str,
        final_text: &str,
    ) -> String {
        let submission_id = self.next_submission();
        self.inner
            .submissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert((bot_id.to_owned(), request_id.to_owned()), submission_id.clone());
        *self
            .inner
            .calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(bot_id.to_owned())
            .or_insert(0) += 1;
        // The tool call and the final person turn consume two scripted model steps.
        let _ = self.pop_step(bot_id);
        let _ = self.pop_step(bot_id);
        self.inner
            .person_tool_executions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(tool_text.to_owned());
        self.inner
            .active_turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(bot_id.to_owned(), submission_id.clone());
        self.set_state(bot_id, BotSessionState::Running { submission_id: submission_id.clone() });
        self.notify_state(bot_id);
        let service = self.clone();
        let callback_bot = bot_id.to_owned();
        let callback_submission = submission_id.clone();
        let text = final_text.to_owned();
        gate.on_release(Box::new(move || {
            service.complete(&callback_bot, &callback_submission, BotReplyOutcome::Completed { text });
        }));
        submission_id
    }

    fn await_reply_inner(&self, submission_id: &str, done: BotReplyWait) -> Box<dyn FnOnce() + Send> {
        if let Some(outcome) =
            self.inner.answers.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(submission_id).cloned()
        {
            done(outcome);
            return Box::new(|| {});
        }
        self.inner
            .waiters
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(submission_id.to_owned(), done);
        let inner = Arc::clone(&self.inner);
        let submission = submission_id.to_owned();
        Box::new(move || {
            inner.waiters.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&submission);
        })
    }
}

impl BotMessageSessions for RealSessionService {
    fn send(&self, bot_id: &str, input: &BotSendInput) -> Result<BotSendResult, BotSessionError> {
        let hook = self.inner.send_hook.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        match hook {
            Some(hook) => hook(self, bot_id, input),
            None => self.send_turn(bot_id, input),
        }
    }

    fn state(&self, bot_id: &str) -> BotSessionState {
        self.state_of(bot_id)
    }

    fn submission_for_request(&self, bot_id: &str, request_id: &str) -> Option<String> {
        self.inner
            .submissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&(bot_id.to_owned(), request_id.to_owned()))
            .cloned()
    }

    fn await_reply(&self, _bot_id: &str, submission_id: &str, done: BotReplyWait) -> Box<dyn FnOnce() + Send> {
        self.await_reply_inner(submission_id, done)
    }

    fn mark_silent(&self, _bot_id: &str, _submission_id: &str) {}

    fn append_entry(&self, bot_id: &str, kind: &str, data: aiden_json::Value) -> Result<(), String> {
        self.inner
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(bot_id.to_owned())
            .or_default()
            .push((kind.to_owned(), data));
        Ok(())
    }

    fn await_message_task_settlement(
        &self,
        _bot_id: &str,
        task_id: &str,
        done: BotTaskWait,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        if self.inner.held_tasks.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(task_id) {
            self.inner
                .task_waiters
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .entry(task_id.to_owned())
                .or_default()
                .push(done);
            let inner = Arc::clone(&self.inner);
            let task = task_id.to_owned();
            return Some(Box::new(move || {
                inner.task_waiters.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&task);
            }));
        }
        done(true);
        Some(Box::new(|| {}))
    }
}

/// `Counts` reported by the real-courier harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RealCourierCounts {
    /// Ledger operations performed.
    pub ledger: usize,
    /// Timers that fired.
    pub timer: usize,
    /// Reply waits registered.
    pub waits: usize,
}

struct CountingLedger {
    inner: Arc<dyn BotMessageLedger>,
    calls: Arc<AtomicUsize>,
    window_ms: Option<i64>,
    now: Arc<AtomicI64>,
}

impl BotMessageLedger for CountingLedger {
    fn receipt(&self, id: &str) -> Result<Option<BotMessageReceipt>, BotMessageLedgerUnavailable> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.receipt(id)
    }
    fn receipts(&self) -> Result<Vec<BotMessageReceipt>, BotMessageLedgerUnavailable> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.receipts()
    }
    fn collect_receipt(&self, id: &str, task_id: &str) -> Result<(), BotMessageLedgerUnavailable> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.collect_receipt(id, task_id)
    }
    fn get(&self, id: &str) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.get(id)
    }
    fn reserve(&self, row: BotMessageDelivery) -> Result<BotMessageReserve, BotMessageLedgerUnavailable> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(window_ms) = self.window_ms {
            let mut row = row;
            row.deadline = self.now.load(Ordering::SeqCst) + window_ms;
            self.inner.reserve(row)
        } else {
            self.inner.reserve(row)
        }
    }
    fn update(
        &self,
        id: &str,
        change: &mut dyn FnMut(&BotMessageDelivery) -> BotMessageDelivery,
    ) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.update(id, change)
    }
    fn open(&self) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.open()
    }
    fn forget_bot(&self, bot_id: &str) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.forget_bot(bot_id)
    }
}

struct RecordingSessions {
    inner: RealSessionService,
    sends: Arc<Mutex<Vec<RealSend>>>,
    active_waits: Arc<Mutex<HashSet<String>>>,
    wait_count: Arc<AtomicUsize>,
}

impl BotMessageSessions for RecordingSessions {
    fn send(&self, bot_id: &str, input: &BotSendInput) -> Result<BotSendResult, BotSessionError> {
        let result = self.inner.send(bot_id, input)?;
        self.sends.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(RealSend {
            bot_id: bot_id.to_owned(),
            input: input.clone(),
            submission_id: result.submission_id.clone(),
        });
        Ok(result)
    }

    fn state(&self, bot_id: &str) -> BotSessionState {
        self.inner.state_of(bot_id)
    }

    fn submission_for_request(&self, bot_id: &str, request_id: &str) -> Option<String> {
        BotMessageSessions::submission_for_request(&self.inner, bot_id, request_id)
    }

    fn await_reply(&self, bot_id: &str, submission_id: &str, done: BotReplyWait) -> Box<dyn FnOnce() + Send> {
        let key = format!("{bot_id}:{submission_id}");
        assert!(
            !self.active_waits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(&key),
            "courier has one wait per actual submission across deliveries"
        );
        self.active_waits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(key.clone());
        self.wait_count.fetch_add(1, Ordering::SeqCst);
        let active = Arc::clone(&self.active_waits);
        let active_cancel = Arc::clone(&self.active_waits);
        let callback_key = key.clone();
        let wrapped: BotReplyWait = Box::new(move |outcome| {
            active.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&callback_key);
            done(outcome);
        });
        let inner_cancel = self.inner.await_reply_inner(submission_id, wrapped);
        Box::new(move || {
            active_cancel.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&key);
            inner_cancel();
        })
    }

    fn mark_silent(&self, bot_id: &str, submission_id: &str) {
        BotMessageSessions::mark_silent(&self.inner, bot_id, submission_id);
    }

    fn append_entry(&self, bot_id: &str, kind: &str, data: aiden_json::Value) -> Result<(), String> {
        BotMessageSessions::append_entry(&self.inner, bot_id, kind, data)
    }

    fn await_message_task_settlement(
        &self,
        bot_id: &str,
        task_id: &str,
        done: BotTaskWait,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        BotMessageSessions::await_message_task_settlement(&self.inner, bot_id, task_id, done)
    }
}

struct HarnessTimer {
    at: i64,
    callback: Option<Box<dyn FnOnce() + Send>>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}

struct HarnessWheel {
    entries: Vec<HarnessTimer>,
}

/// Options for [`RealCourierHarness`].
#[derive(Default)]
pub struct RealCourierOptions {
    /// Override every reserved delivery's deadline to `now + window_ms`.
    pub window_ms: Option<i64>,
    /// `resolveModel`.
    pub resolve_model: Option<ModelResolver>,
    /// `spendingRefusal`.
    pub spending_refusal: Option<SpendingRefusal>,
}

struct HarnessInner {
    file: PathBuf,
    clock: Arc<AtomicI64>,
    timers: Mutex<HarnessWheel>,
    timer_calls: Arc<AtomicUsize>,
    ledger: Arc<dyn BotMessageLedger>,
    sessions: RealSessionService,
    sends: Arc<Mutex<Vec<RealSend>>>,
    active_waits: Arc<Mutex<HashSet<String>>>,
    wait_count: Arc<AtomicUsize>,
    errors: Arc<Mutex<Vec<String>>>,
    deliveries: Arc<Mutex<Vec<BotMessageDeliveryInput>>>,
    stats: Arc<AtomicUsize>,
    approvals: Arc<BotApprovalRegistry>,
    bot_ids: Vec<String>,
}

/// The full real-courier stack: real courier, file ledger, deterministic session service and the
/// courier's publication/approval/timer ports.
pub struct RealCourierHarness {
    inner: Arc<HarnessInner>,
    courier: Arc<BotMessageCourier>,
}

impl RealCourierHarness {
    /// Build the stack under `root` from scripted turns and options.
    pub fn new(
        root: PathBuf,
        responses: Vec<(&str, Vec<RealSessionStep>)>,
        options: RealCourierOptions,
    ) -> Result<Self, String> {
        let file = root.join("bots").join("bot-messages.json");
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let inner_ledger = {
            let file = file.clone();
            let clock = Arc::clone(&clock);
            create_bot_message_ledger(BotMessageLedgerOptions::new(
                move || file.clone(),
                move || clock.load(Ordering::SeqCst),
            ))
        };
        let stats = Arc::new(AtomicUsize::new(0));
        let ledger = Arc::new(CountingLedger {
            inner: inner_ledger,
            calls: Arc::clone(&stats),
            window_ms: options.window_ms,
            now: Arc::clone(&clock),
        });
        let scripts: Vec<(String, Vec<RealSessionStep>)> =
            responses.iter().map(|(bot, steps)| ((*bot).to_owned(), steps.clone())).collect();
        let bot_ids: Vec<String> = scripts.iter().map(|(bot, _)| bot.clone()).collect();
        let sessions = RealSessionService::new(scripts);
        if let Some(resolver) = options.resolve_model {
            sessions.set_resolve_model(resolver);
        }
        if let Some(refusal) = options.spending_refusal {
            sessions.set_spending_refusal(refusal);
        }
        let sends = Arc::new(Mutex::new(Vec::new()));
        let active_waits = Arc::new(Mutex::new(HashSet::new()));
        let wait_count = Arc::new(AtomicUsize::new(0));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let deliveries = Arc::new(Mutex::new(Vec::new()));
        let timer_calls = Arc::new(AtomicUsize::new(0));
        let approvals = Arc::new(BotApprovalRegistry::new());
        let inner = Arc::new(HarnessInner {
            file,
            clock,
            timers: Mutex::new(HarnessWheel { entries: Vec::new() }),
            timer_calls,
            ledger: ledger.clone(),
            sessions: sessions.clone(),
            sends: Arc::clone(&sends),
            active_waits: Arc::clone(&active_waits),
            wait_count: Arc::clone(&wait_count),
            errors: Arc::clone(&errors),
            deliveries: Arc::clone(&deliveries),
            stats,
            approvals: Arc::clone(&approvals),
            bot_ids,
        });
        let courier = Self::build_courier(&inner);
        let harness = Self { inner, courier: Arc::new(courier) };
        harness.courier.start()?;
        Ok(harness)
    }

    fn build_courier(inner: &Arc<HarnessInner>) -> BotMessageCourier {
        let sessions = RecordingSessions {
            inner: inner.sessions.clone(),
            sends: Arc::clone(&inner.sends),
            active_waits: Arc::clone(&inner.active_waits),
            wait_count: Arc::clone(&inner.wait_count),
        };
        let roster_bots = inner.bot_ids.clone();
        let roster = Arc::new(move || -> Result<Vec<BotRosterEntry>, String> {
            Ok(roster_bots
                .iter()
                .map(|id| BotRosterEntry {
                    id: id.clone(),
                    name: id.clone(),
                    purpose: String::new(),
                    accepts_messages: true,
                    sends_messages: true,
                    unavailable: None,
                })
                .collect())
        });
        let now = Arc::clone(&inner.clock);
        let timer_inner = Arc::clone(inner);
        let deliver_inner = Arc::clone(inner);
        let report_inner = Arc::clone(inner);
        let listener_inner = Arc::clone(inner);
        let ledger = CountingLedgerHandle::shared(Arc::clone(&inner.ledger));
        BotMessageCourier::new(BotMessageCourierDeps {
            ledger,
            sessions: Arc::new(sessions),
            roster,
            bot_exists: None,
            enabled: Arc::new(|| true),
            approvals: Arc::new(RegistryApprovals::new(Arc::clone(&inner.approvals))),
            on_state_change: Arc::new(move |listener| listener_inner.sessions.subscribe(listener)),
            deliver: Some(Arc::new(move |input: BotMessageDeliveryInput| {
                deliver_inner.deliveries.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(input);
                Ok(())
            })),
            now: Arc::new(move || now.load(Ordering::SeqCst)),
            set_timer: Arc::new(move |callback: Box<dyn FnOnce() + Send>, ms: i64| -> BotMessageTimer {
                let at = timer_inner.clock.load(Ordering::SeqCst) + ms;
                let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let flag = Arc::clone(&cancelled);
                let timer_calls = Arc::clone(&timer_inner.timer_calls);
                timer_inner.timers.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).entries.push(HarnessTimer {
                    at,
                    callback: Some(Box::new(move || {
                        timer_calls.fetch_add(1, Ordering::SeqCst);
                        callback();
                    })),
                    cancelled,
                });
                Box::new(move || flag.store(true, Ordering::SeqCst))
            }),
            report: Some(Arc::new(move |error: &str| {
                report_inner.errors.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(error.to_owned());
            })),
        })
    }

    /// The ledger file path.
    pub fn file(&self) -> PathBuf {
        self.inner.file.clone()
    }

    /// The session service.
    pub fn session(&self) -> &RealSessionService {
        &self.inner.sessions
    }

    /// The approval registry.
    pub fn approvals(&self) -> &BotApprovalRegistry {
        &self.inner.approvals
    }

    /// The ledger.
    pub fn ledger(&self) -> &Arc<dyn BotMessageLedger> {
        &self.inner.ledger
    }

    /// Send a person turn (`runtime.send`).
    pub fn send_person(&self, bot_id: &str, text: &str, request_id: &str) -> Result<BotSendResult, BotSessionError> {
        let input = BotSendInput {
            text: text.to_owned(),
            request_id: request_id.to_owned(),
            if_idle: false,
            if_not_interrupted: false,
            bot_message: None,
        };
        self.inner.sessions.runtime_send(bot_id, &input)
    }

    /// Post a message and return the result.
    pub fn post(&self, from_bot_id: &str, target: &str) -> BotMessagePostResult {
        let mut input = BotMessagePost::new(from_bot_id, target, "hello", self.new_uuid());
        input.run_request_ids = vec![None];
        let result = self.courier.post(input);
        assert_eq!(result.status(), "sent", "post was not accepted: {result:?}");
        result
    }

    /// Post a message with an explicit input.
    pub fn post_input(&self, input: BotMessagePost) -> BotMessagePostResult {
        self.courier.post(input)
    }

    /// A fresh UUID-shaped id.
    pub fn new_uuid(&self) -> String {
        self.inner.sessions.new_uuid()
    }

    /// Courier sends accepted so far.
    pub fn sends(&self) -> Vec<RealSend> {
        self.inner.sends.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// Number of active reply waits.
    pub fn active_waits(&self) -> usize {
        self.inner.active_waits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).len()
    }

    /// Reported errors.
    pub fn errors(&self) -> Vec<String> {
        self.inner.errors.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// Model turns started for a Bot.
    pub fn models_calls(&self, bot_id: &str) -> usize {
        self.inner.sessions.calls(bot_id)
    }

    /// Delivery funnel publications.
    pub fn deliveries(&self) -> Vec<BotMessageDeliveryInput> {
        self.inner.deliveries.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// Quiescence counters.
    pub fn counts(&self) -> RealCourierCounts {
        RealCourierCounts {
            ledger: self.inner.stats.load(Ordering::SeqCst),
            timer: self.inner.timer_calls.load(Ordering::SeqCst),
            waits: self.inner.wait_count.load(Ordering::SeqCst),
        }
    }

    /// Pending timers.
    pub fn pending_timers(&self) -> usize {
        self.inner
            .timers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries
            .iter()
            .filter(|timer| timer.callback.is_some() && !timer.cancelled.load(Ordering::SeqCst))
            .count()
    }

    /// Whether the courier has stopped: no pending timers and no active ledger work.
    pub fn workers_stopped(&self) -> bool {
        self.pending_timers() == 0
    }

    /// A no-op stand-in for a slow ledger read delay (deterministic runs never delay).
    pub fn slow_ledger_reads(&self, _ms: u64) {}

    fn pump(&self) -> bool {
        let mut fired = false;
        loop {
            let due: Vec<Box<dyn FnOnce() + Send>> = {
                let mut wheel = self.inner.timers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let now = self.inner.clock.load(Ordering::SeqCst);
                let mut callbacks = Vec::new();
                for timer in &mut wheel.entries {
                    if !timer.cancelled.load(Ordering::SeqCst)
                        && timer.at <= now
                        && let Some(callback) = timer.callback.take()
                    {
                        callbacks.push(callback);
                    }
                }
                callbacks
            };
            if due.is_empty() {
                return fired;
            }
            fired = true;
            for callback in due {
                callback();
            }
        }
    }

    fn next_timer_at(&self) -> Option<i64> {
        let now = self.inner.clock.load(Ordering::SeqCst);
        self.inner
            .timers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries
            .iter()
            .filter(|timer| timer.callback.is_some() && !timer.cancelled.load(Ordering::SeqCst) && timer.at > now)
            .map(|timer| timer.at)
            .min()
    }

    /// Let queued work run; when nothing is runnable and a future timer exists, advance the fake
    /// clock to it (the real-timer behavior) and keep going.
    pub fn until(&self, predicate: impl Fn() -> bool) {
        for _ in 0..10_000 {
            self.pump();
            if predicate() {
                return;
            }
            let Some(next_at) = self.next_timer_at() else {
                panic!("Timed out waiting for real courier transition");
            };
            self.inner.clock.store(next_at, Ordering::SeqCst);
        }
        panic!("Timed out waiting for real courier transition");
    }

    /// Advance the fake clock and fire due timers.
    pub fn advance(&self, ms: i64) {
        self.inner.clock.fetch_add(ms, Ordering::SeqCst);
        self.pump();
    }

    /// Shut the courier down.
    pub fn dispose(&self) {
        self.courier.dispose();
    }
}

struct RegistryApprovals {
    registry: Arc<BotApprovalRegistry>,
}

impl RegistryApprovals {
    fn new(registry: Arc<BotApprovalRegistry>) -> Self {
        Self { registry }
    }
}

impl super::approvals::BotApprovals for RegistryApprovals {
    fn pending(&self, bot_id: Option<&str>) -> Vec<super::approvals::BotApprovalPrompt> {
        self.registry.pending(bot_id)
    }
    fn decide(
        &self,
        wait_id: &str,
        answer: super::approvals::BotApprovalAnswer,
        scope: Option<&str>,
        source: &str,
    ) -> bool {
        self.registry.decide_wait(wait_id, answer, scope, source)
    }
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        self.registry.subscribe(listener)
    }
}

struct CountingLedgerHandle {
    inner: Arc<dyn BotMessageLedger>,
}

impl CountingLedgerHandle {
    fn shared(inner: Arc<dyn BotMessageLedger>) -> Arc<dyn BotMessageLedger> {
        Arc::new(Self { inner })
    }
}

impl BotMessageLedger for CountingLedgerHandle {
    fn receipt(&self, id: &str) -> Result<Option<BotMessageReceipt>, BotMessageLedgerUnavailable> {
        self.inner.receipt(id)
    }
    fn receipts(&self) -> Result<Vec<BotMessageReceipt>, BotMessageLedgerUnavailable> {
        self.inner.receipts()
    }
    fn collect_receipt(&self, id: &str, task_id: &str) -> Result<(), BotMessageLedgerUnavailable> {
        self.inner.collect_receipt(id, task_id)
    }
    fn get(&self, id: &str) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.inner.get(id)
    }
    fn reserve(&self, row: BotMessageDelivery) -> Result<BotMessageReserve, BotMessageLedgerUnavailable> {
        self.inner.reserve(row)
    }
    fn update(
        &self,
        id: &str,
        change: &mut dyn FnMut(&BotMessageDelivery) -> BotMessageDelivery,
    ) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.inner.update(id, change)
    }
    fn open(&self) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.inner.open()
    }
    fn forget_bot(&self, bot_id: &str) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.inner.forget_bot(bot_id)
    }
}
