//! `main/services/keep-awake/keep-awake-core.ts`: the pure controller.
//!
//! Each input reports what is holding the computer awake right now (and, optionally, when its
//! answer will change by itself). The controller holds one blocker while any input has a reason,
//! keeps it for a short grace after the last one ends so back-to-back runs share one hold, and
//! lets go when nobody has used the computer for 4 hours, until they come back; a check-back or
//! Bot wake-up that is due soon keeps it anyway, since keeping an unattended computer awake for
//! it is the point.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::ThreadId;

use crate::status::KeepAwakeStatus;

/// One hold across back-to-back runs.
pub const KEEP_AWAKE_GRACE_MS: i64 = 60_000;
/// After this much system idle time the hold lets go until someone returns.
pub const KEEP_AWAKE_IDLE_CAP_SECONDS: i64 = 4 * 60 * 60;
/// How often the idle time is read while something wants the computer awake.
pub const KEEP_AWAKE_IDLE_POLL_MS: i64 = 60_000;
/// A recheck time already due is read again after this, never in a tight loop.
const KEEP_AWAKE_MIN_RECHECK_MS: i64 = 1_000;
/// A recheck never waits longer than this, so a far-off time (or a clock that jumped) can't
/// overflow the timer, which would fire at once, again and again.
const KEEP_AWAKE_MAX_RECHECK_MS: i64 = 60 * 60_000;

/// What can hold the computer awake. `CheckBack` and `WakeUp` are a chat's check-back or a Bot's
/// wake-up due within the hour, on AC power only. `Goal` is a keep-going goal being checked
/// between rounds (its review, or a round starting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeepAwakeReasonKind {
    /// A chat answering right now.
    Chat,
    /// A running background job with no listening port.
    Job,
    /// A goal check whose command is running.
    Check,
    /// A keep-going goal being checked between rounds.
    Goal,
    /// A provider usage-limit wait ending within 10 minutes.
    UsageLimit,
    /// A chat's check-back due within the hour.
    CheckBack,
    /// A Bot's wake-up due within the hour.
    WakeUp,
}

impl KeepAwakeReasonKind {
    /// The wire spelling (`KEEP_AWAKE_REASON_KINDS`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Job => "job",
            Self::Check => "check",
            Self::Goal => "goal",
            Self::UsageLimit => "usage-limit",
            Self::CheckBack => "check-back",
            Self::WakeUp => "wake-up",
        }
    }

    /// Holds for a check-back or Bot wake-up exist to keep an unattended computer awake until it
    /// fires, so the idle cap never lets go of them.
    pub fn is_idle_cap_exempt(self) -> bool {
        matches!(self, Self::CheckBack | Self::WakeUp)
    }
}

/// One reason, stable per thing (a chat id, a job id), so counts are distinct things.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepAwakeReason {
    /// Which input found it.
    pub kind: KeepAwakeReasonKind,
    /// The thing's id.
    pub id: String,
}

impl KeepAwakeReason {
    /// A reason of `kind` about `id`.
    pub fn new(kind: KeepAwakeReasonKind, id: impl Into<String>) -> Self {
        Self { kind, id: id.into() }
    }
}

/// What one input answers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeepAwakeReading {
    /// The things holding the computer awake now.
    pub reasons: Vec<KeepAwakeReason>,
    /// When this input's answer changes without any event (epoch ms), if ever.
    pub recheck_at: Option<i64>,
}

impl KeepAwakeReading {
    /// A reading with only reasons.
    pub fn reasons(reasons: Vec<KeepAwakeReason>) -> Self {
        Self { reasons, recheck_at: None }
    }

    /// A reading that changes by itself at `recheck_at`.
    pub fn rechecking(reasons: Vec<KeepAwakeReason>, recheck_at: i64) -> Self {
        Self { reasons, recheck_at: Some(recheck_at) }
    }
}

/// One source of reasons. New inputs are added without changing the controller.
pub trait KeepAwakeInput: Send + Sync {
    /// What this input holds right now, at `now_ms`.
    fn read(&self, now_ms: i64) -> KeepAwakeReading;
}

/// The OS power-save blocker. `start` returns an opaque handle; `stop` releases it.
pub trait KeepAwakeBlocker: Send {
    /// Holds the computer awake; returns the handle `stop` needs.
    fn start(&mut self) -> Result<u64, String>;
    /// Lets go of a handle from `start`.
    fn stop(&mut self, handle: u64) -> Result<(), String>;
}

/// The injected clock and timers.
pub trait KeepAwakeClock: Send + Sync {
    /// Epoch milliseconds.
    fn now_ms(&self) -> i64;
    /// Runs `callback` once after `ms`; returns the timer id.
    fn set_timeout(&self, callback: Box<dyn FnOnce() + Send>, ms: i64) -> u64;
    /// Cancels a timer; a cancelled callback never runs.
    fn clear_timeout(&self, id: u64);
}

/// The idle-time source: seconds since the person last used the computer.
pub type IdleSeconds = Arc<dyn Fn() -> f64 + Send + Sync>;
/// The status publisher.
pub type OnStatus = Arc<dyn Fn(&KeepAwakeStatus) + Send + Sync>;
/// The error reporter (one broken input must not keep the computer awake or block the others).
pub type OnError = Arc<dyn Fn(&str) + Send + Sync>;

/// Everything the controller needs from its host.
pub struct KeepAwakeOptions {
    /// The OS blocker.
    pub blocker: Box<dyn KeepAwakeBlocker>,
    /// Epoch milliseconds and timers.
    pub clock: Arc<dyn KeepAwakeClock>,
    /// Seconds since the person last used the computer.
    pub idle_seconds: IdleSeconds,
    /// `Settings → Scheduled tasks → Keep this computer awake while Aiden works`.
    pub enabled: bool,
    /// Called when the status changes.
    pub on_status: Option<OnStatus>,
    /// Called when an input, the idle clock, the blocker or the publisher fails.
    pub on_error: Option<OnError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimerKind {
    Grace,
    Idle,
    Recheck,
}

/// One armed timer: the clock's id (to clear it) and the controller's own token, so a timer the
/// controller already replaced or cleared is ignored even when its thread fires in the same
/// instant (the production clock runs timers on their own threads).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TimerSlot {
    id: u64,
    token: u64,
}

#[derive(PartialEq, Eq)]
struct Signature {
    reasons: Vec<(KeepAwakeReasonKind, String)>,
    recheck_at: Option<i64>,
}

/// One unit of the controller's single-threaded work (TS's event-loop turn).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Work {
    /// `update()`: re-read every input and run the state machine.
    Update,
    /// Re-read every input; run the state machine only when the reading changed.
    UpdateIfChanged,
    /// A timer fired.
    Timer(TimerKind, u64),
}

struct State {
    inputs: BTreeMap<u64, Arc<dyn KeepAwakeInput>>,
    next_input: u64,
    enabled: bool,
    disposed: bool,
    handle: Option<u64>,
    reasons: Vec<KeepAwakeReason>,
    paused_while_idle: bool,
    grace_timer: Option<TimerSlot>,
    idle_timer: Option<TimerSlot>,
    recheck_timer: Option<TimerSlot>,
    next_timer_token: u64,
    last_signature: Option<Signature>,
    last_status: Option<KeepAwakeStatus>,
    /// Work waiting to run, each with its ticket, in order.
    queue: VecDeque<(u64, Work)>,
    /// The last ticket handed out.
    next_ticket: u64,
    /// Every ticket up to this one has run.
    done_ticket: u64,
    /// The thread running the queue now, if any. Work arriving on that thread (an input, the
    /// blocker or the publisher calling back into the controller) is queued behind the current
    /// step instead of re-entering it, exactly like a nested `update()` in TS finishing before the
    /// outer one continues would leave the freshest reading applied last.
    runner: Option<ThreadId>,
}

struct Inner {
    blocker: Mutex<Box<dyn KeepAwakeBlocker>>,
    clock: Arc<dyn KeepAwakeClock>,
    idle_seconds: IdleSeconds,
    on_status: Option<OnStatus>,
    on_error: Option<OnError>,
    /// Only short reads and writes happen under this lock: inputs, the idle source, the blocker,
    /// the clock and the publisher are always called without it, so any of them may call back into
    /// the controller.
    state: Mutex<State>,
    /// Signalled whenever queued work finishes, for callers on other threads waiting on theirs.
    settled: Condvar,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "keep-awake input failed".to_owned()
    }
}

/// Ends a run of the queue when a step unwinds, so a panic never wedges the controller.
struct RunnerGuard<'a> {
    inner: &'a Inner,
}

impl Drop for RunnerGuard<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        // The unwinding step's ticket and anything behind it count as done; their callers must
        // not wait forever, and the next call starts a fresh run.
        let mut state = lock(&self.inner.state);
        state.done_ticket = state.next_ticket;
        state.queue.clear();
        state.runner = None;
        drop(state);
        self.inner.settled.notify_all();
    }
}

impl Inner {
    /// Reports one failure; a throwing reporter never breaks the update.
    fn report(&self, message: &str) {
        if let Some(on_error) = &self.on_error {
            drop(panic::catch_unwind(AssertUnwindSafe(|| on_error(message))));
        }
    }

    /// Queues `work` and runs the queue on this thread unless another step is already running.
    ///
    /// Returns the work's ticket and whether this call ran it (`false` when it was queued behind a
    /// step running on this thread or on another one).
    fn submit(self: &Arc<Self>, work: Work) -> (u64, bool) {
        let ticket = {
            let mut state = lock(&self.state);
            if state.disposed {
                return (state.done_ticket, true);
            }
            // A queued full update already covers a later update of either kind.
            let covering = state.queue.iter().find(|(_, queued)| {
                matches!((queued, work), (Work::Update, Work::Update | Work::UpdateIfChanged))
                    || matches!((queued, work), (Work::UpdateIfChanged, Work::UpdateIfChanged))
            });
            if let Some((ticket, _)) = covering {
                return (*ticket, false);
            }
            state.next_ticket += 1;
            let ticket = state.next_ticket;
            state.queue.push_back((ticket, work));
            if state.runner.is_some() {
                return (ticket, false);
            }
            state.runner = Some(std::thread::current().id());
            ticket
        };
        let _guard = RunnerGuard { inner: self };
        loop {
            let next = {
                let mut state = lock(&self.state);
                match state.queue.pop_front() {
                    Some(next) => next,
                    None => {
                        // Let go in the same critical section that saw the queue empty, so work
                        // queued by another thread a moment later is never left without a runner.
                        state.runner = None;
                        break;
                    }
                }
            };
            let (next_ticket, next_work) = next;
            self.execute(next_work);
            lock(&self.state).done_ticket = next_ticket;
            self.settled.notify_all();
        }
        (ticket, true)
    }

    /// Submits `work` and, when another thread is running the queue, waits until it has run, so
    /// `set_enabled`, `add_input` and `remove` are done when they return. Work submitted from the
    /// running thread itself (a callback) is only queued; waiting there would never end.
    fn submit_and_wait(self: &Arc<Self>, work: Work) {
        let (ticket, ran) = self.submit(work);
        if ran {
            return;
        }
        let mut state = lock(&self.state);
        if state.runner == Some(std::thread::current().id()) {
            return;
        }
        // The runner drains the whole queue before it lets go (and a panicking step marks every
        // ticket done), so this always ends.
        while state.done_ticket < ticket && !state.disposed {
            state = self.settled.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn execute(self: &Arc<Self>, work: Work) {
        if lock(&self.state).disposed {
            return;
        }
        match work {
            Work::Update => self.update_now(),
            Work::UpdateIfChanged => {
                let now = self.clock.now_ms();
                let (reasons, recheck_at) = self.collect(now);
                let signature = Signature {
                    reasons: reasons.iter().map(|reason| (reason.kind, reason.id.clone())).collect(),
                    recheck_at,
                };
                if lock(&self.state).last_signature.as_ref() == Some(&signature) {
                    return;
                }
                self.apply(reasons, recheck_at);
            }
            Work::Timer(kind, token) => {
                {
                    let mut state = lock(&self.state);
                    let slot = match kind {
                        TimerKind::Grace => &mut state.grace_timer,
                        TimerKind::Idle => &mut state.idle_timer,
                        TimerKind::Recheck => &mut state.recheck_timer,
                    };
                    // A timer replaced or cleared after its thread woke must not act.
                    if slot.map(|armed| armed.token) != Some(token) {
                        return;
                    }
                    *slot = None;
                }
                match kind {
                    TimerKind::Grace => {
                        self.release();
                        self.publish();
                    }
                    TimerKind::Idle | TimerKind::Recheck => self.update_now(),
                }
            }
        }
    }

    /// Reads every input, catching one broken input without blocking the others. No controller
    /// lock is held while an input runs, so an input may call back into the controller.
    fn collect(self: &Arc<Self>, now: i64) -> (Vec<KeepAwakeReason>, Option<i64>) {
        let inputs: Vec<Arc<dyn KeepAwakeInput>> = lock(&self.state).inputs.values().map(Arc::clone).collect();
        let mut reasons = Vec::new();
        let mut recheck_at: Option<i64> = None;
        for input in inputs {
            let read = panic::catch_unwind(AssertUnwindSafe(|| input.read(now)));
            match read {
                Ok(reading) => {
                    reasons.extend(reading.reasons);
                    if let Some(at) = reading.recheck_at {
                        recheck_at = Some(recheck_at.map_or(at, |current| current.min(at)));
                    }
                }
                Err(payload) => self.report(&panic_message(payload)),
            }
        }
        (reasons, recheck_at)
    }

    fn read_idle_seconds(self: &Arc<Self>) -> f64 {
        let idle = Arc::clone(&self.idle_seconds);
        match panic::catch_unwind(AssertUnwindSafe(|| idle())) {
            // Non-finite values fall back to 0 rather than triggering the idle cap.
            Ok(seconds) if seconds.is_finite() => seconds,
            Ok(_) => 0.0,
            Err(payload) => {
                self.report(&panic_message(payload));
                0.0
            }
        }
    }

    fn status(&self) -> KeepAwakeStatus {
        let state = lock(&self.state);
        let mut seen: BTreeMap<KeepAwakeReasonKind, BTreeSet<String>> = BTreeMap::new();
        for reason in &state.reasons {
            seen.entry(reason.kind).or_default().insert(reason.id.clone());
        }
        let mut counts = BTreeMap::new();
        if state.enabled && !state.paused_while_idle {
            for (kind, ids) in seen {
                if !ids.is_empty() {
                    counts.insert(kind.as_str().to_owned(), ids.len());
                }
            }
        }
        KeepAwakeStatus {
            supported: true,
            enabled: state.enabled,
            holding: state.handle.is_some(),
            paused_while_idle: state.paused_while_idle,
            counts,
        }
    }

    /// `publish()`: only a changed status reaches `onStatus`, and a throwing publisher is
    /// reported instead of breaking the update.
    fn publish(self: &Arc<Self>) {
        let status = self.status();
        {
            let mut state = lock(&self.state);
            if state.disposed || state.last_status.as_ref() == Some(&status) {
                return;
            }
            state.last_status = Some(status.clone());
        }
        if let Some(on_status) = &self.on_status {
            let callback = Arc::clone(on_status);
            if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(|| callback(&status))) {
                self.report(&panic_message(payload));
            }
        }
    }

    /// Arms a timer whose firing queues `kind` behind any running step.
    fn arm(self: &Arc<Self>, kind: TimerKind, ms: i64) -> TimerSlot {
        let token = {
            let mut state = lock(&self.state);
            state.next_timer_token += 1;
            state.next_timer_token
        };
        let weak: Weak<Self> = Arc::downgrade(self);
        let callback: Box<dyn FnOnce() + Send> = Box::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.submit(Work::Timer(kind, token));
            }
        });
        TimerSlot { id: self.clock.set_timeout(callback, ms), token }
    }

    fn schedule_recheck(self: &Arc<Self>, at: Option<i64>, now: i64) {
        if let Some(timer) = lock(&self.state).recheck_timer.take() {
            self.clock.clear_timeout(timer.id);
        }
        let Some(at) = at else { return };
        let ms = (at - now).clamp(KEEP_AWAKE_MIN_RECHECK_MS, KEEP_AWAKE_MAX_RECHECK_MS);
        let slot = self.arm(TimerKind::Recheck, ms);
        lock(&self.state).recheck_timer = Some(slot);
    }

    fn arm_grace(self: &Arc<Self>) {
        let slot = self.arm(TimerKind::Grace, KEEP_AWAKE_GRACE_MS);
        lock(&self.state).grace_timer = Some(slot);
    }

    fn clear_grace(self: &Arc<Self>) {
        if let Some(timer) = lock(&self.state).grace_timer.take() {
            self.clock.clear_timeout(timer.id);
        }
    }

    fn start_idle_poll(self: &Arc<Self>) {
        if lock(&self.state).idle_timer.is_some() {
            return;
        }
        let slot = self.arm(TimerKind::Idle, KEEP_AWAKE_IDLE_POLL_MS);
        lock(&self.state).idle_timer = Some(slot);
    }

    fn stop_idle_poll(self: &Arc<Self>) {
        if let Some(timer) = lock(&self.state).idle_timer.take() {
            self.clock.clear_timeout(timer.id);
        }
    }

    fn acquire(self: &Arc<Self>) {
        if lock(&self.state).handle.is_some() {
            return;
        }
        let started = lock(&self.blocker).start();
        match started {
            Ok(handle) => {
                let late = {
                    let mut state = lock(&self.state);
                    if state.disposed || state.handle.is_some() {
                        true
                    } else {
                        state.handle = Some(handle);
                        false
                    }
                };
                // `dispose` ran while the blocker was starting: never leak the new hold.
                if late && let Err(error) = lock(&self.blocker).stop(handle) {
                    self.report(&error);
                }
            }
            Err(error) => self.report(&error),
        }
    }

    fn release(&self) {
        let handle = lock(&self.state).handle.take();
        let Some(handle) = handle else { return };
        if let Err(error) = lock(&self.blocker).stop(handle) {
            self.report(&error);
        }
    }

    fn set_paused(self: &Arc<Self>, paused: bool) {
        lock(&self.state).paused_while_idle = paused;
    }

    /// The state machine over one reading.
    fn apply(self: &Arc<Self>, reasons: Vec<KeepAwakeReason>, recheck_at: Option<i64>) {
        {
            let mut state = lock(&self.state);
            if state.disposed {
                return;
            }
            state.reasons = reasons.clone();
            state.last_signature = Some(Signature {
                reasons: reasons.iter().map(|reason| (reason.kind, reason.id.clone())).collect(),
                recheck_at,
            });
        }
        let now = self.clock.now_ms();
        self.schedule_recheck(recheck_at, now);
        let enabled = lock(&self.state).enabled;
        if !enabled {
            self.clear_grace();
            self.stop_idle_poll();
            self.set_paused(false);
            self.release();
        } else if reasons.is_empty() {
            self.stop_idle_poll();
            self.set_paused(false);
            let needs_grace = {
                let state = lock(&self.state);
                state.handle.is_some() && state.grace_timer.is_none()
            };
            if needs_grace {
                self.arm_grace();
            }
        } else {
            self.clear_grace();
            self.start_idle_poll();
            let exempt = reasons.iter().any(|reason| reason.kind.is_idle_cap_exempt());
            if !exempt && self.read_idle_seconds() >= KEEP_AWAKE_IDLE_CAP_SECONDS as f64 {
                self.set_paused(true);
                self.release();
            } else {
                self.set_paused(false);
                self.acquire();
            }
        }
        self.publish();
    }

    fn update_now(self: &Arc<Self>) {
        let now = self.clock.now_ms();
        let (reasons, recheck_at) = self.collect(now);
        self.apply(reasons, recheck_at);
    }
}

/// The keep-awake controller. Cheap to clone: one controller drives every input and the blocker.
///
/// TS runs the controller on one event-loop thread, where an input or listener calling `update()`
/// from inside an update simply nests. Here every entry point queues its work and the queue runs
/// one step at a time without holding any controller lock across an input, the idle source, the
/// blocker, the clock or the publisher; a call made from inside a step (say, a host-run registry
/// that prunes on `list()` and notifies a listener that calls [`Self::update`]) is queued behind
/// it and runs right after, so the newest reading is the one applied.
#[derive(Clone)]
pub struct KeepAwakeController {
    inner: Arc<Inner>,
}

impl KeepAwakeController {
    /// A controller with `options` and no inputs yet.
    pub fn new(options: KeepAwakeOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                blocker: Mutex::new(options.blocker),
                clock: options.clock,
                idle_seconds: options.idle_seconds,
                on_status: options.on_status,
                on_error: options.on_error,
                state: Mutex::new(State {
                    inputs: BTreeMap::new(),
                    next_input: 0,
                    enabled: options.enabled,
                    disposed: false,
                    handle: None,
                    reasons: Vec::new(),
                    paused_while_idle: false,
                    grace_timer: None,
                    idle_timer: None,
                    recheck_timer: None,
                    next_timer_token: 0,
                    last_signature: None,
                    last_status: None,
                    queue: VecDeque::new(),
                    next_ticket: 0,
                    done_ticket: 0,
                    runner: None,
                }),
                settled: Condvar::new(),
            }),
        }
    }

    /// Adds an input and re-reads; the returned handle removes it.
    pub fn add_input(&self, input: Arc<dyn KeepAwakeInput>) -> KeepAwakeInputHandle {
        let id = {
            let mut state = lock(&self.inner.state);
            state.next_input += 1;
            let id = state.next_input;
            if !state.disposed {
                state.inputs.insert(id, input);
            }
            id
        };
        self.inner.submit_and_wait(Work::Update);
        KeepAwakeInputHandle { inner: Arc::downgrade(&self.inner), id }
    }

    /// `setEnabled(enabled)`: on or off, at once.
    pub fn set_enabled(&self, enabled: bool) {
        {
            let mut state = lock(&self.inner.state);
            if state.enabled == enabled {
                return;
            }
            state.enabled = enabled;
        }
        self.inner.submit_and_wait(Work::Update);
    }

    /// Whether the switch is on.
    pub fn enabled(&self) -> bool {
        lock(&self.inner.state).enabled
    }

    /// Re-read every input. Call whenever one of them may have changed. Safe to call from inside an
    /// input, the blocker or the status publisher: the re-read then runs right after the current
    /// one instead of re-entering it.
    pub fn update(&self) {
        self.inner.submit(Work::Update);
    }

    /// Re-read every input and run the state machine only when its answer changed. The desktop
    /// calls this on every window sync; the timers and event listeners call [`Self::update`].
    pub fn update_if_changed(&self) {
        self.inner.submit(Work::UpdateIfChanged);
    }

    /// What the Settings row shows.
    pub fn status(&self) -> KeepAwakeStatus {
        self.inner.status()
    }

    /// Lets go now and stops listening; for quit. Runs at once, even while a step is running on
    /// another thread (that step then finds the controller disposed and leaks no hold).
    pub fn dispose(&self) {
        let timers = {
            let mut state = lock(&self.inner.state);
            if state.disposed {
                return;
            }
            state.disposed = true;
            state.inputs.clear();
            state.queue.clear();
            [state.grace_timer.take(), state.idle_timer.take(), state.recheck_timer.take()]
                .into_iter()
                .flatten()
                .collect::<Vec<TimerSlot>>()
        };
        for timer in timers {
            self.inner.clock.clear_timeout(timer.id);
        }
        self.inner.release();
        self.inner.settled.notify_all();
    }
}

/// Removes one input; calling it twice is a safe no-op.
pub struct KeepAwakeInputHandle {
    inner: Weak<Inner>,
    id: u64,
}

impl KeepAwakeInputHandle {
    /// `remove()`: the input no longer holds, and the last removal starts the grace.
    pub fn remove(&self) {
        let Some(inner) = self.inner.upgrade() else { return };
        let removed = lock(&inner.state).inputs.remove(&self.id).is_some();
        if removed {
            inner.submit_and_wait(Work::Update);
        }
    }
}

impl std::fmt::Debug for KeepAwakeController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let status = self.status();
        f.debug_struct("KeepAwakeController")
            .field("enabled", &status.enabled)
            .field("holding", &status.holding)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "unit tests")]
mod tests {
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Duration;

    use super::{
        KeepAwakeBlocker, KeepAwakeClock, KeepAwakeController, KeepAwakeInput, KeepAwakeOptions, KeepAwakeReading,
        KeepAwakeReason, KeepAwakeReasonKind, lock,
    };

    /// Long enough for a loaded CI machine; a deadlock never finishes at all.
    const DEADLOCK_LIMIT: Duration = Duration::from_secs(30);

    /// Timers that never fire on their own.
    struct StillClock;

    impl KeepAwakeClock for StillClock {
        fn now_ms(&self) -> i64 {
            1_000_000
        }
        fn set_timeout(&self, _callback: Box<dyn FnOnce() + Send>, _ms: i64) -> u64 {
            1
        }
        fn clear_timeout(&self, _id: u64) {}
    }

    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<String>>>);

    impl KeepAwakeBlocker for Recorder {
        fn start(&mut self) -> Result<u64, String> {
            let mut log = lock(&self.0);
            log.push("start".to_owned());
            Ok(log.len() as u64)
        }
        fn stop(&mut self, handle: u64) -> Result<(), String> {
            lock(&self.0).push(format!("stop {handle}"));
            Ok(())
        }
    }

    fn controller(blocker: Recorder) -> KeepAwakeController {
        KeepAwakeController::new(KeepAwakeOptions {
            blocker: Box::new(blocker),
            clock: Arc::new(StillClock),
            idle_seconds: Arc::new(|| 0.0),
            enabled: true,
            on_status: None,
            on_error: None,
        })
    }

    /// An input that, like the desktop's host-run registry (whose `list()` prunes expired runs and
    /// notifies its change listeners), calls back into the controller while it is being read.
    struct ReentrantInput {
        controller: Arc<OnceLock<KeepAwakeController>>,
        chats: Arc<Mutex<Vec<String>>>,
        reads: Arc<Mutex<usize>>,
    }

    impl KeepAwakeInput for ReentrantInput {
        fn read(&self, _now_ms: i64) -> KeepAwakeReading {
            let first_read = {
                let mut reads = lock(&self.reads);
                *reads += 1;
                *reads == 2
            };
            if first_read && let Some(controller) = self.controller.get() {
                // The registry pruned a run while listing: its listener re-reads at once.
                lock(&self.chats).clear();
                controller.update();
            }
            KeepAwakeReading::reasons(
                lock(&self.chats).iter().map(|chat| KeepAwakeReason::new(KeepAwakeReasonKind::Chat, chat)).collect(),
            )
        }
    }

    fn within_limit(name: &str, body: impl FnOnce() + Send + 'static) {
        let (done, finished) = mpsc::channel();
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                body();
                done.send(()).unwrap();
            })
            .unwrap();
        finished.recv_timeout(DEADLOCK_LIMIT).unwrap_or_else(|_| panic!("{name} deadlocked"));
    }

    #[test]
    fn an_input_that_updates_the_controller_while_being_read_does_not_deadlock() {
        within_limit("reentrant-update", || {
            let blocker = Recorder::default();
            let slot = Arc::new(OnceLock::new());
            let chats = Arc::new(Mutex::new(vec!["chat-1".to_owned()]));
            let keep_awake = controller(blocker.clone());
            drop(keep_awake.add_input(Arc::new(ReentrantInput {
                controller: Arc::clone(&slot),
                chats: Arc::clone(&chats),
                reads: Arc::new(Mutex::new(0)),
            })));
            assert!(keep_awake.status().holding);
            slot.set(keep_awake.clone()).ok().unwrap();
            // The second read prunes the chat and calls `update()` from inside the read.
            keep_awake.update_if_changed();
            // The nested re-read ran right after and applied the newest (empty) reading: the hold
            // is in its grace period with nothing counted.
            let status = keep_awake.status();
            assert!(status.counts.is_empty(), "{status:?}");
            assert_eq!(*lock(&blocker.0), vec!["start".to_owned()]);
        });
    }

    #[test]
    fn a_status_publisher_that_switches_the_controller_off_does_not_deadlock() {
        within_limit("reentrant-publish", || {
            let blocker = Recorder::default();
            let slot: Arc<OnceLock<KeepAwakeController>> = Arc::new(OnceLock::new());
            let keep_awake = KeepAwakeController::new(KeepAwakeOptions {
                blocker: Box::new(blocker.clone()),
                clock: Arc::new(StillClock),
                idle_seconds: Arc::new(|| 0.0),
                enabled: true,
                on_status: Some({
                    let slot = Arc::clone(&slot);
                    Arc::new(move |status| {
                        // A settings listener that turns the switch off the moment a hold starts.
                        if status.holding
                            && let Some(controller) = slot.get()
                        {
                            controller.update();
                            controller.set_enabled(false);
                        }
                    })
                }),
                on_error: None,
            });
            slot.set(keep_awake.clone()).ok().unwrap();
            drop(keep_awake.add_input(Arc::new(ReentrantInput {
                controller: Arc::new(OnceLock::new()),
                chats: Arc::new(Mutex::new(vec!["chat-1".to_owned()])),
                reads: Arc::new(Mutex::new(0)),
            })));
            // The nested switch ran right after the publish that asked for it.
            let status = keep_awake.status();
            assert!(!status.enabled && !status.holding, "{status:?}");
            assert_eq!(*lock(&blocker.0), vec!["start".to_owned(), "stop 1".to_owned()]);
        });
    }

    /// An input that parks the running step until the test lets it go.
    struct GatedInput {
        entered: Mutex<Option<mpsc::Sender<()>>>,
        release: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl KeepAwakeInput for GatedInput {
        fn read(&self, _now_ms: i64) -> KeepAwakeReading {
            let release = lock(&self.release).take();
            if let Some(release) = release {
                if let Some(entered) = lock(&self.entered).take() {
                    entered.send(()).unwrap();
                }
                release.recv().unwrap();
            }
            KeepAwakeReading::reasons(vec![KeepAwakeReason::new(KeepAwakeReasonKind::Chat, "chat-1")])
        }
    }

    #[test]
    fn switching_off_from_another_thread_waits_for_the_running_read_and_then_lets_go() {
        within_limit("cross-thread-switch", || {
            let blocker = Recorder::default();
            let keep_awake = controller(blocker.clone());
            let (entered_tx, entered) = mpsc::channel();
            let (release, release_rx) = mpsc::channel();
            let input = Arc::new(GatedInput { entered: Mutex::new(None), release: Mutex::new(None) });
            drop(keep_awake.add_input(Arc::clone(&input) as Arc<dyn KeepAwakeInput>));
            assert!(keep_awake.status().holding);
            *lock(&input.entered) = Some(entered_tx);
            *lock(&input.release) = Some(release_rx);
            let runner = {
                let keep_awake = keep_awake.clone();
                std::thread::spawn(move || keep_awake.update())
            };
            entered.recv().unwrap();
            let switcher = {
                let keep_awake = keep_awake.clone();
                std::thread::spawn(move || {
                    keep_awake.set_enabled(false);
                    keep_awake.status()
                })
            };
            release.send(()).unwrap();
            runner.join().unwrap();
            // `set_enabled` returned only after its own re-read ran on the runner's thread.
            let status = switcher.join().unwrap();
            assert!(!status.enabled && !status.holding, "{status:?}");
            assert_eq!(*lock(&blocker.0), vec!["start".to_owned(), "stop 1".to_owned()]);
        });
    }

    #[test]
    fn dispose_during_a_running_read_leaks_no_hold() {
        within_limit("dispose-race", || {
            let blocker = Recorder::default();
            let keep_awake = controller(blocker.clone());
            let (entered_tx, entered) = mpsc::channel();
            let (release, release_rx) = mpsc::channel();
            let input =
                Arc::new(GatedInput { entered: Mutex::new(Some(entered_tx)), release: Mutex::new(Some(release_rx)) });
            let adder = {
                let keep_awake = keep_awake.clone();
                let input = Arc::clone(&input);
                std::thread::spawn(move || drop(keep_awake.add_input(input)))
            };
            entered.recv().unwrap();
            keep_awake.dispose();
            release.send(()).unwrap();
            adder.join().unwrap();
            assert!(!keep_awake.status().holding);
            let log = lock(&blocker.0).clone();
            assert!(log.is_empty(), "{log:?}");
        });
    }
}
