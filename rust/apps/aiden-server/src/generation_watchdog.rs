//! The generation watchdog (`packages/cli/src/generation-watchdog.ts`).
//!
//! Silence is measured in awake time, so closing the lid mid-turn does not end the turn on wake. The
//! six-hour ceiling is a wall-clock deadline: it also counts time asleep, and is noticed within one
//! slice of waking.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_core::{AwakeBudget, AwakeTimeSource, Clock, DEFAULT_AWAKE_TIMER_SLICE_MS, SystemClock};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Default provider/tool inactivity timeout for [`GenerationWatchdog`] (5 minutes).
pub const GENERATION_WATCHDOG_INACTIVITY_MS: u64 = 5 * 60 * 1000;
/// Default total generation lifetime ceiling for [`GenerationWatchdog`] (6 hours).
pub const GENERATION_WATCHDOG_MAX_DURATION_MS: u64 = 6 * 60 * 60 * 1000;

/// Reason a [`GenerationWatchdog`] expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogExpiry {
    /// No provider or tool activity for the inactivity window.
    Inactive,
    /// Total generation duration exceeded the maximum deadline.
    Deadline,
}

/// Bounds provider/tool silence independently from total generation lifetime
/// (`packages/cli/src/generation-watchdog.ts`).
pub struct GenerationWatchdog {
    dispose_token: CancellationToken,
    activity_notify: Arc<Notify>,
    holds: Arc<AtomicUsize>,
}

/// The total lifetime, by whichever clock moved further: the wall clock counts time asleep, and the
/// monotonic one keeps the ceiling when the wall clock is set back.
struct LifetimeDeadline {
    clock: Arc<dyn Clock>,
    started: (i64, Duration),
    max_ms: u64,
}

impl LifetimeDeadline {
    fn new(clock: Arc<dyn Clock>, max_duration: Duration) -> Self {
        let started = (clock.now_ms(), clock.monotonic());
        Self { clock, started, max_ms: whole_ms(max_duration) }
    }

    fn left_ms(&self) -> u64 {
        let wall = u64::try_from(self.clock.now_ms().saturating_sub(self.started.0)).unwrap_or(0);
        let awake = whole_ms(self.clock.monotonic().saturating_sub(self.started.1));
        self.max_ms.saturating_sub(wall.max(awake))
    }
}

fn whole_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Suspends a [`GenerationWatchdog`]'s inactivity deadline until dropped.
#[must_use = "the inactivity deadline is re-armed when the hold is dropped"]
pub struct WatchdogHold {
    activity_notify: Arc<Notify>,
    holds: Arc<AtomicUsize>,
}

impl Drop for WatchdogHold {
    fn drop(&mut self) {
        self.holds.fetch_sub(1, Ordering::SeqCst);
        self.activity_notify.notify_one();
    }
}

impl GenerationWatchdog {
    /// Starts a watchdog using the default 5-minute inactivity and 6-hour lifetime limits.
    pub fn start_default(on_expire: impl FnOnce(WatchdogExpiry) + Send + 'static) -> Self {
        Self::start(
            Duration::from_millis(GENERATION_WATCHDOG_INACTIVITY_MS),
            Duration::from_millis(GENERATION_WATCHDOG_MAX_DURATION_MS),
            on_expire,
        )
    }

    /// Starts a watchdog with explicit `inactivity` and `max_duration` windows.
    pub fn start(
        inactivity: Duration,
        max_duration: Duration,
        on_expire: impl FnOnce(WatchdogExpiry) + Send + 'static,
    ) -> Self {
        Self::start_with_clock(inactivity, max_duration, Arc::new(SystemClock::new()), on_expire)
    }

    /// [`Self::start`] on an explicit clock.
    pub fn start_with_clock(
        inactivity: Duration,
        max_duration: Duration,
        clock: Arc<dyn Clock>,
        on_expire: impl FnOnce(WatchdogExpiry) + Send + 'static,
    ) -> Self {
        let dispose_token = CancellationToken::new();
        let activity_notify = Arc::new(Notify::new());
        let dispose_bg = dispose_token.clone();
        let notify_bg = Arc::clone(&activity_notify);
        let holds = Arc::new(AtomicUsize::new(0));
        let holds_bg = Arc::clone(&holds);
        let deadline = LifetimeDeadline::new(Arc::clone(&clock), max_duration);
        let full = AwakeBudget::new(AwakeTimeSource::Clock(clock), whole_ms(inactivity));
        tokio::spawn(async move {
            let mut idle = full.clone();
            let expired = loop {
                let left = deadline.left_ms();
                if left == 0 {
                    break WatchdogExpiry::Deadline;
                }
                let held = holds_bg.load(Ordering::SeqCst) > 0;
                let slice = if held { left.min(DEFAULT_AWAKE_TIMER_SLICE_MS) } else { idle.begin_slice(left) };
                tokio::select! {
                    biased;
                    () = dispose_bg.cancelled() => return,
                    // Before the slice ends: activity, a new hold and a released one all restart the
                    // window, even when it ran out at the same moment.
                    () = notify_bg.notified() => idle = full.clone(),
                    () = tokio::time::sleep(Duration::from_millis(slice)) => {
                        let silent = !held && idle.end_slice();
                        if silent && deadline.left_ms() > 0 {
                            break WatchdogExpiry::Inactive;
                        }
                    }
                }
            };
            on_expire(expired);
        });
        Self { dispose_token, activity_notify, holds }
    }

    /// Suspends only the inactivity deadline while a prompt waits for a person; the prompt owns
    /// its own expiry and the total lifetime stays bounded. Dropping the hold restarts the window.
    pub fn hold(&self) -> WatchdogHold {
        self.holds.fetch_add(1, Ordering::SeqCst);
        self.activity_notify.notify_one();
        WatchdogHold { activity_notify: Arc::clone(&self.activity_notify), holds: Arc::clone(&self.holds) }
    }

    /// Records provider/tool activity, resetting the inactivity timer.
    pub fn activity(&self) {
        if !self.dispose_token.is_cancelled() {
            self.activity_notify.notify_one();
        }
    }

    /// Records an agent event; only model deltas and tool execution events reset inactivity.
    pub fn record_event(&self, event_type: &str) {
        if matches!(
            event_type,
            "message_update" | "tool_execution_start" | "tool_execution_update" | "tool_execution_end"
        ) {
            self.activity();
        }
    }

    /// Cancels both timers without firing the expiry callback.
    pub fn dispose(&self) {
        self.dispose_token.cancel();
    }
}

impl Drop for GenerationWatchdog {
    fn drop(&mut self) {
        self.dispose();
    }
}
