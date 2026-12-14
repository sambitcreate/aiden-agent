//! port-of: main/services/subagents/forked-context-supervisor.test.ts

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus, SubagentToolRequest};
use aiden_subagents::event_projector::{SubagentEventProjector, SubagentEventProjectorOptions};
use aiden_subagents::supervisor::{
    BoxFuture, PreparedRunDisposition, PreparedSubagentRun, SubagentReplyClock, SubagentRunIdentity,
    SubagentSupervisor, SubagentSupervisorConfig, SupervisorChildInput, SupervisorHooks, SupervisorPolicy,
};
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunState};
use serde_json::json;
use tokio::sync::{Notify, oneshot};

fn make_req(context: SubagentContextModeV2, labels: &[&str]) -> SubagentToolRequest {
    SubagentToolRequest {
        // TS `allowForkMode` defaults on for non-Bot V2 runs: a fork request runs as `"auto"`.
        fork_mode: (context == SubagentContextModeV2::Fork)
            .then_some(aiden_subagents::contracts::SubagentForkMode::Auto),
        context,
        execution: Some(SubagentExecutionModeV2::Foreground),
        capabilities: None,
        tasks: labels
            .iter()
            .map(|l| SubagentTaskRequest {
                previous_run_id: None,
                role: SubagentRole::Scout,
                label: (*l).to_owned(),
                task: format!("Investigate {l}."),
                max_turns: None,
                capabilities: None,
                model: None,
                effort: None,
                worktree: None,
                output_schema: None,
                acceptance: None,
                agent: None,
            })
            .collect(),
    }
}

fn completed(label: &str) -> SubagentTaskResult {
    SubagentTaskResult {
        role: SubagentRole::Scout,
        label: label.to_owned(),
        status: SubagentTaskStatus::Completed,
        summary: format!("Result for {label}."),
        summary_truncated: None,
        warning: None,
        structured_output: None,
        structured_output_status: None,
        structured_output_source: None,
        output_schema_digest: None,
        acceptance_status: None,
        acceptance_blockers: None,
        lsp_blocker_count: None,
        lsp_blockers: None,
        usage: None,
        watchdog_status: None,
        changed_files: None,
    }
}

fn base_config(
    projector: Option<Arc<tokio::sync::Mutex<SubagentEventProjector>>>,
    policy: SupervisorPolicy,
    now_f64: Option<Arc<dyn Fn() -> f64 + Send + Sync>>,
) -> SubagentSupervisorConfig {
    SubagentSupervisorConfig {
        generation_id: "generation-fork-supervisor".to_owned(),
        chat_id: "chat-fork-supervisor".to_owned(),
        workspace_id: "workspace-fork-supervisor".to_owned(),
        provider_id: "fork-provider".to_owned(),
        model_id: "fork-model".to_owned(),
        thinking_level: "high".to_owned(),
        default_execution: SubagentExecutionModeV2::Foreground,
        policy,
        clock: None,
        now_f64,
        uuid_fn: None,
        projector,
        health_metrics: None,
        on_live_snapshots: None,
        on_live_transcript: None,
    }
}

/// ts: captures one revision and settles every prepare before projection or sibling launch
#[tokio::test]
async fn captures_one_revision_and_settles_every_prepare_before_projection_or_sibling_launch() {
    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    let loads = Arc::new(AtomicUsize::new(0));
    let hashes = Arc::new(Mutex::new(Vec::<String>::new()));

    struct ForkHooks {
        order: Arc<Mutex<Vec<String>>>,
        loads: Arc<AtomicUsize>,
        hashes: Arc<Mutex<Vec<String>>>,
    }
    impl SupervisorHooks for ForkHooks {
        fn load_persisted_chat_messages_for_fork<'a>(
            &'a self,
        ) -> BoxFuture<'a, Result<Option<Vec<serde_json::Value>>, String>> {
            self.loads.fetch_add(1, Ordering::AcqRel);
            self.order.lock().unwrap().push("load".to_owned());
            Box::pin(async {
                Ok(Some(vec![
                    json!({ "role": "user", "content": "Persisted decision.", "createdAt": 10 }),
                    json!({ "role": "assistant", "content": "Visible answer.", "reasoning": "private", "createdAt": 20 }),
                ]))
            })
        }
        fn prepare_run<'a>(
            &'a self,
            _identity: SubagentRunIdentity,
            task: SubagentTaskRequest,
            _context_revision: String,
            _deadline_ms: u64,
            _stop_fn: Arc<dyn Fn(String) + Send + Sync>,
        ) -> BoxFuture<'a, Result<PreparedSubagentRun, String>> {
            self.order.lock().unwrap().push(format!("prepare:{}", task.label));
            Box::pin(async move { Ok(PreparedSubagentRun::default()) })
        }
        fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
            self.order.lock().unwrap().push(format!("run:{}", input.request.label));
            self.hashes.lock().unwrap().push(input.context.revision_hash.clone());
            let serialized = serde_json::to_string(&input.context.messages).unwrap();
            assert!(!serialized.contains("private"));
            Box::pin(async move { Ok(completed(&input.request.label)) })
        }
    }

    let order_p = order.clone();
    let proj = Arc::new(tokio::sync::Mutex::new(SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "generation-fork-supervisor".to_owned(),
        chat_id: "chat-fork-supervisor".to_owned(),
        workspace_id: "workspace-fork-supervisor".to_owned(),
        persist: Some(Arc::new(move |snap| {
            if snap.state == SubagentRunState::Queued {
                order_p.lock().unwrap().push(format!("begin:{}", snap.label));
            }
            Box::pin(async { Ok(()) })
        })),
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 1_000)),
    })));
    let sup = SubagentSupervisor::new(
        base_config(Some(proj), SupervisorPolicy::default(), None),
        Arc::new(ForkHooks { order: order.clone(), loads: loads.clone(), hashes: hashes.clone() }),
    );

    sup.execute(make_req(SubagentContextModeV2::Fork, &["One", "Two"])).await.unwrap();
    assert_eq!(loads.load(Ordering::Acquire), 1);
    let ord = order.lock().unwrap();
    assert_eq!(ord[0], "load");
    let last_prep = ord.iter().rposition(|s| s.starts_with("prepare:")).unwrap();
    let first_run = ord.iter().position(|s| s.starts_with("run:")).unwrap();
    assert!(first_run > last_prep);
    let h = hashes.lock().unwrap();
    assert_eq!(h.len(), 2);
    assert_eq!(h[0], h[1]);
}

/// ts: unwinds every successful preparation when one sibling preflight fails
#[tokio::test]
async fn unwinds_every_successful_preparation_when_one_sibling_preflight_fails() {
    let aborted = Arc::new(Mutex::new(Vec::<String>::new()));
    let launches = Arc::new(AtomicUsize::new(0));
    let projections = Arc::new(AtomicUsize::new(0));

    struct UnwindHooks {
        aborted: Arc<Mutex<Vec<String>>>,
        launches: Arc<AtomicUsize>,
    }
    impl SupervisorHooks for UnwindHooks {
        fn prepare_run<'a>(
            &'a self,
            _identity: SubagentRunIdentity,
            task: SubagentTaskRequest,
            _context_revision: String,
            _deadline_ms: u64,
            _stop_fn: Arc<dyn Fn(String) + Send + Sync>,
        ) -> BoxFuture<'a, Result<PreparedSubagentRun, String>> {
            let aborted = self.aborted.clone();
            Box::pin(async move {
                if task.label == "Two" {
                    return Err("authority rejected".to_owned());
                }
                let lbl = task.label.clone();
                Ok(PreparedSubagentRun {
                    authority: None,
                    abort_preparation: Some(Arc::new(move || {
                        aborted.lock().unwrap().push(lbl.clone());
                    })),
                    complete: Some(Arc::new(|_| PreparedRunDisposition::Accepted)),
                })
            })
        }
        fn run_child<'a>(&'a self, _input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
            self.launches.fetch_add(1, Ordering::AcqRel);
            Box::pin(async { Err("should not launch".to_owned()) })
        }
    }

    let proj_c = projections.clone();
    let proj = Arc::new(tokio::sync::Mutex::new(SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "generation-fork-supervisor".to_owned(),
        chat_id: "chat-fork-supervisor".to_owned(),
        workspace_id: "workspace-fork-supervisor".to_owned(),
        persist: Some(Arc::new(move |_| {
            proj_c.fetch_add(1, Ordering::AcqRel);
            Box::pin(async { Ok(()) })
        })),
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 1_000)),
    })));
    let sup = SubagentSupervisor::new(
        base_config(Some(proj), SupervisorPolicy::default(), None),
        Arc::new(UnwindHooks { aborted: aborted.clone(), launches: launches.clone() }),
    );

    let err = sup.execute(make_req(SubagentContextModeV2::Fresh, &["One", "Two"])).await.unwrap_err();
    assert!(err.contains("authority rejected"));
    assert_eq!(*aborted.lock().unwrap(), vec!["One".to_owned()]);
    assert_eq!(projections.load(Ordering::Acquire), 0);
    assert_eq!(launches.load(Ordering::Acquire), 0);
    assert_eq!(sup.launches_used(), 0);
}

/// ts: a partial initial persistence failure preserves admitted control ownership
#[tokio::test]
async fn partial_initial_persistence_failure_preserves_admitted_control_ownership() {
    let aborted = Arc::new(Mutex::new(Vec::<String>::new()));
    let launches = Arc::new(AtomicUsize::new(0));
    let writes = Arc::new(AtomicUsize::new(0));

    struct Hooks {
        aborted: Arc<Mutex<Vec<String>>>,
        launches: Arc<AtomicUsize>,
    }
    impl SupervisorHooks for Hooks {
        fn prepare_run<'a>(
            &'a self,
            _identity: SubagentRunIdentity,
            task: SubagentTaskRequest,
            _context_revision: String,
            _deadline_ms: u64,
            _stop_fn: Arc<dyn Fn(String) + Send + Sync>,
        ) -> BoxFuture<'a, Result<PreparedSubagentRun, String>> {
            let aborted = self.aborted.clone();
            Box::pin(async move {
                let lbl = task.label.clone();
                Ok(PreparedSubagentRun {
                    authority: None,
                    abort_preparation: Some(Arc::new(move || {
                        aborted.lock().unwrap().push(lbl.clone());
                    })),
                    complete: Some(Arc::new(|_| PreparedRunDisposition::Accepted)),
                })
            })
        }
        fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
            self.launches.fetch_add(1, Ordering::AcqRel);
            Box::pin(async move { Ok(completed(&input.request.label)) })
        }
    }

    let w_c = writes.clone();
    let proj = Arc::new(tokio::sync::Mutex::new(SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "generation-fork-supervisor".to_owned(),
        chat_id: "chat-fork-supervisor".to_owned(),
        workspace_id: "workspace-fork-supervisor".to_owned(),
        persist: Some(Arc::new(move |_| {
            let n = w_c.fetch_add(1, Ordering::AcqRel) + 1;
            Box::pin(async move { if n == 2 { Err("initial persistence failed".to_owned()) } else { Ok(()) } })
        })),
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 1_000)),
    })));
    let sup = SubagentSupervisor::new(
        base_config(Some(proj), SupervisorPolicy::default(), None),
        Arc::new(Hooks { aborted: aborted.clone(), launches: launches.clone() }),
    );

    let err = sup.execute(make_req(SubagentContextModeV2::Fresh, &["One", "Two"])).await.unwrap_err();
    assert!(err.contains("initial persistence failed"), "{err}");
    // Once admitted into projection, control ownership is preserved (abort_preparation never called).
    assert!(aborted.lock().unwrap().is_empty());
    assert_eq!(launches.load(Ordering::Acquire), 0);
    assert_eq!(sup.launches_used(), 0);
}

/// ts: synchronous projection failure releases only runs not admitted to projection
#[tokio::test]
async fn synchronous_projection_failure_releases_only_runs_not_admitted_to_projection() {
    for fail_label in ["One", "Two"] {
        let aborted = Arc::new(Mutex::new(Vec::<String>::new()));

        struct FailProjHooks {
            fail_label: &'static str,
            aborted: Arc<Mutex<Vec<String>>>,
        }
        impl SupervisorHooks for FailProjHooks {
            fn prepare_run<'a>(
                &'a self,
                _identity: SubagentRunIdentity,
                task: SubagentTaskRequest,
                _context_revision: String,
                _deadline_ms: u64,
                _stop_fn: Arc<dyn Fn(String) + Send + Sync>,
            ) -> BoxFuture<'a, Result<PreparedSubagentRun, String>> {
                let aborted = self.aborted.clone();
                let fail_label = self.fail_label;
                Box::pin(async move {
                    if task.label == fail_label {
                        return Err(format!("reject {fail_label}"));
                    }
                    let lbl = task.label.clone();
                    Ok(PreparedSubagentRun {
                        authority: None,
                        abort_preparation: Some(Arc::new(move || {
                            aborted.lock().unwrap().push(lbl.clone());
                        })),
                        complete: Some(Arc::new(|_| PreparedRunDisposition::Accepted)),
                    })
                })
            }
            fn run_child<'a>(
                &'a self,
                input: SupervisorChildInput,
            ) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
                Box::pin(async move { Ok(completed(&input.request.label)) })
            }
        }

        let sup = SubagentSupervisor::new(
            base_config(None, SupervisorPolicy::default(), None),
            Arc::new(FailProjHooks { fail_label, aborted: aborted.clone() }),
        );
        let err = sup.execute(make_req(SubagentContextModeV2::Fresh, &["One", "Two"])).await.unwrap_err();
        assert!(err.contains(&format!("reject {fail_label}")));
        assert_eq!(sup.launches_used(), 0);
    }
}

/// ts: expired V2 admission creates no unprepared renderer or control record
#[tokio::test]
async fn expired_v2_admission_creates_no_unprepared_renderer_or_control_record() {
    let now = Arc::new(AtomicI64::new(0));
    let preparations = Arc::new(AtomicUsize::new(0));
    let projections = Arc::new(AtomicUsize::new(0));
    let reply_clock = Arc::new(SubagentReplyClock::new());
    reply_clock.start(0.0).await;

    struct NoopHooks(Arc<AtomicUsize>);
    impl SupervisorHooks for NoopHooks {
        fn prepare_run<'a>(
            &'a self,
            _identity: SubagentRunIdentity,
            _task: SubagentTaskRequest,
            _context_revision: String,
            _deadline_ms: u64,
            _stop_fn: Arc<dyn Fn(String) + Send + Sync>,
        ) -> BoxFuture<'a, Result<PreparedSubagentRun, String>> {
            self.0.fetch_add(1, Ordering::AcqRel);
            Box::pin(async { Ok(PreparedSubagentRun::default()) })
        }
        fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
            Box::pin(async move { Ok(completed(&input.request.label)) })
        }
    }

    let p_c = projections.clone();
    let proj = Arc::new(tokio::sync::Mutex::new(SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "generation-fork-supervisor".to_owned(),
        chat_id: "chat-fork-supervisor".to_owned(),
        workspace_id: "workspace-fork-supervisor".to_owned(),
        persist: Some(Arc::new(move |_| {
            p_c.fetch_add(1, Ordering::AcqRel);
            Box::pin(async { Ok(()) })
        })),
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 1_000)),
    })));
    let now_c = now.clone();
    let policy = SupervisorPolicy { tree_deadline_ms: 10, reply_clock, ..SupervisorPolicy::default() };
    let sup = SubagentSupervisor::new(
        base_config(Some(proj), policy, Some(Arc::new(move || now_c.load(Ordering::Acquire) as f64))),
        Arc::new(NoopHooks(preparations.clone())),
    );
    now.store(11, Ordering::Release);

    assert!(sup.execute(make_req(SubagentContextModeV2::Fresh, &["One"])).await.is_err());
    assert_eq!(preparations.load(Ordering::Acquire), 0);
    assert_eq!(projections.load(Ordering::Acquire), 0);
    assert_eq!(sup.launches_used(), 0);
}

/// ts: one run stop is isolated and its stopped disposition fences late interrupted finish
#[tokio::test]
async fn one_run_stop_is_isolated_and_stopped_disposition_fences_late_interrupted_finish() {
    let stops = Arc::new(Mutex::new(std::collections::HashMap::<String, Arc<dyn Fn(String) + Send + Sync>>::new()));
    let completions = Arc::new(Mutex::new(Vec::<(String, SubagentTaskStatus)>::new()));
    let both_started = Arc::new(AtomicUsize::new(0));
    let started_notify = Arc::new(Notify::new());
    let release_second = Arc::new(Notify::new());
    let second_released = Arc::new(AtomicBool::new(false));
    let second_aborted = Arc::new(AtomicBool::new(false));

    struct IsoHooks {
        stops: Arc<Mutex<std::collections::HashMap<String, Arc<dyn Fn(String) + Send + Sync>>>>,
        completions: Arc<Mutex<Vec<(String, SubagentTaskStatus)>>>,
        both_started: Arc<AtomicUsize>,
        started_notify: Arc<Notify>,
        release_second: Arc<Notify>,
        second_released: Arc<AtomicBool>,
        second_aborted: Arc<AtomicBool>,
    }
    impl SupervisorHooks for IsoHooks {
        fn prepare_run<'a>(
            &'a self,
            _identity: SubagentRunIdentity,
            task: SubagentTaskRequest,
            _context_revision: String,
            _deadline_ms: u64,
            stop_fn: Arc<dyn Fn(String) + Send + Sync>,
        ) -> BoxFuture<'a, Result<PreparedSubagentRun, String>> {
            self.stops.lock().unwrap().insert(task.label.clone(), stop_fn);
            let comps = self.completions.clone();
            let lbl = task.label;
            Box::pin(async move {
                Ok(PreparedSubagentRun {
                    authority: None,
                    abort_preparation: None,
                    complete: Some(Arc::new(move |res| {
                        comps.lock().unwrap().push((lbl.clone(), res.status));
                        if lbl == "One" { PreparedRunDisposition::Stopped } else { PreparedRunDisposition::Accepted }
                    })),
                })
            })
        }
        fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
            let both = self.both_started.clone();
            let sn = self.started_notify.clone();
            let rel2 = self.release_second.clone();
            let rel2_flag = self.second_released.clone();
            let sec_ab = self.second_aborted.clone();
            Box::pin(async move {
                if both.fetch_add(1, Ordering::AcqRel) + 1 == 2 {
                    sn.notify_waiters();
                }
                if input.request.label == "Two" {
                    let fut = rel2.notified();
                    tokio::pin!(fut);
                    fut.as_mut().enable();
                    if !rel2_flag.load(Ordering::Acquire) {
                        fut.await;
                    }
                    if input.signal.is_cancelled() {
                        sec_ab.store(true, Ordering::Release);
                    }
                    return Ok(completed("Two"));
                }
                input.signal.cancelled().await;
                let mut r = completed("One");
                r.status = SubagentTaskStatus::Interrupted;
                Ok(r)
            })
        }
    }

    let sup = Arc::new(SubagentSupervisor::new(
        base_config(None, SupervisorPolicy::default(), None),
        Arc::new(IsoHooks {
            stops: stops.clone(),
            completions: completions.clone(),
            both_started: both_started.clone(),
            started_notify: started_notify.clone(),
            release_second: release_second.clone(),
            second_released: second_released.clone(),
            second_aborted: second_aborted.clone(),
        }),
    ));

    let s_exec = sup.clone();
    let exec =
        tokio::spawn(async move { s_exec.execute(make_req(SubagentContextModeV2::Fresh, &["One", "Two"])).await });
    while both_started.load(Ordering::Acquire) < 2 {
        started_notify.notified().await;
    }
    stops.lock().unwrap().get("One").unwrap()("user stopped one".to_owned());
    tokio::task::yield_now().await;
    assert!(!second_aborted.load(Ordering::Acquire));
    second_released.store(true, Ordering::Release);
    release_second.notify_waiters();

    let output = exec.await.unwrap().unwrap();
    assert!(output.contains("Status: interrupted"));
    assert!(output.contains("Status: completed"));
    let comps = completions.lock().unwrap();
    assert!(comps.iter().any(|(l, st)| l == "One" && *st == SubagentTaskStatus::Interrupted));
    assert!(comps.iter().any(|(l, st)| l == "Two" && *st == SubagentTaskStatus::Completed));
}

/// ts: parent cancellation still reaches every per-run signal
#[tokio::test]
async fn parent_cancellation_still_reaches_every_per_run_signal() {
    let aborts = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(AtomicUsize::new(0));
    let started_notify = Arc::new(Notify::new());

    struct CancelHooks {
        aborts: Arc<AtomicUsize>,
        started: Arc<AtomicUsize>,
        started_notify: Arc<Notify>,
    }
    impl SupervisorHooks for CancelHooks {
        fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
            let aborts = self.aborts.clone();
            let started = self.started.clone();
            let sn = self.started_notify.clone();
            Box::pin(async move {
                if started.fetch_add(1, Ordering::AcqRel) + 1 == 2 {
                    sn.notify_waiters();
                }
                input.signal.cancelled().await;
                aborts.fetch_add(1, Ordering::AcqRel);
                Err("parent cancelled".to_owned())
            })
        }
    }

    let sup = Arc::new(SubagentSupervisor::new(
        base_config(None, SupervisorPolicy::default(), None),
        Arc::new(CancelHooks {
            aborts: aborts.clone(),
            started: started.clone(),
            started_notify: started_notify.clone(),
        }),
    ));
    let s_exec = sup.clone();
    let exec =
        tokio::spawn(async move { s_exec.execute(make_req(SubagentContextModeV2::Fresh, &["One", "Two"])).await });
    while started.load(Ordering::Acquire) < 2 {
        started_notify.notified().await;
    }
    let stopped = sup.stop_all().await;
    assert_eq!(stopped, 2);
    let _ = exec.await.unwrap();
    assert_eq!(aborts.load(Ordering::Acquire), 2);
}

/// ts: cancellation during initial durability never tears down admitted authority
#[tokio::test]
async fn cancellation_during_initial_durability_never_tears_down_admitted_authority() {
    let prep_aborts = Arc::new(AtomicUsize::new(0));
    let completions = Arc::new(Mutex::new(Vec::<SubagentTaskStatus>::new()));
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let started_slot = Arc::new(Mutex::new(Some(started_tx)));

    struct DurHooks {
        prep_aborts: Arc<AtomicUsize>,
        completions: Arc<Mutex<Vec<SubagentTaskStatus>>>,
        started_slot: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    }
    impl SupervisorHooks for DurHooks {
        fn prepare_run<'a>(
            &'a self,
            _identity: SubagentRunIdentity,
            _task: SubagentTaskRequest,
            _context_revision: String,
            _deadline_ms: u64,
            _stop_fn: Arc<dyn Fn(String) + Send + Sync>,
        ) -> BoxFuture<'a, Result<PreparedSubagentRun, String>> {
            let pa = self.prep_aborts.clone();
            let comps = self.completions.clone();
            Box::pin(async move {
                Ok(PreparedSubagentRun {
                    authority: None,
                    abort_preparation: Some(Arc::new(move || {
                        pa.fetch_add(1, Ordering::AcqRel);
                    })),
                    complete: Some(Arc::new(move |res| {
                        comps.lock().unwrap().push(res.status);
                        PreparedRunDisposition::Accepted
                    })),
                })
            })
        }
        fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
            if let Some(tx) = self.started_slot.lock().unwrap().take() {
                let _ = tx.send(());
            }
            Box::pin(async move {
                input.signal.cancelled().await;
                let mut r = completed(&input.request.label);
                r.status = SubagentTaskStatus::Interrupted;
                Ok(r)
            })
        }
    }

    let proj = Arc::new(tokio::sync::Mutex::new(SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "generation-fork-supervisor".to_owned(),
        chat_id: "chat-fork-supervisor".to_owned(),
        workspace_id: "workspace-fork-supervisor".to_owned(),
        persist: None,
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 1_000)),
    })));
    let sup = Arc::new(SubagentSupervisor::new(
        base_config(Some(proj.clone()), SupervisorPolicy::default(), None),
        Arc::new(DurHooks { prep_aborts: prep_aborts.clone(), completions: completions.clone(), started_slot }),
    ));
    let s_exec = sup.clone();
    let exec = tokio::spawn(async move { s_exec.execute(make_req(SubagentContextModeV2::Fresh, &["One"])).await });
    started_rx.await.unwrap();
    sup.stop_all().await;
    let _ = exec.await.unwrap();
    assert_eq!(prep_aborts.load(Ordering::Acquire), 0);
    assert_eq!(*completions.lock().unwrap(), vec![SubagentTaskStatus::Interrupted]);
    assert_eq!(proj.lock().await.snapshots()[0].state, SubagentRunState::Interrupted);
}
