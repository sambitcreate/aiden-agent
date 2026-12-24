//! Timeouts that count awake time only (`main/services/awake-timer.ts`).
//!
//! A long wait is cut into short slices, and each slice is measured with the monotonic clock, which
//! pauses while the computer sleeps on macOS and Linux. Closing the lid therefore never uses up a
//! budget, while a slice that fires late on a loaded machine still does.
//!
//! A deadline that must pass even while the computer sleeps (the generation's six-hour ceiling) is a
//! wall-clock deadline and does not belong here.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::Clock;

/// Longest single timer behind an awake timeout.
pub const DEFAULT_AWAKE_TIMER_SLICE_MS: u64 = 15_000;

/// A slice later than this means the computer slept, when only a wall clock is available.
pub const DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS: u64 = 2_000;

/// How far `elapsed_ms` ran past `expected_ms`, or 0 while within `threshold_ms` of it.
pub fn detect_timer_overrun(elapsed_ms: i64, expected_ms: i64, threshold_ms: i64) -> i64 {
    let overrun = elapsed_ms.saturating_sub(expected_ms);
    if overrun > threshold_ms { overrun } else { 0 }
}

/// Whether a wall-clock gap is long enough to mean the computer slept.
pub fn is_timer_overrun(elapsed_ms: i64, expected_ms: i64, threshold_ms: i64) -> bool {
    detect_timer_overrun(elapsed_ms, expected_ms, threshold_ms) > 0
}

/// A scheduled one-shot timer.
pub trait AwakeTimerHandle: Send + Sync {
    /// Keep the timer from firing.
    fn cancel(&self);
}

/// Runs a callback once after so many milliseconds.
pub type AwakeTimerScheduler =
    Arc<dyn Fn(Box<dyn FnOnce() + Send + 'static>, u64) -> Box<dyn AwakeTimerHandle> + Send + Sync>;

/// What an awake timeout reads time from.
#[derive(Clone)]
pub enum AwakeTimeSource {
    /// Wall and monotonic time.
    Clock(Arc<dyn Clock>),
    /// Wall time only: a slice that overran the threshold counts as just the slice asked for.
    WallOnly(Arc<dyn Fn() -> i64 + Send + Sync>),
}

impl AwakeTimeSource {
    fn read(&self) -> (i64, i64) {
        match self {
            Self::Clock(clock) => (clock.now_ms(), i64::try_from(clock.monotonic().as_millis()).unwrap_or(i64::MAX)),
            Self::WallOnly(now) => (now(), 0),
        }
    }

    /// Awake milliseconds since `started`. A timer that fired early by the wall clock counts as its slice.
    fn awake_since(&self, started: (i64, i64), requested_ms: i64, threshold_ms: i64) -> i64 {
        let now = self.read();
        let wall = now.0.saturating_sub(started.0);
        let monotonic = now.1.saturating_sub(started.1).max(0);
        match self {
            Self::Clock(_) if wall < requested_ms => monotonic.max(requested_ms),
            Self::Clock(_) => monotonic,
            Self::WallOnly(_) if wall < requested_ms || is_timer_overrun(wall, requested_ms, threshold_ms) => {
                requested_ms
            }
            Self::WallOnly(_) => wall,
        }
    }
}

/// An awake-time allowance spent one slice at a time. Whoever owns it sleeps for the slice
/// [`Self::begin_slice`] returns, then asks [`Self::end_slice`] whether anything is left.
#[derive(Clone)]
pub struct AwakeBudget {
    time: AwakeTimeSource,
    remaining_ms: i64,
    slice_ms: i64,
    overrun_threshold_ms: i64,
    slice: (i64, (i64, i64)),
}

impl AwakeBudget {
    /// `duration_ms` of awake time, in slices of [`DEFAULT_AWAKE_TIMER_SLICE_MS`].
    pub fn new(time: AwakeTimeSource, duration_ms: u64) -> Self {
        Self::sliced(time, duration_ms, DEFAULT_AWAKE_TIMER_SLICE_MS, DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS)
    }

    fn sliced(time: AwakeTimeSource, duration_ms: u64, slice_ms: u64, overrun_threshold_ms: u64) -> Self {
        let signed = |ms: u64| i64::try_from(ms).unwrap_or(i64::MAX);
        let started = time.read();
        Self {
            time,
            remaining_ms: signed(duration_ms),
            slice_ms: signed(slice_ms.max(1)),
            overrun_threshold_ms: signed(overrun_threshold_ms),
            slice: (0, started),
        }
    }

    /// Start the next slice, no longer than `longest_ms`, and return how long to sleep.
    pub fn begin_slice(&mut self, longest_ms: u64) -> u64 {
        let requested = self.remaining_ms.min(self.slice_ms).min(i64::try_from(longest_ms).unwrap_or(i64::MAX));
        self.slice = (requested, self.time.read());
        u64::try_from(requested).unwrap_or(0)
    }

    /// Count the awake part of the slice that just ended. Returns whether the allowance is used up.
    pub fn end_slice(&mut self) -> bool {
        let (requested, started) = self.slice;
        let awake = self.time.awake_since(started, requested, self.overrun_threshold_ms);
        self.remaining_ms = self.remaining_ms.saturating_sub(awake).max(0);
        self.remaining_ms == 0
    }
}

/// How [`set_awake_timeout`] measures and slices its wait.
#[derive(Clone)]
pub struct AwakeTimeoutOptions {
    /// Where time comes from.
    pub time: AwakeTimeSource,
    /// Runs each slice.
    pub schedule: AwakeTimerScheduler,
    /// Longest slice, in milliseconds.
    pub slice_ms: u64,
    /// Overrun that counts as sleep for [`AwakeTimeSource::WallOnly`].
    pub overrun_threshold_ms: u64,
}

impl AwakeTimeoutOptions {
    /// The default slice and threshold over `time` and `schedule`.
    pub fn new(time: AwakeTimeSource, schedule: AwakeTimerScheduler) -> Self {
        Self {
            time,
            schedule,
            slice_ms: DEFAULT_AWAKE_TIMER_SLICE_MS,
            overrun_threshold_ms: DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS,
        }
    }
}

struct AwakeState {
    budget: AwakeBudget,
    /// Which slice is current, so a slice that fires while it is being stored is not stored over the next.
    slice: u64,
    active: Option<Box<dyn AwakeTimerHandle>>,
    callback: Option<Box<dyn FnOnce() + Send + 'static>>,
}

struct AwakeInner {
    schedule: AwakeTimerScheduler,
    state: Mutex<AwakeState>,
}

/// A running awake timeout. Dropping it does not cancel it.
pub struct AwakeTimeout {
    inner: Arc<AwakeInner>,
}

impl AwakeTimerHandle for AwakeTimeout {
    fn cancel(&self) {
        let active = {
            let mut state = self.inner.state();
            state.callback = None;
            state.active.take()
        };
        if let Some(active) = active {
            active.cancel();
        }
    }
}

impl AwakeInner {
    fn state(&self) -> MutexGuard<'_, AwakeState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn arm(self: &Arc<Self>) {
        let (slice, requested) = {
            let mut state = self.state();
            if state.callback.is_none() {
                return;
            }
            state.slice += 1;
            (state.slice, state.budget.begin_slice(u64::MAX))
        };
        let this = Arc::clone(self);
        let handle = (self.schedule)(Box::new(move || this.slice_fired()), requested);
        let mut state = self.state();
        if state.callback.is_some() && state.slice == slice {
            state.active = Some(handle);
        } else if state.callback.is_none() {
            drop(state);
            handle.cancel();
        }
    }

    fn slice_fired(self: &Arc<Self>) {
        let finished = {
            let mut state = self.state();
            state.active = None;
            if state.budget.end_slice() { state.callback.take() } else { None }
        };
        match finished {
            Some(callback) => callback(),
            None => self.arm(),
        }
    }
}

/// Run `callback` after `duration_ms` of awake time.
pub fn set_awake_timeout(
    callback: Box<dyn FnOnce() + Send + 'static>,
    duration_ms: u64,
    options: AwakeTimeoutOptions,
) -> AwakeTimeout {
    let AwakeTimeoutOptions { time, schedule, slice_ms, overrun_threshold_ms } = options;
    let inner = Arc::new(AwakeInner {
        schedule,
        state: Mutex::new(AwakeState {
            budget: AwakeBudget::sliced(time, duration_ms, slice_ms, overrun_threshold_ms),
            slice: 0,
            active: None,
            callback: Some(callback),
        }),
    });
    inner.arm();
    AwakeTimeout { inner }
}
