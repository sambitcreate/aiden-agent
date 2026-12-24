//! Cases of `main/services/awake-timer.test.ts` that main added in #1146; the TypeScript in this tree does not have
//! them yet, so they carry `rust-only` with main's title until it lands.

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{
    AwakeTimeSource, AwakeTimeout, AwakeTimeoutOptions, AwakeTimerHandle, Clock,
    DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS, DEFAULT_AWAKE_TIMER_SLICE_MS, detect_timer_overrun, is_timer_overrun,
    set_awake_timeout,
};

type Callback = Box<dyn FnOnce() + Send + 'static>;

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Slice {
    callback: Mutex<Option<Callback>>,
    ms: u64,
}

struct SliceHandle(Arc<Slice>);

impl AwakeTimerHandle for SliceHandle {
    fn cancel(&self) {
        lock(&self.0.callback).take();
    }
}

/// Wall and monotonic time moved by hand, and every slice asked for.
#[derive(Clone, Default)]
struct Bench {
    wall: Arc<AtomicI64>,
    monotonic: Arc<AtomicI64>,
    slices: Arc<Mutex<Vec<Arc<Slice>>>>,
    fired: Arc<AtomicUsize>,
}

impl Clock for Bench {
    fn now_ms(&self) -> i64 {
        self.wall.load(Ordering::SeqCst)
    }
    fn monotonic(&self) -> Duration {
        Duration::from_millis(self.monotonic.load(Ordering::SeqCst).unsigned_abs())
    }
}

impl Bench {
    fn start(&self, ms: u64, time: AwakeTimeSource) -> AwakeTimeout {
        let slices = Arc::clone(&self.slices);
        let fired = Arc::clone(&self.fired);
        set_awake_timeout(
            Box::new(move || {
                fired.fetch_add(1, Ordering::SeqCst);
            }),
            ms,
            AwakeTimeoutOptions::new(
                time,
                Arc::new(move |callback, ms| {
                    let slice = Arc::new(Slice { callback: Mutex::new(Some(callback)), ms });
                    lock(&slices).push(Arc::clone(&slice));
                    Box::new(SliceHandle(slice))
                }),
            ),
        )
    }

    fn clocked(&self, ms: u64) -> AwakeTimeout {
        self.start(ms, AwakeTimeSource::Clock(Arc::new(self.clone())))
    }

    fn live(&self) -> Vec<u64> {
        let slices = lock(&self.slices);
        slices.iter().filter(|slice| lock(&slice.callback).is_some()).map(|slice| slice.ms).collect()
    }

    /// Fire the waiting slice after so much wall time, `monotonic` of it awake.
    fn fire(&self, wall: i64, monotonic: i64) {
        let callback = {
            let slices = lock(&self.slices);
            slices.iter().find_map(|slice| lock(&slice.callback).take())
        };
        self.wall.fetch_add(wall, Ordering::SeqCst);
        self.monotonic.fetch_add(monotonic, Ordering::SeqCst);
        let Some(callback) = callback else { panic!("expected a live scheduled slice") };
        callback();
    }

    fn fired(&self) -> usize {
        self.fired.load(Ordering::SeqCst)
    }
}

/// rust-only: #1146: detectTimerOverrun and isTimerOverrun ignore jitter within threshold and flag sleep jumps
#[test]
fn overrun_ignores_jitter_within_threshold_and_flags_sleep_jumps() {
    let threshold = i64::try_from(DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS).unwrap();
    assert_eq!(detect_timer_overrun(15_000, 15_000, threshold), 0);
    assert_eq!(detect_timer_overrun(15_000 + threshold, 15_000, threshold), 0);
    assert!(!is_timer_overrun(15_000 + threshold, 15_000, threshold));
    assert_eq!(detect_timer_overrun(15_000 + threshold + 1, 15_000, threshold), threshold + 1);
    assert!(is_timer_overrun(15_000 + threshold + 1, 15_000, threshold));
    assert!(!is_timer_overrun(0, 15_000, threshold));
    assert!(!is_timer_overrun(-5_000, 15_000, threshold));
}

/// rust-only: #1146: setAwakeTimeout slices long timeouts and excludes OS sleep overruns from awake budget
#[test]
fn slices_long_timeouts_and_excludes_sleep_from_the_awake_budget() {
    let bench = Bench::default();
    let _timeout = bench.clocked(60_000);
    assert_eq!(bench.live(), [DEFAULT_AWAKE_TIMER_SLICE_MS]);
    bench.fire(15_000, 15_000);
    assert_eq!(bench.fired(), 0);
    // Five minutes asleep: the wall clock jumps, the monotonic clock pauses.
    bench.fire(5 * 60_000, 0);
    assert_eq!(bench.fired(), 0, "sleep must not use up the remaining 45 s");
    assert_eq!(bench.live().len(), 1);
    bench.fire(15_000, 15_000);
    bench.fire(15_000, 15_000);
    assert_eq!(bench.fired(), 0);
    bench.fire(15_000, 15_000);
    assert_eq!(bench.fired(), 1);
    assert!(bench.live().is_empty());
}

/// rust-only: #1146: setAwakeTimeout does not fire on wake even if sleep happens during the final slice
#[test]
fn does_not_fire_on_wake_when_sleep_happens_during_the_final_slice() {
    let bench = Bench::default();
    let _timeout = bench.clocked(10_000);
    assert_eq!(bench.live(), [10_000]);
    bench.fire(5 * 60_000, 0);
    assert_eq!(bench.fired(), 0);
    assert_eq!(bench.live(), [10_000]);
    bench.fire(10_000, 10_000);
    assert_eq!(bench.fired(), 1);
}

/// rust-only: #1146: setAwakeTimeout still counts the budget when every slice fires 5s late
#[test]
fn still_counts_the_budget_when_every_slice_fires_5s_late() {
    let bench = Bench::default();
    let _timeout = bench.clocked(60_000);
    bench.fire(20_000, 20_000);
    bench.fire(20_000, 20_000);
    assert_eq!(bench.fired(), 0);
    bench.fire(20_000, 20_000);
    assert_eq!(bench.fired(), 1, "60 s of 20 s slices ends on the third");
}

/// rust-only: #1146: setAwakeTimeout wall-only fallback still makes progress under sustained overrun lateness
#[test]
fn wall_only_fallback_still_makes_progress_under_sustained_overrun_lateness() {
    let bench = Bench::default();
    let wall = Arc::clone(&bench.wall);
    let _timeout = bench.start(45_000, AwakeTimeSource::WallOnly(Arc::new(move || wall.load(Ordering::SeqCst))));
    bench.fire(20_000, 0);
    bench.fire(20_000, 0);
    assert_eq!(bench.fired(), 0, "an overrun slice counts as the 15 s it asked for");
    bench.fire(20_000, 0);
    assert_eq!(bench.fired(), 1);
}

/// rust-only: #1146: setAwakeTimeout counts late-but-within-jitter elapsed time
#[test]
fn counts_late_but_within_jitter_elapsed_time() {
    let bench = Bench::default();
    let _timeout = bench.clocked(17_000);
    bench.fire(17_000, 17_000);
    assert_eq!(bench.fired(), 1);
}

/// rust-only: #1146: setAwakeTimeout uses monotonic elapsed time across a wall-clock step
#[test]
fn uses_monotonic_elapsed_time_across_a_wall_clock_step() {
    let bench = Bench::default();
    let _timeout = bench.clocked(30_000);
    bench.fire(10 * 60_000, 15_000);
    assert_eq!(bench.fired(), 0);
    assert_eq!(bench.live().len(), 1);
    bench.fire(15_000, 15_000);
    assert_eq!(bench.fired(), 1);
}

/// rust-only: #1146: setAwakeTimeout cancel stops re-arming and prevents callback execution
#[test]
fn cancel_stops_re_arming_and_prevents_callback_execution() {
    let bench = Bench::default();
    let timeout = bench.clocked(45_000);
    bench.fire(15_000, 15_000);
    timeout.cancel();
    assert!(bench.live().is_empty());
    assert_eq!(bench.fired(), 0);
}
