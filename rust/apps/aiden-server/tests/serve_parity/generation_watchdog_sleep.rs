//! Cases of `packages/cli/tests/parity.test.mjs` that main added in #1146; the TypeScript in this tree does not have
//! them yet, so they carry `rust-only` with main's title until it lands.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::Clock;
use aiden_server::daemon_turns::{
    GENERATION_WATCHDOG_INACTIVITY_MS, GENERATION_WATCHDOG_MAX_DURATION_MS, GenerationWatchdog, WatchdogExpiry,
};

const MINUTE: u64 = 60_000;

/// Tokio's paused time as the awake clock, with time asleep added to the wall clock only.
struct SleepyClock {
    start: tokio::time::Instant,
    asleep_ms: AtomicI64,
    /// Awake milliseconds per 100 the timers were asked for: over 100, every timer fires late.
    pace: u32,
}

impl SleepyClock {
    fn new(pace: u32) -> Arc<Self> {
        Arc::new(Self { start: tokio::time::Instant::now(), asleep_ms: AtomicI64::new(0), pace })
    }

    fn sleep(&self, ms: u64) {
        self.asleep_ms.fetch_add(i64::try_from(ms).unwrap(), Ordering::SeqCst);
    }
}

impl Clock for SleepyClock {
    fn now_ms(&self) -> i64 {
        i64::try_from(self.monotonic().as_millis()).unwrap() + self.asleep_ms.load(Ordering::SeqCst)
    }
    fn monotonic(&self) -> Duration {
        self.start.elapsed() * self.pace / 100
    }
}

type Expired = Arc<Mutex<Vec<WatchdogExpiry>>>;

fn watch(clock: &Arc<SleepyClock>) -> (GenerationWatchdog, Expired) {
    let expired = Expired::default();
    let seen = Arc::clone(&expired);
    let watchdog = GenerationWatchdog::start_with_clock(
        Duration::from_millis(GENERATION_WATCHDOG_INACTIVITY_MS),
        Duration::from_millis(GENERATION_WATCHDOG_MAX_DURATION_MS),
        Arc::clone(clock) as Arc<dyn Clock>,
        move |reason| seen.lock().unwrap().push(reason),
    );
    (watchdog, expired)
}

async fn awake(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// rust-only: #1146: generation watchdog excludes OS sleep from inactivity while sustaining late timers and keeps the six-hour wall-clock backstop
#[tokio::test(start_paused = true)]
async fn excludes_sleep_from_inactivity_and_keeps_the_six_hour_wall_clock_backstop() {
    // Ten minutes asleep use none of the five silent minutes.
    let clock = SleepyClock::new(100);
    let (idle, expired) = watch(&clock);
    awake(2 * MINUTE + 100).await;
    clock.sleep(10 * MINUTE);
    awake(2 * MINUTE + 59_000).await;
    assert!(expired.lock().unwrap().is_empty(), "the three awake minutes left are kept across the sleep");
    awake(1_000).await;
    assert_eq!(*expired.lock().unwrap(), [WatchdogExpiry::Inactive]);
    drop(idle);

    // Every 15 s slice takes 20 s, and still counts.
    let (late, expired) = watch(&SleepyClock::new(134));
    awake(15 * 15_000 - 200).await;
    assert!(expired.lock().unwrap().is_empty());
    awake(400).await;
    assert_eq!(*expired.lock().unwrap(), [WatchdogExpiry::Inactive], "late slices must not stall inactivity");
    drop(late);

    // Eight hours asleep end the run on wake, although nobody was silent for five awake minutes.
    let clock = SleepyClock::new(100);
    let (asleep, expired) = watch(&clock);
    awake(1_000).await;
    clock.sleep(8 * 60 * MINUTE);
    awake(15_000).await;
    assert_eq!(*expired.lock().unwrap(), [WatchdogExpiry::Deadline]);
    drop(asleep);

    // A run that keeps producing events still ends at six hours.
    let (active, expired) = watch(&SleepyClock::new(100));
    for _ in 0..89 {
        awake(4 * MINUTE).await;
        active.record_event("message_update");
    }
    awake(4 * MINUTE - 1_000).await;
    assert!(expired.lock().unwrap().is_empty());
    awake(1_200).await;
    assert_eq!(*expired.lock().unwrap(), [WatchdogExpiry::Deadline]);
}

/// rust-only: a card waiting for the person holds the inactivity limit, and time asleep behind it still counts toward the ceiling
#[tokio::test(start_paused = true)]
async fn a_held_card_still_meets_the_wall_clock_ceiling_after_sleep() {
    let clock = SleepyClock::new(100);
    let (watchdog, expired) = watch(&clock);
    let _card = watchdog.hold();
    awake(30 * MINUTE).await;
    assert!(expired.lock().unwrap().is_empty());
    clock.sleep(6 * 60 * MINUTE);
    awake(15_000).await;
    assert_eq!(*expired.lock().unwrap(), [WatchdogExpiry::Deadline]);
}
