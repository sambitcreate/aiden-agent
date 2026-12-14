//! port-of: main/services/subagents/background-subagent-coordinator-v2.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::FakeClock;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentBudgetV2, SubagentCapabilitySetV2, create_subagent_authority_v2,
};
use aiden_subagents::background_runtime::{
    AcceptBackgroundRunInput, BackgroundChildCompletion, BackgroundChildDriver, BackgroundLifecycleHooks,
    BackgroundManagementAction, BackgroundManagementRequest, BackgroundSubagentCoordinatorV2,
    BackgroundSubagentLifecycleV2, BackgroundSubagentStorePort, BoxFuture,
};
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
};
use tokio::sync::{Notify, oneshot};

fn make_input(run_id: &str, chat_id: &str, workspace_id: &str) -> AcceptBackgroundRunInput {
    let auth = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: format!("grant-{run_id}"),
        tree_root_id: run_id.to_owned(),
        run_id: run_id.to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: format!("gen-{run_id}"),
        chat_id: chat_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: format!("1:2:{run_id}"),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "high".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 30_000,
            max_turns: 8,
            max_tool_calls: 32,
            max_output_chars: 64_000,
            max_tokens: 64_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 1,
        },
        expires_at: 99_000_000_000,
    })
    .unwrap();
    let snap = SubagentRunSnapshotV2 {
        version: 2,
        run_id: run_id.to_owned(),
        group_id: format!("group-{run_id}"),
        generation_id: auth.generation_id.clone(),
        child_id: format!("child-{run_id}"),
        chat_id: chat_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        revision: 1,
        role: SubagentRole::Scout,
        label: "Background scout".to_owned(),
        task_preview: "Inspect durable evidence".to_owned(),
        state: SubagentRunStateV2::Queued,
        activity: Some("Queued".to_owned()),
        started_at: 10,
        updated_at: 10,
        finished_at: None,
        model_id: "model".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 0,
        tools: 0,
        tokens: 0,
        milestones: None,
        projection_notices: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        parent_run_id: None,
        retry_of_run_id: None,
        depth: 1,
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 1,
        worktree_summary: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: None,
        workflow: None,
        can_resume_workflow: None,
    };
    AcceptBackgroundRunInput {
        authority: auth,
        snapshot: snap,
        task: "Inspect durable evidence".to_owned(),
        group_id: None,
        resumed_from_run_id: None,
    }
}

fn mgmt(
    run: &BackgroundSubagentRunV2,
    action: BackgroundManagementAction,
    timeout_ms: Option<u64>,
) -> BackgroundManagementRequest {
    BackgroundManagementRequest {
        action,
        run_id: run.snapshot.run_id.clone(),
        chat_id: run.manifest.authority.chat_id.clone(),
        workspace_id: run.manifest.authority.workspace_id.clone(),
        owner_document_id: Some(run.manifest.authority.owner_document_id.clone()),
        authority_revision: run.manifest.authority.authority_revision,
        expected_revision: run.snapshot.revision,
        timeout_ms,
        instruction: (action == BackgroundManagementAction::Steer).then(|| "Check the newest evidence.".to_owned()),
    }
}

type HookedGetFn = Box<dyn Fn(&str) -> Option<BoxFuture<'static, Result<(), String>>> + Send + Sync>;

struct HookableStore {
    records: Mutex<HashMap<String, BackgroundSubagentRunV2>>,
    reject_all_puts: AtomicBool,
    fail_list: Mutex<Option<String>>,
    hold_accept_put: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
    on_accept_put_done: Mutex<Option<Box<dyn FnOnce(BackgroundSubagentRunV2) + Send>>>,
    hold_list_nth: Mutex<Option<(usize, usize, Option<oneshot::Sender<()>>, Option<oneshot::Receiver<()>>)>>,
    get_hook: Mutex<Option<HookedGetFn>>,
}

impl HookableStore {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            records: Mutex::new(HashMap::new()),
            reject_all_puts: AtomicBool::new(false),
            fail_list: Mutex::new(None),
            hold_accept_put: Mutex::new(None),
            on_accept_put_done: Mutex::new(None),
            hold_list_nth: Mutex::new(None),
            get_hook: Mutex::new(None),
        })
    }

    fn record(&self, run_id: &str) -> Option<BackgroundSubagentRunV2> {
        self.records.lock().unwrap().get(run_id).cloned()
    }

    fn set_hold_accept(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached_tx, reached_rx) = oneshot::channel();
        let (rel_tx, rel_rx) = oneshot::channel();
        *self.hold_accept_put.lock().unwrap() = Some((reached_tx, rel_rx));
        (reached_rx, rel_tx)
    }

    fn set_hold_list_nth(&self, nth: usize) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (scanned_tx, scanned_rx) = oneshot::channel();
        let (rel_tx, rel_rx) = oneshot::channel();
        *self.hold_list_nth.lock().unwrap() = Some((nth, 0, Some(scanned_tx), Some(rel_rx)));
        (scanned_rx, rel_tx)
    }
}

impl BackgroundSubagentStorePort for HookableStore {
    fn get<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<Option<BackgroundSubagentRunV2>, String>> {
        let maybe_fut = self.get_hook.lock().unwrap().as_ref().and_then(|f| f(run_id));
        Box::pin(async move {
            let answer = self.records.lock().unwrap().get(run_id).cloned();
            if let Some(fut) = maybe_fut {
                fut.await?;
            }
            Ok(answer)
        })
    }

    fn put<'a>(
        &'a self,
        run: BackgroundSubagentRunV2,
        expected_revision: Option<u64>,
    ) -> BoxFuture<'a, Result<bool, String>> {
        let hold = if expected_revision.is_none() { self.hold_accept_put.lock().unwrap().take() } else { None };
        Box::pin(async move {
            if let Some((reached_tx, rel_rx)) = hold {
                let _ = reached_tx.send(());
                let _ = rel_rx.await;
            }
            if self.reject_all_puts.load(Ordering::Acquire) {
                return Ok(false);
            }
            let saved = {
                let mut guard = self.records.lock().unwrap();
                let current = guard.get(&run.snapshot.run_id);
                let ok = match expected_revision {
                    None => current.is_none(),
                    Some(rev) => current.is_some_and(|c| c.snapshot.revision == rev),
                };
                if ok {
                    guard.insert(run.snapshot.run_id.clone(), run.clone());
                }
                ok
            };
            let maybe_cb = if saved && expected_revision.is_none() {
                self.on_accept_put_done.lock().unwrap().take()
            } else {
                None
            };
            if let Some(cb) = maybe_cb {
                cb(run);
                tokio::task::yield_now().await;
            }
            Ok(saved)
        })
    }

    fn list<'a>(&'a self) -> BoxFuture<'a, Result<Vec<BackgroundSubagentRunV2>, String>> {
        Box::pin(async move {
            if let Some(err) = self.fail_list.lock().unwrap().clone() {
                return Err(err);
            }
            let snapshot: Vec<BackgroundSubagentRunV2> = self.records.lock().unwrap().values().cloned().collect();
            let maybe_hold = {
                let mut guard = self.hold_list_nth.lock().unwrap();
                if let Some((nth, ref mut calls, ref mut tx, ref mut rx)) = *guard {
                    *calls += 1;
                    if *calls == nth { Some((tx.take(), rx.take())) } else { None }
                } else {
                    None
                }
            };
            if let Some((Some(tx), Some(rx))) = maybe_hold {
                let _ = tx.send(());
                let _ = rx.await;
            }
            Ok(snapshot)
        })
    }
}

struct TestDriver {
    store: Arc<HookableStore>,
    fail_create: AtomicBool,
    reject_puts_on_create: AtomicBool,
    release_by_run: Mutex<HashMap<String, Arc<Notify>>>,
    released_runs: Arc<Mutex<std::collections::HashSet<String>>>,
    created: Arc<Mutex<Vec<String>>>,
    started: Arc<Mutex<Vec<String>>>,
    steers: Arc<Mutex<Vec<(String, String)>>>,
    stops: Arc<Mutex<Vec<(String, String)>>>,
    analytics: Arc<Mutex<Vec<SubagentRole>>>,
    safe_boundaries: Mutex<HashMap<String, Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>>>,
}

impl TestDriver {
    fn new(store: Arc<HookableStore>) -> Arc<Self> {
        Arc::new(Self {
            store,
            fail_create: AtomicBool::new(false),
            reject_puts_on_create: AtomicBool::new(false),
            release_by_run: Mutex::new(HashMap::new()),
            released_runs: Arc::new(Mutex::new(std::collections::HashSet::new())),
            created: Arc::new(Mutex::new(Vec::new())),
            started: Arc::new(Mutex::new(Vec::new())),
            steers: Arc::new(Mutex::new(Vec::new())),
            stops: Arc::new(Mutex::new(Vec::new())),
            analytics: Arc::new(Mutex::new(Vec::new())),
            safe_boundaries: Mutex::new(HashMap::new()),
        })
    }

    fn release(&self, run_id: &str) {
        self.released_runs.lock().unwrap().insert(run_id.to_owned());
        let notify = self
            .release_by_run
            .lock()
            .unwrap()
            .entry(run_id.to_owned())
            .or_insert_with(|| Arc::new(Notify::new()))
            .clone();
        notify.notify_waiters();
    }

    fn has_started(&self, run_id: &str) -> bool {
        self.started.lock().unwrap().iter().any(|r| r == run_id)
    }

    fn stop_reasons(&self, run_id: &str) -> Vec<String> {
        self.stops.lock().unwrap().iter().filter(|(r, _)| r == run_id).map(|(_, reason)| reason.clone()).collect()
    }
}

impl BackgroundChildDriver for TestDriver {
    fn create_child(&self, run: &BackgroundSubagentRunV2) -> Result<(), String> {
        assert_eq!(self.store.record(&run.snapshot.run_id).map(|r| r.snapshot.state), Some(SubagentRunStateV2::Queued));
        if self.reject_puts_on_create.load(Ordering::Acquire) {
            self.store.reject_all_puts.store(true, Ordering::Release);
        }
        if self.fail_create.load(Ordering::Acquire) {
            return Err("The app-wide subagent runtime limit was reached.".to_owned());
        }
        self.created.lock().unwrap().push(run.snapshot.run_id.clone());
        Ok(())
    }

    fn start_child<'a>(
        &'a self,
        run: BackgroundSubagentRunV2,
        _full_task: String,
        safe_boundary: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
    ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>> {
        let rid = run.snapshot.run_id.clone();
        self.started.lock().unwrap().push(rid.clone());
        self.safe_boundaries.lock().unwrap().insert(rid.clone(), safe_boundary);
        let rid_check = rid.clone();
        let released = Arc::clone(&self.released_runs);
        let notify = self.release_by_run.lock().unwrap().entry(rid).or_insert_with(|| Arc::new(Notify::new())).clone();
        Box::pin(async move {
            let fut = notify.notified();
            tokio::pin!(fut);
            fut.as_mut().enable();
            if !released.lock().unwrap().contains(&rid_check) {
                fut.await;
            }
            Ok(BackgroundChildCompletion::new(SubagentRunStateV2::Completed, Some("Done.".to_owned())))
        })
    }

    fn deliver_steer(&self, run_id: &str, instruction: &str) {
        self.steers.lock().unwrap().push((run_id.to_owned(), instruction.to_owned()));
    }

    fn stop_child(&self, run_id: &str, reason: &str) {
        self.stops.lock().unwrap().push((run_id.to_owned(), reason.to_owned()));
        self.release(run_id);
    }

    fn on_launched_analytics(&self, role: SubagentRole) {
        self.analytics.lock().unwrap().push(role);
    }
}

fn harness()
-> (Arc<HookableStore>, Arc<BackgroundSubagentLifecycleV2>, Arc<TestDriver>, Arc<BackgroundSubagentCoordinatorV2>) {
    let store = HookableStore::new();
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(
        store.clone(),
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(20))),
    ));
    let driver = TestDriver::new(store.clone());
    let coord = Arc::new(BackgroundSubagentCoordinatorV2::new(lc.clone(), driver.clone()));
    (store, lc, driver, coord)
}

async fn until(desc: &str, mut pred: impl FnMut() -> bool) {
    for _ in 0..200 {
        if pred() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    panic!("Timed out waiting for {desc}");
}

/// ts: durable acceptance precedes unique child creation and detached work outlives launch
#[tokio::test]
async fn durable_acceptance_precedes_unique_child_creation_and_detached_work_outlives_launch() {
    let (store, _lc, driver, coord) = harness();
    let c1 = coord.clone();
    let c2 = coord.clone();
    let (r1, r2) = tokio::join!(
        c1.launch(make_input("run-one", "chat-background", "workspace-background")),
        c2.launch(make_input("run-one", "chat-background", "workspace-background")),
    );
    assert!(r1.is_ok() ^ r2.is_ok(), "exactly one concurrent launch succeeds");
    assert_eq!(driver.created.lock().unwrap().as_slice(), &["run-one"]);
    assert_eq!(coord.active_count().await, 1);

    until("detached child start", || driver.has_started("run-one")).await;
    assert_eq!(
        store.record("run-one").and_then(|r| r.snapshot.activity),
        Some("Running in the background.".to_owned())
    );
    driver.release("run-one");
    until("detached completion", || {
        store.record("run-one").map(|r| r.snapshot.state) == Some(SubagentRunStateV2::Completed)
    })
    .await;
    assert!(coord.wait_for_idle(500).await);
    assert_eq!(coord.active_count().await, 0);
}

/// ts: a child that cannot be created fails its accepted run and surfaces the real cause
#[tokio::test]
async fn child_that_cannot_be_created_fails_accepted_run_and_surfaces_real_cause() {
    let (store, _lc, driver, coord) = harness();
    driver.fail_create.store(true, Ordering::Release);
    let err = coord.launch(make_input("run-uncreated", "chat-background", "workspace-background")).await.unwrap_err();
    assert_eq!(err, "The app-wide subagent runtime limit was reached.");
    assert_eq!(store.record("run-uncreated").map(|r| r.snapshot.state), Some(SubagentRunStateV2::Failed));
    assert_eq!(coord.active_count().await, 0);
}

/// ts: a creation failure that cannot be recorded still reports the creation failure
#[tokio::test]
async fn creation_failure_that_cannot_be_recorded_still_reports_creation_failure() {
    let (_store, _lc, driver, coord) = harness();
    driver.fail_create.store(true, Ordering::Release);
    driver.reject_puts_on_create.store(true, Ordering::Release);
    let err = coord.launch(make_input("run-unrecorded", "chat-background", "workspace-background")).await.unwrap_err();
    assert!(err.contains("The app-wide subagent runtime limit was reached."), "got: {err}");
    assert!(err.contains("recording failure"), "got: {err}");
    assert_eq!(coord.active_count().await, 0);
}

/// ts: a Stop during launch ends the run instead of acknowledging it as queued
#[tokio::test]
async fn stop_during_launch_ends_run_instead_of_acknowledging_as_queued() {
    let (store, _lc, driver, coord) = harness();
    let (reached_tx, reached_rx) = oneshot::channel();
    let (rel_tx, rel_rx) = oneshot::channel();
    let reached_slot = Arc::new(Mutex::new(Some((reached_tx, rel_rx))));
    let created = Arc::clone(&driver.created);
    *store.get_hook.lock().unwrap() = Some(Box::new(move |rid| {
        if created.lock().unwrap().iter().any(|r| r == rid)
            && let Some((tx, rx)) = reached_slot.lock().unwrap().take()
        {
            return Some(Box::pin(async move {
                let _ = tx.send(());
                let _ = rx.await;
                Ok(())
            }));
        }
        None
    }));

    let c_launch = coord.clone();
    let launching = tokio::spawn(async move {
        c_launch.launch(make_input("run-early-stop", "chat-background", "workspace-background")).await
    });
    reached_rx.await.unwrap();

    let rec = store.record("run-early-stop").unwrap();
    let stopped = coord.manage(&mgmt(&rec, BackgroundManagementAction::Stop, None)).await.unwrap();
    let _ = rel_tx.send(());
    launching.await.unwrap().unwrap();

    assert_eq!(stopped.snapshot.state, SubagentRunStateV2::Stopped);
    assert_eq!(store.record("run-early-stop").map(|r| r.snapshot.state), Some(SubagentRunStateV2::Stopped));
    assert!(coord.wait_for_idle(500).await);
    assert!(!driver.has_started("run-early-stop"));
    assert!(driver.stop_reasons("run-early-stop").iter().any(|s| s.contains("stopped by its owner")));
}

/// ts: a Stop sent the moment a run is accepted cannot pass the launch
#[tokio::test]
async fn stop_sent_moment_run_is_accepted_cannot_pass_launch() {
    let (store, _lc, driver, coord) = harness();
    let coord_c = coord.clone();
    let stop_handle: Arc<Mutex<Option<tokio::task::JoinHandle<Result<BackgroundSubagentRunV2, String>>>>> =
        Arc::new(Mutex::new(None));
    let sh_c = Arc::clone(&stop_handle);
    *store.on_accept_put_done.lock().unwrap() = Some(Box::new(move |run| {
        let req = mgmt(&run, BackgroundManagementAction::Stop, None);
        let c = coord_c.clone();
        *sh_c.lock().unwrap() = Some(tokio::spawn(async move { c.manage(&req).await }));
    }));

    coord.launch(make_input("run-instant-stop", "chat-background", "workspace-background")).await.unwrap();
    let stop_rx = stop_handle.lock().unwrap().take().unwrap();
    let stopped = stop_rx.await.unwrap().unwrap();
    assert_eq!(stopped.snapshot.state, SubagentRunStateV2::Stopped);
    assert!(coord.wait_for_idle(500).await);
    assert!(!driver.has_started("run-instant-stop"));
}

/// ts: an invalidation that beats durable acceptance leaves no queued run behind
#[tokio::test]
async fn invalidation_that_beats_durable_acceptance_leaves_no_queued_run_behind() {
    let (store, _lc, driver, coord) = harness();
    let (reached_rx, rel_tx) = store.set_hold_accept();

    let c_launch = coord.clone();
    let launching = tokio::spawn(async move {
        c_launch.launch(make_input("run-late-accept", "chat-background", "workspace-background")).await
    });
    reached_rx.await.unwrap();
    coord.chat_deleted("chat-background").await.unwrap();
    let _ = rel_tx.send(());

    let err = launching.await.unwrap().unwrap_err();
    assert!(err.contains("chat was deleted"), "got: {err}");
    assert_eq!(store.record("run-late-accept").map(|r| r.snapshot.state), Some(SubagentRunStateV2::Failed));
    assert!(driver.created.lock().unwrap().is_empty());
}

/// ts: a run accepted after an invalidation read the store is not left queued
#[tokio::test]
async fn run_accepted_after_invalidation_read_store_is_not_left_queued() {
    let (store, _lc, driver, coord) = harness();
    let (accept_reached, accept_rel) = store.set_hold_accept();
    let (scan_reached, scan_rel) = store.set_hold_list_nth(1);

    let (status_reached_tx, mut status_reached_rx) = oneshot::channel();
    let (status_rel_tx, status_rel_rx) = oneshot::channel();
    let status_slot = Arc::new(Mutex::new(Some((status_reached_tx, status_rel_rx))));
    let created = Arc::clone(&driver.created);
    *store.get_hook.lock().unwrap() = Some(Box::new(move |rid| {
        if created.lock().unwrap().iter().any(|r| r == rid)
            && let Some((tx, rx)) = status_slot.lock().unwrap().take()
        {
            return Some(Box::pin(async move {
                let _ = tx.send(());
                let _ = rx.await;
                Ok(())
            }));
        }
        None
    }));

    let c1 = coord.clone();
    let launching = tokio::spawn(async move {
        c1.launch(make_input("run-after-scan", "chat-background", "workspace-background")).await
    });
    accept_reached.await.unwrap();

    let c2 = coord.clone();
    let invalidating = tokio::spawn(async move { c2.chat_deleted("chat-background").await });
    scan_reached.await.unwrap();

    let _ = accept_rel.send(());
    let _ = scan_rel.send(());
    invalidating.await.unwrap().unwrap();
    let _ = status_rel_tx.send(());
    let _ = status_reached_rx.try_recv();

    let err = launching.await.unwrap().unwrap_err();
    assert!(err.contains("chat was deleted"), "got: {err}");
    let final_state = store.record("run-after-scan").map(|r| r.snapshot.state);
    assert!(
        matches!(final_state, Some(SubagentRunStateV2::Stopped | SubagentRunStateV2::Failed)),
        "must not be left queued, got: {final_state:?}"
    );
}

/// ts: a run already running when a stale invalidation scan resumes still ends durably
#[tokio::test]
async fn run_already_running_when_stale_invalidation_scan_resumes_still_ends_durably() {
    for (name, expected_state) in [
        ("chat_deleted", SubagentRunStateV2::Stopped),
        ("workspace_revoked", SubagentRunStateV2::Stopped),
        ("shutdown", SubagentRunStateV2::Interrupted),
        ("reconcile_startup", SubagentRunStateV2::Interrupted),
    ] {
        let (store, _lc, driver, coord) = harness();
        let (accept_reached, accept_rel) = store.set_hold_accept();
        let (scan_reached, scan_rel) = store.set_hold_list_nth(1);

        let c1 = coord.clone();
        let launching = tokio::spawn(async move {
            c1.launch(make_input("run-after-stale-scan", "chat-background", "workspace-background")).await
        });
        accept_reached.await.unwrap();

        let c2 = coord.clone();
        let invalidating = tokio::spawn(async move {
            match name {
                "chat_deleted" => c2.chat_deleted("chat-background").await,
                "workspace_revoked" => c2.workspace_revoked("workspace-background").await,
                "shutdown" => c2.shutdown().await,
                _ => c2.reconcile_startup().await,
            }
        });
        scan_reached.await.unwrap();

        let _ = accept_rel.send(());
        let _ = launching.await.unwrap();
        let _ = scan_rel.send(());
        invalidating.await.unwrap().unwrap();

        let final_state = store.record("run-after-stale-scan").map(|r| r.snapshot.state);
        assert!(
            final_state == Some(expected_state) || final_state == Some(SubagentRunStateV2::Failed),
            "{name}: unexpected state {final_state:?}"
        );
        driver.release("run-after-stale-scan");
        assert!(coord.wait_for_idle(500).await, "{name}");
    }
}

/// ts: a launch during either invalidation scan leaves no run for the last scan to miss
#[tokio::test]
async fn launch_during_either_invalidation_scan_leaves_no_run_for_last_scan_to_miss() {
    for (name, expected_substr) in [
        ("chat_deleted", "chat was deleted"),
        ("workspace_revoked", "workspace access was revoked"),
        ("shutdown", "shutting down"),
        ("reconcile_startup", "interrupted at startup"),
    ] {
        for nth in [1usize, 2usize] {
            let (store, _lc, driver, coord) = harness();
            let (scan_reached, scan_rel) = store.set_hold_list_nth(nth);

            let c2 = coord.clone();
            let invalidating = tokio::spawn(async move {
                match name {
                    "chat_deleted" => c2.chat_deleted("chat-background").await,
                    "workspace_revoked" => c2.workspace_revoked("workspace-background").await,
                    "shutdown" => c2.shutdown().await,
                    _ => c2.reconcile_startup().await,
                }
            });
            scan_reached.await.unwrap();

            let err = coord
                .launch(make_input("run-during-scan", "chat-background", "workspace-background"))
                .await
                .unwrap_err();
            assert!(err.contains(expected_substr), "{name} scan {nth}: got {err}");
            let _ = scan_rel.send(());
            invalidating.await.unwrap().unwrap();
            assert!(store.record("run-during-scan").is_none(), "{name} scan {nth}");
            assert!(driver.created.lock().unwrap().is_empty(), "{name} scan {nth}");
        }
    }
}

/// ts: an invalidation refuses only what it covers, and only until it ends
#[tokio::test]
async fn invalidation_refuses_only_what_it_covers_and_only_until_it_ends() {
    let (store, _lc, driver, coord) = harness();
    let (scan_reached, scan_rel) = store.set_hold_list_nth(1);
    let c2 = coord.clone();
    let invalidating = tokio::spawn(async move { c2.chat_deleted("another-chat").await });
    scan_reached.await.unwrap();

    coord.launch(make_input("run-other-chat", "chat-background", "workspace-background")).await.unwrap();
    let _ = scan_rel.send(());
    invalidating.await.unwrap().unwrap();
    assert_ne!(store.record("run-other-chat").map(|r| r.snapshot.state), Some(SubagentRunStateV2::Stopped));

    *store.fail_list.lock().unwrap() = Some("The store is unreadable.".to_owned());
    let err = coord.chat_deleted("chat-background").await.unwrap_err();
    assert!(err.contains("unreadable"), "got: {err}");
    *store.fail_list.lock().unwrap() = None;

    coord.launch(make_input("run-after-failed-scan", "chat-background", "workspace-background")).await.unwrap();
    assert!(driver.created.lock().unwrap().iter().any(|r| r == "run-after-failed-scan"));
    driver.release("run-other-chat");
    driver.release("run-after-failed-scan");
    assert!(coord.wait_for_idle(500).await);
}

/// ts: two launches of one run cannot both own it
#[tokio::test]
async fn two_launches_of_one_run_cannot_both_own_it() {
    let (_store, _lc, driver, coord) = harness();
    coord.launch(make_input("run-twice", "chat-background", "workspace-background")).await.unwrap();
    let err = coord.launch(make_input("run-twice", "chat-background", "workspace-background")).await.unwrap_err();
    assert!(err.contains("already active"), "got: {err}");
    until("the child to start", || driver.has_started("run-twice")).await;
    driver.release("run-twice");
    assert!(coord.wait_for_idle(500).await);
}

/// ts: a child created for a launch that then fails is stopped, not abandoned
#[tokio::test]
async fn child_created_for_launch_that_then_fails_is_stopped_not_abandoned() {
    let (store, _lc, driver, coord) = harness();
    let created = Arc::clone(&driver.created);
    let armed = Arc::new(AtomicBool::new(true));
    *store.get_hook.lock().unwrap() = Some(Box::new(move |rid| {
        if armed.load(Ordering::Acquire) && created.lock().unwrap().iter().any(|r| r == rid) {
            armed.store(false, Ordering::Release);
            return Some(Box::pin(async { Err("store unavailable".to_owned()) }));
        }
        None
    }));

    let err = coord.launch(make_input("run-orphan", "chat-background", "workspace-background")).await.unwrap_err();
    assert!(err.contains("store unavailable"), "got: {err}");
    assert_eq!(coord.active_count().await, 0);
    assert!(!driver.has_started("run-orphan"));
    assert_eq!(driver.stop_reasons("run-orphan").len(), 1);
}

/// ts: an invalidation that lands during launch still stops the created child
#[tokio::test]
async fn invalidation_that_lands_during_launch_still_stops_created_child() {
    for name in ["chat_deleted", "workspace_revoked", "shutdown", "reconcile_startup"] {
        let (store, _lc, driver, coord) = harness();
        let (reached_tx, reached_rx) = oneshot::channel();
        let (rel_tx, rel_rx) = oneshot::channel();
        let slot = Arc::new(Mutex::new(Some((reached_tx, rel_rx))));
        let created = Arc::clone(&driver.created);
        *store.get_hook.lock().unwrap() = Some(Box::new(move |rid| {
            if created.lock().unwrap().iter().any(|r| r == rid)
                && let Some((tx, rx)) = slot.lock().unwrap().take()
            {
                return Some(Box::pin(async move {
                    let _ = tx.send(());
                    let _ = rx.await;
                    Ok(())
                }));
            }
            None
        }));

        let c1 = coord.clone();
        let launching = tokio::spawn(async move {
            c1.launch(make_input("run-invalidated", "chat-background", "workspace-background")).await
        });
        reached_rx.await.unwrap();

        match name {
            "chat_deleted" => coord.chat_deleted("chat-background").await.unwrap(),
            "workspace_revoked" => coord.workspace_revoked("workspace-background").await.unwrap(),
            "shutdown" => coord.shutdown().await.unwrap(),
            _ => coord.reconcile_startup().await.unwrap(),
        };
        assert_eq!(driver.stop_reasons("run-invalidated").len(), 1, "{name}: stopped before return");

        let _ = rel_tx.send(());
        assert!(launching.await.unwrap().is_err(), "{name}: launch rejects");
        assert!(coord.wait_for_idle(500).await, "{name}");
        assert!(!driver.has_started("run-invalidated"), "{name}: child never started");
        assert_eq!(driver.stop_reasons("run-invalidated").len(), 1, "{name}: stopped exactly once");
    }
}

/// ts: wait observes terminal work or times out, and steering is delivered only at a safe boundary
#[tokio::test]
async fn wait_observes_terminal_work_or_times_out_and_steering_delivered_only_at_safe_boundary() {
    let (store, _lc, driver, coord) = harness();
    coord.launch(make_input("run-wait", "chat-background", "workspace-background")).await.unwrap();
    until("running state", || {
        store.record("run-wait").map(|r| r.snapshot.state) == Some(SubagentRunStateV2::Running)
            && driver.has_started("run-wait")
    })
    .await;

    let current = store.record("run-wait").unwrap();
    let steered = coord.manage(&mgmt(&current, BackgroundManagementAction::Steer, None)).await.unwrap();
    assert!(driver.steers.lock().unwrap().is_empty());

    let boundary = driver.safe_boundaries.lock().unwrap().get("run-wait").unwrap().clone();
    boundary().await;
    assert_eq!(*driver.steers.lock().unwrap(), vec![("run-wait".to_owned(), "Check the newest evidence.".to_owned())]);

    let c_wait = coord.clone();
    let wait_req = mgmt(&steered, BackgroundManagementAction::Wait, Some(500));
    let terminal_wait = tokio::spawn(async move { c_wait.manage(&wait_req).await });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    driver.release("run-wait");
    assert_eq!(terminal_wait.await.unwrap().unwrap().snapshot.state, SubagentRunStateV2::Completed);

    coord.launch(make_input("run-timeout", "chat-background", "workspace-background")).await.unwrap();
    until("second running state", || {
        store.record("run-timeout").map(|r| r.snapshot.state) == Some(SubagentRunStateV2::Running)
    })
    .await;
    let cur2 = store.record("run-timeout").unwrap();
    let timed_out = coord.manage(&mgmt(&cur2, BackgroundManagementAction::Wait, Some(5))).await.unwrap();
    assert_eq!(timed_out.snapshot.state, SubagentRunStateV2::Running);
    driver.release("run-timeout");
    assert!(coord.wait_for_idle(500).await);
}

/// ts: stop and bulk boundaries terminalize before abort, while startup never recreates work
#[tokio::test]
async fn stop_and_bulk_boundaries_terminalize_before_abort_while_startup_never_recreates_work() {
    let (store, lc, driver, coord) = harness();
    coord.launch(make_input("run-stop", "chat-stop", "workspace-stop")).await.unwrap();
    until("stop run", || store.record("run-stop").map(|r| r.snapshot.state) == Some(SubagentRunStateV2::Running)).await;
    let stopped =
        coord.manage(&mgmt(&store.record("run-stop").unwrap(), BackgroundManagementAction::Stop, None)).await.unwrap();
    assert_eq!(stopped.snapshot.state, SubagentRunStateV2::Stopped);
    assert!(driver.stop_reasons("run-stop").iter().any(|s| s.contains("stopped by its owner")));

    coord.launch(make_input("run-chat", "chat-bulk", "workspace-a")).await.unwrap();
    coord.launch(make_input("run-workspace", "chat-other", "workspace-bulk")).await.unwrap();
    until("bulk runs", || {
        store.record("run-chat").map(|r| r.snapshot.state) == Some(SubagentRunStateV2::Running)
            && store.record("run-workspace").map(|r| r.snapshot.state) == Some(SubagentRunStateV2::Running)
    })
    .await;
    assert_eq!(coord.chat_deleted("chat-bulk").await.unwrap(), 1);
    assert_eq!(store.record("run-chat").map(|r| r.snapshot.state), Some(SubagentRunStateV2::Stopped));
    assert_eq!(coord.workspace_revoked("workspace-bulk").await.unwrap(), 1);
    assert_eq!(store.record("run-workspace").map(|r| r.snapshot.state), Some(SubagentRunStateV2::Stopped));

    let dormant = make_input("run-dormant", "chat-dormant", "workspace-dormant");
    lc.accept(dormant).await.unwrap();
    let r = lc
        .transition(
            &mgmt(&store.record("run-dormant").unwrap(), BackgroundManagementAction::Status, None),
            SubagentRunStateV2::Starting,
            "Starting",
        )
        .await
        .unwrap();
    lc.transition(&mgmt(&r, BackgroundManagementAction::Status, None), SubagentRunStateV2::Running, "Running")
        .await
        .unwrap();
    let created_before = driver.created.lock().unwrap().len();
    assert_eq!(coord.reconcile_startup().await.unwrap(), 1);
    assert_eq!(store.record("run-dormant").map(|r| r.snapshot.state), Some(SubagentRunStateV2::Interrupted));
    assert_eq!(driver.created.lock().unwrap().len(), created_before);

    coord.launch(make_input("run-shutdown", "chat-shutdown", "workspace-shutdown")).await.unwrap();
    until("shutdown run", || {
        store.record("run-shutdown").map(|r| r.snapshot.state) == Some(SubagentRunStateV2::Running)
    })
    .await;
    assert_eq!(coord.shutdown().await.unwrap(), 1);
    assert_eq!(store.record("run-shutdown").map(|r| r.snapshot.state), Some(SubagentRunStateV2::Interrupted));
    assert!(coord.wait_for_idle(500).await);
}

/// ts: a background subagent counts once by role, and one that could not start counts nothing
#[tokio::test]
async fn background_subagent_counts_once_by_role_and_unstarted_counts_nothing() {
    let (_store, _lc, driver, coord) = harness();
    coord.launch(make_input("run-counted", "chat-background", "workspace-background")).await.unwrap();
    assert_eq!(driver.analytics.lock().unwrap().as_slice(), &[SubagentRole::Scout]);
    driver.release("run-counted");
    assert!(coord.wait_for_idle(500).await);

    let (_s2, _lc2, d2, c2) = harness();
    d2.fail_create.store(true, Ordering::Release);
    assert!(c2.launch(make_input("run-uncreated", "chat-background", "workspace-background")).await.is_err());
    assert!(d2.analytics.lock().unwrap().is_empty());
}
