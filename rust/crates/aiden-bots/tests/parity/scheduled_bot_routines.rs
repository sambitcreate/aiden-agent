//! port-of: main/services/scheduled-bot-routines.test.ts

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::bindings::{
    BindBotProviderModelInput, bind_bot_provider_model, create_bot_capability_opaque_id_mint,
};
use aiden_bots::capability::catalog_core::{
    BotCapabilityCatalogSnapshot, build_bot_capability_catalog_snapshot_from_value,
};
use aiden_bots::capability::shared::BotNoticeStatus;
use aiden_bots::health::BotRoutineFailureKind;
use aiden_bots::routine_models::{
    BotExecutionModelChoice, BotRoutineClaimInput, BotRoutineModelChoice, BotRoutineModelIdentity,
    BotRoutineModelLifetime, BotRoutineModelPersistence, BotRoutineModelSave, BotRoutineModelSelection,
    BotRoutineModelService, BotRoutineModelServiceOptions,
};
use aiden_bots::scheduled_routines::{
    BOT_ROUTINE_CATCH_UP_WINDOW_MS, BotRoutineAnalyticsEvent, BotRoutineCatchUp, BotRoutineCatchUpTrigger,
    BotRoutineCreateInput, BotRoutineDeliveryInput, BotRoutineExecutionClaimInput, BotRoutineExecutor,
    BotRoutineExecutorDeps, BotRoutineExecutorPorts, BotRoutineFiled, BotRoutineHookEvent, BotRoutineReport,
    BotRoutineRunNowInput, BotRoutineRunOptions, BotRoutineSchedule, BotRoutineSendError, BotRoutineSendRequest,
    BotRoutineSendResult, BotRoutineSent, BotRoutineService, BotRoutineServiceDeps, BotRoutineSession,
    BotRoutineSubmissionOutcome, BotRoutineTiming, BotRoutineUpdateInput, BotSessionState, ScheduleServiceCore,
    ScheduleServiceCoreDeps, ScheduleStore, ScheduledRun, ScheduledRunTrigger, ScheduledTask, ScheduledTaskSaveInput,
    ScheduledWakeUp, SkippedWhilePausedCount, bot_routine_execution_input, bot_routine_request_id,
    count_skipped_while_paused, parse_bot_routine_create, parse_bot_routine_run_now, parse_bot_routine_update,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

mod filed_requests;
mod own_conversations;
mod run_ledger;
mod silent_replies;

fn fp(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    let mut out = String::with_capacity(64);
    for b in h.finalize() {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn utc_ms(y: i32, m: u8, d: u8, h: u8, min: u8, sec: u8) -> i64 {
    let date = time::Date::from_calendar_date(y, time::Month::try_from(m).unwrap(), d).unwrap();
    let t = time::Time::from_hms(h, min, sec).unwrap();
    time::PrimitiveDateTime::new(date, t).assume_utc().unix_timestamp() * 1_000
}

/// The year of the next time it is this hour of this day: a one-off further ahead is refused
/// (`schedule-store-core.ts:600`), so main's "next year" fails from New Year until that day.
fn coming_year(month: u8, day: u8, hour: u8) -> i32 {
    let now = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    let year = time::OffsetDateTime::from_unix_timestamp(now / 1_000).unwrap().year();
    if utc_ms(year, month, day, hour, 0, 0) > now { year } else { year + 1 }
}

struct Gate {
    state: Mutex<(bool, Option<BotRoutineSubmissionOutcome>)>, // (entered, result)
    cv: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new((false, None)), cv: Condvar::new() })
    }
    fn wait_entered(&self) {
        let mut g = self.state.lock().unwrap();
        while !g.0 {
            g = self.cv.wait(g).unwrap();
        }
    }
    fn resolve(&self, outcome: BotRoutineSubmissionOutcome) {
        let mut g = self.state.lock().unwrap();
        g.1 = Some(outcome);
        self.cv.notify_all();
    }
}

enum ScriptReply {
    Immediate(BotRoutineSubmissionOutcome),
    Err(String),
    Deferred(Arc<Gate>),
    HangUntilAbort,
}

struct FakeSessionState {
    states: HashMap<String, BotSessionState>,
    replies: VecDeque<ScriptReply>,
    sends: Vec<(String, BotRoutineSendRequest)>,
    silenced: Vec<(String, String)>,
    /// The requests of the conversation with the person.
    submissions: HashMap<String, String>,
    /// The requests of the routines' own conversations.
    own: HashMap<(String, String), String>,
    reports: Vec<(String, BotRoutineReport)>,
    /// Reports and deliveries in the order they came.
    steps: Vec<&'static str>,
    fail_next_report: bool,
    /// What the routines' own files say about a request.
    filed: HashMap<String, Result<BotRoutineFiled, String>>,
    deliveries: Vec<BotRoutineDeliveryInput>,
    fail_after_next_admission: bool,
    fail_before_next_admission: bool,
    fail_next_delivery: bool,
    wake_up_allowed: bool,
    send_override: Option<
        Arc<dyn Fn(&str, BotRoutineSendRequest) -> Result<BotRoutineSendResult, BotRoutineSendError> + Send + Sync>,
    >,
    await_override:
        Option<Arc<dyn Fn(&str, &str, &BotAbortSignal) -> Result<BotRoutineSubmissionOutcome, String> + Send + Sync>>,
    claim_override: Option<Arc<dyn Fn(&str, &BotRoutineExecutionClaimInput) -> Result<String, String> + Send + Sync>>,
    state_override: Option<Arc<dyn Fn(&str) -> Result<BotSessionState, String> + Send + Sync>>,
    wake_up_override: Option<Arc<dyn Fn(&str, Option<&str>, &BotAbortSignal) -> Result<bool, String> + Send + Sync>>,
    resume_calls: usize,
    dismiss_calls: usize,
}

struct FakeSession {
    st: Arc<Mutex<FakeSessionState>>,
    cv: Arc<Condvar>,
    hook_cwd_enabled: bool,
}

impl FakeSession {
    fn new(hook_cwd_enabled: bool) -> Arc<Self> {
        Arc::new(Self {
            st: Arc::new(Mutex::new(FakeSessionState {
                states: HashMap::new(),
                replies: VecDeque::new(),
                sends: Vec::new(),
                silenced: Vec::new(),
                submissions: HashMap::new(),
                own: HashMap::new(),
                reports: Vec::new(),
                steps: Vec::new(),
                fail_next_report: false,
                filed: HashMap::new(),
                deliveries: Vec::new(),
                fail_after_next_admission: false,
                fail_before_next_admission: false,
                fail_next_delivery: false,
                wake_up_allowed: true,
                send_override: None,
                await_override: None,
                claim_override: None,
                state_override: None,
                wake_up_override: None,
                resume_calls: 0,
                dismiss_calls: 0,
            })),
            cv: Arc::new(Condvar::new()),
            hook_cwd_enabled,
        })
    }

    fn deliver(&self, input: BotRoutineDeliveryInput) -> Result<(), String> {
        let mut g = self.st.lock().unwrap();
        if g.fail_next_delivery {
            g.fail_next_delivery = false;
            return Err("The delivery queue is unavailable.".into());
        }
        g.steps.push("delivery");
        g.deliveries.push(input);
        Ok(())
    }

    fn wait_for_sends(&self, count: usize) {
        let mut g = self.st.lock().unwrap();
        while g.sends.len() < count {
            g = self.cv.wait(g).unwrap();
        }
    }
}

impl FakeSession {
    /// Admits a run's prompt, as the process before did.
    fn admit(&self, bot_id: &str, text: &str, request_id: &str) {
        let request = BotRoutineSendRequest {
            text: text.to_owned(),
            request_id: request_id.to_owned(),
            routine_id: None,
            routine_origin: None,
            routine_timing: None,
            retry_of: None,
            if_not_interrupted: true,
            label: None,
        };
        self.send(bot_id, request, &BotAbortSignal::new()).unwrap();
    }
}

impl BotRoutineExecutorPorts for FakeSession {
    fn state(&self, BotRoutineSession { bot_id, .. }: BotRoutineSession<'_>) -> Result<BotSessionState, String> {
        let ov = self.st.lock().unwrap().state_override.clone();
        if let Some(f) = ov {
            return f(bot_id);
        }
        Ok(self.st.lock().unwrap().states.get(bot_id).cloned().unwrap_or(BotSessionState::Idle))
    }

    fn submission_for_request(&self, at: BotRoutineSession<'_>, request_id: &str) -> Result<Option<String>, String> {
        let g = self.st.lock().unwrap();
        Ok(match at.routine_id {
            Some(routine_id) => g.own.get(&(routine_id.to_owned(), request_id.to_owned())).cloned(),
            None => g.submissions.get(request_id).cloned(),
        })
    }

    fn filed_request(&self, _: &str, request_id: &str) -> Result<BotRoutineFiled, String> {
        let g = self.st.lock().unwrap();
        if let Some(filed) = g.filed.get(request_id) {
            return filed.clone();
        }
        let own = g.own.iter().find(|((_, request), _)| request == request_id);
        Ok(own.map_or(BotRoutineFiled::Nowhere, |(_, id)| BotRoutineFiled::Running { submission_id: id.clone() }))
    }

    fn send(&self, bot_id: &str, req: BotRoutineSendRequest, _: &BotAbortSignal) -> BotRoutineSent {
        let ov = self.st.lock().unwrap().send_override.clone();
        if let Some(f) = ov {
            return f(bot_id, req);
        }
        let mut g = self.st.lock().unwrap();
        if g.fail_before_next_admission {
            g.fail_before_next_admission = false;
            return Err(BotRoutineSendError::plain("The Bot profile is unavailable."));
        }
        let own = req.routine_id.clone().map(|routine_id| (routine_id, req.request_id.clone()));
        let known = own.as_ref().map_or_else(|| g.submissions.get(&req.request_id), |own| g.own.get(own));
        if let Some(existing) = known.cloned() {
            return Ok(BotRoutineSendResult { submission_id: existing, deduped: true });
        }
        let sub_id = format!("sub-{}", g.submissions.len() + g.own.len() + 1);
        match own {
            Some(own) => g.own.insert(own, sub_id.clone()),
            None => g.submissions.insert(req.request_id.clone(), sub_id.clone()),
        };
        g.sends.push((bot_id.to_owned(), req));
        self.cv.notify_all();
        if g.fail_after_next_admission {
            g.fail_after_next_admission = false;
            return Err(BotRoutineSendError::plain("The Pi admission response was lost."));
        }
        Ok(BotRoutineSendResult { submission_id: sub_id, deduped: false })
    }

    fn await_reply(
        &self,
        BotRoutineSession { bot_id, .. }: BotRoutineSession<'_>,
        submission_id: &str,
        signal: &BotAbortSignal,
    ) -> Result<BotRoutineSubmissionOutcome, String> {
        let ov = self.st.lock().unwrap().await_override.clone();
        if let Some(f) = ov {
            return f(bot_id, submission_id, signal);
        }
        let next = self.st.lock().unwrap().replies.pop_front();
        match next {
            None => Ok(BotRoutineSubmissionOutcome::Completed { text: "Done.".into() }),
            Some(ScriptReply::Immediate(o)) => Ok(o),
            Some(ScriptReply::Err(e)) => Err(e),
            Some(ScriptReply::Deferred(gate)) => {
                let mut g = gate.state.lock().unwrap();
                g.0 = true;
                gate.cv.notify_all();
                while g.1.is_none() && !signal.aborted() {
                    let (ng, _) = gate.cv.wait_timeout(g, std::time::Duration::from_millis(5)).unwrap();
                    g = ng;
                }
                if signal.aborted() {
                    return Err("Routine was cancelled.".into());
                }
                Ok(g.1.clone().unwrap())
            }
            Some(ScriptReply::HangUntilAbort) => {
                while !signal.aborted() {
                    std::thread::yield_now();
                }
                Err("Routine was cancelled.".into())
            }
        }
    }

    fn mark_silent(&self, at: BotRoutineSession<'_>, submission_id: &str) -> Result<(), String> {
        self.st.lock().unwrap().silenced.push((at.bot_id.to_owned(), submission_id.to_owned()));
        Ok(())
    }

    fn append_routine_report(&self, bot_id: &str, report: BotRoutineReport) -> Result<(), String> {
        let mut g = self.st.lock().unwrap();
        if g.fail_next_report {
            g.fail_next_report = false;
            return Err("The Bot's chat is unavailable.".into());
        }
        g.steps.push("report");
        g.reports.push((bot_id.to_owned(), report));
        Ok(())
    }

    fn claim_execution(&self, bot_id: &str, input: &BotRoutineExecutionClaimInput) -> Option<Result<String, String>> {
        let ov = self.st.lock().unwrap().claim_override.clone()?;
        Some(ov(bot_id, input))
    }

    fn wake_up_allowed(&self, bot_id: &str, generation: Option<&str>, signal: &BotAbortSignal) -> Result<bool, String> {
        let ov = self.st.lock().unwrap().wake_up_override.clone();
        if let Some(f) = ov {
            return f(bot_id, generation, signal);
        }
        Ok(self.st.lock().unwrap().wake_up_allowed)
    }

    fn hook_cwd(&self, bot_id: &str) -> Option<String> {
        self.hook_cwd_enabled.then(|| format!("/bots/{bot_id}"))
    }
}

struct Harness {
    store: ScheduleStore,
    session: Arc<FakeSession>,
    executor: BotRoutineExecutor,
    scheduler: ScheduleServiceCore,
    routines: BotRoutineService,
    now: Arc<AtomicI64>,
    hooks: Arc<Mutex<Vec<BotRoutineHookEvent>>>,
    hooks_cv: Arc<Condvar>,
    analytics: Arc<Mutex<Vec<BotRoutineAnalyticsEvent>>>,
}

impl Harness {
    fn new(now_ms: Option<i64>, hooks_enabled: bool, hang_hooks: bool) -> Self {
        let init_now = now_ms.unwrap_or_else(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()));
        let now = Arc::new(AtomicI64::new(init_now));
        let now_fn: Arc<dyn Fn() -> i64 + Send + Sync> = {
            let n = now.clone();
            Arc::new(move || n.load(Ordering::SeqCst))
        };
        let store = ScheduleStore::memory(Some(now_fn.clone()));
        let session = FakeSession::new(hooks_enabled);
        let hooks = Arc::new(Mutex::new(Vec::new()));
        let hooks_cv = Arc::new(Condvar::new());
        let analytics = Arc::new(Mutex::new(Vec::new()));

        let sess_ports = session.clone();
        let sess_del = session.clone();
        let hooks_c = hooks.clone();
        let hooks_cv_c = hooks_cv.clone();
        let analytics_c = analytics.clone();
        let executor = BotRoutineExecutor::new(BotRoutineExecutorDeps {
            store: store.clone(),
            ports: Arc::new(move || Ok(sess_ports.clone() as Arc<dyn BotRoutineExecutorPorts>)),
            deliver: Some(Arc::new(move |d| sess_del.deliver(d))),
            after_run: None,
            hook_dispatch: hooks_enabled.then(|| {
                Arc::new(move |ev: BotRoutineHookEvent| {
                    hooks_c.lock().unwrap().push(ev);
                    hooks_cv_c.notify_all();
                    if hang_hooks {
                        // Simulate a hook that never finishes (bounded so test exits cleanly).
                        let m = Mutex::new(false);
                        let cv = Condvar::new();
                        let g = m.lock().unwrap();
                        let _ = cv.wait_timeout(g, std::time::Duration::from_millis(200));
                    }
                }) as Arc<dyn Fn(BotRoutineHookEvent) + Send + Sync>
            }),
            analytics: Some(Arc::new(move |ev| analytics_c.lock().unwrap().push(ev))),
            broadcast: None,
            now: Some(now_fn.clone()),
        });

        let exec_c = executor.clone();
        let scheduler = ScheduleServiceCore::new(ScheduleServiceCoreDeps {
            store: store.clone(),
            claim_routine_execution: None,
            run: Arc::new(move |task, run_id, trigger, signal| {
                exec_c.run(task, BotRoutineRunOptions { run_id, trigger, signal })
            }),
            now: Some(now_fn.clone()),
        });

        let bots: HashSet<String> = ["bot-chef".into(), "bot-scout".into()].into_iter().collect();
        let sess_pause = session.clone();
        let routines = BotRoutineService::new(BotRoutineServiceDeps {
            store: store.clone(),
            scheduler: scheduler.clone(),
            bot_exists: Arc::new(move |b| bots.contains(b)),
            is_paused: Some(Arc::new(move |b| {
                Ok(matches!(sess_pause.state(BotRoutineSession::main(b))?, BotSessionState::Paused { .. }))
            })),
            default_timezone: Arc::new(|| "UTC".into()),
            notify_changed: None,
            routine_deleted: None,
            routine_resumed: None,
            now: Some(now_fn),
        });

        Self { store, session, executor, scheduler, routines, now, hooks, hooks_cv, analytics }
    }

    fn run(&self, task: &ScheduledTask, run_id: Option<&str>, trigger: Option<ScheduledRunTrigger>) -> ScheduledRun {
        self.executor
            .run(
                task,
                BotRoutineRunOptions { run_id: run_id.map(str::to_owned), trigger, signal: BotAbortSignal::new() },
            )
            .unwrap()
    }

    fn notifications(&self) -> Vec<(String, String)> {
        self.session.st.lock().unwrap().deliveries.iter().map(|d| (d.task_id.clone(), d.body.clone())).collect()
    }

    fn wait_hooks(&self, count: usize) {
        let g = self.hooks.lock().unwrap();
        let _ = self.hooks_cv.wait_timeout_while(g, std::time::Duration::from_secs(5), |v| v.len() < count);
    }
}

fn missed_while_paused(h: &Harness, fires: usize) -> (String, ScheduledTask, ScheduledRun) {
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Weekly meal prep".into(),
            schedule: BotRoutineSchedule::Weekly { days: vec![0], time: "08:41".into() },
            prompt: "Plan this week's dinners.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.session
        .st
        .lock()
        .unwrap()
        .states
        .insert("bot-chef".into(), BotSessionState::Interrupted { submission_id: "sub-paused".into() });
    let task = h.store.get(&r.id).unwrap();
    for fire in 0..fires {
        h.now.fetch_add(10, Ordering::SeqCst);
        h.run(
            &task,
            None,
            Some(ScheduledRunTrigger::Automatic {
                fire_time: 1_800_000_000_000 + (fire as i64) * 60_000,
                routine_timing: None,
            }),
        );
    }
    let skipped = h.store.runs(&r.id)[0].clone();
    assert_eq!(skipped.reason.as_deref(), Some("bot_paused"));
    h.session.st.lock().unwrap().states.insert("bot-chef".into(), BotSessionState::Idle);
    (r.id, task, skipped)
}

/// ts: restart recovers a claimed one-time fire before Pi submission
#[test]
fn restart_recovers_a_claimed_one_time_fire_before_pi_submission() {
    let h = Harness::new(None, false, false);
    let next_year = coming_year(1, 2, 9);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "One-time reminder".into(),
            schedule: BotRoutineSchedule::Once { date: format!("{next_year}-01-02"), time: "09:00".into() },
            prompt: "Tell me to call Mom.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, None).unwrap();
    assert!(!h.store.get(&r.id).unwrap().enabled);

    h.scheduler.start();
    let run = h.store.run_by_id(&r.id, &format!("routine:{}:{due}", r.id)).unwrap();
    assert_eq!(run.result, "success");
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert!(h.session.st.lock().unwrap().sends[0].1.text.starts_with("Tell me to call Mom."));
    assert!(!h.store.get(&r.id).unwrap().enabled);
    assert!(h.store.get(&r.id).unwrap().pending_routine_fires.is_empty());
}

/// ts: the protected model claim precedes the scheduler receipt and survives SIGKILL plus a later model edit
#[test]
fn the_protected_model_claim_precedes_the_scheduler_receipt_and_survives_sigkill_plus_a_later_model_edit() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().to_path_buf();
    let auth_file = root.join("authority.json");

    struct FilePers(std::path::PathBuf);
    impl BotRoutineModelPersistence for FilePers {
        fn read(&self) -> Result<Option<String>, String> {
            match std::fs::read_to_string(&self.0) {
                Ok(s) => Ok(Some(s)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        }
        fn write(
            &self,
            _prev: Option<&str>,
            next: &str,
            assert_current: &dyn Fn() -> Result<(), String>,
            _is_current: &dyn Fn() -> bool,
        ) -> Result<(), String> {
            assert_current()?;
            std::fs::write(&self.0, next).map_err(|e| e.to_string())
        }
    }

    let make_snap = || -> BotCapabilityCatalogSnapshot {
        let mint = create_bot_capability_opaque_id_mint(&[5u8; 32]).unwrap();
        let inv = json!({
            "providers": [{
                "sourceId": "proof", "label": "Proof", "available": true,
                "connectionFingerprint": fp("c1"),
                "models": [
                    { "sourceId": "A", "label": "Model A", "available": true, "modelFingerprint": fp("A") },
                    { "sourceId": "B", "label": "Model B", "available": true, "modelFingerprint": fp("B") }
                ]
            }],
            "fileScopes": [
                { "kind": "full_mac", "sourceId": "full_mac", "label": "Full Mac", "available": true, "scopeFingerprint": fp("fm") },
                { "kind": "bot_home", "sourceId": "bot_home", "label": "Bot folder", "available": true, "scopeFingerprint": fp("bh") }
            ], "shell": { "available": false, "shellFingerprint": fp("sh") },
            "connections": [], "skills": [], "otherCapabilities": []
        });
        build_bot_capability_catalog_snapshot_from_value(&inv, BotNoticeStatus::Pending, &mint).unwrap()
    };

    let open_models = |task_id: String| -> BotRoutineModelService {
        let f = auth_file.clone();
        let snap0 = make_snap();
        let pid = snap0.catalog.providers[0].id.clone();
        let mid_a = snap0.catalog.providers[0].models.iter().find(|m| m.label == "Model A").unwrap().id.clone();
        BotRoutineModelService::new(BotRoutineModelServiceOptions {
            persistence: Arc::new(FilePers(f)),
            identity: Arc::new(move |bot_id, rid| {
                assert_eq!(bot_id, "bot-claim");
                Ok(BotRoutineModelIdentity {
                    bot_incarnation: "inc-1".into(),
                    routine_incarnation: rid.map(|r| {
                        assert_eq!(r, task_id);
                        "r-inc-1".into()
                    }),
                })
            }),
            snapshot: Arc::new(move |_| Ok(make_snap())),
            supported_thinking_levels: Arc::new(|_, _| Ok(vec!["off".into(), "high".into()])),
            default_choice: Arc::new(move |_| {
                let s = make_snap();
                let b = bind_bot_provider_model(&BindBotProviderModelInput {
                    provider_id: &pid,
                    model_id: &mid_a,
                    catalog_revision: &s.catalog.revision,
                    snapshot: &s,
                    require_images: Some(false),
                })
                .unwrap();
                Ok(BotExecutionModelChoice { binding: b, thinking_level: "off".into() })
            }),
            delivery_quiet: None,
            companion_choice: None,
            now: Some(Arc::new(|| 1_000)),
            changed: None,
        })
    };

    let store = ScheduleStore::at_dir(root.clone(), None).unwrap();
    let next_year = coming_year(1, 2, 9);
    let task = store
        .save(
            ScheduledTaskSaveInput {
                bot_id: Some("bot-claim".into()),
                name: "Original fire".into(),
                mode: "llm".into(),
                cron: "0 9 * * *".into(),
                timezone: Some("UTC".into()),
                prompt: Some("Use the accepted choice.".into()),
                routine_schedule: Some(BotRoutineSchedule::Once {
                    date: format!("{next_year}-01-02"),
                    time: "09:00".into(),
                }),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let due = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) - 1_000;
    store.update_runtime(&task.id, Some(Some(due)), None, None, None).unwrap();

    // Select model A
    let models1 = open_models(task.id.clone());
    let snap = make_snap();
    let pid = snap.catalog.providers[0].id.clone();
    let mid_a = snap.catalog.providers[0].models.iter().find(|m| m.label == "Model A").unwrap().id.clone();
    let mid_b = snap.catalog.providers[0].models.iter().find(|m| m.label == "Model B").unwrap().id.clone();
    let rev = models1.read("bot-claim", &task.id).unwrap().revision;
    assert!(
        models1
            .save(
                &BotRoutineModelSave {
                    bot_id: "bot-claim".into(),
                    routine_id: task.id.clone(),
                    mutation_id: "00000000-0000-4000-8000-000000000001".into(),
                    expected_revision: rev,
                    catalog_revision: snap.catalog.revision.clone(),
                    selection: BotRoutineModelSelection::Selected {
                        primary: BotRoutineModelChoice {
                            provider_id: pid.clone(),
                            model_id: mid_a,
                            thinking_level: "off".into(),
                        },
                        fallback: None,
                    },
                },
                &BotRoutineModelLifetime::default(),
            )
            .is_ok()
    );

    // Pre-receipt claim runs BEFORE pendingRoutineFires is written; crash right after receipt!
    let store_c = store.clone();
    let models_c = models1.clone();
    let sched_crash = ScheduleServiceCore::new(ScheduleServiceCoreDeps {
        store: store.clone(),
        claim_routine_execution: Some(Arc::new(move |t, trig| {
            assert!(store_c.get(&t.id).unwrap().pending_routine_fires.is_empty());
            let input = bot_routine_execution_input(t, trig)?;
            models_c
                .claim(
                    t.bot_id.as_deref().unwrap(),
                    &BotRoutineClaimInput {
                        request_id: input.request_id,
                        routine_origin: Some(input.routine_origin),
                        scheduled_for: input.routine_timing.scheduled_for,
                        timezone: input.routine_timing.timezone,
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;
            assert!(store_c.get(&t.id).unwrap().pending_routine_fires.is_empty());
            Ok(())
        })),
        run: Arc::new(|_, _, _, _| Err("simulated SIGKILL after receipt".into())),
        now: None,
    });
    sched_crash.start();

    // Reopen from disk, verify pending receipt exists, edit model to B, then recover!
    let recovered_store = ScheduleStore::at_dir(root, None).unwrap();
    let pending = recovered_store.get(&task.id).unwrap().pending_routine_fires[0].clone();
    assert_eq!(pending.request_id, format!("routine:{}:{due}", task.id));

    let models2 = open_models(task.id.clone());
    let rev2 = models2.read("bot-claim", &task.id).unwrap().revision;
    assert!(
        models2
            .save(
                &BotRoutineModelSave {
                    bot_id: "bot-claim".into(),
                    routine_id: task.id.clone(),
                    mutation_id: "00000000-0000-4000-8000-000000000002".into(),
                    expected_revision: rev2,
                    catalog_revision: snap.catalog.revision,
                    selection: BotRoutineModelSelection::Selected {
                        primary: BotRoutineModelChoice {
                            provider_id: pid,
                            model_id: mid_b,
                            thinking_level: "off".into(),
                        },
                        fallback: None,
                    },
                },
                &BotRoutineModelLifetime::default(),
            )
            .is_ok()
    );

    let recovered_models = open_models(task.id.clone());
    let used = Arc::new(Mutex::new(String::new()));
    let used_c = used.clone();
    let sess = FakeSession::new(false);
    sess.st.lock().unwrap().claim_override = Some(Arc::new(move |bot_id, input| {
        let claim = recovered_models
            .claim(
                bot_id,
                &BotRoutineClaimInput {
                    request_id: input.request_id.clone(),
                    routine_origin: Some(input.routine_origin.clone()),
                    scheduled_for: input.routine_timing.scheduled_for,
                    timezone: input.routine_timing.timezone.clone(),
                    ..Default::default()
                },
            )
            .map_err(|e| e.to_string())?;
        *used_c.lock().unwrap() = claim.primary.binding.source_model_id;
        Ok(claim.id)
    }));
    let exec = BotRoutineExecutor::new(BotRoutineExecutorDeps {
        store: recovered_store.clone(),
        ports: Arc::new(move || Ok(sess.clone() as Arc<dyn BotRoutineExecutorPorts>)),
        deliver: None,
        after_run: None,
        hook_dispatch: None,
        analytics: None,
        broadcast: None,
        now: None,
    });
    let sched_rec = ScheduleServiceCore::new(ScheduleServiceCoreDeps {
        store: recovered_store.clone(),
        claim_routine_execution: None,
        run: Arc::new(move |t, rid, trig, sig| {
            exec.run(t, BotRoutineRunOptions { run_id: rid, trigger: trig, signal: sig })
        }),
        now: None,
    });
    sched_rec.start();
    assert_eq!(*used.lock().unwrap(), "A");
    assert_eq!(recovered_store.run_by_id(&task.id, &pending.request_id).unwrap().result, "success");
}

/// ts: restart observes a Pi submission already admitted for the same fire
#[test]
fn restart_observes_a_pi_submission_already_admitted_for_the_same_fire() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();
    let req_id = format!("routine:{}:{due}", r.id);
    h.session.admit("bot-chef", "Check the inbox.", &req_id);
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed {
        text: "One urgent message.".into(),
    }));

    h.scheduler.start();
    let run = h.store.run_by_id(&r.id, &req_id).unwrap();
    assert_eq!(run.output, "One urgent message.");
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(h.session.st.lock().unwrap().deliveries.len(), 1);
}

/// ts: a paused recurring routine never admits an unfinished claimed fire on restart
#[test]
fn a_paused_recurring_routine_never_admits_an_unfinished_claimed_fire_on_restart() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();
    h.store.set_enabled(&r.id, false).unwrap();

    h.scheduler.start();
    let run = h.store.run_by_id(&r.id, &format!("routine:{}:{due}", r.id)).unwrap();
    assert_eq!(run.result, "blocked");
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 0);
}

/// ts: a paused recurring routine observes a fire Pi had already admitted
#[test]
fn a_paused_recurring_routine_observes_a_fire_pi_had_already_admitted() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();
    let req_id = format!("routine:{}:{due}", r.id);
    h.session.admit("bot-chef", "Check the inbox.", &req_id);
    h.store.set_enabled(&r.id, false).unwrap();
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed {
        text: "One urgent message.".into(),
    }));

    h.scheduler.start();
    let run = h.store.run_by_id(&r.id, &req_id).unwrap();
    assert_eq!(run.result, "success");
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(h.notifications().into_iter().map(|(_, b)| b).collect::<Vec<_>>(), vec!["One urgent message."]);
}

/// ts: a person-paused Bot holds an admitted fire until Resume without resubmitting it
#[test]
fn a_person_paused_bot_holds_an_admitted_fire_until_resume_without_resubmitting_it() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();
    let req_id = format!("routine:{}:{due}", r.id);
    h.session.admit("bot-chef", "Check the inbox.", &req_id);
    h.session
        .st
        .lock()
        .unwrap()
        .states
        .insert("bot-chef".into(), BotSessionState::Paused { since: due, by: "mac".into(), interrupted: None });

    h.scheduler.start();
    assert_eq!(h.store.get(&r.id).unwrap().pending_routine_fires.len(), 1);
    assert!(h.store.run_by_id(&r.id, &req_id).is_none());
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);

    let st_c = h.session.st.clone();
    h.session.st.lock().unwrap().await_override = Some(Arc::new(move |bot_id, _, _| {
        if matches!(st_c.lock().unwrap().states.get(bot_id), Some(BotSessionState::Interrupted { .. })) {
            Ok(BotRoutineSubmissionOutcome::Interrupted { settled: false })
        } else {
            Ok(BotRoutineSubmissionOutcome::Completed { text: "One urgent message.".into() })
        }
    }));
    h.session
        .st
        .lock()
        .unwrap()
        .states
        .insert("bot-chef".into(), BotSessionState::Interrupted { submission_id: "sub-1".into() });
    h.scheduler.retry_pending();
    assert_eq!(h.store.get(&r.id).unwrap().pending_routine_fires.len(), 1);
    assert!(h.store.run_by_id(&r.id, &req_id).is_none());

    h.session.st.lock().unwrap().states.insert("bot-chef".into(), BotSessionState::Idle);
    h.scheduler.retry_pending();
    let recovered = h.store.run_by_id(&r.id, &req_id).unwrap();
    assert_eq!(recovered.result, "success");
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(h.notifications().into_iter().map(|(_, b)| b).collect::<Vec<_>>(), vec!["One urgent message."]);
}

/// ts: restart completes delivery after a run was recorded without re-running Pi
#[test]
fn restart_completes_delivery_after_a_run_was_recorded_without_re_running_pi() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();
    let req_id = format!("routine:{}:{due}", r.id);
    let fin = h.now.load(Ordering::SeqCst);
    h.store
        .record_run(ScheduledRun {
            id: req_id.clone(),
            task_id: r.id.clone(),
            chat_id: None,
            started_at: due,
            finished_at: fin,
            routine_timing: None,
            result: "success".into(),
            reason: None,
            output: "One urgent message.".into(),
            error: None,
            failure: None,
            claim_check: None,
            fingerprint: None,
        })
        .unwrap();
    h.store.update_runtime(&r.id, None, Some(None), Some(None), None).unwrap();

    h.scheduler.start();
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 0);
    assert_eq!(h.notifications().into_iter().map(|(_, b)| b).collect::<Vec<_>>(), vec!["One urgent message."]);
    assert_eq!(h.store.get(&r.id).unwrap().last_result.as_deref(), Some("success"));
    assert_eq!(h.store.get(&r.id).unwrap().last_run_at, Some(fin));
}

/// ts: an unavailable runtime and delivery cannot overwrite a saved answer awaiting delivery
#[test]
fn an_unavailable_runtime_and_delivery_cannot_overwrite_a_saved_answer_awaiting_delivery() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();
    let req_id = format!("routine:{}:{due}", r.id);
    h.store
        .record_run(ScheduledRun {
            id: req_id.clone(),
            task_id: r.id.clone(),
            chat_id: None,
            started_at: due,
            finished_at: h.now.load(Ordering::SeqCst),
            routine_timing: None,
            result: "success".into(),
            reason: None,
            output: "One urgent message.".into(),
            error: None,
            failure: None,
            claim_check: None,
            fingerprint: None,
        })
        .unwrap();

    let unavailable = BotRoutineExecutor::new(BotRoutineExecutorDeps {
        store: h.store.clone(),
        ports: Arc::new(|| Err("Bot runtime unavailable.".into())),
        deliver: Some(Arc::new(|_| Err("The delivery queue is unavailable.".into()))),
        after_run: None,
        hook_dispatch: None,
        analytics: None,
        broadcast: None,
        now: None,
    });
    let prev = unavailable
        .run(
            &h.store.get(&r.id).unwrap(),
            BotRoutineRunOptions {
                run_id: Some(req_id.clone()),
                trigger: Some(ScheduledRunTrigger::Automatic { fire_time: due, routine_timing: None }),
                signal: BotAbortSignal::new(),
            },
        )
        .unwrap();
    assert_eq!(prev.result, "success");
    assert_eq!(h.store.run_by_id(&r.id, &req_id).unwrap().output, "One urgent message.");
    assert_eq!(h.store.get(&r.id).unwrap().pending_routine_fires.len(), 1);

    h.scheduler.start();
    assert_eq!(h.notifications().into_iter().map(|(_, b)| b).collect::<Vec<_>>(), vec!["One urgent message."]);
}

/// ts: delivery never waits for the Bot runtime
#[test]
fn delivery_never_waits_for_the_bot_runtime() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();
    let req_id = format!("routine:{}:{due}", r.id);
    h.store
        .record_run(ScheduledRun {
            id: req_id.clone(),
            task_id: r.id.clone(),
            chat_id: None,
            started_at: due,
            finished_at: h.now.load(Ordering::SeqCst),
            routine_timing: None,
            result: "success".into(),
            reason: None,
            output: "One urgent message.".into(),
            error: None,
            failure: None,
            claim_check: None,
            fingerprint: None,
        })
        .unwrap();

    let bodies = Arc::new(Mutex::new(Vec::new()));
    let b_c = bodies.clone();
    let executor = BotRoutineExecutor::new(BotRoutineExecutorDeps {
        store: h.store.clone(),
        ports: Arc::new(|| Err("Bot runtime unavailable.".into())),
        deliver: Some(Arc::new(move |d| {
            b_c.lock().unwrap().push(d.body);
            Ok(())
        })),
        after_run: None,
        hook_dispatch: None,
        analytics: None,
        broadcast: None,
        now: None,
    });
    executor
        .run(
            &h.store.get(&r.id).unwrap(),
            BotRoutineRunOptions {
                run_id: Some(req_id),
                trigger: Some(ScheduledRunTrigger::Automatic { fire_time: due, routine_timing: None }),
                signal: BotAbortSignal::new(),
            },
        )
        .unwrap();
    assert_eq!(*bodies.lock().unwrap(), vec!["One urgent message."]);
    assert!(h.store.get(&r.id).unwrap().pending_routine_fires.is_empty());
}

/// ts: a replayed event run observes the turn admitted before a quit, and a recorded one never sends again
#[test]
fn a_replayed_event_run_observes_the_turn_admitted_before_a_quit_and_a_recorded_one_never_sends_again() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Receipts".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Sort the receipts.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let task = h.store.get(&r.id).unwrap();
    let trig =
        ScheduledRunTrigger::Event { event_id: "e1".into(), source: "file_change".into(), payload: "a.pdf".into() };
    let req_id = bot_routine_request_id(&task.id, &trig);
    h.session.st.lock().unwrap().submissions.insert(req_id.clone(), "sub-admitted".into());

    let replayed = h.run(&task, Some(&req_id), Some(trig.clone()));
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 0);
    assert_eq!(replayed.result, "success");
    assert_eq!(replayed.id, req_id);
    assert_eq!(h.session.st.lock().unwrap().deliveries.len(), 1);

    let again = h.run(&task, Some(&req_id), Some(trig));
    assert_eq!(again.id, req_id);
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 0);
    assert_eq!(h.store.runs(&task.id).iter().filter(|e| e.id == req_id).count(), 1);
}

/// ts: an event run whose reply is lost after admission stays unknown, and its replay observes the same turn
#[test]
fn an_event_run_whose_reply_is_lost_after_admission_stays_unknown_and_its_replay_observes_the_same_turn() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Hook".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "React to the call.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let task = h.store.get(&r.id).unwrap();
    let trig = ScheduledRunTrigger::Event { event_id: "w9".into(), source: "webhook".into(), payload: "{}".into() };
    let req_id = bot_routine_request_id(&task.id, &trig);
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Err("The reply stream dropped.".into()));

    let lost = h.run(&task, Some(&req_id), Some(trig.clone()));
    assert_eq!(lost.result, "blocked");
    assert_ne!(lost.id, req_id);
    assert_eq!(h.session.st.lock().unwrap().deliveries.len(), 0);

    let replayed = h.run(&task, Some(&req_id), Some(trig));
    assert_eq!(replayed.id, req_id);
    assert_eq!(replayed.result, "success");
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
}

/// ts: recovery waits for another run on the Bot routine and still submits its pending fire
#[test]
fn recovery_waits_for_another_run_on_the_bot_routine_and_still_submits_its_pending_fire() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();

    let gate = Gate::new();
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Deferred(gate.clone()));
    let sched_m = h.scheduler.clone();
    let rid = r.id.clone();
    let manual_handle = std::thread::spawn(move || sched_m.run_now(&rid, None, None));
    gate.wait_entered();
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);

    let sched_s = h.scheduler.clone();
    let start_handle = std::thread::spawn(move || sched_s.start());
    gate.resolve(BotRoutineSubmissionOutcome::Completed { text: "Manual check complete.".into() });
    manual_handle.join().unwrap().unwrap();
    start_handle.join().unwrap();

    let run = h.store.run_by_id(&r.id, &format!("routine:{}:{due}", r.id)).unwrap();
    assert_eq!(run.result, "success");
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 2);
}

/// ts: an ambiguous Pi admission stays pending and restart observes its original submission
#[test]
fn an_ambiguous_pi_admission_stays_pending_and_restart_observes_its_original_submission() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();
    h.session.st.lock().unwrap().fail_after_next_admission = true;
    let req_id = format!("routine:{}:{due}", r.id);
    let first = h.run(
        &h.store.get(&r.id).unwrap(),
        Some(&req_id),
        Some(ScheduledRunTrigger::Automatic { fire_time: due, routine_timing: None }),
    );
    assert_eq!(first.result, "blocked");
    assert_eq!(h.store.get(&r.id).unwrap().pending_routine_fires.len(), 1);

    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed {
        text: "One urgent message.".into(),
    }));
    h.scheduler.start();
    let recovered = h.store.run_by_id(&r.id, &req_id).unwrap();
    assert_eq!(recovered.result, "success");
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(h.notifications().into_iter().map(|(_, b)| b).collect::<Vec<_>>(), vec!["One urgent message."]);
}

/// ts: a pending fire retries while Aiden stays open after an ambiguous admission
#[test]
fn a_pending_fire_retries_while_aiden_stays_open_after_an_ambiguous_admission() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.scheduler.start();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();
    h.session.st.lock().unwrap().fail_after_next_admission = true;
    let req_id = format!("routine:{}:{due}", r.id);
    h.run(
        &h.store.get(&r.id).unwrap(),
        Some(&req_id),
        Some(ScheduledRunTrigger::Automatic { fire_time: due, routine_timing: None }),
    );
    assert_eq!(h.store.get(&r.id).unwrap().pending_routine_fires.len(), 1);

    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed {
        text: "One urgent message.".into(),
    }));
    h.scheduler.retry_pending();
    let recovered = h.store.run_by_id(&r.id, &req_id).unwrap();
    assert_eq!(recovered.result, "success");
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(h.notifications().into_iter().map(|(_, b)| b).collect::<Vec<_>>(), vec!["One urgent message."]);
}

/// ts: an automatic send failure before Pi admission is a visible terminal error
#[test]
fn an_automatic_send_failure_before_pi_admission_is_a_visible_terminal_error() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();
    h.session.st.lock().unwrap().fail_before_next_admission = true;

    let run = h.run(
        &h.store.get(&r.id).unwrap(),
        None,
        Some(ScheduledRunTrigger::Automatic { fire_time: due, routine_timing: None }),
    );
    assert_eq!(run.result, "error");
    assert!(run.error.as_deref().unwrap_or("").contains("profile is unavailable"));
    assert!(h.store.get(&r.id).unwrap().pending_routine_fires.is_empty());
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 0);
    assert_eq!(h.session.st.lock().unwrap().deliveries.len(), 1);
}

/// ts: cancelling an admitted automatic turn leaves the fire for idempotent recovery
#[test]
fn cancelling_an_admitted_automatic_turn_leaves_the_fire_for_idempotent_recovery() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();

    let gate = Gate::new();
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Deferred(gate.clone()));
    let signal = BotAbortSignal::new();
    let req_id = format!("routine:{}:{due}", r.id);
    let exec_c = h.executor.clone();
    let task = h.store.get(&r.id).unwrap();
    let sig_c = signal.clone();
    let req_c = req_id.clone();
    let first_handle = std::thread::spawn(move || {
        exec_c
            .run(
                &task,
                BotRoutineRunOptions {
                    run_id: Some(req_c),
                    trigger: Some(ScheduledRunTrigger::Automatic { fire_time: due, routine_timing: None }),
                    signal: sig_c,
                },
            )
            .unwrap()
    });
    gate.wait_entered();
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    signal.abort("cancelled");
    let interrupted = first_handle.join().unwrap();
    assert_eq!(interrupted.result, "blocked");
    assert!(h.store.run_by_id(&r.id, &req_id).is_none());
    assert_eq!(h.store.get(&r.id).unwrap().pending_routine_fires.len(), 1);

    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed {
        text: "One urgent message.".into(),
    }));
    h.scheduler.start();
    let recovered = h.store.run_by_id(&r.id, &req_id).unwrap();
    assert_eq!(recovered.result, "success");
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(h.notifications().into_iter().map(|(_, b)| b).collect::<Vec<_>>(), vec!["One urgent message."]);
}

/// ts: a failed delivery handoff leaves the saved result for restart
#[test]
fn a_failed_delivery_handoff_leaves_the_saved_result_for_restart() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily reminder".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&r.id, due, Some(due + 60_000)).unwrap();
    h.session.st.lock().unwrap().fail_next_delivery = true;
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed {
        text: "One urgent message.".into(),
    }));
    let req_id = format!("routine:{}:{due}", r.id);
    h.run(
        &h.store.get(&r.id).unwrap(),
        None,
        Some(ScheduledRunTrigger::Automatic { fire_time: due, routine_timing: None }),
    );
    assert_eq!(h.store.get(&r.id).unwrap().pending_routine_fires.len(), 1);

    h.scheduler.start();
    assert!(h.store.get(&r.id).unwrap().pending_routine_fires.is_empty());
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(h.notifications().into_iter().map(|(_, b)| b).collect::<Vec<_>>(), vec!["One urgent message."]);
    let _ = req_id;
}

/// ts: a firing routine submits to its Bot with a stable routine request id
#[test]
fn a_firing_routine_submits_to_its_bot_with_a_stable_routine_request_id() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Weekly meal prep".into(),
            schedule: BotRoutineSchedule::Weekly { days: vec![0], time: "08:41".into() },
            prompt: "Plan this week's dinners.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let due = h.store.get(&r.id).unwrap().next_run_at.unwrap();
    h.now.store(due, Ordering::SeqCst);
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed {
        text: "Monday: lentil soup.".into(),
    }));

    h.scheduler.trigger_job(&r.id).unwrap();
    let sends = h.session.st.lock().unwrap().sends.clone();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].0, "bot-chef");
    assert_eq!(sends[0].1.request_id, format!("routine:{}:{due}", r.id));
    assert_eq!(
        sends[0].1.text,
        "Plan this week's dinners.\n\nIf there is nothing new to report, reply exactly [SILENT]."
    );
    assert!(sends[0].1.if_not_interrupted);
    assert_eq!(sends[0].1.label.as_deref(), Some("Weekly meal prep"));
    assert_eq!(
        sends[0].1.routine_timing,
        Some(BotRoutineTiming { scheduled_for: Some(due), timezone: Some("UTC".into()) })
    );
    let runs = h.store.runs(&r.id);
    assert_eq!(runs[0].result, "success");
    assert_eq!(runs[0].output, "Monday: lentil soup.");
    assert!(runs[0].chat_id.is_none());
    assert!(h.store.get(&r.id).unwrap().chat_id.is_none());
    assert_eq!(h.notifications(), vec![(r.id, "Monday: lentil soup.".into())]);
}

/// ts: a routine freezes its execution before state work and an explicit choice can run without the Bot default
#[test]
fn a_routine_freezes_its_execution_before_state_work_and_an_explicit_choice_can_run_without_the_bot_default() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Selected model".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Use the reviewed routine model.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let frozen = Arc::new(AtomicBool::new(false));
    let f1 = frozen.clone();
    let f2 = frozen.clone();
    h.session.st.lock().unwrap().claim_override = Some(Arc::new(move |_, _| {
        f1.store(true, Ordering::SeqCst);
        Ok("host-frozen-choice".into())
    }));
    h.session.st.lock().unwrap().state_override = Some(Arc::new(move |_| {
        assert!(f2.load(Ordering::SeqCst));
        Ok(BotSessionState::NeedsModel)
    }));

    let run = h.run(&h.store.get(&r.id).unwrap(), None, None);
    assert_eq!(run.result, "success");
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert!(h.session.st.lock().unwrap().sends[0].1.routine_timing.as_ref().and_then(|t| t.scheduled_for).is_none());
}

/// ts: a refused execution claim reaches neither Bot state/default resolution nor submission
#[test]
fn a_refused_execution_claim_reaches_neither_bot_state_default_resolution_nor_submission() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Unavailable choice".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Do not substitute the default.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let state_reads = Arc::new(AtomicI64::new(0));
    let sr = state_reads.clone();
    h.session.st.lock().unwrap().state_override = Some(Arc::new(move |_| {
        sr.fetch_add(1, Ordering::SeqCst);
        Ok(BotSessionState::Idle)
    }));
    h.session.st.lock().unwrap().claim_override =
        Some(Arc::new(|_, _| Err("The selected routine model is unavailable.".into())));

    let run = h.run(&h.store.get(&r.id).unwrap(), None, None);
    assert_eq!(run.result, "error");
    assert!(run.error.as_deref().unwrap_or("").contains("selected routine model is unavailable"));
    assert_eq!(state_reads.load(Ordering::SeqCst), 0);
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 0);
}

/// ts: restart after a DST fire claim preserves the original instant and timezone despite edits and a late start
#[test]
fn restart_after_a_dst_fire_claim_preserves_the_original_instant_and_timezone_despite_edits_and_a_late_start() {
    let h = Harness::new(Some(utc_ms(2026, 10, 31, 12, 0, 0)), false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "DST reminder".into(),
            schedule: BotRoutineSchedule::Once { date: "2026-11-01".into(), time: "01:30".into() },
            prompt: "Original instructions.".into(),
            timezone: Some("America/New_York".into()),
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let orig = h.store.get(&r.id).unwrap();
    // First 01:30 on fall-back day is EDT -> 05:30Z
    assert_eq!(orig.next_run_at, Some(utc_ms(2026, 11, 1, 5, 30, 0)));
    h.store.claim_routine_fire(&r.id, orig.next_run_at.unwrap(), None).unwrap();
    let cur = h.store.get(&r.id).unwrap();
    h.routines
        .update(BotRoutineUpdateInput {
            bot_id: "bot-chef".into(),
            id: r.id.clone(),
            expected_updated_at: cur.updated_at,
            name: None,
            schedule: None,
            prompt: Some("Future instructions.".into()),
            timezone: Some("Asia/Tokyo".into()),
            enabled: None,
        })
        .unwrap();

    h.now.store(utc_ms(2026, 11, 1, 8, 0, 0), Ordering::SeqCst);
    h.scheduler.start();
    let run = h.store.run_by_id(&r.id, &format!("routine:{}:{}", r.id, orig.next_run_at.unwrap())).unwrap();
    assert_eq!(run.started_at, utc_ms(2026, 11, 1, 8, 0, 0));
    assert_eq!(
        run.routine_timing,
        Some(BotRoutineTiming {
            scheduled_for: Some(utc_ms(2026, 11, 1, 5, 30, 0)),
            timezone: Some("America/New_York".into()),
        })
    );
    assert_eq!(h.session.st.lock().unwrap().sends[0].1.routine_timing, run.routine_timing);
    assert!(h.session.st.lock().unwrap().sends[0].1.text.starts_with("Original instructions."));
}

/// ts: sleep spanning DST coalesces a recurring Bot routine to the newest relevant occurrence
#[test]
fn sleep_spanning_dst_coalesces_a_recurring_bot_routine_to_the_newest_relevant_occurrence() {
    let h = Harness::new(Some(utc_ms(2026, 10, 30, 12, 0, 0)), false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Morning status".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Check today's status.".into(),
            timezone: Some("America/New_York".into()),
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    assert_eq!(h.store.get(&r.id).unwrap().next_run_at, Some(utc_ms(2026, 10, 30, 13, 0, 0)));

    h.now.store(utc_ms(2026, 11, 3, 15, 0, 0), Ordering::SeqCst);
    h.scheduler.start();
    let scheduled_for = utc_ms(2026, 11, 3, 14, 0, 0);
    let run = h.store.run_by_id(&r.id, &format!("routine:{}:{scheduled_for}", r.id)).unwrap();
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(run.started_at, utc_ms(2026, 11, 3, 15, 0, 0));
    assert_eq!(
        run.routine_timing,
        Some(BotRoutineTiming { scheduled_for: Some(scheduled_for), timezone: Some("America/New_York".into()) })
    );
    assert_eq!(h.store.get(&r.id).unwrap().next_run_at, Some(utc_ms(2026, 11, 4, 14, 0, 0)));
}

/// ts: firing the same scheduled time twice submits once and stays quiet the second time
#[test]
fn firing_the_same_scheduled_time_twice_submits_once_and_stays_quiet_the_second_time() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Morning check".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Anything due today?".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let task = h.store.get(&r.id).unwrap();
    let trig = ScheduledRunTrigger::Automatic { fire_time: 1_800_000_000_000, routine_timing: None };
    let first = h.run(&task, None, Some(trig.clone()));
    let second = h.run(&task, None, Some(trig));
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(first.result, "success");
    assert_eq!(second.result, "skipped");
    assert_eq!(second.reason.as_deref(), Some("duplicate"));
    assert_eq!(h.notifications().len(), 1);

    h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 1_800_000_060_000, routine_timing: None }));
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 2);
}

/// ts: failures always surface, even when the Bot would otherwise stay silent
#[test]
fn failures_always_surface_even_when_the_bot_would_otherwise_stay_silent() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Inbox sweep".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Tell me about urgent mail.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let task = h.store.get(&r.id).unwrap();
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Failed {
        error: "The AI service is unreachable.".into(),
        reason: None,
        detail: None,
    }));
    let failed = h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }));
    assert_eq!(failed.result, "error");
    assert_eq!(failed.error.as_deref(), Some("The AI service is unreachable."));

    h.session.st.lock().unwrap().states.insert("bot-scout".into(), BotSessionState::NeedsModel);
    let no_model = h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 2, routine_timing: None }));
    assert_eq!(no_model.result, "error");
    assert!(no_model.error.as_deref().unwrap_or("").contains("needs an AI model"));
    assert_eq!(
        h.notifications().into_iter().map(|(_, b)| b).collect::<Vec<_>>(),
        vec!["The AI service is unreachable.", "This Bot needs an AI model before its routines can run."]
    );
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
}

/// ts: records a classified failure on the run
#[test]
fn records_a_classified_failure_on_the_run() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Inbox sweep".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Tell me about urgent mail.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let task = h.store.get(&r.id).unwrap();
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Failed {
        error: "model_error".into(),
        reason: Some("model_error".into()),
        detail: Some("429 rate limit".into()),
    }));
    let run = h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }));
    assert_eq!(run.result, "error");
    assert_eq!(run.failure.as_ref().unwrap().kind, BotRoutineFailureKind::Temporary);
    assert_eq!(run.failure.as_ref().unwrap().code, "rate_limit");
    assert!(run.error.as_deref().unwrap_or("").contains("429 rate limit"));
    assert_ne!(run.error.as_deref(), Some("model_error"));
    let stored = &h.store.runs(&r.id)[0];
    assert_eq!(stored.failure.as_ref().unwrap().kind, BotRoutineFailureKind::Temporary);
}

/// ts: a Bot session refusal from the send is classified, not recorded as a generic failure
#[test]
fn a_bot_session_refusal_from_the_send_is_classified_not_recorded_as_a_generic_failure() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Inbox sweep".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Tell me about urgent mail.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.session.st.lock().unwrap().send_override = Some(Arc::new(|_, _| {
        Err(BotRoutineSendError::session("needs_model", "This Bot needs an AI model before it can run."))
    }));
    let run = h.run(
        &h.store.get(&r.id).unwrap(),
        None,
        Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }),
    );
    assert_eq!(run.result, "error");
    assert_eq!(run.failure.as_ref().unwrap().kind, BotRoutineFailureKind::ModelSetup);
    assert_eq!(run.failure.as_ref().unwrap().code, "needs_model");
    assert!(run.error.as_deref().unwrap_or("").contains("needs an AI model"));
    assert_eq!(h.store.runs(&r.id)[0].failure.as_ref().unwrap().kind, BotRoutineFailureKind::ModelSetup);
    assert_eq!(h.notifications().len(), 1);
    assert_eq!(Some(h.notifications()[0].1.as_str()), run.error.as_deref());
}

/// ts: a provider detail carrying a credential is redacted on the run and its notification
#[test]
fn a_provider_detail_carrying_a_credential_is_redacted_on_the_run_and_its_notification() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Inbox sweep".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Tell me about urgent mail.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let secret = "sk-live-2f4c9a1b8e7d6c5f4a3b2c1d";
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Failed {
        error: "model_error".into(),
        reason: Some("model_error".into()),
        detail: Some(format!("401 Unauthorized: api key {secret} was rejected")),
    }));
    let run = h.run(
        &h.store.get(&r.id).unwrap(),
        None,
        Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }),
    );
    assert_eq!(run.result, "error");
    assert_eq!(run.failure.as_ref().unwrap().kind, BotRoutineFailureKind::SignIn);
    assert!(run.error.as_deref().unwrap_or("").contains("401 Unauthorized"));
    assert!(run.error.as_deref().unwrap_or("").contains("[redacted]"));
    assert!(!run.error.as_deref().unwrap_or("").contains(secret));
    assert!(!run.failure.as_ref().unwrap().detail.as_deref().unwrap_or("").contains(secret));

    let stored = &h.store.runs(&r.id)[0];
    assert!(!stored.error.as_deref().unwrap_or("").contains(secret));
    assert_eq!(h.notifications().len(), 1);
    assert!(h.notifications()[0].1.contains("401 Unauthorized"));
    assert!(!h.notifications()[0].1.contains(secret));
}

/// ts: a routine that fires while its Bot is paused is skipped without touching the paused turn
#[test]
fn a_routine_that_fires_while_its_bot_is_paused_is_skipped_without_touching_the_paused_turn() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Weekly meal prep".into(),
            schedule: BotRoutineSchedule::Weekly { days: vec![0], time: "08:41".into() },
            prompt: "Plan this week's dinners.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.session
        .st
        .lock()
        .unwrap()
        .states
        .insert("bot-chef".into(), BotSessionState::Interrupted { submission_id: "sub-paused".into() });
    let due = h.store.get(&r.id).unwrap().next_run_at.unwrap();
    h.now.store(due, Ordering::SeqCst);
    h.scheduler.trigger_job(&r.id).unwrap();

    let runs = h.store.runs(&r.id);
    assert_eq!(runs[0].result, "skipped");
    assert_eq!(runs[0].reason.as_deref(), Some("bot_paused"));
    assert!(h.session.st.lock().unwrap().sends.is_empty());
    assert_eq!(h.session.st.lock().unwrap().resume_calls, 0);
    assert_eq!(h.session.st.lock().unwrap().dismiss_calls, 0);
    assert!(h.notifications().is_empty());
    assert!(h.store.get(&r.id).unwrap().enabled);
    assert!(h.store.get(&r.id).unwrap().next_run_at.unwrap() > due);
}

/// ts: a routine that fires while the person paused its Bot is skipped quietly and never caught up
#[test]
fn a_routine_that_fires_while_the_person_paused_its_bot_is_skipped_quietly_and_never_caught_up() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Weekly meal prep".into(),
            schedule: BotRoutineSchedule::Weekly { days: vec![0], time: "08:41".into() },
            prompt: "Plan this week's dinners.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.session.st.lock().unwrap().states.insert(
        "bot-chef".into(),
        BotSessionState::Paused {
            since: 1_700_000_000_000,
            by: "mac".into(),
            interrupted: Some("sub-under-pause".into()),
        },
    );
    let due = h.store.get(&r.id).unwrap().next_run_at.unwrap();
    h.now.store(due, Ordering::SeqCst);
    h.scheduler.trigger_job(&r.id).unwrap();

    let runs = h.store.runs(&r.id);
    assert_eq!(runs[0].result, "skipped");
    assert_eq!(runs[0].reason.as_deref(), Some("paused_by_person"));
    assert!(h.session.st.lock().unwrap().sends.is_empty());
    assert!(h.notifications().is_empty());

    h.session.st.lock().unwrap().states.insert("bot-chef".into(), BotSessionState::Idle);
    let cu = BotRoutineCatchUp::new(h.store.clone(), h.scheduler.clone(), None);
    assert!(cu.catch_up("bot-chef").is_empty());
    assert!(h.session.st.lock().unwrap().sends.is_empty());
}

/// ts: a Bot paused between the state check and the send records a pause skip
#[test]
fn a_bot_paused_between_the_state_check_and_the_send_records_a_pause_skip() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Inbox check".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Anything new?".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.session.st.lock().unwrap().send_override = Some(Arc::new(|_, _| {
        Err(BotRoutineSendError::session("paused_by_person", "This Bot is paused. Resume it to continue."))
    }));
    let run = h.run(
        &h.store.get(&r.id).unwrap(),
        None,
        Some(ScheduledRunTrigger::Automatic { fire_time: 1_800_000_000_000, routine_timing: None }),
    );
    assert_eq!(run.result, "skipped");
    assert_eq!(run.reason.as_deref(), Some("paused_by_person"));
    assert!(h.notifications().is_empty());
}

/// ts: pausing a Bot while its routine runs records a pause skip instead of a failure
#[test]
fn pausing_a_bot_while_its_routine_runs_records_a_pause_skip_instead_of_a_failure() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Inbox check".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Anything new?".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let st_c = h.session.st.clone();
    h.session.st.lock().unwrap().await_override = Some(Arc::new(move |_, _, _| {
        st_c.lock().unwrap().states.insert(
            "bot-chef".into(),
            BotSessionState::Paused { since: 1_700_000_000_000, by: "mac".into(), interrupted: Some("sub-1".into()) },
        );
        Ok(BotRoutineSubmissionOutcome::Interrupted { settled: true })
    }));
    let run = h.run(&h.store.get(&r.id).unwrap(), None, Some(ScheduledRunTrigger::Manual { key: "k1".into() }));
    assert_eq!(run.result, "skipped");
    assert_eq!(run.reason.as_deref(), Some("paused_by_person"));
    assert!(run.error.is_none());
    assert!(h.notifications().is_empty());

    h.session.st.lock().unwrap().states.insert("bot-chef".into(), BotSessionState::Idle);
    let st_c2 = h.session.st.clone();
    h.session.st.lock().unwrap().await_override = Some(Arc::new(move |_, _, _| {
        st_c2
            .lock()
            .unwrap()
            .states
            .insert("bot-chef".into(), BotSessionState::Interrupted { submission_id: "sub-2".into() });
        Ok(BotRoutineSubmissionOutcome::Interrupted { settled: true })
    }));
    let quit = h.run(&h.store.get(&r.id).unwrap(), None, Some(ScheduledRunTrigger::Manual { key: "k2".into() }));
    assert_eq!(quit.result, "error");
    assert_eq!(h.notifications().len(), 1);
}

/// ts: the skipped-while-paused count covers only this Bot's pause skips since the pause began
#[test]
fn the_skipped_while_paused_count_covers_only_this_bots_pause_skips_since_the_pause_began() {
    let h = Harness::new(None, false, false);
    let since = 1_800_000_000_000i64;
    let mk = |bot: &str, name: &str| {
        h.now.fetch_add(1, Ordering::SeqCst);
        h.routines
            .create(BotRoutineCreateInput {
                bot_id: bot.into(),
                name: name.into(),
                schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
                prompt: "P.".into(),
                timezone: None,
                source_proposal_id: None,
                wake_up: None,
                enabled: None,
            })
            .unwrap()
    };
    let digest = mk("bot-chef", "Daily digest");
    let prep = mk("bot-chef", "Meal prep");
    let quiet = mk("bot-chef", "Quiet one");
    let other = mk("bot-scout", "Scout sweep");
    let skip = |task_id: &str, started_at: i64, reason: &str| {
        h.store
            .record_run(ScheduledRun {
                id: String::new(),
                task_id: task_id.into(),
                chat_id: None,
                started_at,
                finished_at: started_at,
                routine_timing: None,
                result: "skipped".into(),
                reason: Some(reason.into()),
                output: String::new(),
                error: None,
                failure: None,
                claim_check: None,
                fingerprint: None,
            })
            .unwrap();
    };
    skip(&digest.id, since - 60_000, "paused_by_person");
    skip(&digest.id, since + 60_000, "paused_by_person");
    skip(&digest.id, since + 120_000, "paused_by_person");
    skip(&prep.id, since + 60_000, "paused_by_person");
    skip(&quiet.id, since + 60_000, "bot_paused");
    skip(&other.id, since + 60_000, "paused_by_person");

    assert_eq!(
        count_skipped_while_paused(&h.store, "bot-chef", since),
        vec![
            SkippedWhilePausedCount { routine_id: digest.id, name: "Daily digest".into(), count: 2 },
            SkippedWhilePausedCount { routine_id: prep.id, name: "Meal prep".into(), count: 1 },
        ]
    );
    assert!(count_skipped_while_paused(&h.store, "bot-chef", since + 600_000).is_empty());
}

/// ts: Run now starts one run of the Bot's own routine and refuses another Bot's
#[test]
fn run_now_starts_one_run_of_the_bots_own_routine_and_refuses_another_bots() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily digest".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Digest.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    assert!(
        h.routines
            .run_now(BotRoutineRunNowInput {
                bot_id: "bot-scout".into(),
                routine_id: r.id.clone(),
                expected_updated_at: None,
            })
            .unwrap_err()
            .contains("no longer exists")
    );
    assert!(
        h.routines
            .run_now(BotRoutineRunNowInput {
                bot_id: "bot-chef".into(),
                routine_id: r.id.clone(),
                expected_updated_at: Some(r.updated_at + 1),
            })
            .unwrap_err()
            .contains("changed")
    );
    assert!(h.store.runs(&r.id).is_empty());

    let run_id = h
        .routines
        .run_now(BotRoutineRunNowInput {
            bot_id: "bot-chef".into(),
            routine_id: r.id.clone(),
            expected_updated_at: None,
        })
        .unwrap();
    wait_for_run(&h, &r.id, &run_id);
    let sends = h.session.st.lock().unwrap().sends.clone();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].1.request_id, format!("routine:{}:manual-{run_id}", r.id));
    assert_eq!(sends[0].1.label.as_deref(), Some("Daily digest"));
    let runs = h.store.runs(&r.id);
    assert_eq!(runs[0].id, run_id);
    assert_eq!(runs[0].result, "success");
}

/// ts: Run now on a paused Bot is refused, and records no skip for the next unpause to report
#[test]
fn run_now_on_a_paused_bot_is_refused_and_records_no_skip_for_the_next_unpause_to_report() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Daily digest".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Digest.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.session
        .st
        .lock()
        .unwrap()
        .states
        .insert("bot-chef".into(), BotSessionState::Paused { since: 1_000, by: "mac".into(), interrupted: None });
    assert!(
        h.routines
            .run_now(BotRoutineRunNowInput {
                bot_id: "bot-chef".into(),
                routine_id: r.id.clone(),
                expected_updated_at: None,
            })
            .unwrap_err()
            .contains("paused. Resume it")
    );
    assert!(h.store.runs(&r.id).is_empty());
    assert!(count_skipped_while_paused(&h.store, "bot-chef", 0).is_empty());

    h.session.st.lock().unwrap().states.remove("bot-chef");
    let run_id = h
        .routines
        .run_now(BotRoutineRunNowInput {
            bot_id: "bot-chef".into(),
            routine_id: r.id.clone(),
            expected_updated_at: None,
        })
        .unwrap();
    wait_for_run(&h, &r.id, &run_id);
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
}

fn wait_for_run(h: &Harness, task_id: &str, run_id: &str) {
    for _ in 0..1_000 {
        if h.store.runs(task_id).iter().any(|run| run.id == run_id) {
            return;
        }
        std::thread::park_timeout(std::time::Duration::from_millis(5));
    }
    panic!("the run was never recorded");
}

/// ts: a one-off routine runs once and then switches itself off
#[test]
fn a_one_off_routine_runs_once_and_then_switches_itself_off() {
    let h = Harness::new(None, false, false);
    let next_year = coming_year(3, 14, 17);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Party reminder".into(),
            schedule: BotRoutineSchedule::Once { date: format!("{next_year}-03-14"), time: "17:00".into() },
            prompt: "Remind me to buy candles.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let expected = utc_ms(next_year, 3, 14, 17, 0, 0);
    assert_eq!(r.next_run_at, Some(expected));
    h.now.store(expected, Ordering::SeqCst);
    h.scheduler.trigger_job(&r.id).unwrap();

    let latest = h.store.get(&r.id).unwrap();
    assert!(!latest.enabled);
    assert!(latest.next_run_at.is_none());
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
}

/// ts: a one-off fire skipped by a paused Bot catches up once after Resume
#[test]
fn a_one_off_fire_skipped_by_a_paused_bot_catches_up_once_after_resume() {
    let h = Harness::new(None, false, false);
    let next_year = coming_year(3, 14, 17);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Party reminder".into(),
            schedule: BotRoutineSchedule::Once { date: format!("{next_year}-03-14"), time: "17:00".into() },
            prompt: "Remind me to buy candles.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.session
        .st
        .lock()
        .unwrap()
        .states
        .insert("bot-chef".into(), BotSessionState::Interrupted { submission_id: "paused".into() });
    h.now.store(r.next_run_at.unwrap(), Ordering::SeqCst);
    h.scheduler.trigger_job(&r.id).unwrap();
    let missed = h.store.runs(&r.id)[0].clone();
    assert_eq!(missed.reason.as_deref(), Some("bot_paused"));
    assert!(!h.store.get(&r.id).unwrap().enabled);
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 0);

    h.session.st.lock().unwrap().states.insert("bot-chef".into(), BotSessionState::Idle);
    let cu =
        BotRoutineCatchUp::new(h.store.clone(), h.scheduler.clone(), Some(Arc::new(move || missed.started_at + 1)));
    assert_eq!(cu.catch_up("bot-chef").len(), 1);
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(h.session.st.lock().unwrap().sends[0].1.request_id, missed.id);
    assert!(!h.store.get(&r.id).unwrap().enabled);
    assert!(cu.catch_up("bot-chef").is_empty());
}

/// ts: a deferred startup catch-up the Cron already covered never turns the next fire into a duplicate
#[test]
fn a_deferred_startup_catch_up_the_cron_already_covered_never_turns_the_next_fire_into_a_duplicate() {
    let h = Harness::new(Some(utc_ms(2026, 1, 5, 8, 59, 59)), false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Morning check".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Anything due today?".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.store.update_runtime(&r.id, Some(Some(utc_ms(2026, 1, 4, 9, 0, 0))), None, None, None).unwrap();
    let locked = Arc::new(AtomicBool::new(true));
    let l_c = locked.clone();
    h.scheduler.set_catch_up_defer_policy(Arc::new(move || l_c.load(Ordering::SeqCst)));
    h.scheduler.start();

    // Today's 09:00 fire lands while catch-up waits
    h.now.store(utc_ms(2026, 1, 5, 9, 0, 0), Ordering::SeqCst);
    h.scheduler.trigger_job(&r.id).unwrap();

    // Unlock and re-evaluate catch-up (already covered by today's fire)
    locked.store(false, Ordering::SeqCst);
    h.scheduler.reevaluate_catch_up();

    // Tomorrow's 09:00 fire lands
    h.now.store(utc_ms(2026, 1, 6, 9, 0, 0), Ordering::SeqCst);
    h.scheduler.trigger_job(&r.id).unwrap();

    let runs = h.store.runs(&r.id);
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|run| run.result == "success" && run.reason.is_none()));
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 2);
}

/// ts: routines list per Bot with friendly labels and reject a one-off in the past
#[test]
fn routines_list_per_bot_with_friendly_labels_and_reject_a_one_off_in_the_past() {
    let h = Harness::new(None, false, false);
    h.now.fetch_add(1, Ordering::SeqCst);
    h.routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Morning".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Good morning summary.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.now.fetch_add(1, Ordering::SeqCst);
    h.routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Sunday".into(),
            schedule: BotRoutineSchedule::Weekly { days: vec![0], time: "08:41".into() },
            prompt: "Weekly plan.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Other Bot".into(),
            schedule: BotRoutineSchedule::Weekdays { time: "07:30".into() },
            prompt: "Not the chef's.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();

    let listed: Vec<(String, String)> = h.routines.list("bot-chef").into_iter().map(|r| (r.name, r.label)).collect();
    assert_eq!(
        listed,
        vec![("Morning".into(), "Every day at 9:00 AM".into()), ("Sunday".into(), "Every Sunday at 8:41 AM".into()),]
    );
    assert!(
        h.routines
            .create(BotRoutineCreateInput {
                bot_id: "bot-chef".into(),
                name: "Too late".into(),
                schedule: BotRoutineSchedule::Once { date: "2020-01-01".into(), time: "09:00".into() },
                prompt: "Never.".into(),
                timezone: None,
                source_proposal_id: None,
                wake_up: None,
                enabled: None,
            })
            .unwrap_err()
            .contains("future")
    );
    assert!(
        h.routines
            .create(BotRoutineCreateInput {
                bot_id: "bot-gone".into(),
                name: "Orphan".into(),
                schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
                prompt: "Hello?".into(),
                timezone: None,
                source_proposal_id: None,
                wake_up: None,
                enabled: None,
            })
            .unwrap_err()
            .contains("no longer exists")
    );
}

/// ts: updating a routine keeps it with its Bot and refuses another Bot's routine
#[test]
fn updating_a_routine_keeps_it_with_its_bot_and_refuses_another_bots_routine() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Morning".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Good morning summary.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let updated = h
        .routines
        .update(BotRoutineUpdateInput {
            bot_id: "bot-chef".into(),
            id: r.id.clone(),
            expected_updated_at: r.updated_at,
            name: None,
            schedule: Some(BotRoutineSchedule::Weekdays { time: "07:30".into() }),
            prompt: None,
            timezone: None,
            enabled: None,
        })
        .unwrap();
    assert_eq!(updated.label, "Weekdays at 7:30 AM");
    assert_eq!(updated.prompt, "Good morning summary.");
    assert_eq!(h.store.get(&r.id).unwrap().cron, "30 7 * * 1-5");

    assert!(
        h.routines
            .update(BotRoutineUpdateInput {
                bot_id: "bot-scout".into(),
                id: r.id.clone(),
                expected_updated_at: updated.updated_at,
                name: Some("Stolen".into()),
                schedule: None,
                prompt: None,
                timezone: None,
                enabled: None,
            })
            .unwrap_err()
            .contains("no longer exists")
    );
    assert!(
        h.routines
            .update(BotRoutineUpdateInput {
                bot_id: "bot-chef".into(),
                id: r.id.clone(),
                expected_updated_at: r.updated_at,
                name: Some("Stale".into()),
                schedule: None,
                prompt: None,
                timezone: None,
                enabled: None,
            })
            .unwrap_err()
            .contains("changed")
    );
    assert!(
        h.store
            .save(
                ScheduledTaskSaveInput {
                    id: Some(r.id),
                    name: "Moved".into(),
                    mode: "llm".into(),
                    cron: "0 9 * * *".into(),
                    prompt: Some("x".into()),
                    bot_id: Some("bot-scout".into()),
                    ..Default::default()
                },
                None,
            )
            .unwrap_err()
            .contains("another Bot")
    );
}

/// ts: deleting a Bot's routines removes only that Bot's routines and their history
#[test]
fn deleting_a_bots_routines_removes_only_that_bots_routines_and_their_history() {
    let h = Harness::new(None, false, false);
    let chef = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Morning".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Good morning summary.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Evening".into(),
            schedule: BotRoutineSchedule::Daily { time: "19:00".into() },
            prompt: "Evening recap.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let scout = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Inbox".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:00".into() },
            prompt: "Inbox recap.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.run(
        &h.store.get(&chef.id).unwrap(),
        None,
        Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }),
    );
    h.run(
        &h.store.get(&scout.id).unwrap(),
        None,
        Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }),
    );

    let removed = h.routines.delete_routines_for_bot("bot-chef").unwrap();
    assert_eq!(removed.len(), 2);
    assert!(h.routines.list("bot-chef").is_empty());
    assert!(h.store.runs(&chef.id).is_empty());
    assert_eq!(h.routines.list("bot-scout").len(), 1);
    assert_eq!(h.store.runs(&scout.id).len(), 1);
    assert!(h.routines.delete_routines_for_bot("bot-chef").unwrap().is_empty());
}

/// ts: deleting a Bot's routines cancels a routine that is waiting on its reply
#[test]
fn deleting_a_bots_routines_cancels_a_routine_that_is_waiting_on_its_reply() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Morning".into(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
            prompt: "Good morning summary.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::HangUntilAbort);
    let sched_c = h.scheduler.clone();
    let rid = r.id.clone();
    let live = std::thread::spawn(move || sched_c.run_now(&rid, None, None).unwrap());
    h.session.wait_for_sends(1);

    h.routines.delete_routines_for_bot("bot-chef").unwrap();
    let run = live.join().unwrap();
    assert_eq!(run.result, "blocked");
    assert!(h.store.get(&r.id).is_none());
    assert!(h.notifications().is_empty());
}

/// ts: routine IPC payloads are parsed strictly
#[test]
fn routine_ipc_payloads_are_parsed_strictly() {
    let ok = parse_bot_routine_create(&json!({
        "botId": "bot-chef",
        "name": "  Weekly meal prep ",
        "schedule": { "kind": "weekly", "days": [0], "time": "08:41" },
        "prompt": "Plan dinners."
    }))
    .unwrap();
    assert_eq!(ok.bot_id, "bot-chef");
    assert_eq!(ok.name, "Weekly meal prep");
    assert_eq!(ok.prompt, "Plan dinners.");

    for invalid in [
        json!({ "botId": "../x", "name": "a", "schedule": { "kind": "daily", "time": "09:00" }, "prompt": "p" }),
        json!({ "botId": "bot", "name": "", "schedule": { "kind": "daily", "time": "09:00" }, "prompt": "p" }),
        json!({ "botId": "bot", "name": "a", "schedule": "0 9 * * *", "prompt": "p" }),
        json!({ "botId": "bot", "name": "a", "schedule": { "kind": "daily", "time": "09:00" }, "prompt": "p", "cron": "* * * * *" }),
        json!({ "botId": "bot", "name": "a", "schedule": { "kind": "daily", "time": "09:00" }, "prompt": "p", "workspaceId": "w" }),
    ] {
        assert!(parse_bot_routine_create(&invalid).unwrap_err().contains("Invalid"));
    }
    assert!(
        parse_bot_routine_update(&json!({ "botId": "bot", "id": "r1", "expectedUpdatedAt": "1" }))
            .unwrap_err()
            .contains("Invalid")
    );
    let upd =
        parse_bot_routine_update(&json!({ "botId": "bot", "id": "r1", "expectedUpdatedAt": 5, "enabled": false }))
            .unwrap();
    assert_eq!(upd.enabled, Some(false));
    assert_eq!(upd.expected_updated_at, 5);

    let rn = parse_bot_routine_run_now(&json!({ "botId": "bot", "routineId": "r1" })).unwrap();
    assert_eq!(rn.expected_updated_at, None);
    let rn2 = parse_bot_routine_run_now(&json!({ "botId": "bot", "routineId": "r1", "expectedUpdatedAt": 3 })).unwrap();
    assert_eq!(rn2.expected_updated_at, Some(3));
    for invalid in [
        json!(null),
        json!({ "botId": "bot" }),
        json!({ "botId": "../x", "routineId": "r1" }),
        json!({ "botId": "bot", "routineId": "r/1" }),
        json!({ "botId": "bot", "routineId": "r1", "expectedUpdatedAt": -1 }),
        json!({ "botId": "bot", "routineId": "r1", "runId": "chosen" }),
    ] {
        assert!(parse_bot_routine_run_now(&invalid).unwrap_err().contains("Invalid"));
    }
}

/// ts: after Resume the newest fire missed while paused runs once, under the missed fire's own request id
#[test]
fn after_resume_the_newest_fire_missed_while_paused_runs_once_under_the_missed_fires_own_request_id() {
    let h = Harness::new(None, false, false);
    let (rid, _, _) = missed_while_paused(&h, 3);
    let cur = h.store.get(&rid).unwrap();
    h.routines
        .update(BotRoutineUpdateInput {
            bot_id: "bot-chef".into(),
            id: rid.clone(),
            expected_updated_at: cur.updated_at,
            name: None,
            schedule: None,
            prompt: None,
            timezone: Some("Asia/Tokyo".into()),
            enabled: None,
        })
        .unwrap();
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed {
        text: "Monday: lentil soup.".into(),
    }));
    let cu = BotRoutineCatchUp::new(h.store.clone(), h.scheduler.clone(), None);
    assert_eq!(cu.catch_up("bot-chef").len(), 1);

    let sends = h.session.st.lock().unwrap().sends.clone();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].1.request_id, format!("routine:{rid}:{}", 1_800_000_000_000i64 + 2 * 60_000));
    assert_eq!(sends[0].1.label.as_deref(), Some("Weekly meal prep (missed while paused)"));
    assert_eq!(
        sends[0].1.routine_timing,
        Some(BotRoutineTiming { scheduled_for: Some(1_800_000_000_000 + 2 * 60_000), timezone: Some("UTC".into()) })
    );
    assert_eq!(h.notifications().into_iter().map(|(_, b)| b).collect::<Vec<_>>(), vec!["Monday: lentil soup."]);
    assert!(cu.catch_up("bot-chef").is_empty());
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
}

/// ts: a repeated catch-up of the same miss submits once
#[test]
fn a_repeated_catch_up_of_the_same_miss_submits_once() {
    let h = Harness::new(None, false, false);
    let (_, task, skipped) = missed_while_paused(&h, 1);
    let trig = ScheduledRunTrigger::CatchUp {
        missed_run_id: skipped.id,
        missed_at: skipped.started_at,
        routine_timing: skipped.routine_timing,
    };
    let first = h.run(&task, None, Some(trig.clone()));
    let second = h.run(&task, None, Some(trig));
    assert_eq!(first.result, "success");
    assert_eq!(second.result, "skipped");
    assert_eq!(second.reason.as_deref(), Some("duplicate"));
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
}

/// ts: a miss older than 7 days, or followed by a later run, is not caught up
#[test]
fn a_miss_older_than_7_days_or_followed_by_a_later_run_is_not_caught_up() {
    let h = Harness::new(None, false, false);
    let (_, task, skipped) = missed_while_paused(&h, 1);
    let late = BotRoutineCatchUp::new(
        h.store.clone(),
        h.scheduler.clone(),
        Some(Arc::new(move || skipped.started_at + BOT_ROUTINE_CATCH_UP_WINDOW_MS + 1)),
    );
    assert!(late.catch_up("bot-chef").is_empty());

    h.now.fetch_add(10, Ordering::SeqCst);
    h.run(&task, None, Some(ScheduledRunTrigger::Manual { key: "person-ran-it".into() }));
    let sends_before = h.session.st.lock().unwrap().sends.len();
    let current = BotRoutineCatchUp::new(h.store.clone(), h.scheduler.clone(), None);
    assert!(current.catch_up("bot-chef").is_empty());
    assert_eq!(h.session.st.lock().unwrap().sends.len(), sends_before);
}

/// ts: catch-up starts when a Bot leaves its paused state, not on ordinary state changes
#[test]
fn catch_up_starts_when_a_bot_leaves_its_paused_state_not_on_ordinary_state_changes() {
    let caught = Arc::new(Mutex::new(Vec::<String>::new()));
    let c_c = caught.clone();
    let trigger = BotRoutineCatchUpTrigger::new(Arc::new(move |b| c_c.lock().unwrap().push(b.to_owned())));

    trigger.on_state("bot-chef", "interrupted");
    assert!(caught.lock().unwrap().is_empty());
    trigger.on_state("bot-chef", "running");
    assert_eq!(*caught.lock().unwrap(), vec!["bot-chef"]);
    trigger.on_state("bot-chef", "idle");
    trigger.on_state("bot-chef", "running");
    assert_eq!(*caught.lock().unwrap(), vec!["bot-chef"]);
    trigger.on_state("bot-chef", "interrupted");
    trigger.on_state("bot-chef", "unavailable");
    trigger.on_state("bot-chef", "idle");
    assert_eq!(*caught.lock().unwrap(), vec!["bot-chef", "bot-chef"]);
    trigger.on_state("bot-scout", "idle");
    assert_eq!(*caught.lock().unwrap(), vec!["bot-chef", "bot-chef", "bot-scout"]);
}

/// ts: a person's pause holds catch-up like an interruption, and only running again releases it
#[test]
fn a_persons_pause_holds_catch_up_like_an_interruption_and_only_running_again_releases_it() {
    let caught = Arc::new(Mutex::new(Vec::<String>::new()));
    let c_c = caught.clone();
    let trigger = BotRoutineCatchUpTrigger::new(Arc::new(move |b| c_c.lock().unwrap().push(b.to_owned())));

    trigger.on_state("bot-chef", "interrupted");
    trigger.on_state("bot-chef", "paused");
    assert!(caught.lock().unwrap().is_empty());
    trigger.on_state("bot-chef", "interrupted");
    assert!(caught.lock().unwrap().is_empty());
    trigger.on_state("bot-chef", "running");
    assert_eq!(*caught.lock().unwrap(), vec!["bot-chef"]);

    trigger.on_state("bot-chef", "idle");
    trigger.on_state("bot-chef", "paused");
    trigger.on_state("bot-chef", "idle");
    assert_eq!(*caught.lock().unwrap(), vec!["bot-chef", "bot-chef"]);
    trigger.on_state("bot-scout", "paused");
    assert_eq!(*caught.lock().unwrap(), vec!["bot-chef", "bot-chef"]);
}

/// ts: a visible reply or a failure reaches the Bot's other surfaces once; silence and skips do not
#[test]
fn a_visible_reply_or_a_failure_reaches_the_bots_other_surfaces_once_silence_and_skips_do_not() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Inbox sweep".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Tell me about urgent mail.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let task = h.store.get(&r.id).unwrap();

    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed {
        text: "Rent is due Friday.".into(),
    }));
    h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }));

    h.session
        .st
        .lock()
        .unwrap()
        .replies
        .push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed { text: "[SILENT]".into() }));
    h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 2, routine_timing: None }));
    h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }));

    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Failed {
        error: "The AI service at /Users/sam is unreachable.".into(),
        reason: None,
        detail: None,
    }));
    h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 3, routine_timing: None }));

    h.session
        .st
        .lock()
        .unwrap()
        .states
        .insert("bot-scout".into(), BotSessionState::Interrupted { submission_id: "sub-paused".into() });
    h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 4, routine_timing: None }));

    let deliveries: Vec<_> = h
        .session
        .st
        .lock()
        .unwrap()
        .deliveries
        .iter()
        .map(|d| (d.bot_id.clone(), d.request_id.clone(), d.title.clone(), d.body.clone(), d.status.clone()))
        .collect();
    assert_eq!(
        deliveries,
        vec![
            (
                "bot-scout".into(),
                format!("routine:{}:1", r.id),
                "Inbox sweep".into(),
                "Rent is due Friday.".into(),
                "succeeded".into()
            ),
            (
                "bot-scout".into(),
                format!("routine:{}:3", r.id),
                "Inbox sweep".into(),
                "The AI service at /Users/sam is unreachable.".into(),
                "failed".into()
            ),
        ]
    );
}

/// ts: a wake-up fires once into its Bot's chat as the Bot's own note, then leaves the routines list
#[test]
fn a_wake_up_fires_once_into_its_bots_chat_as_the_bots_own_note_then_leaves_the_routines_list() {
    let h = Harness::new(None, false, false);
    let next_year = coming_year(3, 14, 17);
    let set_at = utc_ms(next_year, 3, 14, 15, 10, 0);
    let wu = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Wake-up".into(),
            schedule: BotRoutineSchedule::Once { date: format!("{next_year}-03-14"), time: "17:00".into() },
            prompt: "See whether the dough has risen.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: Some(ScheduledWakeUp { set_at, generation: None }),
            enabled: None,
        })
        .unwrap();
    assert_eq!(h.routines.list("bot-chef").into_iter().map(|r| r.id).collect::<Vec<_>>(), vec![wu.id.clone()]);
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed {
        text: "Your dough should be ready to shape.".into(),
    }));
    h.now.store(wu.next_run_at.unwrap(), Ordering::SeqCst);
    h.scheduler.trigger_job(&wu.id).unwrap();
    // Its answer is in the chat already.
    assert_eq!(h.session.st.lock().unwrap().sends[0].1.routine_id, None);
    assert!(h.session.st.lock().unwrap().reports.is_empty());

    let sends = h.session.st.lock().unwrap().sends.clone();
    assert_eq!(sends.len(), 1);
    assert_eq!(
        sends[0].1.text,
        "You set this wake-up at 3:10 PM: See whether the dough has risen.\n\nIf there is nothing new to report, reply exactly [SILENT]."
    );
    assert_eq!(sends[0].1.label.as_deref(), Some("Wake-up"));
    assert_eq!(h.notifications(), vec![(wu.id.clone(), "Your dough should be ready to shape.".into())]);
    assert!(!h.store.get(&wu.id).unwrap().enabled);
    assert!(h.routines.list("bot-chef").is_empty());
}

/// ts: a wake-up skipped while its Bot was paused catches up once after Resume
#[test]
fn a_wake_up_skipped_while_its_bot_was_paused_catches_up_once_after_resume() {
    let h = Harness::new(None, false, false);
    let next_year = coming_year(3, 14, 17);
    let wu = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Wake-up".into(),
            schedule: BotRoutineSchedule::Once { date: format!("{next_year}-03-14"), time: "17:00".into() },
            prompt: "Ask how the bake went.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: Some(ScheduledWakeUp { set_at: utc_ms(next_year, 3, 14, 9, 0, 0), generation: None }),
            enabled: None,
        })
        .unwrap();
    h.session
        .st
        .lock()
        .unwrap()
        .states
        .insert("bot-chef".into(), BotSessionState::Interrupted { submission_id: "paused".into() });
    h.now.store(wu.next_run_at.unwrap(), Ordering::SeqCst);
    h.scheduler.trigger_job(&wu.id).unwrap();
    let missed = h.store.runs(&wu.id)[0].clone();
    assert_eq!(missed.reason.as_deref(), Some("bot_paused"));
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 0);

    h.session.st.lock().unwrap().states.insert("bot-chef".into(), BotSessionState::Idle);
    let cu =
        BotRoutineCatchUp::new(h.store.clone(), h.scheduler.clone(), Some(Arc::new(move || missed.started_at + 1)));
    assert_eq!(cu.catch_up("bot-chef").len(), 1);
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert!(
        h.session.st.lock().unwrap().sends[0]
            .1
            .text
            .starts_with("You set this wake-up at 9:00 AM: Ask how the bake went.")
    );
    assert!(cu.catch_up("bot-chef").is_empty());
}

/// ts: a wake-up marker cannot be added through the routine IPC parser
#[test]
fn a_wake_up_marker_cannot_be_added_through_the_routine_ipc_parser() {
    let next_year = coming_year(3, 14, 17);
    assert!(
        parse_bot_routine_create(&json!({
            "botId": "bot-chef",
            "name": "Wake-up",
            "schedule": { "kind": "once", "date": format!("{next_year}-03-14"), "time": "17:00" },
            "prompt": "Forged.",
            "wakeUp": { "setAt": 1 }
        }))
        .is_err()
    );
}

/// ts: a finished routine run fires RoutineRun in its Bot's folder with the Bot's hooks
#[test]
fn a_finished_routine_run_fires_routine_run_in_its_bots_folder_with_the_bots_hooks() {
    let h = Harness::new(None, true, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Inbox sweep".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Tell me about urgent mail.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let run = h.run(
        &h.store.get(&r.id).unwrap(),
        None,
        Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }),
    );
    assert_eq!(run.result, "success");
    h.wait_hooks(1);
    let hooks = h.hooks.lock().unwrap();
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0].event, "RoutineRun");
    assert_eq!(hooks[0].cwd, "/bots/bot-scout");
    assert_eq!(hooks[0].scopes, vec!["global", "bot:bot-scout"]);
    assert_eq!(hooks[0].payload["routine_id"], r.id);
    assert_eq!(hooks[0].payload["routine_name"], "Inbox sweep");
    assert_eq!(hooks[0].payload["run_id"], run.id);
    assert_eq!(hooks[0].payload["result"], "success");
}

/// ts: a failed routine fires RoutineFailed, and a hook that never answers changes neither the run nor its notification
#[test]
fn a_failed_routine_fires_routine_failed_and_a_hook_that_never_answers_changes_neither_the_run_nor_its_notification() {
    let h = Harness::new(None, true, true);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Inbox sweep".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Tell me about urgent mail.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Failed {
        error: "The AI service is unreachable.".into(),
        reason: None,
        detail: None,
    }));
    let run = h.run(
        &h.store.get(&r.id).unwrap(),
        None,
        Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }),
    );
    assert_eq!(run.result, "error");
    assert_eq!(run.error.as_deref(), Some("The AI service is unreachable."));
    assert_eq!(
        h.notifications().into_iter().map(|(_, b)| b).collect::<Vec<_>>(),
        vec!["The AI service is unreachable."]
    );
    h.wait_hooks(1);
    let hooks = h.hooks.lock().unwrap();
    assert_eq!(hooks[0].event, "RoutineFailed");
    assert_eq!(hooks[0].payload["error"], "The AI service is unreachable.");
    assert_eq!(hooks[0].payload["will_retry"], false);
    assert_eq!(h.store.runs(&r.id)[0].result, "error");
}

/// ts: a routine skipped because its Bot is paused fires no routine hook
#[test]
fn a_routine_skipped_because_its_bot_is_paused_fires_no_routine_hook() {
    let h = Harness::new(None, true, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Inbox sweep".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Tell me about urgent mail.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    h.session.st.lock().unwrap().states.insert(
        "bot-scout".into(),
        BotSessionState::Paused { since: 1_700_000_000_000, by: "mac".into(), interrupted: None },
    );
    let run = h.run(
        &h.store.get(&r.id).unwrap(),
        None,
        Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }),
    );
    assert_eq!(run.result, "skipped");
    assert!(h.hooks.lock().unwrap().is_empty());
}

/// ts: a surviving self-wake task cannot submit after its durable permission is revoked
#[test]
fn a_surviving_self_wake_task_cannot_submit_after_its_durable_permission_is_revoked() {
    let h = Harness::new(None, false, false);
    let next_year = coming_year(3, 14, 17);
    let wu = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-chef".into(),
            name: "Wake-up".into(),
            schedule: BotRoutineSchedule::Once { date: format!("{next_year}-03-14"), time: "17:00".into() },
            prompt: "Check the oven.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: Some(ScheduledWakeUp { set_at: 123, generation: None }),
            enabled: None,
        })
        .unwrap();
    h.session.st.lock().unwrap().wake_up_allowed = false;
    h.now.store(wu.next_run_at.unwrap(), Ordering::SeqCst);
    h.scheduler.trigger_job(&wu.id).unwrap();
    assert!(h.session.st.lock().unwrap().sends.is_empty());
    assert_eq!(h.store.runs(&wu.id)[0].result, "blocked");
}

/// ts: cancelling a wake-up ${timing} prevents admission
#[test]
fn cancelling_a_wake_up_prevents_admission() {
    for timing in ["while permission is pending", "just after permission resolves"] {
        let h = Harness::new(None, false, false);
        let next_year = coming_year(3, 14, 17);
        let wu = h
            .routines
            .create(BotRoutineCreateInput {
                bot_id: "bot-chef".into(),
                name: "Wake-up".into(),
                schedule: BotRoutineSchedule::Once { date: format!("{next_year}-03-14"), time: "17:00".into() },
                prompt: "Check the oven.".into(),
                timezone: None,
                source_proposal_id: None,
                wake_up: Some(ScheduledWakeUp { set_at: 123, generation: None }),
                enabled: None,
            })
            .unwrap();
        let entered = Arc::new((Mutex::new((false, false)), Condvar::new()));
        let e1 = entered.clone();
        let timing_s = timing.to_owned();
        h.session.st.lock().unwrap().wake_up_override = Some(Arc::new(move |_, _, sig| {
            let (m, cv) = &*e1;
            let mut g = m.lock().unwrap();
            g.0 = true;
            cv.notify_all();
            if timing_s == "while permission is pending" {
                while !g.1 && !sig.aborted() {
                    let (ng, _) = cv.wait_timeout(g, std::time::Duration::from_millis(5)).unwrap();
                    g = ng;
                }
                if sig.aborted() {
                    return Err("Routine was cancelled.".into());
                }
            } else {
                while !g.1 {
                    g = cv.wait(g).unwrap();
                }
            }
            Ok(true)
        }));

        let signal = BotAbortSignal::new();
        let sig_c = signal.clone();
        let exec_c = h.executor.clone();
        let task = h.store.get(&wu.id).unwrap();
        let handle = std::thread::spawn(move || {
            exec_c.run(&task, BotRoutineRunOptions { run_id: None, trigger: None, signal: sig_c }).unwrap()
        });

        let (m, cv) = &*entered;
        let mut g = m.lock().unwrap();
        while !g.0 {
            g = cv.wait(g).unwrap();
        }
        signal.abort("cancelled");
        g.1 = true;
        cv.notify_all();
        drop(g);

        let res = handle.join().unwrap();
        assert_eq!(res.result, "blocked", "{timing}");
        assert!(h.session.st.lock().unwrap().sends.is_empty(), "{timing}");
    }
}

/// ts: a routine run counts once by what started it, including a failure, and a skipped run counts nothing
#[test]
fn a_routine_run_counts_once_by_what_started_it_including_a_failure_and_a_skipped_run_counts_nothing() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Inbox sweep".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Tell me about urgent mail.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let task = h.store.get(&r.id).unwrap();

    h.run(&task, None, Some(ScheduledRunTrigger::Manual { key: "run-1".into() }));
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Failed {
        error: "The AI service is unreachable.".into(),
        reason: None,
        detail: None,
    }));
    h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }));
    // An event counts by what started it (analytics-ids.ts:121).
    let (event_id, source, payload) = ("e1".into(), "webhook".into(), "{}".into());
    h.run(&task, None, Some(ScheduledRunTrigger::Event { event_id, source, payload }));
    let ran = |trigger: &str, result: &str| BotRoutineAnalyticsEvent {
        event: "bot_routine_ran".into(),
        trigger: trigger.into(),
        result: result.into(),
    };
    let expected = [ran("manual", "success"), ran("automatic", "failed"), ran("webhook", "success")];
    assert_eq!(*h.analytics.lock().unwrap(), expected);

    h.analytics.lock().unwrap().clear();
    h.session
        .st
        .lock()
        .unwrap()
        .states
        .insert("bot-scout".into(), BotSessionState::Paused { since: 1, by: "person".into(), interrupted: None });
    h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 2, routine_timing: None }));
    assert!(h.analytics.lock().unwrap().is_empty());
}

/// ts: aborting during awaitReply keeps an automatic fire receipt unsettled and suppresses failure delivery
#[test]
fn aborting_during_await_reply_keeps_an_automatic_fire_receipt_unsettled_and_suppresses_failure_delivery() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Morning brief".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Check the inbox.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let fire_time = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&r.id, Some(Some(fire_time)), None, None, None).unwrap();
    let claimed = h.store.claim_routine_fire(&r.id, fire_time, Some(fire_time + 86_400_000)).unwrap();
    let req_id = bot_routine_request_id(&r.id, &ScheduledRunTrigger::Automatic { fire_time, routine_timing: None });
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::HangUntilAbort);
    let signal = BotAbortSignal::new();
    let sig_c = signal.clone();
    let exec_c = h.executor.clone();
    let handle = std::thread::spawn(move || {
        exec_c
            .run(
                &claimed,
                BotRoutineRunOptions {
                    run_id: None,
                    trigger: Some(ScheduledRunTrigger::Automatic { fire_time, routine_timing: None }),
                    signal: sig_c,
                },
            )
            .unwrap()
    });
    h.session.wait_for_sends(1);
    signal.abort("cancelled");
    let recorded = handle.join().unwrap();

    assert_eq!(recorded.result, "blocked");
    assert_ne!(recorded.id, req_id);
    assert!(h.session.st.lock().unwrap().deliveries.is_empty());
    assert!(h.store.get(&r.id).unwrap().pending_routine_fires.iter().any(|f| f.request_id == req_id));
}
