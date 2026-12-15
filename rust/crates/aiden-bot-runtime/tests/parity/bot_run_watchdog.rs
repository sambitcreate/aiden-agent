//! port-of: main/services/bot-runtime/bot-run-watchdog.test.ts

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_run_watchdog::{
    BOT_RUN_STALL_MS, BOT_RUN_WATCHDOG_INTERVAL_MS, BotRunWatchdog, BotRunWatchdogDependencies, BotWatchdogRunKind,
    WatchdogIntervalHandle, create_bot_run_stalls, create_bot_run_watchdog,
};

struct NoopHandle;
impl WatchdogIntervalHandle for NoopHandle {
    fn cancel(&self) {}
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
            stop_for_stall: Arc::new(move |bot_id| {
                let stop_c = Arc::clone(&stop_c);
                Box::pin(async move {
                    stop_c.lock().unwrap().push(bot_id);
                    Ok(())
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
    h.at(BOT_RUN_STALL_MS - 1);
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
    h.at(BOT_RUN_STALL_MS - 1_000);
    h.watchdog.snooze("bot-1");
    h.at(2 * BOT_RUN_STALL_MS - 1_001);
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
    h.at(BOT_RUN_STALL_MS + 60_000);
    h.watchdog.check().await;
    assert!(h.stopped.lock().unwrap().is_empty());
}

/// ts: a stall mark is consumed once
#[test]
fn a_stall_mark_is_consumed_once() {
    let stalls = create_bot_run_stalls();
    stalls.mark("bot-1");
    assert!(stalls.consume("bot-1"));
    assert!(!stalls.consume("bot-1"));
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
