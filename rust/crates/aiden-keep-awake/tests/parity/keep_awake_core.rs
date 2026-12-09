//! port-of: main/services/keep-awake/keep-awake-core.test.ts

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_keep_awake::{
    KEEP_AWAKE_GRACE_MS, KEEP_AWAKE_IDLE_CAP_SECONDS, KEEP_AWAKE_IDLE_POLL_MS, KeepAwakeBlocker, KeepAwakeClock,
    KeepAwakeController, KeepAwakeInput, KeepAwakeOptions, KeepAwakeReading, KeepAwakeReason, KeepAwakeReasonKind,
    KeepAwakeStatus,
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct ClockState {
    now: i64,
    next: u64,
    timers: BTreeMap<u64, Timer>,
}

type Timer = (i64, Box<dyn FnOnce() + Send>);

/// A fake clock whose timers run only when the test advances time.
struct FakeClock {
    state: Mutex<ClockState>,
}

impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new(ClockState { now: 1_000_000, next: 1, timers: BTreeMap::new() }) })
    }

    fn now(&self) -> i64 {
        lock(&self.state).now
    }

    fn pending(&self) -> usize {
        lock(&self.state).timers.len()
    }

    fn advance(&self, ms: i64) {
        let end = self.now() + ms;
        loop {
            let due = {
                let state = lock(&self.state);
                state.timers.iter().filter(|(_, (at, _))| *at <= end).min_by_key(|(_, (at, _))| *at).map(|(id, _)| *id)
            };
            let Some(id) = due else { break };
            let (at, callback) = {
                let mut state = lock(&self.state);
                let (at, callback) = state.timers.remove(&id).unwrap();
                state.now = at;
                (at, callback)
            };
            let _ = at;
            callback();
        }
        lock(&self.state).now = end;
    }
}

impl KeepAwakeClock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.now()
    }

    fn set_timeout(&self, callback: Box<dyn FnOnce() + Send>, ms: i64) -> u64 {
        let mut state = lock(&self.state);
        let id = state.next;
        state.next += 1;
        let at = state.now + ms;
        state.timers.insert(id, (at, callback));
        id
    }

    fn clear_timeout(&self, id: u64) {
        lock(&self.state).timers.remove(&id);
    }
}

#[derive(Default)]
struct BlockerState {
    started: usize,
    stopped: usize,
    active: BTreeSet<u64>,
    next: u64,
    fail_start: bool,
    fail_stop: bool,
}

struct SharedBlocker(Arc<Mutex<BlockerState>>);

impl KeepAwakeBlocker for SharedBlocker {
    fn start(&mut self) -> Result<u64, String> {
        let mut state = lock(&self.0);
        if state.fail_start {
            return Err("start failed".to_owned());
        }
        state.next += 1;
        state.started += 1;
        let id = state.next;
        state.active.insert(id);
        Ok(id)
    }

    fn stop(&mut self, handle: u64) -> Result<(), String> {
        let mut state = lock(&self.0);
        state.stopped += 1;
        state.active.remove(&handle);
        if state.fail_stop { Err("stop failed".to_owned()) } else { Ok(()) }
    }
}

struct ReasonsInput(Arc<Mutex<Vec<KeepAwakeReason>>>);

impl KeepAwakeInput for ReasonsInput {
    fn read(&self, _now: i64) -> KeepAwakeReading {
        KeepAwakeReading::reasons(lock(&self.0).clone())
    }
}

struct Harness {
    clock: Arc<FakeClock>,
    blocker: Arc<Mutex<BlockerState>>,
    controller: KeepAwakeController,
    statuses: Arc<Mutex<Vec<KeepAwakeStatus>>>,
    reasons: Arc<Mutex<Vec<KeepAwakeReason>>>,
    idle: Arc<Mutex<f64>>,
}

fn harness(enabled: Option<bool>) -> Harness {
    let clock = FakeClock::new();
    let blocker = Arc::new(Mutex::new(BlockerState::default()));
    let idle = Arc::new(Mutex::new(0.0_f64));
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let reported = Arc::clone(&statuses);
    let idle_source = {
        let idle = Arc::clone(&idle);
        Arc::new(move || *lock(&idle))
    };
    let controller = KeepAwakeController::new(KeepAwakeOptions {
        blocker: Box::new(SharedBlocker(Arc::clone(&blocker))),
        clock: Arc::clone(&clock) as Arc<dyn KeepAwakeClock>,
        idle_seconds: idle_source,
        enabled: enabled.unwrap_or(true),
        on_status: Some(Arc::new(move |status: &KeepAwakeStatus| lock(&reported).push(status.clone()))),
        on_error: None,
    });
    let reasons = Arc::new(Mutex::new(Vec::new()));
    drop(controller.add_input(Arc::new(ReasonsInput(Arc::clone(&reasons)))));
    Harness { clock, blocker, controller, statuses, reasons, idle }
}

impl Harness {
    fn active(&self) -> usize {
        lock(&self.blocker).active.len()
    }

    fn started(&self) -> usize {
        lock(&self.blocker).started
    }

    fn stopped(&self) -> usize {
        lock(&self.blocker).stopped
    }

    fn set_idle(&self, seconds: f64) {
        *lock(&self.idle) = seconds;
    }

    fn set(&self, reasons: Vec<KeepAwakeReason>) {
        *lock(&self.reasons) = reasons;
        self.controller.update();
    }
}

fn chat(id: &str) -> KeepAwakeReason {
    KeepAwakeReason::new(KeepAwakeReasonKind::Chat, id)
}

/// ts: one hold covers back-to-back runs, and the hold ends a minute after the last one
#[test]
fn one_hold_covers_back_to_back_runs_and_ends_a_minute_after_the_last() {
    let h = harness(None);
    assert_eq!(h.active(), 0, "nothing holds while nothing works");
    h.set(vec![chat("a")]);
    assert_eq!(h.active(), 1);
    h.set(vec![]);
    h.clock.advance(KEEP_AWAKE_GRACE_MS - 1);
    assert_eq!(h.active(), 1, "the hold survives the gap between runs");
    h.set(vec![chat("b")]);
    h.set(vec![]);
    h.clock.advance(KEEP_AWAKE_GRACE_MS - 1);
    assert_eq!(h.active(), 1);
    h.clock.advance(1);
    assert_eq!(h.active(), 0);
    assert_eq!(h.started(), 1, "back-to-back runs shared one blocker");
    assert_eq!(lock(&h.statuses).last().map(|status| status.holding), Some(false));
}

/// ts: flapping inside the grace never restarts the hold or the grace
#[test]
fn flapping_inside_the_grace_never_restarts_the_hold_or_the_grace() {
    let h = harness(None);
    h.set(vec![chat("a")]);
    for _ in 0..5 {
        h.set(vec![]);
        h.clock.advance(10_000);
        h.set(vec![chat("a")]);
    }
    assert_eq!(h.started(), 1);
    assert_eq!(h.stopped(), 0);
    // The grace starts over from the last end, not the first.
    h.set(vec![]);
    h.clock.advance(KEEP_AWAKE_GRACE_MS - 1);
    assert_eq!(h.active(), 1);
    h.clock.advance(1);
    assert_eq!(h.active(), 0);
}

/// ts: turning the switch off lets go at once, even mid-grace, and on again holds again
#[test]
fn turning_the_switch_off_lets_go_at_once_and_on_again_holds_again() {
    let h = harness(None);
    h.set(vec![chat("a")]);
    h.controller.set_enabled(false);
    assert_eq!(h.active(), 0, "off releases without waiting for the grace");
    assert_eq!(
        h.controller.status(),
        KeepAwakeStatus {
            supported: true,
            enabled: false,
            holding: false,
            paused_while_idle: false,
            counts: BTreeMap::new(),
        }
    );
    h.controller.set_enabled(true);
    assert_eq!(h.active(), 1);

    h.set(vec![]);
    h.controller.set_enabled(false);
    assert_eq!(h.active(), 0);
    assert_eq!(h.clock.pending(), 0, "no grace or idle timer is left behind");
}

/// ts: a switch that starts off never holds
#[test]
fn a_switch_that_starts_off_never_holds() {
    let h = harness(Some(false));
    h.set(vec![chat("a"), KeepAwakeReason::new(KeepAwakeReasonKind::Job, "job_1")]);
    assert_eq!(h.started(), 0);
}

/// ts: after 4 hours of idle time the hold lets go until someone comes back
#[test]
fn after_four_hours_of_idle_time_the_hold_lets_go_until_someone_comes_back() {
    let h = harness(None);
    h.set(vec![chat("a")]);
    h.set_idle(KEEP_AWAKE_IDLE_CAP_SECONDS as f64 - 30.0);
    h.clock.advance(KEEP_AWAKE_IDLE_POLL_MS);
    assert_eq!(h.active(), 1);
    h.set_idle(KEEP_AWAKE_IDLE_CAP_SECONDS as f64);
    h.clock.advance(KEEP_AWAKE_IDLE_POLL_MS);
    assert_eq!(h.active(), 0, "idle past the cap releases without a grace");
    assert!(h.controller.status().paused_while_idle);
    assert!(h.controller.status().counts.is_empty());

    h.set_idle(5.0);
    h.clock.advance(KEEP_AWAKE_IDLE_POLL_MS);
    assert_eq!(h.active(), 1, "the person came back while work still runs");
    assert!(!h.controller.status().paused_while_idle);
}

/// ts: idle time is only watched while something wants the computer awake
#[test]
fn idle_time_is_only_watched_while_something_wants_the_computer_awake() {
    let h = harness(None);
    h.set(vec![chat("a")]);
    h.set(vec![]);
    h.clock.advance(KEEP_AWAKE_GRACE_MS);
    assert_eq!(h.clock.pending(), 0);
}

/// ts: status counts distinct things of each kind
#[test]
fn status_counts_distinct_things_of_each_kind() {
    let h = harness(None);
    h.set(vec![chat("a"), chat("a"), chat("b"), KeepAwakeReason::new(KeepAwakeReasonKind::Job, "job_1")]);
    let counts = h.controller.status().counts;
    assert_eq!(counts.get("chat").copied(), Some(2));
    assert_eq!(counts.get("job").copied(), Some(1));
    let last = lock(&h.statuses).last().cloned().expect("a published status");
    assert_eq!(last.counts.get("chat").copied(), Some(2));
    assert_eq!(last.counts.get("job").copied(), Some(1));
}

/// ts: an input's recheck time re-reads it with no event, and a broken input holds nothing
#[test]
fn an_inputs_recheck_time_re_reads_it_and_a_broken_input_holds_nothing() {
    let h = harness(None);
    let soon = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let due_at = h.clock.now() + 5 * 60_000;
    struct RecheckInput {
        soon: Arc<std::sync::atomic::AtomicBool>,
        due_at: i64,
    }
    impl KeepAwakeInput for RecheckInput {
        fn read(&self, now: i64) -> KeepAwakeReading {
            if now >= self.due_at {
                self.soon.store(true, std::sync::atomic::Ordering::SeqCst);
                KeepAwakeReading::reasons(vec![KeepAwakeReason::new(KeepAwakeReasonKind::UsageLimit, "chat:a")])
            } else {
                KeepAwakeReading::rechecking(Vec::new(), self.due_at)
            }
        }
    }
    drop(h.controller.add_input(Arc::new(RecheckInput { soon: Arc::clone(&soon), due_at })));
    struct BrokenInput;
    impl KeepAwakeInput for BrokenInput {
        fn read(&self, _now: i64) -> KeepAwakeReading {
            panic!("broken");
        }
    }
    drop(h.controller.add_input(Arc::new(BrokenInput)));
    assert_eq!(h.active(), 0);
    h.clock.advance(5 * 60_000);
    assert!(soon.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(h.active(), 1);
}

/// ts: disposing releases the hold and ignores later changes
#[test]
fn disposing_releases_the_hold_and_ignores_later_changes() {
    let h = harness(None);
    h.set(vec![chat("a")]);
    h.controller.dispose();
    assert_eq!(h.active(), 0);
    h.set(vec![chat("b")]);
    assert_eq!(h.active(), 0);
    assert_eq!(h.clock.pending(), 0);
}

/// ts: after 4 idle hours a due check-back or wake-up still holds; other work lets go
#[test]
fn after_four_idle_hours_a_due_check_back_or_wake_up_still_holds() {
    let h = harness(None);
    h.set_idle(KEEP_AWAKE_IDLE_CAP_SECONDS as f64);
    h.set(vec![chat("a")]);
    assert_eq!(h.active(), 0, "a chat's work lets go when nobody is around");
    for kind in [KeepAwakeReasonKind::CheckBack, KeepAwakeReasonKind::WakeUp] {
        h.set(vec![chat("a"), KeepAwakeReason::new(kind, format!("{}:1", kind.as_str()))]);
        assert_eq!(h.active(), 1, "a {} due soon keeps the unattended computer awake", kind.as_str());
        assert!(!h.controller.status().paused_while_idle);
        h.set(vec![chat("a")]);
        assert_eq!(h.active(), 0);
    }
}

/// ts: a recheck time far ahead (or behind a clock jump) waits at most an hour, never firing at once
#[test]
fn a_recheck_time_far_ahead_waits_at_most_an_hour() {
    let clock = FakeClock::new();
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&reads);
    let controller = KeepAwakeController::new(KeepAwakeOptions {
        blocker: Box::new(SharedBlocker(Arc::new(Mutex::new(BlockerState::default())))),
        clock: Arc::clone(&clock) as Arc<dyn KeepAwakeClock>,
        idle_seconds: Arc::new(|| 0.0),
        enabled: true,
        on_status: None,
        on_error: None,
    });
    struct FarInput {
        reads: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl KeepAwakeInput for FarInput {
        fn read(&self, now: i64) -> KeepAwakeReading {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            KeepAwakeReading::rechecking(Vec::new(), now + 40 * 24 * 60 * 60_000)
        }
    }
    drop(controller.add_input(Arc::new(FarInput { reads: counter })));
    let after_add = reads.load(std::sync::atomic::Ordering::SeqCst);
    clock.advance(59 * 60_000);
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), after_add, "no re-read inside the hour");
    clock.advance(60_000);
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), after_add + 1, "one hourly re-read");
    controller.dispose();
}

/// ts: removing an input starts the grace period, releases after grace, and is idempotent
#[test]
fn removing_an_input_starts_the_grace_period_and_releases_after_grace() {
    let clock = FakeClock::new();
    let state = Arc::new(Mutex::new(BlockerState::default()));
    let controller = KeepAwakeController::new(KeepAwakeOptions {
        blocker: Box::new(SharedBlocker(Arc::clone(&state))),
        clock: Arc::clone(&clock) as Arc<dyn KeepAwakeClock>,
        idle_seconds: Arc::new(|| 0.0),
        enabled: true,
        on_status: None,
        on_error: None,
    });
    struct AlwaysChat;
    impl KeepAwakeInput for AlwaysChat {
        fn read(&self, _now: i64) -> KeepAwakeReading {
            KeepAwakeReading::reasons(vec![chat("a")])
        }
    }
    let handle = controller.add_input(Arc::new(AlwaysChat));
    assert_eq!(lock(&state).active.len(), 1);
    handle.remove();
    assert_eq!(lock(&state).active.len(), 1, "removing the last active input still honors grace");
    clock.advance(KEEP_AWAKE_GRACE_MS - 1);
    assert_eq!(lock(&state).active.len(), 1);
    // A second removal is a safe no-op and does not reset grace.
    handle.remove();
    clock.advance(1);
    assert_eq!(lock(&state).active.len(), 0);
    assert_eq!(clock.pending(), 0);
}

/// ts: a past recheckAt waits at least a second rather than spinning, and grace is not reset by idle rechecks
#[test]
fn a_past_recheck_waits_at_least_a_second_and_grace_is_not_reset() {
    let clock = FakeClock::new();
    let reads = Arc::new(Mutex::new(0_usize));
    let reasons = Arc::new(Mutex::new(vec![chat("a")]));
    let recheck_at = Arc::new(Mutex::new(None::<i64>));
    let state = Arc::new(Mutex::new(BlockerState::default()));
    let controller = KeepAwakeController::new(KeepAwakeOptions {
        blocker: Box::new(SharedBlocker(Arc::clone(&state))),
        clock: Arc::clone(&clock) as Arc<dyn KeepAwakeClock>,
        idle_seconds: Arc::new(|| 0.0),
        enabled: true,
        on_status: None,
        on_error: None,
    });
    struct PastInput {
        reads: Arc<Mutex<usize>>,
        reasons: Arc<Mutex<Vec<KeepAwakeReason>>>,
        recheck_at: Arc<Mutex<Option<i64>>>,
    }
    impl KeepAwakeInput for PastInput {
        fn read(&self, _now: i64) -> KeepAwakeReading {
            *lock(&self.reads) += 1;
            let reasons = lock(&self.reasons).clone();
            match *lock(&self.recheck_at) {
                Some(at) => KeepAwakeReading::rechecking(reasons, at),
                None => KeepAwakeReading::reasons(reasons),
            }
        }
    }
    drop(controller.add_input(Arc::new(PastInput {
        reads: Arc::clone(&reads),
        reasons: Arc::clone(&reasons),
        recheck_at: Arc::clone(&recheck_at),
    })));
    // Enter grace with a past recheckAt (already due).
    *lock(&reasons) = Vec::new();
    *lock(&recheck_at) = Some(clock.now() - 5_000);
    controller.update();
    let after_update = *lock(&reads);
    clock.advance(999);
    assert_eq!(*lock(&reads), after_update, "past recheckAt is floored to 1,000 ms");
    clock.advance(1);
    assert_eq!(*lock(&reads), after_update + 1, "fires once after the 1,000 ms floor");
    *lock(&recheck_at) = None;
    // Grace still ends at KEEP_AWAKE_GRACE_MS from when work ended, not from the recheck.
    clock.advance(KEEP_AWAKE_GRACE_MS - 1_001);
    assert_eq!(lock(&state).active.len(), 1);
    clock.advance(1);
    assert_eq!(lock(&state).active.len(), 0);
    assert_eq!(clock.pending(), 0);
}

/// ts: pausedWhileIdle clears cleanly without grace when work ends, and mid-grace idle-capped work releases at once
#[test]
fn paused_while_idle_clears_without_grace_and_mid_grace_idle_capped_work_releases_at_once() {
    let h = harness(None);
    h.set_idle(KEEP_AWAKE_IDLE_CAP_SECONDS as f64);
    h.set(vec![chat("a")]);
    assert_eq!(h.active(), 0);
    assert!(h.controller.status().paused_while_idle);

    // All work ends while pausedWhileIdle: no grace timer or idle timer remains.
    h.set(vec![]);
    assert!(!h.controller.status().paused_while_idle);
    assert_eq!(h.clock.pending(), 0);

    // Hold while active, enter grace, then idle past the cap before non-exempt work arrives.
    h.set_idle(0.0);
    h.set(vec![chat("b")]);
    assert_eq!(h.active(), 1);
    h.set(vec![]);
    assert_eq!(h.active(), 1, "in grace");
    h.set_idle(KEEP_AWAKE_IDLE_CAP_SECONDS as f64);
    h.set(vec![chat("c")]);
    assert_eq!(h.active(), 0, "idle-capped work cancels grace and releases immediately");
    assert!(h.controller.status().paused_while_idle);
}

/// ts: blocker, idleSeconds, and onStatus errors are isolated via onError without leaking state
#[test]
fn blocker_idle_and_status_errors_are_isolated_via_on_error() {
    let clock = FakeClock::new();
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let blocker = Arc::new(Mutex::new(BlockerState { fail_start: true, ..BlockerState::default() }));
    let idle_mode = Arc::new(Mutex::new("throw".to_owned()));
    let fail_status = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let reported = Arc::clone(&errors);
    let idle = {
        let idle_mode = Arc::clone(&idle_mode);
        Arc::new(move || match lock(&idle_mode).as_str() {
            "throw" => panic!("idle failed"),
            "nan" => f64::NAN,
            _ => 0.0,
        })
    };
    let status_fail = Arc::clone(&fail_status);
    let controller = KeepAwakeController::new(KeepAwakeOptions {
        blocker: Box::new(SharedBlocker(Arc::clone(&blocker))),
        clock: Arc::clone(&clock) as Arc<dyn KeepAwakeClock>,
        idle_seconds: idle,
        enabled: true,
        on_status: Some(Arc::new(move |_: &KeepAwakeStatus| {
            if status_fail.load(std::sync::atomic::Ordering::SeqCst) {
                panic!("status failed");
            }
        })),
        on_error: Some(Arc::new(move |message: &str| lock(&reported).push(message.to_owned()))),
    });
    let reasons = Arc::new(Mutex::new(vec![chat("a")]));
    drop(controller.add_input(Arc::new(ReasonsInput(Arc::clone(&reasons)))));
    assert!(!controller.status().holding, "failed start leaves holding false");
    assert_eq!(
        *lock(&errors),
        vec!["idle failed".to_owned(), "start failed".to_owned(), "status failed".to_owned()],
        "idleSeconds, start, and onStatus errors are each reported"
    );

    // Non-finite idleSeconds falls back to 0 rather than triggering the idle cap.
    lock(&blocker).fail_start = false;
    fail_status.store(false, std::sync::atomic::Ordering::SeqCst);
    *lock(&idle_mode) = "nan".to_owned();
    controller.update();
    assert!(controller.status().holding);
    assert_eq!(lock(&blocker).active.len(), 1);

    // Failed stop still clears the handle so status reflects release.
    lock(&blocker).fail_stop = true;
    *lock(&idle_mode) = "normal".to_owned();
    *lock(&reasons) = Vec::new();
    controller.set_enabled(false);
    assert!(!controller.status().holding);
    assert_eq!(lock(&blocker).active.len(), 0);
    assert_eq!(
        *lock(&errors),
        vec!["idle failed".to_owned(), "start failed".to_owned(), "status failed".to_owned(), "stop failed".to_owned(),],
        "stop error is also reported"
    );
    controller.dispose();
}
