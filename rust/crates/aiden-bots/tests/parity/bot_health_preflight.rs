//! port-of: main/services/bot-health/preflight.test.ts

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use aiden_bots::health::{
    BotHealthCheckId, BotHealthCheckResult, BotHealthCheckStatus, BotHealthReport, BotHealthTrigger, BotRoutineFailure,
    BotRoutineFailureKind,
};
use aiden_bots::health_preflight::{
    BOT_ROUTINE_PREFLIGHT_LEAD_MS, BotHealthReports, BotRoutinePreflight, BotRoutinePreflightDeps, PreflightIssueRaise,
    PreflightIssueSink, PreflightRoutine, PreflightTimerHandle,
};

const HOUR: i64 = 3_600_000;

fn routine(id: &str, next_run_at: Option<i64>, enabled: bool) -> PreflightRoutine {
    PreflightRoutine {
        id: id.into(),
        bot_id: Some("bot-1".into()),
        name: Some("Morning briefing".into()),
        enabled,
        next_run_at,
    }
}

fn make_report(results: Vec<BotHealthCheckResult>, routine_id: &str) -> BotHealthReport {
    BotHealthReport {
        bot_id: "bot-1".into(),
        checked_at: 0,
        trigger: BotHealthTrigger::PreFire,
        routine_id: Some(routine_id.into()),
        results,
    }
}

fn signed_out() -> BotHealthReport {
    make_report(
        vec![
            BotHealthCheckResult {
                id: BotHealthCheckId::BotState,
                status: BotHealthCheckStatus::Ok,
                label: "Bot".into(),
                failure: None,
            },
            BotHealthCheckResult {
                id: BotHealthCheckId::Model,
                status: BotHealthCheckStatus::Ok,
                label: "AI model".into(),
                failure: None,
            },
            BotHealthCheckResult {
                id: BotHealthCheckId::ProviderAuth,
                status: BotHealthCheckStatus::NeedsYou,
                label: "Sign-in".into(),
                failure: Some(BotRoutineFailure {
                    kind: BotRoutineFailureKind::SignIn,
                    code: "signed_out".into(),
                    detail: None,
                    tool_name: None,
                }),
            },
        ],
        "r1",
    )
}

fn all_ok() -> BotHealthReport {
    make_report(
        vec![
            BotHealthCheckResult {
                id: BotHealthCheckId::BotState,
                status: BotHealthCheckStatus::Ok,
                label: "Bot".into(),
                failure: None,
            },
            BotHealthCheckResult {
                id: BotHealthCheckId::Model,
                status: BotHealthCheckStatus::Ok,
                label: "AI model".into(),
                failure: None,
            },
            BotHealthCheckResult {
                id: BotHealthCheckId::ProviderAuth,
                status: BotHealthCheckStatus::Ok,
                label: "Sign-in".into(),
                failure: None,
            },
        ],
        "r1",
    )
}

struct TimerEntry {
    at: i64,
    fn_cb: Option<Box<dyn FnOnce() + Send>>,
    cancelled: Arc<AtomicBool>,
}

struct CancelHandle(Arc<AtomicBool>);
impl PreflightTimerHandle for CancelHandle {
    fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct FakeIssues {
    open: Mutex<HashMap<String, (String, String)>>,
    resolved: Mutex<Vec<String>>,
}

impl PreflightIssueSink for FakeIssues {
    fn raise(&self, input: PreflightIssueRaise) -> Result<(), String> {
        let mut map = self.open.lock().unwrap();
        map.entry(input.dedupe_key).or_insert((input.title, input.body));
        Ok(())
    }

    fn resolve(&self, _bot_id: &str, dedupe_key: &str, _resolution: &str) -> Result<bool, String> {
        let mut map = self.open.lock().unwrap();
        if map.remove(dedupe_key).is_some() {
            self.resolved.lock().unwrap().push(dedupe_key.to_owned());
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

struct Harness {
    preflight: BotRoutinePreflight,
    now: Arc<AtomicI64>,
    timers: Arc<Mutex<Vec<TimerEntry>>>,
    runs: Arc<Mutex<Vec<String>>>,
    issues: Arc<FakeIssues>,
    tasks: Arc<Mutex<Vec<PreflightRoutine>>>,
}

impl Harness {
    fn new(
        tasks: Vec<PreflightRoutine>,
        reports: Vec<BotHealthReport>,
        custom_loader: Option<Arc<dyn Fn() -> Result<Vec<PreflightRoutine>, String> + Send + Sync>>,
    ) -> Self {
        let now = Arc::new(AtomicI64::new(0));
        let timers: Arc<Mutex<Vec<TimerEntry>>> = Arc::new(Mutex::new(Vec::new()));
        let runs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let issues = Arc::new(FakeIssues::default());
        let tasks_arc = Arc::new(Mutex::new(tasks));
        let reports_q = Arc::new(Mutex::new(VecDeque::from(reports)));

        let loader = custom_loader.unwrap_or_else(|| {
            let t = tasks_arc.clone();
            Arc::new(move || Ok(t.lock().unwrap().clone()))
        });
        let r_runs = runs.clone();
        let r_q = reports_q.clone();
        let n_now = now.clone();
        let t_timers = timers.clone();
        let n_timer = now.clone();

        let preflight = BotRoutinePreflight::new(BotRoutinePreflightDeps {
            routines: loader,
            run: Arc::new(move |_bot_id, routine_id, _sig| {
                r_runs.lock().unwrap().push(routine_id.to_owned());
                Ok(r_q.lock().unwrap().pop_front().unwrap_or_else(all_ok))
            }),
            issues: issues.clone(),
            reports: BotHealthReports::new(),
            now: Arc::new(move || n_now.load(Ordering::SeqCst)),
            set_timer: Arc::new(move |cb, ms| {
                let cancelled = Arc::new(AtomicBool::new(false));
                let at = n_timer.load(Ordering::SeqCst) + ms;
                t_timers.lock().unwrap().push(TimerEntry { at, fn_cb: Some(cb), cancelled: cancelled.clone() });
                Box::new(CancelHandle(cancelled))
            }),
            on_error: None,
        });

        Self { preflight, now, timers, runs, issues, tasks: tasks_arc }
    }

    fn advance(&self, to: i64) {
        self.now.store(to, Ordering::SeqCst);
        let due: Vec<Box<dyn FnOnce() + Send>> = {
            let mut list = self.timers.lock().unwrap();
            let mut out = Vec::new();
            for entry in list.iter_mut() {
                if !entry.cancelled.load(Ordering::SeqCst) && entry.at <= to {
                    entry.cancelled.store(true, Ordering::SeqCst);
                    if let Some(cb) = entry.fn_cb.take() {
                        out.push(cb);
                    }
                }
            }
            out
        };
        for cb in due {
            cb();
        }
    }

    fn set_now(&self, v: i64) {
        self.now.store(v, Ordering::SeqCst);
    }

    fn live_timers(&self) -> usize {
        self.timers.lock().unwrap().iter().filter(|e| !e.cancelled.load(Ordering::SeqCst)).count()
    }
}

/// ts: checks once 30 minutes before a fire
#[test]
fn checks_once_30_minutes_before_a_fire() {
    let fire = 80 * 60_000;
    let h = Harness::new(vec![routine("r1", Some(fire), true)], vec![], None);
    h.preflight.rearm().unwrap();
    h.advance(fire - BOT_ROUTINE_PREFLIGHT_LEAD_MS - 1);
    assert!(h.runs.lock().unwrap().is_empty());
    h.advance(fire - BOT_ROUTINE_PREFLIGHT_LEAD_MS);
    assert_eq!(*h.runs.lock().unwrap(), vec!["r1"]);
    h.preflight.rearm().unwrap();
    h.advance(fire - 1);
    assert_eq!(*h.runs.lock().unwrap(), vec!["r1"]);
}

/// ts: a fire under 2 minutes away is not checked
#[test]
fn a_fire_under_2_minutes_away_is_not_checked() {
    let h = Harness::new(vec![routine("r1", Some(60_000), true)], vec![], None);
    h.preflight.rearm().unwrap();
    h.advance(60_000);
    assert!(h.runs.lock().unwrap().is_empty());
}

/// ts: a fire 10 minutes away is checked right away
#[test]
fn a_fire_10_minutes_away_is_checked_right_away() {
    let h = Harness::new(vec![routine("r1", Some(10 * 60_000), true)], vec![], None);
    h.preflight.rearm().unwrap();
    h.advance(0);
    assert_eq!(*h.runs.lock().unwrap(), vec!["r1"]);
}

/// ts: a needs_you result raises one issue keyed preflight:<check> with the routine's name
#[test]
fn a_needs_you_result_raises_one_issue_keyed_preflight_check_with_the_routines_name() {
    let h = Harness::new(vec![routine("r1", Some(10 * 60_000), true)], vec![signed_out()], None);
    h.preflight.rearm().unwrap();
    h.advance(0);
    let open = h.issues.open.lock().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(
        open.get("preflight:provider_auth"),
        Some(&(
            "Morning briefing may not run".to_owned(),
            "Sign in to your AI provider again before it runs.".to_owned(),
        ))
    );
}

/// ts: a later passing check resolves the issue as fixed
#[test]
fn a_later_passing_check_resolves_the_issue_as_fixed() {
    let h = Harness::new(vec![routine("r1", Some(10 * 60_000), true)], vec![signed_out(), all_ok()], None);
    h.preflight.rearm().unwrap();
    h.advance(0);
    assert_eq!(h.issues.open.lock().unwrap().len(), 1);
    h.tasks.lock().unwrap()[0] = routine("r1", Some(24 * HOUR + 10 * 60_000), true);
    h.set_now(24 * HOUR);
    h.preflight.rearm().unwrap();
    h.advance(24 * HOUR);
    assert_eq!(h.issues.open.lock().unwrap().len(), 0);
    assert_eq!(*h.issues.resolved.lock().unwrap(), vec!["preflight:provider_auth"]);
}

/// ts: editing the routine's time rearms the timer
#[test]
fn editing_the_routines_time_rearms_the_timer() {
    let h = Harness::new(vec![routine("r1", Some(85 * 60_000), true)], vec![], None);
    h.preflight.rearm().unwrap();
    h.tasks.lock().unwrap()[0] = routine("r1", Some(70 * 60_000), true);
    h.preflight.rearm().unwrap();
    h.advance(70 * 60_000 - BOT_ROUTINE_PREFLIGHT_LEAD_MS);
    assert_eq!(*h.runs.lock().unwrap(), vec!["r1"]);
    h.advance(85 * 60_000 - BOT_ROUTINE_PREFLIGHT_LEAD_MS);
    assert_eq!(*h.runs.lock().unwrap(), vec!["r1"]);
}

/// ts: a fire weeks away arms no timer and checks nothing until a later rearm
#[test]
fn a_fire_weeks_away_arms_no_timer_and_checks_nothing_until_a_later_rearm() {
    let h = Harness::new(vec![routine("monthly", Some(28 * 24 * HOUR), true)], vec![], None);
    h.preflight.rearm().unwrap();
    h.advance(1);
    assert!(h.runs.lock().unwrap().is_empty());
}

/// ts: a timer that wakes late, after the fire, checks nothing
#[test]
fn a_timer_that_wakes_late_after_the_fire_checks_nothing() {
    let h = Harness::new(vec![routine("r1", Some(50 * 60_000), true)], vec![], None);
    h.preflight.rearm().unwrap();
    h.advance(60 * 60_000);
    assert!(h.runs.lock().unwrap().is_empty());
}

/// ts: a disabled routine is never checked
#[test]
fn a_disabled_routine_is_never_checked() {
    let h = Harness::new(vec![routine("r1", Some(10 * 60_000), false)], vec![], None);
    h.preflight.rearm().unwrap();
    h.advance(10 * 60_000);
    assert!(h.runs.lock().unwrap().is_empty());
}

/// ts: overlapping rearms (the interval and a wake from sleep) leave one live timer per fire
#[test]
fn overlapping_rearms_the_interval_and_a_wake_from_sleep_leave_one_live_timer_per_fire() {
    let fire = 80 * 60_000;
    let h = Harness::new(vec![routine("r1", Some(fire), true), routine("r2", Some(fire + 60_000), true)], vec![], None);
    let p1 = h.preflight.clone();
    let p2 = h.preflight.clone();
    let t1 = std::thread::spawn(move || p1.rearm().unwrap());
    let t2 = std::thread::spawn(move || p2.rearm().unwrap());
    t1.join().unwrap();
    t2.join().unwrap();
    assert_eq!(h.live_timers(), 2);
}

/// ts: a rearm still loading routines when health checks stop arms nothing
#[test]
fn a_rearm_still_loading_routines_when_health_checks_stop_arms_nothing() {
    let entered = Arc::new((Mutex::new(false), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let e_c = entered.clone();
    let r_c = release.clone();
    let loader = Arc::new(move || {
        {
            *e_c.0.lock().unwrap() = true;
            e_c.1.notify_all();
        }
        let mut g = r_c.0.lock().unwrap();
        while !*g {
            g = r_c.1.wait(g).unwrap();
        }
        Ok(vec![routine("r1", Some(80 * 60_000), true)])
    });
    let h = Harness::new(vec![], vec![], Some(loader));
    let p = h.preflight.clone();
    let handle = std::thread::spawn(move || p.rearm().unwrap());
    {
        let mut g = entered.0.lock().unwrap();
        while !*g {
            g = entered.1.wait(g).unwrap();
        }
    }
    h.preflight.dispose();
    {
        *release.0.lock().unwrap() = true;
        release.1.notify_all();
    }
    handle.join().unwrap();
    assert_eq!(h.live_timers(), 0);
}

/// ts: an older rearm whose routine read finishes last does not bring back the old time
#[test]
fn an_older_rearm_whose_routine_read_finishes_last_does_not_bring_back_the_old_time() {
    let call_num = Arc::new(AtomicI64::new(0));
    let entered = Arc::new((Mutex::new(false), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let e_c = entered.clone();
    let r_c = release.clone();
    let loader = Arc::new(move || {
        let n = call_num.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            {
                *e_c.0.lock().unwrap() = true;
                e_c.1.notify_all();
            }
            let mut g = r_c.0.lock().unwrap();
            while !*g {
                g = r_c.1.wait(g).unwrap();
            }
            Ok(vec![routine("r1", Some(40 * 60_000), true)])
        } else {
            Ok(vec![routine("r1", Some(60 * 60_000), true)])
        }
    });
    let h = Harness::new(vec![], vec![], Some(loader));
    let p = h.preflight.clone();
    let stale = std::thread::spawn(move || p.rearm().unwrap());
    {
        let mut g = entered.0.lock().unwrap();
        while !*g {
            g = entered.1.wait(g).unwrap();
        }
    }
    h.preflight.rearm().unwrap();
    {
        *release.0.lock().unwrap() = true;
        release.1.notify_all();
    }
    stale.join().unwrap();
    h.advance(10 * 60_000);
    assert!(h.runs.lock().unwrap().is_empty());
    h.advance(30 * 60_000);
    assert_eq!(*h.runs.lock().unwrap(), vec!["r1"]);
}

/// Rust-only: a listener may read the report it was told about, and stops after it unsubscribes.
#[test]
fn a_report_listener_can_read_the_new_report() {
    let reports = BotHealthReports::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (reader, log) = (reports.clone(), seen.clone());
    let unsubscribe = reports.on_change(move |bot_id| log.lock().unwrap().push(reader.get(bot_id)));
    let report = all_ok();
    reports.set(report.clone());
    unsubscribe();
    reports.set(signed_out());
    assert_eq!(*seen.lock().unwrap(), vec![Some(report)]);
}
