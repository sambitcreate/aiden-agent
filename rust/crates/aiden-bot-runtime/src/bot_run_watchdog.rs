//! Stuck-run watchdog (`main/services/bot-runtime/bot-run-watchdog.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

/// No progress for 10 minutes = stalled.
pub const BOT_RUN_STALL_MS: i64 = 10 * 60_000;
/// Watchdog poll interval (1 minute).
pub const BOT_RUN_WATCHDOG_INTERVAL_MS: u64 = 60_000;

/// Kind of active run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotWatchdogRunKind {
    Routine,
    Attended,
}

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
    pub stop_for_stall: Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub set_interval: WatchdogIntervalFactory,
    pub on_error: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
}

struct WatchdogState {
    handled_until: HashMap<String, i64>,
    acting: HashSet<String>,
    last_check_at: Option<i64>,
}

/// Stuck-run watchdog.
pub struct BotRunWatchdog {
    deps: Arc<BotRunWatchdogDependencies>,
    state: Arc<Mutex<WatchdogState>>,
    timer: Mutex<Option<Box<dyn WatchdogIntervalHandle>>>,
}

impl BotRunWatchdog {
    /// Construct and start a [`BotRunWatchdog`].
    pub fn new(deps: BotRunWatchdogDependencies) -> Arc<Self> {
        let deps = Arc::new(deps);
        let state = Arc::new(Mutex::new(WatchdogState {
            handled_until: HashMap::new(),
            acting: HashSet::new(),
            last_check_at: None,
        }));
        let watchdog = Arc::new(Self { deps: Arc::clone(&deps), state, timer: Mutex::new(None) });
        let weak = Arc::downgrade(&watchdog);
        // The host's timer may fire on a thread without a runtime; checks run on the one that made this.
        let runtime = tokio::runtime::Handle::try_current().ok();
        let handle = (deps.set_interval)(
            Arc::new(move || {
                if let Some(w) = weak.upgrade()
                    && let Some(rt) = runtime.clone().or_else(|| tokio::runtime::Handle::try_current().ok())
                {
                    rt.spawn(async move {
                        w.check().await;
                    });
                }
            }),
            BOT_RUN_WATCHDOG_INTERVAL_MS,
        );
        *watchdog.timer.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        watchdog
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
    pub async fn check(&self) {
        let now = (self.deps.now)();
        let woke = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let woke = guard.last_check_at.is_some_and(|prev| now - prev > 2 * (BOT_RUN_WATCHDOG_INTERVAL_MS as i64));
            guard.last_check_at = Some(now);
            woke
        };
        if woke {
            self.resume();
        }
        let running_list = (self.deps.running)();
        let running_set: HashSet<String> = running_list.iter().cloned().collect();
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.handled_until.retain(|bot_id, _| running_set.contains(bot_id));
        }

        for bot_id in running_list {
            let skip = {
                let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.acting.contains(&bot_id)
            };
            if skip || (self.deps.is_waiting_on_person)(&bot_id) {
                continue;
            }
            if self.deps.is_waiting_on_usage_limit.as_ref().is_some_and(|f| f(&bot_id)) {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).handled_until.insert(bot_id, now);
                continue;
            }
            let handled =
                self.state.lock().unwrap_or_else(|e| e.into_inner()).handled_until.get(&bot_id).copied().unwrap_or(0);
            let progress = (self.deps.last_progress_at)(&bot_id).unwrap_or(now).max(handled);
            if now - progress < BOT_RUN_STALL_MS {
                continue;
            }
            if (self.deps.run_kind)(&bot_id) != Some(BotWatchdogRunKind::Routine) {
                continue;
            }
            self.state.lock().unwrap_or_else(|e| e.into_inner()).acting.insert(bot_id.clone());
            let res = (self.deps.stop_for_stall)(bot_id.clone()).await;
            self.state.lock().unwrap_or_else(|e| e.into_inner()).acting.remove(&bot_id);
            if let Err(err) = res
                && let Some(on_error) = self.deps.on_error.as_ref()
            {
                on_error(&bot_id, &err);
            }
        }
    }

    /// Cancel the watchdog interval.
    pub fn dispose(&self) {
        if let Some(handle) = self.timer.lock().unwrap_or_else(|e| e.into_inner()).take() {
            handle.cancel();
        }
    }
}

/// Construct a [`BotRunWatchdog`].
pub fn create_bot_run_watchdog(deps: BotRunWatchdogDependencies) -> Arc<BotRunWatchdog> {
    BotRunWatchdog::new(deps)
}

/// Tracks which Bots' current runs the watchdog stopped so routine recovery records `stalled`.
#[derive(Debug, Default, Clone)]
pub struct BotRunStalls {
    stalled: Arc<Mutex<HashSet<String>>>,
}

impl BotRunStalls {
    /// Create a fresh stall tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark `bot_id` as stopped due to stall.
    pub fn mark(&self, bot_id: &str) {
        self.stalled.lock().unwrap_or_else(|e| e.into_inner()).insert(bot_id.to_owned());
    }

    /// Consume the stall mark for `bot_id`, returning `true` once.
    pub fn consume(&self, bot_id: &str) -> bool {
        self.stalled.lock().unwrap_or_else(|e| e.into_inner()).remove(bot_id)
    }
}

/// Construct a [`BotRunStalls`] tracker.
pub fn create_bot_run_stalls() -> BotRunStalls {
    BotRunStalls::new()
}
