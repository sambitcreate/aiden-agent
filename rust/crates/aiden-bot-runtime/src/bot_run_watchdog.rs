//! Stuck-run watchdog (`main/services/bot-runtime/bot-run-watchdog.ts`).
//!
//! A running Bot turn that makes no progress for 10 minutes is stuck, unless it waits on the person
//! or on a provider's usage limit.
//!
//! - A routine run is stopped and recorded as `stalled`, so routine recovery retries it. The stop is
//!   aimed at that one input: messages waiting behind it keep their place and run next. A turn a
//!   person steered into is left running, and is not asked about again while it is current.
//! - A run the person started is never stopped.
//! - Time asleep is not a stall. A gap of more than two intervals between checks means the computer
//!   slept, so every running Bot gets a fresh window.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::is_timer_overrun;
use tokio::sync::watch;

use crate::bot_session_service::BotStopOutcome;

/// No progress for 10 minutes = stalled.
pub const BOT_RUN_STALL_MS: i64 = 10 * 60_000;
/// Watchdog poll interval (1 minute).
pub const BOT_RUN_WATCHDOG_INTERVAL_MS: u64 = 60_000;
/// A longer gap between checks means the computer slept. Wider than the awake timer's own threshold,
/// so one late check on a loaded machine does not restart every run's window.
pub const BOT_RUN_WATCHDOG_SLEEP_GAP_MS: u64 = 2 * BOT_RUN_WATCHDOG_INTERVAL_MS;

const INTERVAL: i64 = BOT_RUN_WATCHDOG_INTERVAL_MS as i64;
const SLEEP_GAP: i64 = BOT_RUN_WATCHDOG_SLEEP_GAP_MS as i64;

/// Kind of active run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotWatchdogRunKind {
    Routine,
    Attended,
}

/// What the watchdog's stop did to the stalled run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotStallStopResult {
    /// The run was stopped for stalling.
    Stopped,
    /// The run was already over, or did not confirm that it ended.
    Skipped,
    /// Another input shares the turn, so it was left running.
    MixedInputs,
}

type StallStop = Pin<Box<dyn Future<Output = Result<BotStallStopResult, String>> + Send>>;

/// Cancellable interval handle.
pub trait WatchdogIntervalHandle: Send + Sync {
    fn cancel(&self);
}

/// Interval factory.
pub type WatchdogIntervalFactory =
    Arc<dyn Fn(Arc<dyn Fn() + Send + Sync>, u64) -> Box<dyn WatchdogIntervalHandle> + Send + Sync>;

/// Dependencies for [`BotRunWatchdog`].
pub struct BotRunWatchdogDependencies {
    pub running: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    pub last_progress_at: Arc<dyn Fn(&str) -> Option<i64> + Send + Sync>,
    pub run_kind: Arc<dyn Fn(&str) -> Option<BotWatchdogRunKind> + Send + Sync>,
    pub is_waiting_on_person: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub is_waiting_on_usage_limit: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    /// The current run's identity; a refused stop is remembered only for this run.
    pub run_identity: Option<Arc<dyn Fn(&str) -> Option<String> + Send + Sync>>,
    pub stop_for_stall: Arc<dyn Fn(String) -> StallStop + Send + Sync>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub set_interval: WatchdogIntervalFactory,
    pub on_error: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
}

#[derive(Default)]
struct WatchdogState {
    handled_until: HashMap<String, i64>,
    /// Per Bot, the run whose stop was refused.
    declined: HashMap<String, String>,
    acting: HashSet<String>,
    last_check_at: Option<i64>,
}

#[derive(Default)]
struct WatchdogTimer {
    active: Option<Box<dyn WatchdogIntervalHandle>>,
    disposed: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stuck-run watchdog. Its interval runs only while a Bot does.
pub struct BotRunWatchdog {
    deps: BotRunWatchdogDependencies,
    state: Mutex<WatchdogState>,
    timer: Mutex<WatchdogTimer>,
    /// The host's timer may fire on a thread without a runtime; checks run on the one that made this.
    runtime: Option<tokio::runtime::Handle>,
}

impl BotRunWatchdog {
    /// Construct a [`BotRunWatchdog`], and start its interval if a Bot already runs.
    pub fn new(deps: BotRunWatchdogDependencies) -> Arc<Self> {
        let watchdog = Arc::new(Self {
            deps,
            state: Mutex::default(),
            timer: Mutex::default(),
            runtime: tokio::runtime::Handle::try_current().ok(),
        });
        watchdog.sync_timer();
        watchdog
    }

    /// A Bot's run started: keep checking.
    pub fn note_run_started(self: &Arc<Self>) {
        self.sync_timer();
    }

    /// A Bot's run ended: stop checking once none is left.
    pub fn note_run_ended(self: &Arc<Self>) {
        self.sync_timer();
    }

    fn sync_timer(self: &Arc<Self>) {
        let mut timer = lock(&self.timer);
        if timer.disposed || (self.deps.running)().is_empty() {
            if let Some(active) = timer.active.take() {
                active.cancel();
            }
            lock(&self.state).last_check_at = None;
            return;
        }
        if timer.active.is_some() {
            return;
        }
        lock(&self.state).last_check_at = Some((self.deps.now)());
        let weak = Arc::downgrade(self);
        let tick = Arc::new(move || {
            let Some(watchdog) = weak.upgrade() else { return };
            let runtime = watchdog.runtime.clone().or_else(|| tokio::runtime::Handle::try_current().ok());
            if let Some(runtime) = runtime {
                runtime.spawn(async move { watchdog.check().await });
            }
        });
        timer.active = Some((self.deps.set_interval)(tick, BOT_RUN_WATCHDOG_INTERVAL_MS));
    }

    /// Another full window before this Bot's run is looked at again.
    pub fn snooze(&self, bot_id: &str) {
        let now = (self.deps.now)();
        self.state.lock().unwrap_or_else(|e| e.into_inner()).handled_until.insert(bot_id.to_owned(), now);
    }

    /// Restart every running Bot's window; call when the computer wakes from sleep.
    pub fn resume(&self) {
        let now = (self.deps.now)();
        let running = (self.deps.running)();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for bot_id in running {
            guard.handled_until.insert(bot_id, now);
        }
    }

    /// Run one check pass.
    pub async fn check(self: &Arc<Self>) {
        self.check_runs().await;
        self.sync_timer();
    }

    async fn check_runs(&self) {
        let now = (self.deps.now)();
        let previous = lock(&self.state).last_check_at.replace(now);
        if previous.is_some_and(|previous| is_timer_overrun(now - previous, INTERVAL, SLEEP_GAP - INTERVAL)) {
            self.resume();
        }
        let running = (self.deps.running)();
        {
            let mut state = lock(&self.state);
            state.handled_until.retain(|bot_id, _| running.contains(bot_id));
            state.declined.retain(|bot_id, _| running.contains(bot_id));
        }
        for bot_id in running {
            if !self.is_stalled(&bot_id, now) {
                continue;
            }
            let identity = self.deps.run_identity.as_ref().and_then(|identity| identity(&bot_id));
            {
                let mut state = lock(&self.state);
                if let Some(identity) = &identity {
                    if state.declined.get(&bot_id) == Some(identity) {
                        continue;
                    }
                    state.declined.remove(&bot_id);
                }
                state.acting.insert(bot_id.clone());
            }
            let result = (self.deps.stop_for_stall)(bot_id.clone()).await;
            {
                let mut state = lock(&self.state);
                state.acting.remove(&bot_id);
                if let (Ok(BotStallStopResult::MixedInputs), Some(identity)) = (&result, identity) {
                    state.declined.insert(bot_id.clone(), identity);
                }
            }
            if let Err(error) = result
                && let Some(on_error) = &self.deps.on_error
            {
                on_error(&bot_id, &error);
            }
        }
    }

    /// Whether this Bot's routine run has made no progress for the whole window.
    fn is_stalled(&self, bot_id: &str, now: i64) -> bool {
        if lock(&self.state).acting.contains(bot_id) || (self.deps.is_waiting_on_person)(bot_id) {
            return false;
        }
        if self.deps.is_waiting_on_usage_limit.as_ref().is_some_and(|waiting| waiting(bot_id)) {
            lock(&self.state).handled_until.insert(bot_id.to_owned(), now);
            return false;
        }
        let handled = lock(&self.state).handled_until.get(bot_id).copied().unwrap_or(0);
        let progress = (self.deps.last_progress_at)(bot_id).unwrap_or(now).max(handled);
        // Only an unattended routine run is acted on; an unknown run never is.
        now - progress >= BOT_RUN_STALL_MS && (self.deps.run_kind)(bot_id) == Some(BotWatchdogRunKind::Routine)
    }

    /// Stop checking for good.
    pub fn dispose(self: &Arc<Self>) {
        lock(&self.timer).disposed = true;
        self.sync_timer();
    }
}

/// Construct a [`BotRunWatchdog`].
pub fn create_bot_run_watchdog(deps: BotRunWatchdogDependencies) -> Arc<BotRunWatchdog> {
    BotRunWatchdog::new(deps)
}

#[derive(Debug)]
struct StallMark {
    submission_id: String,
    /// `None` until the stop says whether it ended this run.
    stopped: watch::Receiver<Option<bool>>,
}

/// Which Bots' current runs the watchdog stopped, by submission. The routine executor takes the mark
/// of its own submission to record the run as `stalled` rather than as an ordinary stop.
#[derive(Debug, Default, Clone)]
pub struct BotRunStalls {
    stalled: Arc<Mutex<HashMap<String, StallMark>>>,
}

impl BotRunStalls {
    /// Create a fresh stall tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark `submission_id` as stopped for stalling.
    pub fn mark(&self, bot_id: &str, submission_id: &str) {
        self.mark_pending(bot_id, submission_id).send_replace(Some(true));
    }

    /// Mark `submission_id` while its stop is still being decided. Dropping the sender without an
    /// answer means the watchdog did not stop it.
    fn mark_pending(&self, bot_id: &str, submission_id: &str) -> watch::Sender<Option<bool>> {
        let (decide, stopped) = watch::channel(None);
        lock(&self.stalled).insert(bot_id.to_owned(), StallMark { submission_id: submission_id.to_owned(), stopped });
        decide
    }

    /// Take the mark of `submission_id`, returning `true` once. Waits for a stop that is still being
    /// decided: the stopped routine can get here before that stop returns.
    pub async fn consume(&self, bot_id: &str, submission_id: &str) -> bool {
        let Some(mut mark) = self.take(bot_id, submission_id) else { return false };
        mark.stopped.wait_for(Option::is_some).await.is_ok_and(|stopped| *stopped == Some(true))
    }

    /// Drop the mark of `submission_id`.
    pub fn clear(&self, bot_id: &str, submission_id: &str) {
        drop(self.take(bot_id, submission_id));
    }

    /// Drop whatever mark a deleted Bot left.
    pub fn forget(&self, bot_id: &str) {
        lock(&self.stalled).remove(bot_id);
    }

    fn take(&self, bot_id: &str, submission_id: &str) -> Option<StallMark> {
        let mut stalled = lock(&self.stalled);
        if stalled.get(bot_id)?.submission_id != submission_id {
            return None;
        }
        stalled.remove(bot_id)
    }
}

/// Construct a [`BotRunStalls`] tracker.
pub fn create_bot_run_stalls() -> BotRunStalls {
    BotRunStalls::new()
}

/// One watchdog stop. The mark is set first, so the routine can tell why its run ended, and it holds
/// only if this call stopped exactly this submission. A person's Stop that got there first leaves an
/// ordinary stop. A message that then runs in its place does not change the answer.
pub async fn stop_bot_run_for_stall(
    bot_id: &str,
    submission_id: &str,
    stalls: &BotRunStalls,
    stop: impl Future<Output = Result<BotStopOutcome, String>>,
) -> Result<BotStallStopResult, String> {
    let decide = stalls.mark_pending(bot_id, submission_id);
    let outcome = stop.await;
    let stopped = matches!(outcome, Ok(BotStopOutcome::Stopped));
    if !stopped {
        stalls.clear(bot_id, submission_id);
    }
    // Nobody waits for the answer when the routine has not asked yet: it reads it from the mark.
    decide.send_replace(Some(stopped));
    Ok(match outcome? {
        BotStopOutcome::Stopped => BotStallStopResult::Stopped,
        BotStopOutcome::MixedInputs => BotStallStopResult::MixedInputs,
        BotStopOutcome::NotRunning | BotStopOutcome::SubmissionMismatch | BotStopOutcome::Uncertain => {
            BotStallStopResult::Skipped
        }
    })
}
