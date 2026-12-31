//! port-of: main/services/bot-runtime/bot-run-watchdog.test.ts

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_run_watchdog::{
    BOT_RUN_STALL_MS, BOT_RUN_WATCHDOG_INTERVAL_MS, BotRunWatchdog, BotRunWatchdogDependencies, BotStallStopResult,
    BotWatchdogRunKind, WatchdogIntervalHandle, create_bot_run_stalls, create_bot_run_watchdog, stop_bot_run_for_stall,
};
use aiden_bot_runtime::bot_session_service::BotStopOutcome;

struct NoopHandle;
impl WatchdogIntervalHandle for NoopHandle {
    fn cancel(&self) {}
}

/// A watchdog over the Bots in `running` that counts its intervals in `armed`, minus the cancelled ones.
#[derive(Default)]
struct Bench {
    now: Arc<AtomicI64>,
    progress: Arc<AtomicI64>,
    running: Arc<Mutex<Vec<&'static str>>>,
    identity: Arc<Mutex<&'static str>>,
    stopped: Arc<Mutex<Vec<String>>>,
    armed: Arc<Mutex<(usize, usize)>>,
}

struct CountedHandle(Arc<Mutex<(usize, usize)>>);
impl WatchdogIntervalHandle for CountedHandle {
    fn cancel(&self) {
        self.0.lock().unwrap().1 += 1;
    }
}

impl Bench {
    fn watchdog(&self, result: BotStallStopResult) -> Arc<BotRunWatchdog> {
        let (now, progress, running) = (Arc::clone(&self.now), Arc::clone(&self.progress), Arc::clone(&self.running));
        let (identity, stopped, armed) =
            (Arc::clone(&self.identity), Arc::clone(&self.stopped), Arc::clone(&self.armed));
        create_bot_run_watchdog(BotRunWatchdogDependencies {
            running: Arc::new(move || running.lock().unwrap().iter().map(|id| (*id).to_owned()).collect()),
            last_progress_at: Arc::new(move |_| Some(progress.load(Ordering::SeqCst))),
            run_kind: Arc::new(|_| Some(BotWatchdogRunKind::Routine)),
            is_waiting_on_person: Arc::new(|_| false),
            is_waiting_on_usage_limit: None,
            run_identity: Some(Arc::new(move |_| Some((*identity.lock().unwrap()).to_owned()))),
            stop_for_stall: Arc::new(move |bot_id| {
                stopped.lock().unwrap().push(bot_id);
                Box::pin(async move { Ok(result) })
            }),
            now: Arc::new(move || now.load(Ordering::SeqCst)),
            set_interval: Arc::new(move |_, _| {
                armed.lock().unwrap().0 += 1;
                Box::new(CountedHandle(Arc::clone(&armed)))
            }),
            on_error: None,
        })
    }
}

struct Setup {
    watchdog: Arc<BotRunWatchdog>,
    stopped: Arc<Mutex<Vec<String>>>,
    now: Arc<AtomicI64>,
    progress: Arc<AtomicI64>,
    limited: Arc<AtomicBool>,
}

impl Setup {
    fn new(kind: BotWatchdogRunKind, waiting: bool) -> Self {
        let now = Arc::new(AtomicI64::new(0));
        let progress = Arc::new(AtomicI64::new(0));
        let waiting_flag = Arc::new(AtomicBool::new(waiting));
        let limited = Arc::new(AtomicBool::new(false));
        let stopped: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        let now_c = Arc::clone(&now);
        let prog_c = Arc::clone(&progress);
        let wait_c = Arc::clone(&waiting_flag);
        let lim_c = Arc::clone(&limited);
        let stop_c = Arc::clone(&stopped);

        let watchdog = create_bot_run_watchdog(BotRunWatchdogDependencies {
            running: Arc::new(|| vec!["bot-1".to_owned()]),
            last_progress_at: Arc::new(move |_| Some(prog_c.load(Ordering::SeqCst))),
            run_kind: Arc::new(move |_| Some(kind)),
            is_waiting_on_person: Arc::new(move |_| wait_c.load(Ordering::SeqCst)),
            is_waiting_on_usage_limit: Some(Arc::new(move |_| lim_c.load(Ordering::SeqCst))),
            run_identity: None,
            stop_for_stall: Arc::new(move |bot_id| {
                let stop_c = Arc::clone(&stop_c);
                Box::pin(async move {
                    stop_c.lock().unwrap().push(bot_id);
                    Ok(BotStallStopResult::Stopped)
                })
            }),
            now: Arc::new(move || now_c.load(Ordering::SeqCst)),
            set_interval: Arc::new(|_, _| Box::new(NoopHandle)),
            on_error: None,
        });
        Self { watchdog, stopped, now, progress, limited }
    }

    fn at(&self, v: i64) {
        self.now.store(v, Ordering::SeqCst);
    }

    async fn advance(&self, value: i64) {
        let step = BOT_RUN_WATCHDOG_INTERVAL_MS as i64;
        while self.now.load(Ordering::SeqCst) + step < value {
            self.now.fetch_add(step, Ordering::SeqCst);
            self.watchdog.check().await;
        }
        self.now.store(value, Ordering::SeqCst);
    }

    fn progress_at(&self, v: i64) {
        self.progress.store(v, Ordering::SeqCst);
    }

    fn set_limited(&self, v: bool) {
        self.limited.store(v, Ordering::SeqCst);
    }
}

/// ts: stops a routine run after 10 minutes without progress
#[tokio::test]
async fn stops_a_routine_run_after_10_minutes_without_progress() {
    let h = Setup::new(BotWatchdogRunKind::Routine, false);
    h.advance(BOT_RUN_STALL_MS - 1).await;
    h.watchdog.check().await;
    assert!(h.stopped.lock().unwrap().is_empty());
    h.at(BOT_RUN_STALL_MS);
    h.watchdog.check().await;
    assert_eq!(*h.stopped.lock().unwrap(), vec!["bot-1"]);
}

/// ts: never stops a run that waits on the person
#[tokio::test]
async fn never_stops_a_run_that_waits_on_the_person() {
    let h = Setup::new(BotWatchdogRunKind::Routine, true);
    h.at(5 * BOT_RUN_STALL_MS);
    h.watchdog.check().await;
    assert!(h.stopped.lock().unwrap().is_empty());
}

/// ts: a run waiting out a usage limit is not stopped, and gets a full window once it clears
#[tokio::test]
async fn a_run_waiting_out_a_usage_limit_is_not_stopped_and_gets_a_full_window_once_it_clears() {
    let h = Setup::new(BotWatchdogRunKind::Routine, false);
    h.set_limited(true);
    for minute in 1..=30 {
        h.at(minute * 60_000);
        h.watchdog.check().await;
    }
    h.set_limited(false);
    h.advance(30 * 60_000 + BOT_RUN_STALL_MS - 1).await;
    h.watchdog.check().await;
    assert!(h.stopped.lock().unwrap().is_empty());
    h.at(30 * 60_000 + BOT_RUN_STALL_MS);
    h.watchdog.check().await;
    assert_eq!(*h.stopped.lock().unwrap(), vec!["bot-1"]);
}

/// ts: a run the person started is never stopped, however long it is quiet
#[tokio::test]
async fn a_run_the_person_started_is_never_stopped_however_long_it_is_quiet() {
    let h = Setup::new(BotWatchdogRunKind::Attended, false);
    h.advance(10 * BOT_RUN_STALL_MS).await;
    h.watchdog.check().await;
    assert!(h.stopped.lock().unwrap().is_empty());
}

/// ts: a snooze gives the run another full window
#[tokio::test]
async fn a_snooze_gives_the_run_another_full_window() {
    let h = Setup::new(BotWatchdogRunKind::Routine, false);
    h.advance(BOT_RUN_STALL_MS - 1_000).await;
    h.watchdog.snooze("bot-1");
    h.advance(2 * BOT_RUN_STALL_MS - 1_001).await;
    h.watchdog.check().await;
    assert!(h.stopped.lock().unwrap().is_empty());
    h.at(2 * BOT_RUN_STALL_MS - 1_000);
    h.watchdog.check().await;
    assert_eq!(*h.stopped.lock().unwrap(), vec!["bot-1"]);
}

/// ts: progress resets the timer
#[tokio::test]
async fn progress_resets_the_timer() {
    let h = Setup::new(BotWatchdogRunKind::Routine, false);
    h.progress_at(8 * 60_000);
    h.advance(BOT_RUN_STALL_MS + 60_000).await;
    h.watchdog.check().await;
    assert!(h.stopped.lock().unwrap().is_empty());
}

/// ts: a stall mark is scoped to (botId, submissionId) and consumed once
/// rust-only: a case main had until v0.75.0, "a stall mark is consumed once"
///
/// #1145 also scopes it: a stall mark is scoped to (botId, submissionId) and consumed once
#[tokio::test]
async fn a_stall_mark_is_scoped_to_bot_and_submission_and_consumed_once() {
    let stalls = create_bot_run_stalls();
    stalls.mark("bot-1", "sub-1");
    assert!(!stalls.consume("bot-1", "sub-2").await, "another submission does not take the mark");
    assert!(!stalls.consume("bot-2", "sub-1").await, "another Bot does not take the mark");
    assert!(stalls.consume("bot-1", "sub-1").await);
    assert!(!stalls.consume("bot-1", "sub-1").await, "a taken mark cannot be used again");
}

/// ts: a stall stop keeps its mark only when it stopped the exact submission
#[tokio::test]
async fn a_stall_stop_keeps_its_mark_only_when_it_stopped_the_exact_submission() {
    let stalls = create_bot_run_stalls();
    for (outcome, result, marked) in [
        (BotStopOutcome::Stopped, BotStallStopResult::Stopped, true),
        (BotStopOutcome::NotRunning, BotStallStopResult::Skipped, false),
        (BotStopOutcome::SubmissionMismatch, BotStallStopResult::Skipped, false),
        (BotStopOutcome::Uncertain, BotStallStopResult::Skipped, false),
        (BotStopOutcome::MixedInputs, BotStallStopResult::MixedInputs, false),
    ] {
        let stop = async { Ok(outcome) };
        assert_eq!(stop_bot_run_for_stall("bot-1", "sub-1", &stalls, stop).await, Ok(result));
        assert_eq!(stalls.consume("bot-1", "sub-1").await, marked, "{outcome:?}");
    }
    let failing = async { Err("stop failed".to_owned()) };
    let failed = stop_bot_run_for_stall("bot-1", "sub-1", &stalls, failing).await;
    assert_eq!(failed, Err("stop failed".to_owned()));
    assert!(!stalls.consume("bot-1", "sub-1").await, "a failed stop clears its mark");
}

/// ts: a pending stall mark settles false when the person wins the stop race
#[tokio::test]
async fn a_pending_stall_mark_settles_false_when_the_person_wins_the_stop_race() {
    let stalls = create_bot_run_stalls();
    let (decide, decided) = tokio::sync::oneshot::channel();
    let stop = async { Ok(decided.await.unwrap()) };
    let asked = AtomicUsize::new(0);
    let routine = async {
        asked.fetch_add(1, Ordering::SeqCst);
        stalls.consume("bot-1", "sub-1").await
    };
    let person = async {
        assert_eq!(asked.load(Ordering::SeqCst), 1, "the routine asks while the stop is undecided");
        decide.send(BotStopOutcome::NotRunning).unwrap();
    };
    let (stopping, consumed, ()) =
        tokio::join!(biased; stop_bot_run_for_stall("bot-1", "sub-1", &stalls, stop), routine, person);
    assert!(!consumed, "the interrupted routine waits for the stop's outcome");
    assert_eq!(stopping, Ok(BotStallStopResult::Skipped));
}

/// rust-only: a stop that is dropped before it is decided never leaves the routine waiting
#[tokio::test]
async fn an_abandoned_stall_stop_answers_the_waiting_routine() {
    let stalls = create_bot_run_stalls();
    {
        let mut stopping = Box::pin(stop_bot_run_for_stall("bot-1", "sub-1", &stalls, std::future::pending()));
        assert!(poll_once(stopping.as_mut()).await.is_none());
    }
    assert!(!stalls.consume("bot-1", "sub-1").await);
}

/// Poll once.
async fn poll_once<T>(mut future: std::pin::Pin<&mut impl Future<Output = T>>) -> Option<T> {
    std::future::poll_fn(|cx| {
        std::task::Poll::Ready(match future.as_mut().poll(cx) {
            std::task::Poll::Ready(value) => Some(value),
            std::task::Poll::Pending => None,
        })
    })
    .await
}

/// ts: a refused stall stop is not retried for the same run, but a newer run is checked again
#[tokio::test]
async fn a_refused_stall_stop_is_not_retried_for_the_same_run_but_a_newer_run_is_checked_again() {
    let bench = Bench::default();
    *bench.running.lock().unwrap() = vec!["bot-1"];
    *bench.identity.lock().unwrap() = "sub-1";
    let watchdog = bench.watchdog(BotStallStopResult::MixedInputs);
    let minutes = async |count: i64| {
        for _ in 0..count {
            bench.now.fetch_add(BOT_RUN_WATCHDOG_INTERVAL_MS as i64, Ordering::SeqCst);
            watchdog.check().await;
        }
    };
    minutes(40).await;
    assert_eq!(*bench.stopped.lock().unwrap(), ["bot-1"], "the same refused run is not stopped again");
    *bench.identity.lock().unwrap() = "sub-2";
    bench.progress.store(bench.now.load(Ordering::SeqCst), Ordering::SeqCst);
    minutes(11).await;
    assert_eq!(*bench.stopped.lock().unwrap(), ["bot-1", "bot-1"], "a new run can be checked again");
}

/// ts: time asleep is not a stall: a run gets a fresh window when the computer wakes
#[tokio::test]
async fn time_asleep_is_not_a_stall_a_run_gets_a_fresh_window_when_the_computer_wakes() {
    let routine = Setup::new(BotWatchdogRunKind::Routine, false);
    routine.at(15 * 60_000);
    routine.watchdog.resume();
    routine.watchdog.check().await;
    assert!(routine.stopped.lock().unwrap().is_empty());

    routine.advance(15 * 60_000 + BOT_RUN_STALL_MS).await;
    routine.watchdog.check().await;
    assert_eq!(*routine.stopped.lock().unwrap(), vec!["bot-1"]);
}

/// ts: a long gap between checks counts as sleep even when the system reports no wake
#[tokio::test]
async fn a_long_gap_between_checks_counts_as_sleep_even_when_the_system_reports_no_wake() {
    let routine = Setup::new(BotWatchdogRunKind::Routine, false);
    routine.advance(3 * 60_000).await;
    routine.watchdog.check().await;
    routine.at(18 * 60_000);
    routine.watchdog.check().await;
    assert!(routine.stopped.lock().unwrap().is_empty());

    routine.advance(18 * 60_000 + BOT_RUN_STALL_MS - 1).await;
    routine.watchdog.check().await;
    assert!(routine.stopped.lock().unwrap().is_empty());
    routine.at(18 * 60_000 + BOT_RUN_STALL_MS);
    routine.watchdog.check().await;
    assert_eq!(*routine.stopped.lock().unwrap(), vec!["bot-1"]);
}

/// ts: a late check within the two-interval sleep gap is not mistaken for a wake
#[tokio::test]
async fn a_late_check_within_the_two_interval_sleep_gap_is_not_mistaken_for_a_wake() {
    let h = Setup::new(BotWatchdogRunKind::Routine, false);
    for at in [60_000, 179_000, 298_000, 417_000, 536_000, BOT_RUN_STALL_MS] {
        h.at(at);
        h.watchdog.check().await;
    }
    assert_eq!(*h.stopped.lock().unwrap(), ["bot-1"]);
}

/// ts: watchdog arms setInterval only while runs are active and resets sleep tracking on disarm
#[tokio::test]
async fn the_interval_runs_only_while_a_bot_does_and_forgets_the_last_check_when_it_stops() {
    let bench = Bench::default();
    let watchdog = bench.watchdog(BotStallStopResult::Stopped);
    assert_eq!(*bench.armed.lock().unwrap(), (0, 0), "an idle watchdog has no interval");
    *bench.running.lock().unwrap() = vec!["bot-1"];
    watchdog.note_run_started();
    watchdog.note_run_started();
    assert_eq!(*bench.armed.lock().unwrap(), (1, 0));
    bench.now.store(1_000, Ordering::SeqCst);
    watchdog.check().await;
    bench.running.lock().unwrap().clear();
    watchdog.note_run_ended();
    assert_eq!(*bench.armed.lock().unwrap(), (1, 1));

    // Hours without a run are not a sleep the next run's first check should notice.
    let later = 12 * 60 * 60_000;
    bench.now.store(later, Ordering::SeqCst);
    bench.progress.store(later - BOT_RUN_STALL_MS - 1_000, Ordering::SeqCst);
    *bench.running.lock().unwrap() = vec!["bot-2"];
    watchdog.note_run_started();
    assert_eq!(*bench.armed.lock().unwrap(), (2, 1));
    watchdog.check().await;
    assert_eq!(*bench.stopped.lock().unwrap(), ["bot-2"]);
    watchdog.dispose();
    watchdog.note_run_started();
    assert_eq!(*bench.armed.lock().unwrap(), (2, 2), "a disposed watchdog stays off");
}

/// ts: sleep before the first 60-second tick triggers resume without powerMonitor and does not stopForStall
#[tokio::test]
async fn sleep_before_the_first_tick_gives_a_fresh_window_without_a_wake_event() {
    let routine = Setup::new(BotWatchdogRunKind::Routine, false);
    routine.at(15 * 60_000);
    routine.watchdog.check().await;
    assert!(routine.stopped.lock().unwrap().is_empty(), "sleep before the first check is not a stall");
    routine.advance(15 * 60_000 + BOT_RUN_STALL_MS - 1).await;
    routine.watchdog.check().await;
    assert!(routine.stopped.lock().unwrap().is_empty());
    routine.at(15 * 60_000 + BOT_RUN_STALL_MS);
    routine.watchdog.check().await;
    assert_eq!(*routine.stopped.lock().unwrap(), ["bot-1"]);
}
