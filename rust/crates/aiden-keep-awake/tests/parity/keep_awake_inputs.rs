//! port-of: main/services/keep-awake/keep-awake-inputs.test.ts

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_keep_awake::{
    KEEP_AWAKE_USAGE_LIMIT_WINDOW_MS, KeepAwakeCheck, KeepAwakeClock, KeepAwakeController, KeepAwakeDue,
    KeepAwakeInput, KeepAwakeJob, KeepAwakeOptions, KeepAwakeReading, KeepAwakeReason, KeepAwakeReasonKind,
    KeepAwakeRun, KeepAwakeUsageLimitWait, background_job_keep_awake_input, done_when_keep_awake_input,
    due_soon_keep_awake_input, host_run_keep_awake_input, usage_limit_keep_awake_input,
};

const NOW: i64 = 5_000_000;

fn minutes(count: i64) -> i64 {
    count * 60_000
}

type Waits = Arc<Mutex<Vec<KeepAwakeUsageLimitWait>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wait(owner_kind: &str, owner_id: &str, next_try_at: i64) -> KeepAwakeUsageLimitWait {
    KeepAwakeUsageLimitWait {
        owner_kind: owner_kind.to_owned(),
        owner_id: owner_id.to_owned(),
        next_try_at: next_try_at as f64,
    }
}

fn waits_source(waits: &Waits) -> Arc<dyn Fn() -> Vec<KeepAwakeUsageLimitWait> + Send + Sync> {
    let waits = Arc::clone(waits);
    Arc::new(move || lock(&waits).clone())
}

/// ts: a working run holds; a run waiting on an approval or a question doesn't
#[test]
fn a_working_run_holds_and_a_waiting_run_does_not() {
    let runs = Arc::new(Mutex::new(vec![KeepAwakeRun { chat_id: "chat-1".to_owned(), state: "working".to_owned() }]));
    let waits = Arc::new(Mutex::new(Vec::new()));
    let input = host_run_keep_awake_input(
        {
            let runs = Arc::clone(&runs);
            Arc::new(move || lock(&runs).clone())
        },
        waits_source(&waits),
    );
    assert_eq!(input.read(NOW).reasons, vec![KeepAwakeReason::new(KeepAwakeReasonKind::Chat, "chat-1")]);

    for state in ["needs_approval", "needs_input", "done", "failed", "cancelled"] {
        let fixed = Arc::new(vec![KeepAwakeRun { chat_id: "chat-2".to_owned(), state: state.to_owned() }]);
        let waits = Arc::new(Mutex::new(Vec::new()));
        let input = host_run_keep_awake_input(
            {
                let fixed = Arc::clone(&fixed);
                Arc::new(move || (*fixed).clone())
            },
            waits_source(&waits),
        );
        assert_eq!(input.read(NOW).reasons, Vec::new(), "{state}");
    }
}

/// ts: a run waiting on a usage limit far away doesn't hold until the last 10 minutes
#[test]
fn a_run_waiting_on_a_far_usage_limit_does_not_hold_until_the_last_ten_minutes() {
    let waits: Waits = Arc::new(Mutex::new(vec![wait("chat", "chat-1", NOW + minutes(45))]));
    let runs = Arc::new(vec![KeepAwakeRun { chat_id: "chat-1".to_owned(), state: "working".to_owned() }]);
    let runs_input = host_run_keep_awake_input(
        {
            let runs = Arc::clone(&runs);
            Arc::new(move || (*runs).clone())
        },
        waits_source(&waits),
    );
    let limits = usage_limit_keep_awake_input(waits_source(&waits));

    let far = runs_input.read(NOW);
    assert_eq!(far.reasons, Vec::new());
    assert_eq!(far.recheck_at, Some(NOW + minutes(35)));
    assert_eq!(limits.read(NOW).reasons, Vec::new());
    assert_eq!(limits.read(NOW).recheck_at, Some(NOW + minutes(35)));

    let later = NOW + minutes(35);
    assert_eq!(
        runs_input.read(later).reasons,
        vec![KeepAwakeReason::new(aiden_keep_awake::KeepAwakeReasonKind::Chat, "chat-1")]
    );
    assert_eq!(
        limits.read(later).reasons,
        vec![KeepAwakeReason::new(aiden_keep_awake::KeepAwakeReasonKind::UsageLimit, "chat:chat-1")]
    );

    // A Bot's wait ending soon holds too; it never hides an ordinary chat's run.
    *lock(&waits) = vec![wait("bot", "chat-1", NOW + KEEP_AWAKE_USAGE_LIMIT_WINDOW_MS)];
    assert_eq!(
        runs_input.read(NOW).reasons,
        vec![KeepAwakeReason::new(aiden_keep_awake::KeepAwakeReasonKind::Chat, "chat-1")]
    );
    assert_eq!(
        limits.read(NOW).reasons,
        vec![KeepAwakeReason::new(aiden_keep_awake::KeepAwakeReasonKind::UsageLimit, "bot:chat-1")]
    );
}

/// ts: a build job holds; a server, a finished job and a leftover background process don't
#[test]
fn a_build_job_holds_and_servers_finished_and_leftovers_do_not() {
    let jobs = Arc::new(vec![
        KeepAwakeJob { id: "job_build".to_owned(), state: "running".to_owned(), ports: Vec::new(), origin: None },
        KeepAwakeJob { id: "job_tests".to_owned(), state: "running".to_owned(), ports: Vec::new(), origin: None },
        KeepAwakeJob { id: "job_server".to_owned(), state: "running".to_owned(), ports: vec![5173], origin: None },
        KeepAwakeJob { id: "job_done".to_owned(), state: "exited".to_owned(), ports: Vec::new(), origin: None },
        KeepAwakeJob {
            id: "job_leftover".to_owned(),
            state: "running".to_owned(),
            ports: Vec::new(),
            origin: Some("command".to_owned()),
        },
    ]);
    let input = background_job_keep_awake_input(Arc::new(move || (*jobs).clone()));
    assert_eq!(
        input.read(NOW).reasons,
        vec![
            KeepAwakeReason::new(aiden_keep_awake::KeepAwakeReasonKind::Job, "job_build"),
            KeepAwakeReason::new(aiden_keep_awake::KeepAwakeReasonKind::Job, "job_tests"),
        ]
    );
}

/// ts: a done-when check holds only while its command runs
#[test]
fn a_done_when_check_holds_only_while_its_command_runs() {
    let checks = Arc::new(vec![
        KeepAwakeCheck { chat_id: "chat-1".to_owned(), state: "running".to_owned() },
        KeepAwakeCheck { chat_id: "chat-2".to_owned(), state: "waiting".to_owned() },
        KeepAwakeCheck { chat_id: "chat-3".to_owned(), state: "passed".to_owned() },
    ]);
    let input = done_when_keep_awake_input(Arc::new(move || (*checks).clone()));
    assert_eq!(
        input.read(NOW).reasons,
        vec![KeepAwakeReason::new(aiden_keep_awake::KeepAwakeReasonKind::Check, "chat-1")]
    );
}

/// ts: a check-back or Bot wake-up due within the hour holds on AC power; one later doesn't, until its hour starts
#[test]
fn a_due_soon_check_back_or_wake_up_holds_on_ac_power_until_its_hour_starts() {
    let check_backs = Arc::new(vec![
        KeepAwakeDue { id: "cb_soon".to_owned(), fire_at: NOW + minutes(59) },
        KeepAwakeDue { id: "cb_later".to_owned(), fire_at: NOW + minutes(61) },
    ]);
    let wake_ups = Arc::new(vec![
        KeepAwakeDue { id: "wake_soon".to_owned(), fire_at: NOW + minutes(20) },
        KeepAwakeDue { id: "wake_tomorrow".to_owned(), fire_at: NOW + minutes(24 * 60) },
    ]);
    let input = due_soon_keep_awake_input(
        {
            let check_backs = Arc::clone(&check_backs);
            Arc::new(move || (*check_backs).clone())
        },
        {
            let wake_ups = Arc::clone(&wake_ups);
            Arc::new(move || (*wake_ups).clone())
        },
        Arc::new(|| false),
    );
    let reading = input.read(NOW);
    assert_eq!(
        reading.reasons,
        vec![
            KeepAwakeReason::new(aiden_keep_awake::KeepAwakeReasonKind::CheckBack, "cb_soon"),
            KeepAwakeReason::new(aiden_keep_awake::KeepAwakeReasonKind::WakeUp, "wake_soon"),
        ]
    );
    // Read again no later than when the 61-minute check-back enters its hour.
    assert!(reading.recheck_at.is_some_and(|at| at <= NOW + minutes(1)), "recheck {:?}", reading.recheck_at);
    let ids: Vec<String> = input.read(NOW + minutes(1)).reasons.into_iter().map(|reason| reason.id).collect();
    assert_eq!(ids, vec!["cb_soon", "cb_later", "wake_soon"]);
}

/// ts: on battery nothing due soon holds, and the power source is read again while something is due
#[test]
fn on_battery_nothing_due_soon_holds_and_the_power_source_is_read_again() {
    let on_battery = Arc::new(Mutex::new(true));
    let input = due_soon_keep_awake_input(
        Arc::new(|| vec![KeepAwakeDue { id: "cb_soon".to_owned(), fire_at: NOW + minutes(30) }]),
        Arc::new(|| vec![KeepAwakeDue { id: "wake_soon".to_owned(), fire_at: NOW + minutes(10) }]),
        {
            let on_battery = Arc::clone(&on_battery);
            Arc::new(move || *lock(&on_battery))
        },
    );
    let unplugged = input.read(NOW);
    assert_eq!(unplugged.reasons, Vec::new());
    // A host that sends no power events still notices being plugged in within minutes.
    assert!(unplugged.recheck_at.is_some_and(|at| at <= NOW + minutes(5)), "recheck {:?}", unplugged.recheck_at);
    *lock(&on_battery) = false;
    assert_eq!(input.read(NOW).reasons.len(), 2);
}

/// ts: nothing pending (or only something far ahead) holds nothing, even on AC
#[test]
fn nothing_pending_or_only_something_far_ahead_holds_nothing() {
    let empty = due_soon_keep_awake_input(Arc::new(Vec::new), Arc::new(Vec::new), Arc::new(|| false));
    assert_eq!(empty.read(NOW), KeepAwakeReading::default());

    let far = due_soon_keep_awake_input(
        Arc::new(Vec::new),
        Arc::new(|| vec![KeepAwakeDue { id: "wake_tomorrow".to_owned(), fire_at: NOW + minutes(600) }]),
        Arc::new(|| panic!("the power source is read only when something is due")),
    );
    assert_eq!(far.read(NOW), KeepAwakeReading { reasons: Vec::new(), recheck_at: Some(NOW + minutes(540)) });
}

/// ts: a record overdue by more than an hour stops holding, so a stuck one can't keep the computer awake
#[test]
fn a_record_overdue_by_more_than_an_hour_stops_holding() {
    let input = due_soon_keep_awake_input(
        Arc::new(|| {
            vec![
                KeepAwakeDue { id: "cb_late".to_owned(), fire_at: NOW - minutes(30) },
                KeepAwakeDue { id: "cb_stuck".to_owned(), fire_at: NOW - minutes(61) },
            ]
        }),
        Arc::new(Vec::new),
        Arc::new(|| false),
    );
    assert_eq!(
        input.read(NOW).reasons,
        vec![KeepAwakeReason::new(aiden_keep_awake::KeepAwakeReasonKind::CheckBack, "cb_late")]
    );
}

struct Timer {
    at: i64,
    callback: Box<dyn FnOnce() + Send>,
    live: bool,
}

struct DueClock {
    now: Mutex<i64>,
    timers: Mutex<Vec<Arc<Mutex<Timer>>>>,
}

impl KeepAwakeClock for DueClock {
    fn now_ms(&self) -> i64 {
        *lock(&self.now)
    }

    fn set_timeout(&self, callback: Box<dyn FnOnce() + Send>, ms: i64) -> u64 {
        let at = self.now_ms() + ms;
        let timer = Arc::new(Mutex::new(Timer { at, callback, live: true }));
        let mut timers = lock(&self.timers);
        timers.push(Arc::clone(&timer));
        timers.len() as u64
    }

    fn clear_timeout(&self, id: u64) {
        if let Some(timer) = lock(&self.timers).get(id.saturating_sub(1) as usize) {
            lock(timer).live = false;
        }
    }
}

fn advance_to(clock: &Arc<DueClock>, at: i64) {
    loop {
        let due = {
            let timers = lock(&clock.timers);
            timers
                .iter()
                .filter(|timer| {
                    let timer = lock(timer);
                    timer.live && timer.at <= at
                })
                .min_by_key(|timer| lock(timer).at)
                .cloned()
        };
        let Some(due) = due else { break };
        let callback = {
            let mut timer = lock(&due);
            *lock(&clock.now) = timer.at;
            timer.live = false;
            std::mem::replace(&mut timer.callback, Box::new(|| {}))
        };
        callback();
    }
    *lock(&clock.now) = at;
}

/// ts: the controller holds when a due-soon item enters its hour and lets go on unplugging
#[test]
fn the_controller_holds_when_a_due_soon_item_enters_its_hour_and_lets_go_on_unplugging() {
    let clock = Arc::new(DueClock { now: Mutex::new(NOW), timers: Mutex::new(Vec::new()) });
    let on_battery = Arc::new(Mutex::new(false));
    struct RecordingBlocker(Arc<Mutex<Vec<u64>>>, Arc<Mutex<u64>>);
    impl aiden_keep_awake::KeepAwakeBlocker for RecordingBlocker {
        fn start(&mut self) -> Result<u64, String> {
            let mut next = lock(&self.1);
            *next += 1;
            lock(&self.0).push(*next);
            Ok(*next)
        }
        fn stop(&mut self, handle: u64) -> Result<(), String> {
            lock(&self.0).retain(|held| *held != handle);
            Ok(())
        }
    }
    let held = Arc::new(Mutex::new(Vec::new()));
    let controller = KeepAwakeController::new(KeepAwakeOptions {
        blocker: Box::new(RecordingBlocker(Arc::clone(&held), Arc::new(Mutex::new(0)))),
        clock: Arc::clone(&clock) as Arc<dyn KeepAwakeClock>,
        idle_seconds: Arc::new(|| 0.0),
        enabled: true,
        on_status: None,
        on_error: None,
    });
    let input = due_soon_keep_awake_input(
        Arc::new(|| vec![KeepAwakeDue { id: "cb_1".to_owned(), fire_at: NOW + minutes(90) }]),
        Arc::new(Vec::new),
        {
            let on_battery = Arc::clone(&on_battery);
            Arc::new(move || *lock(&on_battery))
        },
    );
    drop(controller.add_input(Arc::new(input)));
    assert_eq!(lock(&held).len(), 0);

    // Nothing announces the hour starting: the input's own recheck time does.
    advance_to(&clock, NOW + minutes(30));
    assert_eq!(lock(&held).len(), 1);
    assert_eq!(controller.status().counts.get("check-back").copied(), Some(1));

    // Unplugged: the next read lets go after the one-minute grace.
    *lock(&on_battery) = true;
    advance_to(&clock, NOW + minutes(40));
    assert_eq!(lock(&held).len(), 0);
    controller.dispose();
}
