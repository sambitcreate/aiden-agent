//! port-of: main/services/schedule-service-core.test.ts
//!
//! One Rust test per TS case, against the real `ScheduleServiceCore` and `ScheduleStore`. A TS
//! `scheduledJobs.find(name === "scheduled:<id>")` is [`ScheduleServiceCore::job`], `job.trigger()`
//! is [`ScheduleServiceCore::trigger`] and `job.options.catch(error, job)` is
//! [`ScheduleServiceCore::catch_job_error`]. The TS suite's patched `store.get` / `store.list` /
//! `store.updateRuntime` and its `MemoryPersistence.beforeCommit` holds are a
//! [`ScheduleStoreGate`] ([`TestGate`]).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_schedule::script::{ScriptLookupInput, assert_scheduled_script_binding, bind_scheduled_script};
use aiden_schedule::service::{
    CatchUpAdmission, ScheduleExecutionPort, ScheduleServiceCore, ScheduleServiceEvents, ScheduledJob,
    ScheduledRunTrigger, ServiceMutationOptions,
};
use aiden_schedule::store::{ScheduleStore, ScheduleStoreGate, scheduled_task_script_name};
use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{
    BotRoutineSchedule, ScheduledRun, ScheduledRunResult, ScheduledScriptBinding, ScheduledScriptIdentity,
    ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};

const HOUR: i64 = 60 * 60_000;
/// `Date.UTC(2026, 0, 5, 9, 0)`.
const JAN_5_9AM: i64 = 1_767_603_600_000;

/// TS `harness()` runs on the real `Date.now()`; any fixed instant behaves the same here.
fn real_now() -> i64 {
    1_800_000_000_000
}

fn cancelled_run(task_id: &str) -> ScheduledRun {
    ScheduledRun {
        id: format!("run-{task_id}"),
        task_id: task_id.to_string(),
        started_at: 1,
        finished_at: 2,
        result: ScheduledRunResult::Blocked,
        output: String::new(),
        error: Some("cancelled".into()),
        chat_id: None,
        cancelled: None,
        skip_reason: None,
        by_hand: None,
    }
}

/// What a run of the fake execution does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// TS `harness()`: the run stays pending until cancelled.
    Pending,
    /// TS `lateHarness()`: the run settles at once with the next planned result.
    Planned,
    /// The executor throws this error (TS `execution.run = async () => { throw .. }`).
    Fails(&'static str),
}

#[derive(Clone, Copy)]
enum Planned {
    Result(ScheduledRunResult),
    Cancelled,
}

struct FakeExec {
    mode: Mutex<Mode>,
    clock: Arc<AtomicI64>,
    store: Arc<ScheduleStore>,
    /// The execution records the runs it finishes (TS `lateHarness`, and the TS tests that wrap
    /// `execution.run` with `store.recordRun`).
    records: AtomicBool,
    pending: Mutex<HashMap<String, oneshot::Sender<ScheduledRun>>>,
    hold_cancellations: AtomicBool,
    deferred: Mutex<HashSet<String>>,
    cancel_all_calls: AtomicUsize,
    planned: Mutex<Vec<Planned>>,
    ran: Mutex<Vec<ScheduledRunTrigger>>,
    /// No Bot host is installed, so Bot routines can't run.
    no_bots: AtomicBool,
}

impl FakeExec {
    fn has_pending(&self, task_id: &str) -> bool {
        self.pending.lock().unwrap().contains_key(task_id)
    }

    fn has_deferred_cancellation(&self, task_id: &str) -> bool {
        self.deferred.lock().unwrap().contains(task_id)
    }

    fn hold_cancellations(&self) {
        self.hold_cancellations.store(true, Ordering::SeqCst);
    }

    fn release_cancellation(&self, task_id: &str) {
        if let Some(tx) = self.pending.lock().unwrap().remove(task_id) {
            drop(tx.send(cancelled_run(task_id)));
        }
        self.deferred.lock().unwrap().remove(task_id);
        self.hold_cancellations.store(false, Ordering::SeqCst);
    }

    fn automatic_fires(&self) -> Vec<i64> {
        self.ran
            .lock()
            .unwrap()
            .iter()
            .filter_map(|t| match t {
                ScheduledRunTrigger::Automatic { fire_time } => Some(*fire_time),
                _ => None,
            })
            .collect()
    }
}

#[async_trait]
impl ScheduleExecutionPort for FakeExec {
    async fn run(
        &self,
        task: ScheduledTask,
        run_id: Option<String>,
        trigger: ScheduledRunTrigger,
    ) -> Result<ScheduledRun, String> {
        self.ran.lock().unwrap().push(trigger.clone());
        let mode = *self.mode.lock().unwrap();
        let now = self.clock.load(Ordering::SeqCst);
        let run = match mode {
            Mode::Fails(message) => return Err(message.to_string()),
            Mode::Pending => {
                let (tx, rx) = oneshot::channel();
                self.pending.lock().unwrap().insert(task.id.clone(), tx);
                rx.await.unwrap_or_else(|_| cancelled_run(&task.id))
            }
            Mode::Planned => {
                let planned = {
                    let mut list = self.planned.lock().unwrap();
                    if list.is_empty() { Planned::Result(ScheduledRunResult::Success) } else { list.remove(0) }
                };
                let (result, cancelled) = match planned {
                    Planned::Result(result) => (result, None),
                    Planned::Cancelled => (ScheduledRunResult::Blocked, Some(true)),
                };
                ScheduledRun {
                    id: run_id.unwrap_or_else(|| format!("run-{now}-{}", self.ran.lock().unwrap().len())),
                    task_id: task.id,
                    started_at: now,
                    finished_at: now,
                    result,
                    output: String::new(),
                    error: matches!(result, ScheduledRunResult::Error | ScheduledRunResult::Blocked)
                        .then(|| "The provider refused the key.".to_string()),
                    chat_id: None,
                    cancelled,
                    skip_reason: None,
                    // As schedule-execution records them: a run started by hand.
                    by_hand: matches!(trigger, ScheduledRunTrigger::Manual { .. }).then_some(true),
                }
            }
        };
        if self.records.load(Ordering::SeqCst) {
            return self.store.record_run(run).await;
        }
        Ok(run)
    }

    fn cancel(&self, task_id: &str) -> bool {
        let mut pending = self.pending.lock().unwrap();
        if pending.contains_key(task_id) && self.hold_cancellations.load(Ordering::SeqCst) {
            self.deferred.lock().unwrap().insert(task_id.to_string());
            return true;
        }
        match pending.remove(task_id) {
            Some(tx) => {
                drop(tx.send(cancelled_run(task_id)));
                true
            }
            None => false,
        }
    }

    fn runs_bot_routines(&self) -> bool {
        !self.no_bots.load(Ordering::SeqCst)
    }

    fn cancel_all(&self) {
        self.cancel_all_calls.fetch_add(1, Ordering::SeqCst);
        let mut pending = self.pending.lock().unwrap();
        let ids: Vec<String> = pending.keys().cloned().collect();
        for task_id in ids {
            if self.hold_cancellations.load(Ordering::SeqCst) {
                self.deferred.lock().unwrap().insert(task_id);
                continue;
            }
            if let Some(tx) = pending.remove(&task_id) {
                drop(tx.send(cancelled_run(&task_id)));
            }
        }
    }
}

#[derive(Default)]
struct FakeEvents {
    broadcasts: Mutex<Vec<Value>>,
    errors: Mutex<Vec<String>>,
    cards: Mutex<Vec<(String, String)>>,
}

impl ScheduleServiceEvents for FakeEvents {
    fn broadcast(&self, payload: Value) {
        self.broadcasts.lock().unwrap().push(payload);
    }

    fn error(&self, message: &str) {
        self.errors.lock().unwrap().push(message.to_string());
    }

    fn paused_after_failures(&self, task: &ScheduledTask, error: &str) {
        self.cards.lock().unwrap().push((task.id.clone(), error.to_string()));
    }
}

/// TS `deferred<void>()`: opened once, awaited by anyone.
#[derive(Clone)]
struct Latch(Arc<watch::Sender<bool>>);

impl Latch {
    fn new() -> Self {
        Self(Arc::new(watch::channel(false).0))
    }

    fn open(&self) {
        self.0.send_replace(true);
    }

    async fn wait(&self) {
        let mut rx = self.0.subscribe();
        drop(rx.wait_for(|open| *open).await);
    }
}

type Hook<A, R> = Arc<dyn Fn(A) -> Pin<Box<dyn Future<Output = R> + Send>> + Send + Sync>;

/// The TS suite's patched store methods and persistence `beforeCommit`s.
type Slot<A, R> = Mutex<Option<Hook<A, R>>>;
type GetHook = Slot<(String, Option<ScheduledTask>), Result<Option<ScheduledTask>, String>>;
type Gate<A> = Slot<A, Result<(), String>>;

#[derive(Default)]
struct TestGate {
    after_get: GetHook,
    before_list: Gate<()>,
    before_update_runtime: Gate<String>,
    before_tasks_commit: Gate<Vec<ScheduledTask>>,
    after_tasks_commit: Slot<Vec<ScheduledTask>, ()>,
    before_runs_commit: Gate<Vec<ScheduledRun>>,
}

fn hook<A, R, F, Fut>(f: F) -> Option<Hook<A, R>>
where
    F: Fn(A) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
{
    Some(Arc::new(move |a| Box::pin(f(a))))
}

#[async_trait]
impl ScheduleStoreGate for TestGate {
    async fn after_get(&self, id: &str, task: Option<ScheduledTask>) -> Result<Option<ScheduledTask>, String> {
        let hook = self.after_get.lock().unwrap().clone();
        match hook {
            Some(hook) => hook((id.to_string(), task)).await,
            None => Ok(task),
        }
    }

    async fn before_list(&self) -> Result<(), String> {
        let hook = self.before_list.lock().unwrap().clone();
        match hook {
            Some(hook) => hook(()).await,
            None => Ok(()),
        }
    }

    async fn before_update_runtime(&self, id: &str) -> Result<(), String> {
        let hook = self.before_update_runtime.lock().unwrap().clone();
        match hook {
            Some(hook) => hook(id.to_string()).await,
            None => Ok(()),
        }
    }

    async fn before_tasks_commit(&self, draft: &[ScheduledTask]) -> Result<(), String> {
        let hook = self.before_tasks_commit.lock().unwrap().clone();
        match hook {
            Some(hook) => hook(draft.to_vec()).await,
            None => Ok(()),
        }
    }

    async fn after_tasks_commit(&self, tasks: &[ScheduledTask]) {
        let hook = self.after_tasks_commit.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(tasks.to_vec()).await;
        }
    }

    async fn before_runs_commit(&self, draft: &[ScheduledRun]) -> Result<(), String> {
        let hook = self.before_runs_commit.lock().unwrap().clone();
        match hook {
            Some(hook) => hook(draft.to_vec()).await,
            None => Ok(()),
        }
    }
}

struct Harness {
    clock: Arc<AtomicI64>,
    store: Arc<ScheduleStore>,
    exec: Arc<FakeExec>,
    events: Arc<FakeEvents>,
    gate: Arc<TestGate>,
    core: Arc<ScheduleServiceCore>,
}

impl Harness {
    fn now(&self) -> i64 {
        self.clock.load(Ordering::SeqCst)
    }

    fn set_time(&self, at: i64) {
        self.clock.store(at, Ordering::SeqCst);
    }

    fn broadcasts(&self) -> Vec<Value> {
        self.events.broadcasts.lock().unwrap().clone()
    }

    fn errors(&self) -> Vec<String> {
        self.events.errors.lock().unwrap().clone()
    }

    fn cards(&self) -> Vec<(String, String)> {
        self.events.cards.lock().unwrap().clone()
    }

    /// TS `await service.start()`.
    async fn start(&self) {
        self.core.start().await.unwrap();
    }

    fn spawn_start(&self) -> tokio::task::JoinHandle<Result<(), String>> {
        let core = self.core.clone();
        tokio::spawn(async move { core.start().await })
    }

    /// TS `scheduledJobs.find(name === "scheduled:<id>")`.
    fn job(&self, task_id: &str) -> Arc<ScheduledJob> {
        let job = self.core.job(task_id).expect("the task has a live Cron job");
        assert_eq!(job.name(), format!("scheduled:{task_id}"));
        job
    }

    /// TS `fireWhenDue(t, job)`: move the clock to the job's next fire, then fire it.
    fn fire_when_due(&self, job: &Arc<ScheduledJob>) -> tokio::task::JoinHandle<()> {
        if let Some(due) = job.next_run()
            && due > self.now()
        {
            self.set_time(due);
        }
        let (core, job) = (self.core.clone(), job.clone());
        tokio::spawn(async move { core.trigger(&job).await })
    }

    /// TS `fireNext` in the late harness: the task's next time arrives and its current job fires.
    async fn fire_next(&self, task_id: &str) {
        let due = self.store.get(task_id).await.unwrap().next_run_at.unwrap();
        self.set_time(due);
        let job = self.job(task_id);
        self.core.trigger(&job).await;
        settle().await;
    }

    async fn wait_pending(&self, task_id: &str) {
        while !self.exec.has_pending(task_id) {
            tokio::task::yield_now().await;
        }
    }

    fn spawn_run_now(&self, task_id: &str) -> tokio::task::JoinHandle<Result<ScheduledRun, String>> {
        let core = self.core.clone();
        let id = task_id.to_string();
        tokio::spawn(async move { core.run_now(&id, ServiceMutationOptions::default()).await })
    }
}

fn harness_at(now: i64, mode: Mode) -> Harness {
    let clock = Arc::new(AtomicI64::new(now));
    let store_clock = clock.clone();
    let store = Arc::new(ScheduleStore::in_memory(Some(Arc::new(move || store_clock.load(Ordering::SeqCst)))));
    let gate = Arc::new(TestGate::default());
    store.set_gate(Some(gate.clone()));
    let exec = Arc::new(FakeExec {
        mode: Mutex::new(mode),
        clock: clock.clone(),
        store: store.clone(),
        records: AtomicBool::new(false),
        pending: Mutex::default(),
        hold_cancellations: AtomicBool::new(false),
        deferred: Mutex::default(),
        cancel_all_calls: AtomicUsize::new(0),
        planned: Mutex::default(),
        ran: Mutex::default(),
        no_bots: AtomicBool::new(false),
    });
    let events = Arc::new(FakeEvents::default());
    let core = Arc::new(ScheduleServiceCore::new(store.clone(), exec.clone(), events.clone()));
    Harness { clock, store, exec, events, gate, core }
}

/// TS `harness()`.
fn harness() -> Harness {
    harness_at(real_now(), Mode::Pending)
}

/// TS `lateHarness(t, now, results)`: runs record themselves the way the real execution does.
fn late_harness(now: i64, results: &[Planned]) -> Harness {
    let h = harness_at(now, Mode::Planned);
    h.exec.records.store(true, Ordering::SeqCst);
    *h.exec.planned.lock().unwrap() = results.to_vec();
    h
}

async fn settle() {
    for _ in 0..40 {
        tokio::task::yield_now().await;
    }
}

fn daily_input(name: &str, ws: Option<&str>) -> ScheduledTaskInput {
    ScheduledTaskInput {
        name: name.into(),
        mode: Some(ScheduledTaskMode::Llm),
        cron: "0 9 * * *".into(),
        timezone: Some("UTC".into()),
        workspace_id: ws.map(str::to_string),
        prompt: Some("Summarize changes.".into()),
        ..ScheduledTaskInput::default()
    }
}

/// TS `addTask(store)`.
async fn add_task(h: &Harness) -> ScheduledTask {
    h.store.save(&daily_input("Daily brief", None)).await.unwrap()
}

async fn set_next_run_at(h: &Harness, id: &str, at: i64) -> ScheduledTask {
    let patch = aiden_schedule::store::RuntimePatch { next_run_at: Some(Some(at)), ..Default::default() };
    h.store.update_runtime(id, patch).await.unwrap()
}

fn cancel_pair() -> (watch::Sender<bool>, ServiceMutationOptions) {
    let (tx, rx) = watch::channel(false);
    (tx, ServiceMutationOptions { cancel: Some(rx), ..Default::default() })
}

fn disabled_in(draft: &[ScheduledTask], id: &str) -> bool {
    draft.iter().any(|t| t.id == id && !t.enabled)
}

/// ts: global kill switch cancels and settles live runs without deleting or pausing tasks
#[tokio::test]
async fn global_kill_switch_cancels_and_settles_live_runs_without_pausing_tasks() {
    let h = harness();
    let task = add_task(&h).await;
    h.core.start().await.unwrap();
    let run = h.spawn_run_now(&task.id);
    h.wait_pending(&task.id).await;
    assert!(h.core.is_running(&task.id).await);
    h.core.set_global_enabled(false).await.unwrap();
    assert_eq!(run.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
    assert!(!h.core.is_running(&task.id).await);
    assert!(h.store.get(&task.id).await.unwrap().enabled);
    assert_eq!(h.exec.cancel_all_calls.load(Ordering::SeqCst), 1);
    assert_eq!(h.broadcasts().last().unwrap(), &json!({ "globallyEnabled": false }));
    h.core.stop().await;
}

/// ts: a rejected ${action} publication rearms the enabled schedule after cancelling a live run
#[tokio::test]
async fn a_rejected_pause_or_remove_publication_rearms_the_enabled_schedule() {
    for action in ["pause", "remove"] {
        let h = harness();
        let task = add_task(&h).await;
        h.core.start().await.unwrap();
        let initial = h.spawn_run_now(&task.id);
        h.wait_pending(&task.id).await;
        let previous_revision = h.store.get(&task.id).await.unwrap().updated_at;
        let rejected = Arc::new(AtomicBool::new(false));
        let (flag, id) = (rejected.clone(), task.id.clone());
        h.store.set_before_commit(Some(Arc::new(move |draft: &[ScheduledTask]| {
            let next = draft.iter().find(|t| t.id == id);
            if !flag.load(Ordering::SeqCst) && next.is_none_or(|t| !t.enabled) {
                flag.store(true, Ordering::SeqCst);
                return Err("Consent revoked before publication.".to_string());
            }
            Ok(())
        })));
        let err = if action == "pause" {
            h.core.pause(&task.id, ServiceMutationOptions::default()).await.map(drop).unwrap_err()
        } else {
            h.core.remove(&task.id, ServiceMutationOptions::default()).await.unwrap_err()
        };
        assert!(err.contains("Consent revoked"), "{action}: {err}");
        assert_eq!(initial.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
        let current = h.store.get(&task.id).await.unwrap();
        assert!(current.enabled);
        assert!(
            current.updated_at > previous_revision,
            "settling the cancelled run advances the persisted runtime revision"
        );
        assert!(h.core.is_armed(&task.id).await, "the rejected operation must leave a live Cron");
        let fire = h.fire_when_due(&h.job(&task.id));
        h.wait_pending(&task.id).await;
        assert!(h.exec.has_pending(&task.id), "the rearmed Cron must still execute");
        h.core.stop_and_settle().await;
        fire.await.unwrap();
    }
}

/// ts: removing a live task waits for cancellation before deleting its state
#[tokio::test]
async fn removing_live_task_waits_for_cancellation_before_deleting_state() {
    let h = harness();
    let task = add_task(&h).await;
    h.core.start().await.unwrap();
    let run = h.spawn_run_now(&task.id);
    h.wait_pending(&task.id).await;
    h.core.remove(&task.id, ServiceMutationOptions::default()).await.unwrap();
    assert_eq!(run.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
    assert!(h.store.get(&task.id).await.is_none());
    assert!(!h.core.is_running(&task.id).await);
    h.core.stop().await;
}

/// ts: pausing a live task waits for cancellation before persisting the pause
#[tokio::test]
async fn pausing_live_task_waits_for_cancellation_before_persisting_pause() {
    let h = harness();
    let task = add_task(&h).await;
    h.core.start().await.unwrap();
    let run = h.spawn_run_now(&task.id);
    h.wait_pending(&task.id).await;
    let paused = h.core.pause(&task.id, ServiceMutationOptions::default()).await.unwrap();
    assert_eq!(run.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
    assert!(!paused.enabled);
    assert!(!h.core.is_running(&task.id).await);
    h.core.stop().await;
}

/// ts: workspace revocation cancels and settles matching scheduled runs only
#[tokio::test]
async fn workspace_revocation_cancels_matching_runs_only_and_resume_restores() {
    let h = harness();
    let first = h.store.save(&daily_input("First", Some("workspace-a"))).await.unwrap();
    let mut second_input = daily_input("Second", Some("workspace-b"));
    second_input.cron = "0 10 * * *".into();
    let second = h.store.save(&second_input).await.unwrap();
    h.core.start().await.unwrap();
    let first_run = h.spawn_run_now(&first.id);
    let second_run = h.spawn_run_now(&second.id);
    while !h.exec.has_pending(&first.id) || !h.exec.has_pending(&second.id) {
        tokio::task::yield_now().await;
    }
    h.core.cancel_workspace("workspace-a").await.unwrap();
    assert_eq!(first_run.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
    assert!(!h.core.is_running(&first.id).await);
    assert!(h.core.is_running(&second.id).await);
    let err = h.core.run_now(&first.id, ServiceMutationOptions::default()).await.unwrap_err();
    assert!(err.to_ascii_lowercase().contains("workspace is changing or unavailable"));
    h.core.resume_workspace("workspace-a").await.unwrap();
    let resumed = h.spawn_run_now(&first.id);
    h.wait_pending(&first.id).await;
    h.core.stop().await;
    assert_eq!(second_run.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
    assert_eq!(resumed.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
}

/// ts: concurrent lifecycle mutations serialize per task
#[tokio::test]
async fn concurrent_lifecycle_mutations_serialize_per_task() {
    let h = harness();
    let task = add_task(&h).await;
    h.core.start().await.unwrap();
    let (r1, r2) = tokio::join!(
        h.core.pause(&task.id, ServiceMutationOptions::default()),
        h.core.resume(&task.id, ServiceMutationOptions::default())
    );
    assert!(r1.is_ok() && r2.is_ok());
    let latest = h.store.get(&task.id).await.unwrap();
    assert!(latest.enabled);
    assert!(latest.next_run_at.is_some());
    h.core.stop().await;
}

/// ts: revision-checked saves update one task and reject stale overwrites
#[tokio::test]
async fn revision_checked_saves_update_one_task_and_reject_stale_overwrites() {
    let h = harness();
    let task = add_task(&h).await;
    let mut edit = daily_input("Daily brief", None);
    edit.id = Some(task.id.clone());
    edit.enabled = Some(task.enabled);
    edit.permission = Some(task.permission);
    edit.notify = Some(task.notify);
    edit.timezone = Some("America/New_York".into());
    let edited = h
        .core
        .save(edit, ServiceMutationOptions { expected_updated_at: Some(task.updated_at), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(edited.id, task.id);
    assert_eq!(edited.timezone, "America/New_York");
    assert_eq!(h.store.list().await.len(), 1);

    let mut stale = daily_input("Daily brief", None);
    stale.id = Some(task.id.clone());
    stale.cron = "0 10 * * *".into();
    let err = h
        .core
        .save(stale, ServiceMutationOptions { expected_updated_at: Some(task.updated_at), ..Default::default() })
        .await
        .unwrap_err();
    assert!(err.to_ascii_lowercase().contains("changed before the edit was saved"), "{err}");
    assert_eq!(h.store.get(&task.id).await.unwrap().cron, "0 9 * * *");
}

/// ts: manual runs compare the exact task revision before execution starts
#[tokio::test]
async fn manual_runs_compare_the_exact_task_revision_before_execution_starts() {
    let h = harness();
    let task = add_task(&h).await;
    let err = h
        .core
        .run_now(
            &task.id,
            ServiceMutationOptions { expected_updated_at: Some(task.updated_at + 1), ..Default::default() },
        )
        .await
        .unwrap_err();
    let lower = err.to_ascii_lowercase();
    let changed = lower.find("changed").expect("mentions the change");
    assert!(lower[changed..].contains("refresh"), "{err}");
    assert!(!h.exec.has_pending(&task.id));
    let core = h.core.clone();
    let (id, revision) = (task.id.clone(), task.updated_at);
    let run = tokio::spawn(async move {
        core.run_now(&id, ServiceMutationOptions { expected_updated_at: Some(revision), ..Default::default() }).await
    });
    settle().await;
    assert!(h.exec.has_pending(&task.id));
    h.core.stop_and_settle().await;
    drop(run.await.unwrap());
}

/// ts: cancellation after persistence compensates before scheduling the task
#[tokio::test]
async fn cancellation_after_persistence_compensates_before_scheduling_the_task() {
    let h = harness();
    let (tx, options) = cancel_pair();
    // The caller cancels while the save is being published.
    h.store.set_before_commit(Some(Arc::new(move |_draft: &[ScheduledTask]| {
        tx.send_replace(true);
        Ok(())
    })));
    let mut input = daily_input("Cancelled task", None);
    input.name = "Cancelled task".into();
    let err = h.core.save(input, options).await.unwrap_err();
    assert!(err.to_ascii_lowercase().contains("cancelled"), "{err}");
    assert!(h.store.list().await.is_empty());
    assert!(h.broadcasts().is_empty());
}

/// ts: cancellation while an edited task run settles leaves the prior task scheduled
#[tokio::test]
async fn cancellation_while_an_edited_task_run_settles_leaves_the_prior_task_scheduled() {
    let h = harness();
    let task = add_task(&h).await;
    h.core.start().await.unwrap();
    let run = h.spawn_run_now(&task.id);
    h.wait_pending(&task.id).await;
    h.exec.hold_cancellations();
    let (tx, mut options) = cancel_pair();
    options.expected_updated_at = Some(task.updated_at);
    let mut input = daily_input("Unapproved replacement", None);
    input.id = Some(task.id.clone());
    let core = h.core.clone();
    let saving = tokio::spawn(async move { core.save(input, options).await });
    while !h.exec.has_deferred_cancellation(&task.id) {
        tokio::task::yield_now().await;
    }
    tx.send(true).unwrap();
    h.exec.release_cancellation(&task.id);
    let err = saving.await.unwrap().unwrap_err();
    assert!(err.to_ascii_lowercase().contains("cancelled"), "{err}");
    assert_eq!(run.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
    assert_eq!(h.store.get(&task.id).await.unwrap().name, task.name);
    h.core.stop().await;
}

/// ts: aborted pause preserves an already-paused task
#[tokio::test]
async fn aborted_pause_preserves_an_already_paused_task() {
    let h = harness();
    let task = add_task(&h).await;
    h.store.set_enabled(&task.id, false).await.unwrap();
    let (tx, options) = cancel_pair();
    h.store.set_before_commit(Some(Arc::new(move |_draft: &[ScheduledTask]| {
        tx.send_replace(true);
        Ok(())
    })));
    let err = h.core.pause(&task.id, options).await.unwrap_err();
    assert!(err.to_ascii_lowercase().contains("cancelled"), "{err}");
    assert!(!h.store.get(&task.id).await.unwrap().enabled);
}

/// ts: rolling back a pause keeps the run that settled during cancellation
#[tokio::test]
async fn rolling_back_a_pause_keeps_the_run_that_settled_during_cancellation() {
    let h = harness();
    let task = add_task(&h).await;
    h.start().await;
    // TS `h.execution.run = async (current) => h.store.recordRun(await execute(current))`.
    h.exec.records.store(true, Ordering::SeqCst);
    let running = h.spawn_run_now(&task.id);
    h.wait_pending(&task.id).await;

    let (tx, options) = cancel_pair();
    let id = task.id.clone();
    h.store.set_before_commit(Some(Arc::new(move |draft: &[ScheduledTask]| {
        if disabled_in(draft, &id) {
            tx.send_replace(true);
        }
        Ok(())
    })));
    let err = h.core.pause(&task.id, options).await.unwrap_err();
    assert!(err.to_ascii_lowercase().contains("cancelled"), "{err}");
    let settled = running.await.unwrap().unwrap();
    let current = h.store.get(&task.id).await.unwrap();
    assert!(current.enabled);
    assert_eq!(current.last_result, Some(ScheduledRunResult::Blocked));
    assert_eq!(current.last_run_at, Some(settled.finished_at));
    assert_eq!(h.store.runs(&task.id, 50).await[0].id, settled.id);
    assert!(h.core.is_armed(&task.id).await);
    h.core.stop_and_settle().await;
}

/// ts: aborted resume preserves an already-enabled task
#[tokio::test]
async fn aborted_resume_preserves_an_already_enabled_task() {
    let h = harness();
    let task = add_task(&h).await;
    let (tx, options) = cancel_pair();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    h.store.set_before_commit(Some(Arc::new(move |_draft: &[ScheduledTask]| {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            tx.send_replace(true);
        }
        Ok(())
    })));
    let err = h.core.resume(&task.id, options).await.unwrap_err();
    assert!(err.to_ascii_lowercase().contains("cancelled"), "{err}");
    assert!(h.store.get(&task.id).await.unwrap().enabled);
}

/// ts: disabling schedules during startup overrides the pending settings read
#[tokio::test]
async fn disabling_schedules_during_startup_overrides_the_pending_settings_read() {
    let h = harness();
    let task = add_task(&h).await;
    let overdue = set_next_run_at(&h, &task.id, h.now() - 60_000).await;
    let (settings_tx, settings_rx) = oneshot::channel::<bool>();
    let core = h.core.clone();
    let starting =
        tokio::spawn(async move { core.start_with_settings(async move { Ok(settings_rx.await.unwrap()) }).await });
    settle().await;
    h.core.set_global_enabled(false).await.unwrap();
    settings_tx.send(true).unwrap();
    starting.await.unwrap().unwrap();
    settle().await;

    assert!(!h.exec.has_pending(&task.id), "the kill switch must prevent catch-up execution");
    assert_eq!(h.store.get(&task.id).await.unwrap(), overdue, "cancelled startup must leave the task untouched");
    h.core.stop().await;
}

/// ts: an obsolete settings failure cannot stop a newer startup
#[tokio::test]
async fn an_obsolete_settings_failure_cannot_stop_a_newer_startup() {
    let h = harness();
    add_task(&h).await;
    let reads = Arc::new(AtomicUsize::new(0));
    let (settings_tx, settings_rx) = oneshot::channel::<Result<bool, String>>();
    let core = h.core.clone();
    let counter = reads.clone();
    let starting = tokio::spawn(async move {
        core.start_with_settings(async move {
            counter.fetch_add(1, Ordering::SeqCst);
            settings_rx.await.unwrap()
        })
        .await
    });
    settle().await;
    h.core.stop().await;
    let counter = reads.clone();
    h.core
        .start_with_settings(async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        })
        .await
        .unwrap();
    settings_tx.send(Err("obsolete settings read failed".to_string())).unwrap();
    starting.await.unwrap().unwrap();
    let counter = reads.clone();
    h.core
        .start_with_settings(async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        })
        .await
        .unwrap();

    assert_eq!(reads.load(Ordering::SeqCst), 2, "the restarted service must remain started");
    h.core.stop().await;
}

/// ts: a current startup settings failure still rejects and permits retry
#[tokio::test]
async fn a_current_startup_settings_failure_still_rejects_and_permits_retry() {
    let h = harness();
    add_task(&h).await;
    let reads = Arc::new(AtomicUsize::new(0));
    let read = |reads: Arc<AtomicUsize>| async move {
        if reads.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err("settings unavailable".to_string());
        }
        Ok(true)
    };
    let err = h.core.start_with_settings(read(reads.clone())).await.unwrap_err();
    assert!(err.contains("settings unavailable"));
    h.core.start_with_settings(read(reads.clone())).await.unwrap();
    h.core.start_with_settings(read(reads.clone())).await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    h.core.stop().await;
}

/// ts: a current Cron trigger still claims and executes the scheduled task
#[tokio::test]
async fn a_current_cron_trigger_still_claims_and_executes_the_scheduled_task() {
    let h = harness();
    let task = add_task(&h).await;
    h.start().await;
    let before = h.store.get(&task.id).await.unwrap();
    let triggering = h.fire_when_due(&h.job(&task.id));
    h.wait_pending(&task.id).await;

    assert!(h.exec.has_pending(&task.id));
    let claimed = h.store.get(&task.id).await.unwrap();
    assert!(claimed.updated_at > before.updated_at);
    assert!(claimed.next_run_at.unwrap() > h.now());
    h.core.stop().await;
    triggering.await.unwrap();
    assert!(h.errors().is_empty());
}

/// ts: explicit manual runs still work while scheduling and the task are paused
#[tokio::test]
async fn explicit_manual_runs_still_work_while_scheduling_and_the_task_are_paused() {
    let h = harness();
    let task = add_task(&h).await;
    h.core.start().await.unwrap();
    let paused = h.core.pause(&task.id, ServiceMutationOptions::default()).await.unwrap();
    h.core.set_global_enabled(false).await.unwrap();
    let run = h.spawn_run_now(&task.id);
    settle().await;

    assert!(h.exec.has_pending(&task.id));
    assert_eq!(h.store.get(&task.id).await.unwrap(), paused);
    h.core.stop().await;
    assert_eq!(run.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
}

/// ts: a replaced job keeps its run slot once execution has started
#[tokio::test]
async fn a_replaced_job_keeps_its_run_slot_once_execution_has_started() {
    let h = harness();
    let task = add_task(&h).await;
    h.start().await;
    let running = h.fire_when_due(&h.job(&task.id));
    h.wait_pending(&task.id).await;
    assert!(h.exec.has_pending(&task.id));
    h.core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap();
    let err = h.core.run_now(&task.id, ServiceMutationOptions::default()).await.unwrap_err();
    assert!(err.contains("already running"));
    assert!(h.exec.has_pending(&task.id));
    h.core.stop().await;
    running.await.unwrap();
}

/// ts: ${automaticSource} skips overlap with an active manual run without a synthetic failure
#[tokio::test]
async fn automatic_runs_skip_overlap_with_an_active_manual_run_without_a_synthetic_failure() {
    for automatic_source in ["Cron", "startup catch-up"] {
        let h = harness();
        let task = add_task(&h).await;
        if automatic_source == "Cron" {
            h.start().await;
        } else {
            set_next_run_at(&h, &task.id, h.now() - 60_000).await;
        }
        let manual = h.spawn_run_now(&task.id);
        h.wait_pending(&task.id).await;
        assert!(h.exec.has_pending(&task.id));
        let before = h.store.get(&task.id).await.unwrap();
        let broadcasts = h.broadcasts().len();

        if automatic_source == "Cron" {
            h.core.trigger(&h.job(&task.id)).await;
        } else {
            h.start().await;
        }
        settle().await;

        assert!(h.store.runs(&task.id, 50).await.is_empty(), "{automatic_source}");
        assert_eq!(h.store.get(&task.id).await.unwrap(), before, "{automatic_source}");
        assert!(h.errors().is_empty());
        assert_eq!(h.broadcasts().len(), broadcasts);
        assert!(h.exec.has_pending(&task.id));
        assert!(h.core.is_running(&task.id).await);
        let err = h.core.run_now(&task.id, ServiceMutationOptions::default()).await.unwrap_err();
        assert!(err.contains("already running"));
        h.core.stop().await;
        drop(manual.await.unwrap());
    }
}

/// ts: ${automaticSource} still records a real executor error even with the overlap message
#[tokio::test]
async fn automatic_runs_still_record_a_real_executor_error_even_with_the_overlap_message() {
    const OVERLAP: &str = "This scheduled task is already running.";
    for automatic_source in ["Cron", "startup catch-up"] {
        let h = harness();
        *h.exec.mode.lock().unwrap() = Mode::Fails(OVERLAP);
        let task = add_task(&h).await;
        if automatic_source == "Cron" {
            h.start().await;
            h.fire_when_due(&h.job(&task.id)).await.unwrap();
        } else {
            set_next_run_at(&h, &task.id, h.now() - 60_000).await;
            h.start().await;
        }
        settle().await;

        let runs = h.store.runs(&task.id, 50).await;
        assert_eq!(runs.len(), 1, "{automatic_source}");
        assert_eq!(runs[0].result, ScheduledRunResult::Error);
        assert_eq!(runs[0].error.as_deref(), Some(OVERLAP));
        assert_eq!(h.store.get(&task.id).await.unwrap().last_error.as_deref(), Some(OVERLAP));
        assert_eq!(h.errors().len(), 1, "{automatic_source}");
        assert_eq!(h.broadcasts(), vec![json!({ "taskId": task.id })], "{automatic_source}");
        assert!(!h.core.is_running(&task.id).await);
        h.core.stop().await;
    }
}

/// ts: ten missed runs start at most two at a time, staggered
#[test]
fn ten_missed_runs_start_at_most_two_at_a_time_staggered() {
    struct Fixture {
        queue: CatchUpAdmission<usize>,
        started: Vec<usize>,
        tickets: HashMap<usize, aiden_schedule::service::CatchUpTicket>,
    }
    impl Fixture {
        /// The queue pumps (a timer or a settled run): start what it admits now.
        fn pump(&mut self, now: i64) {
            for (index, ticket) in self.queue.admit(now) {
                self.started.push(index);
                self.tickets.insert(index, ticket);
            }
        }
        /// A started missed run settles.
        fn finish(&mut self, index: usize, now: i64) {
            if let Some(ticket) = self.tickets.remove(&index) {
                self.queue.finish(ticket);
            }
            self.pump(now);
        }
    }
    let mut now = 1_000_000;
    let mut f = Fixture { queue: CatchUpAdmission::new(2, 3_000), started: Vec::new(), tickets: HashMap::new() };
    for index in 0..10 {
        f.queue.enqueue(index, || true);
        f.pump(now);
    }
    assert_eq!(f.started, vec![0], "only the first missed run starts immediately");
    now += 3_000;
    f.pump(now);
    assert_eq!(f.started, vec![0, 1]);
    now += 30_000;
    f.pump(now);
    assert_eq!(f.started, vec![0, 1], "a third run waits for a free slot");
    f.finish(0, now);
    assert_eq!(f.started, vec![0, 1, 2]);
    let mut peak = 0;
    while f.started.len() < 10 {
        let (a, b) = (f.started[f.started.len() - 2], f.started[f.started.len() - 1]);
        f.finish(a, now);
        f.finish(b, now);
        now += 3_000;
        f.pump(now);
        peak = peak.max(f.queue.active());
    }
    assert!(peak <= 2);
    f.queue.clear();
}

/// ts: catch-up waits while deferred and resumes when re-evaluated; stale entries are dropped
#[test]
fn catch_up_waits_while_deferred_and_resumes_when_reevaluated() {
    let now = 1_000_000;
    let locked = Arc::new(AtomicBool::new(true));
    let second_current = Arc::new(AtomicBool::new(true));
    let mut queue = CatchUpAdmission::new(2, 0);
    let deferral = locked.clone();
    queue.set_defer_policy(move || deferral.load(Ordering::SeqCst));
    queue.enqueue(0, || true);
    let current = second_current.clone();
    queue.enqueue(1, move || current.load(Ordering::SeqCst));
    queue.enqueue(2, || true);
    let started: Vec<usize> = queue.admit(now + 60_000).into_iter().map(|(index, _)| index).collect();
    assert!(started.is_empty());
    second_current.store(false, Ordering::SeqCst);
    locked.store(false, Ordering::SeqCst);
    let started: Vec<usize> = queue.admit(now + 60_000).into_iter().map(|(index, _)| index).collect();
    assert_eq!(started, vec![0, 2]);
    assert_eq!(queue.pending(), 0);
    queue.clear();
}

/// ts: a deferred startup catch-up does not re-run a fire the Cron already claimed
#[tokio::test]
async fn a_deferred_startup_catch_up_does_not_rerun_a_fire_the_cron_already_claimed() {
    // Yesterday's 09:00 fire was missed while the app was closed; it restarts at 08:59:59.
    // This test's execution does not record its runs (TS: a plain `run` returning the run).
    let h = harness_at(JAN_5_9AM - 1_000, Mode::Planned);
    let locked = Arc::new(AtomicBool::new(true));
    let deferral = locked.clone();
    h.core.set_catch_up_defer_policy(move || deferral.load(Ordering::SeqCst));
    let task = add_task(&h).await;
    let missed_at = JAN_5_9AM - 24 * HOUR;
    set_next_run_at(&h, &task.id, missed_at).await;
    h.start().await;

    // The screen is locked, so the catch-up waits while today's 09:00 fire lands.
    h.set_time(JAN_5_9AM);
    h.core.pump_catch_up(h.now());
    assert_eq!(h.core.fire_due_jobs(h.now()), 1);
    settle().await;
    assert_eq!(h.exec.ran.lock().unwrap().len(), 1, "the Cron fire runs the task and claims the missed fire");
    let next = h.store.get(&task.id).await.unwrap().next_run_at.unwrap();
    assert_eq!(next, JAN_5_9AM + 24 * HOUR);

    locked.store(false, Ordering::SeqCst);
    h.core.reevaluate_catch_up();
    settle().await;

    assert_eq!(
        *h.exec.ran.lock().unwrap(),
        vec![ScheduledRunTrigger::Automatic { fire_time: missed_at }],
        "the superseded catch-up must not run again or claim tomorrow's fire"
    );
    assert!(h.exec.automatic_fires().iter().all(|fire| *fire <= JAN_5_9AM));
    assert_eq!(h.store.get(&task.id).await.unwrap().next_run_at, Some(next));
    assert!(h.store.runs(&task.id, 50).await.is_empty());
    assert!(h.errors().is_empty());
    h.core.stop().await;
}

/// ts: a chat task ${label} runs once at startup and moves on to its next time
#[tokio::test]
async fn a_chat_task_late_at_startup_runs_once_and_moves_on_to_its_next_time() {
    for (label, missed_at) in [
        ("six hours late", JAN_5_9AM),
        ("missed for days, with its latest time six hours ago", JAN_5_9AM - 3 * 24 * HOUR),
    ] {
        let h = late_harness(JAN_5_9AM + 6 * HOUR, &[]);
        let task = add_task(&h).await;
        set_next_run_at(&h, &task.id, missed_at).await;
        h.start().await;
        settle().await;

        assert_eq!(
            *h.exec.ran.lock().unwrap(),
            vec![ScheduledRunTrigger::Automatic { fire_time: missed_at }],
            "{label}"
        );
        assert_eq!(h.store.get(&task.id).await.unwrap().next_run_at, Some(JAN_5_9AM + 24 * HOUR), "{label}");
        let results: Vec<ScheduledRunResult> = h.store.runs(&task.id, 50).await.iter().map(|r| r.result).collect();
        assert_eq!(results, vec![ScheduledRunResult::Success], "{label}");
        assert!(h.errors().is_empty());
        h.core.stop().await;
    }
}

/// ts: a chat task more than 12 hours late at startup records a skip and waits for its next time
#[tokio::test]
async fn a_chat_task_more_than_12_hours_late_at_startup_records_a_skip() {
    let h = late_harness(JAN_5_9AM + 14 * HOUR, &[]);
    let task = add_task(&h).await;
    set_next_run_at(&h, &task.id, JAN_5_9AM).await;
    h.start().await;
    settle().await;

    assert!(h.exec.ran.lock().unwrap().is_empty(), "nothing runs");
    let runs = h.store.runs(&task.id, 50).await;
    assert_eq!(runs.len(), 1);
    let skip = &runs[0];
    assert_eq!(skip.result, ScheduledRunResult::Skipped);
    assert_eq!(skip.skip_reason.as_deref(), Some("too_late"));
    assert!(skip.output.contains("more than 12 hours late"));
    let current = h.store.get(&task.id).await.unwrap();
    assert!(current.enabled);
    assert_eq!(current.next_run_at, Some(JAN_5_9AM + 24 * HOUR));

    // Its next time runs as usual.
    h.set_time(JAN_5_9AM + 24 * HOUR);
    h.core.trigger(&h.job(&task.id)).await;
    settle().await;
    assert_eq!(*h.exec.ran.lock().unwrap(), vec![ScheduledRunTrigger::Automatic { fire_time: JAN_5_9AM + 24 * HOUR }]);
    h.core.stop().await;
}

/// ts: a chat task's timer waking ${hoursAsleep} hours after its time ${runs ? "still runs" : "records a skip"}
#[tokio::test]
async fn a_chat_tasks_timer_waking_after_its_time_runs_or_records_a_skip() {
    for (hours_asleep, runs) in [(4, true), (13, false)] {
        let h = late_harness(JAN_5_9AM - 60_000, &[]);
        let task = add_task(&h).await;
        assert_eq!(task.next_run_at, Some(JAN_5_9AM));
        h.start().await;
        settle().await;

        // The computer slept through 09:00; the timer fires when it wakes.
        h.set_time(JAN_5_9AM + hours_asleep * HOUR);
        h.core.trigger(&h.job(&task.id)).await;
        settle().await;

        let expected = if runs { vec![ScheduledRunTrigger::Automatic { fire_time: JAN_5_9AM }] } else { vec![] };
        assert_eq!(*h.exec.ran.lock().unwrap(), expected, "{hours_asleep}h");
        let latest = h.store.runs(&task.id, 50).await.into_iter().next().unwrap();
        assert_eq!(latest.result, if runs { ScheduledRunResult::Success } else { ScheduledRunResult::Skipped });
        assert_eq!(latest.skip_reason.as_deref(), if runs { None } else { Some("too_late") });
        assert_eq!(h.store.get(&task.id).await.unwrap().next_run_at, Some(JAN_5_9AM + 24 * HOUR));
        h.core.stop().await;
    }
}

use Planned::{Cancelled as STOPPED, Result as R};
const ERROR: ScheduledRunResult = ScheduledRunResult::Error;
const SUCCESS: ScheduledRunResult = ScheduledRunResult::Success;
const BLOCKED: ScheduledRunResult = ScheduledRunResult::Blocked;

/// ts: a Bot routine still catches up a fire days late at startup
#[tokio::test]
async fn a_bot_routine_still_catches_up_a_fire_days_late_at_startup() {
    let h = late_harness(JAN_5_9AM + 14 * HOUR, &[]);
    let task = h
        .store
        .save(&ScheduledTaskInput {
            bot_id: Some("bot-chef".into()),
            name: "Daily check".into(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: "0 9 * * *".into(),
            timezone: Some("UTC".into()),
            routine_schedule: Some(BotRoutineSchedule::Daily { time: "09:00".into() }),
            prompt: Some("Check the inbox.".into()),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap();
    set_next_run_at(&h, &task.id, JAN_5_9AM - 3 * 24 * HOUR).await;
    h.core.start().await.unwrap();
    settle().await;

    assert_eq!(h.exec.ran.lock().unwrap().len(), 1, "the routine runs once instead of skipping");
    assert!(
        matches!(h.exec.ran.lock().unwrap().first(), Some(ScheduledRunTrigger::Automatic { .. })),
        "the routine catches up as an automatic run"
    );
    assert!(!h.store.runs(&task.id, 100).await.iter().any(|run| run.skip_reason.as_deref() == Some("too_late")));
    h.core.stop().await;
}

async fn add_daily_routine(h: &Harness) -> ScheduledTask {
    h.store
        .save(&ScheduledTaskInput {
            bot_id: Some("bot-chef".into()),
            name: "Daily check".into(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: "0 9 * * *".into(),
            timezone: Some("UTC".into()),
            routine_schedule: Some(BotRoutineSchedule::Daily { time: "09:00".into() }),
            prompt: Some("Check the inbox.".into()),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap()
}

/// rust-only: a routine that slept through several fires runs its newest one, under the claim it saved
#[tokio::test]
async fn a_late_bot_routine_runs_the_occurrence_its_claim_saved() {
    let h = late_harness(JAN_5_9AM + 14 * HOUR, &[]);
    let task = add_daily_routine(&h).await;
    set_next_run_at(&h, &task.id, JAN_5_9AM - 3 * 24 * HOUR).await;
    h.core.start().await.unwrap();
    settle().await;
    let pending = h.store.get(&task.id).await.unwrap().pending_routine_fires.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].fire_time, JAN_5_9AM, "four missed mornings are one run, for the newest");
    assert_eq!(pending[0].request_id, format!("routine:{}:{JAN_5_9AM}", task.id));
    assert_eq!(
        *h.exec.ran.lock().unwrap(),
        vec![ScheduledRunTrigger::Automatic { fire_time: JAN_5_9AM }],
        "the run carries the same occurrence, so it settles that receipt"
    );
    h.core.stop().await;
}

/// rust-only: while Bots can't run here, a routine's fires are never claimed and nothing turns off
#[tokio::test]
async fn a_bot_routine_is_not_armed_while_bots_cannot_run_here() {
    let h = late_harness(JAN_5_9AM + 14 * HOUR, &[]);
    h.exec.no_bots.store(true, Ordering::SeqCst);
    let task = add_daily_routine(&h).await;
    set_next_run_at(&h, &task.id, JAN_5_9AM).await;
    let before = h.store.get(&task.id).await.unwrap();
    h.core.start().await.unwrap();
    settle().await;
    assert!(h.exec.ran.lock().unwrap().is_empty());
    assert!(h.core.job(&task.id).is_none());
    assert_eq!(h.store.get(&task.id).await.unwrap(), before, "its fire still waits for a build that has Bots");
    h.core.stop().await;
}

/// ts: three failed scheduled runs in a row pause a chat task with one card; turning it back on starts a new count
#[tokio::test]
async fn three_failed_scheduled_runs_in_a_row_pause_a_chat_task_with_one_card() {
    let h = late_harness(JAN_5_9AM - 60_000, &[R(ERROR), R(ERROR), R(SUCCESS), R(ERROR), R(ERROR), R(ERROR), R(ERROR)]);
    let task = add_task(&h).await;
    h.start().await;

    // A success in between breaks the run of failures.
    for _ in 0..5 {
        h.fire_next(&task.id).await;
    }
    assert!(h.store.get(&task.id).await.unwrap().enabled);
    assert!(h.cards().is_empty());

    h.fire_next(&task.id).await;
    let paused = h.store.get(&task.id).await.unwrap();
    assert!(!paused.enabled);
    assert_eq!(paused.next_run_at, None);
    assert_eq!(
        paused.last_error.as_deref(),
        Some("Paused after 3 failed runs in a row: The provider refused the key.")
    );
    assert_eq!(h.cards(), vec![(task.id.clone(), "The provider refused the key.".to_string())]);

    // Back on: one more failure is the first of a new count.
    h.set_time(h.now() + 60_000);
    h.core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap();
    h.fire_next(&task.id).await;
    assert!(h.store.get(&task.id).await.unwrap().enabled);
    assert_eq!(h.cards().len(), 1);
    assert!(h.errors().is_empty());
    h.core.stop().await;
}

/// ts: runs you start by hand never pause a chat task
#[tokio::test]
async fn runs_you_start_by_hand_never_pause_a_chat_task() {
    let h = late_harness(JAN_5_9AM - 60_000, &[R(ERROR), R(ERROR), R(ERROR)]);
    let task = add_task(&h).await;
    h.start().await;
    for _ in 0..3 {
        h.set_time(h.now() + 1_000);
        let run = h.core.run_now(&task.id, ServiceMutationOptions::default()).await.unwrap();
        assert_eq!(run.result, ScheduledRunResult::Error);
    }
    assert!(h.store.get(&task.id).await.unwrap().enabled);
    assert!(h.cards().is_empty());
    h.core.stop().await;
}

/// ts: failed runs you started by hand don't add to the count, but a refused run does and a stopped one doesn't
#[tokio::test]
async fn failed_manual_runs_dont_count_but_refused_runs_do_and_stopped_runs_dont() {
    let h = late_harness(JAN_5_9AM - 60_000, &[R(ERROR), R(ERROR), R(ERROR), STOPPED, R(BLOCKED), R(BLOCKED)]);
    let task = add_task(&h).await;
    h.start().await;
    for _ in 0..2 {
        h.set_time(h.now() + 1_000);
        let run = h.core.run_now(&task.id, ServiceMutationOptions::default()).await.unwrap();
        assert_eq!(run.result, ScheduledRunResult::Error);
    }
    h.fire_next(&task.id).await;
    assert!(h.store.get(&task.id).await.unwrap().enabled, "two failures by hand and one scheduled failure stay on");

    h.fire_next(&task.id).await; // stopped: neither a failure nor a break
    h.fire_next(&task.id).await; // refused
    assert!(h.store.get(&task.id).await.unwrap().enabled);
    h.fire_next(&task.id).await; // refused again: the third unattended failure
    assert!(!h.store.get(&task.id).await.unwrap().enabled, "refusals count toward the pause");
    assert_eq!(h.cards().len(), 1);
    h.core.stop().await;
}

/// ts: turning a chat task off and on by hand starts a new count of failed runs
#[tokio::test]
async fn turning_a_chat_task_off_and_on_by_hand_starts_a_new_count_of_failed_runs() {
    let h = late_harness(JAN_5_9AM - 60_000, &[R(ERROR), R(ERROR), R(ERROR)]);
    let task = add_task(&h).await;
    h.start().await;
    h.fire_next(&task.id).await;
    h.fire_next(&task.id).await;
    h.set_time(h.now() + 1_000);
    h.core.pause(&task.id, ServiceMutationOptions::default()).await.unwrap();
    h.set_time(h.now() + 1_000);
    h.core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap();
    h.fire_next(&task.id).await;
    assert!(
        h.store.get(&task.id).await.unwrap().enabled,
        "the failure after turning it back on is the first of a new count"
    );
    assert!(h.cards().is_empty());
    h.core.stop().await;
}

/// ts: stopAndSettle cancels active runs and clears deferred catch-up so reevaluateCatchUp cannot dispatch after stop
#[tokio::test]
async fn stop_and_settle_cancels_active_runs_and_clears_deferred_catch_up() {
    let h = harness();
    let deferred = Arc::new(AtomicBool::new(true));
    let deferral = deferred.clone();
    h.core.set_catch_up_defer_policy(move || deferral.load(Ordering::SeqCst));
    let task1 = add_task(&h).await;
    let mut second = daily_input("Second brief", None);
    second.prompt = Some("Summarize more changes.".into());
    let task2 = h.store.save(&second).await.unwrap();
    set_next_run_at(&h, &task2.id, h.now() - 60_000).await;
    h.start().await;

    // Start task1 manually and hold its cancellation until we explicitly release it.
    h.exec.hold_cancellations();
    let manual = h.spawn_run_now(&task1.id);
    h.wait_pending(&task1.id).await;
    assert!(h.core.is_running(&task1.id).await);

    let settled = Arc::new(AtomicBool::new(false));
    let core = h.core.clone();
    let flag = settled.clone();
    let stopping = tokio::spawn(async move {
        core.stop_and_settle().await;
        flag.store(true, Ordering::SeqCst);
    });
    settle().await;
    assert!(!settled.load(Ordering::SeqCst));
    assert!(h.exec.has_deferred_cancellation(&task1.id));

    h.exec.release_cancellation(&task1.id);
    stopping.await.unwrap();
    drop(manual.await.unwrap());
    assert!(!h.core.is_active().await);
    assert!(!h.core.is_running(&task1.id).await);

    // Unblocking deferral after shutdown must not dispatch the cleared catch-up entry.
    deferred.store(false, Ordering::SeqCst);
    h.core.reevaluate_catch_up();
    settle().await;
    assert!(!h.exec.has_pending(&task2.id));
}

/// ts: pause rolls back durable pause and rearms the cron job when caller aborts after pauseWithRollback commits
#[tokio::test]
async fn pause_rolls_back_and_rearms_when_the_caller_aborts_after_the_pause_commits() {
    let h = harness();
    let task = add_task(&h).await;
    h.core.start().await.unwrap();
    let (tx, options) = cancel_pair();
    let id = task.id.clone();
    h.store.set_before_commit(Some(Arc::new(move |draft: &[ScheduledTask]| {
        if disabled_in(draft, &id) {
            tx.send_replace(true);
        }
        Ok(())
    })));
    let err = h.core.pause(&task.id, options).await.unwrap_err();
    assert!(err.contains("cancelled"), "{err}");
    assert!(h.store.get(&task.id).await.unwrap().enabled);
    assert!(h.core.is_armed(&task.id).await);
    h.core.stop().await;
}

fn script_core(store: Arc<ScheduleStore>, workspace: std::path::PathBuf) -> ScheduleServiceCore {
    struct NotRun;
    #[async_trait]
    impl ScheduleExecutionPort for NotRun {
        async fn run(
            &self,
            _task: ScheduledTask,
            _run_id: Option<String>,
            _trigger: ScheduledRunTrigger,
        ) -> Result<ScheduledRun, String> {
            panic!("not run");
        }
        fn cancel(&self, _task_id: &str) -> bool {
            false
        }
        fn cancel_all(&self) {}
    }
    let core = ScheduleServiceCore::new(store, Arc::new(NotRun), Arc::new(FakeEvents::default()));
    core.set_script_verifier(Some(Arc::new(move |task: &ScheduledTask| {
        assert_scheduled_script_binding(
            task.script_binding.as_ref(),
            Some(Some(workspace.as_path())),
            scheduled_task_script_name(task),
        )
    })));
    core
}

/// ts: resuming a ${kind} rechecks the reviewed file and keeps a replaced one paused
#[tokio::test]
async fn resuming_a_script_task_or_watch_rechecks_the_reviewed_file() {
    for kind in ["script task", "script watch"] {
        let root = tempfile::TempDir::new().unwrap();
        let workspace = root.path().join("workspace");
        let scripts = workspace.join(".aiden").join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        let name = if kind == "script task" { "report.sh" } else { "check.sh" };
        let file = scripts.join(name);
        std::fs::write(&file, "printf reviewed").unwrap();
        let binding = bind_scheduled_script(&ScriptLookupInput {
            script: name.to_string(),
            workspace_root: Some(workspace.clone()),
            home_directory: Some(root.path().to_path_buf()),
        })
        .unwrap();
        let store = Arc::new(ScheduleStore::in_memory(None));
        let core = script_core(store.clone(), workspace.clone());
        let input = if kind == "script task" {
            ScheduledTaskInput {
                name: "Script".into(),
                mode: Some(ScheduledTaskMode::Script),
                cron: "0 9 * * *".into(),
                timezone: Some("UTC".into()),
                script: Some(name.into()),
                permission: Some(ScheduledTaskPermission::Full),
                script_binding: Some(binding),
                enabled: Some(false),
                ..ScheduledTaskInput::default()
            }
        } else {
            ScheduledTaskInput {
                name: "Watch".into(),
                mode: Some(ScheduledTaskMode::Llm),
                cron: String::new(),
                timezone: Some("UTC".into()),
                prompt: Some("Look.".into()),
                permission: Some(ScheduledTaskPermission::Full),
                script_binding: Some(binding),
                trigger: Some(Some(ScheduledTaskTrigger::Watch {
                    source: ScheduledTaskWatchSource::Script { script: name.into() },
                    every_minutes: 60,
                    agent_proposed: None,
                })),
                enabled: Some(false),
                ..ScheduledTaskInput::default()
            }
        };
        let task = store.save(&input).await.unwrap();

        // The reviewed file is still the one on disk: resume works, and same-file edits are fine.
        std::fs::write(&file, "printf edited in place").unwrap();
        assert!(core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap().enabled, "{kind}");
        core.pause(&task.id, ServiceMutationOptions::default()).await.unwrap();

        // Atomic replacement keeps the name but changes the inode.
        std::fs::rename(&file, scripts.join(format!("{name}.old"))).unwrap();
        std::fs::write(&file, "printf replaced").unwrap();
        let err = core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap_err();
        assert!(err.contains("Review and save"), "{kind}: {err}");
        assert!(!store.get(&task.id).await.unwrap().enabled);
    }
}

/// ts: resuming a script task fails closed when no script check is wired
#[tokio::test]
async fn resuming_a_script_task_fails_closed_when_no_script_check_is_wired() {
    let h = harness();
    let identity = |path: &str, inode: &str| ScheduledScriptIdentity {
        path: path.into(),
        device: "1".into(),
        inode: inode.into(),
    };
    let task = h
        .store
        .save(&ScheduledTaskInput {
            name: "Script".into(),
            mode: Some(ScheduledTaskMode::Script),
            cron: "0 9 * * *".into(),
            timezone: Some("UTC".into()),
            script: Some("report.sh".into()),
            permission: Some(ScheduledTaskPermission::Full),
            script_binding: Some(ScheduledScriptBinding {
                version: 1,
                environment: "agent-shell-v1".into(),
                location: "global".into(),
                selection: "/scripts/report.sh".into(),
                root: identity("/scripts", "2"),
                file: identity("/scripts/report.sh", "3"),
                workspace: None,
            }),
            enabled: Some(false),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap();
    let err = h.core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap_err();
    assert!(err.contains("Review and save"), "{err}");
    assert!(!h.store.get(&task.id).await.unwrap().enabled);
    // A task that runs no script resumes as before.
    let llm = add_task(&h).await;
    h.core.pause(&llm.id, ServiceMutationOptions::default()).await.unwrap();
    assert!(h.core.resume(&llm.id, ServiceMutationOptions::default()).await.unwrap().enabled);
}

// ── Async store holds, Cron ownership and the startup lifecycle ─────────────────────────────

/// Holds the next `store.get` (after it read) until `release`, once; counts every read.
struct GetHold {
    entered: Latch,
    release: Latch,
    armed: Arc<AtomicBool>,
    reads: Arc<AtomicUsize>,
}

fn hold_next_get(h: &Harness) -> GetHold {
    let (entered, release) = (Latch::new(), Latch::new());
    let armed = Arc::new(AtomicBool::new(true));
    let reads = Arc::new(AtomicUsize::new(0));
    let (e, r, a, n) = (entered.clone(), release.clone(), armed.clone(), reads.clone());
    *h.gate.after_get.lock().unwrap() = hook(move |(_, task): (String, Option<ScheduledTask>)| {
        let (e, r, a) = (e.clone(), r.clone(), a.clone());
        n.fetch_add(1, Ordering::SeqCst);
        async move {
            if a.swap(false, Ordering::SeqCst) {
                e.open();
                r.wait().await;
            }
            Ok(task)
        }
    });
    GetHold { entered, release, armed, reads }
}

/// ts: resumeWorkspace clears admission after cancelWorkspace enumeration fails
#[tokio::test]
async fn resume_workspace_clears_admission_after_cancel_workspace_enumeration_fails() {
    let h = harness();
    let task = h.store.save(&daily_input("Recoverable", Some("workspace-a"))).await.unwrap();
    h.start().await;
    *h.gate.before_list.lock().unwrap() = hook(|()| async { Err("simulated list failure".to_string()) });
    let err = h.core.cancel_workspace("workspace-a").await.unwrap_err();
    assert!(err.contains("simulated list failure"), "{err}");
    *h.gate.before_list.lock().unwrap() = None;
    h.core.resume_workspace("workspace-a").await.unwrap();

    let run = h.spawn_run_now(&task.id);
    h.wait_pending(&task.id).await;
    h.core.stop().await;
    assert_eq!(run.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
}

/// ts: cancellation while a saved task is being scheduled rolls back persistence and its job
#[tokio::test]
async fn cancellation_while_a_saved_task_is_being_scheduled_rolls_back_persistence_and_its_job() {
    let h = harness();
    h.start().await;
    let (entered, release) = (Latch::new(), Latch::new());
    let (e, r) = (entered.clone(), release.clone());
    *h.gate.before_update_runtime.lock().unwrap() = hook(move |_id: String| {
        let (e, r) = (e.clone(), r.clone());
        async move {
            e.open();
            r.wait().await;
            Ok(())
        }
    });
    let (tx, options) = cancel_pair();
    let core = h.core.clone();
    let saving =
        tokio::spawn(async move { core.save(daily_input("Cancelled during scheduling", None), options).await });
    entered.wait().await;
    tx.send(true).unwrap();
    release.open();
    let err = saving.await.unwrap().unwrap_err();
    assert!(err.to_ascii_lowercase().contains("cancelled"), "{err}");
    assert!(h.store.list().await.is_empty());
    assert!(h.broadcasts().is_empty());
    assert_eq!(h.core.next_job_fire_at(), None, "the rolled-back task leaves no job");
    h.core.stop().await;
}

/// ts: a cancelled pause leaves a newer runtime revision in place
#[tokio::test]
async fn a_cancelled_pause_leaves_a_newer_runtime_revision_in_place() {
    let h = harness();
    let task = add_task(&h).await;
    let (tx, options) = cancel_pair();
    let tx = Arc::new(tx);
    let fired = Arc::new(AtomicBool::new(false));
    let (store, id) = (h.store.clone(), task.id.clone());
    // TS mocks `pauseWithRollback`: the pause commits, a newer runtime write lands, then abort.
    *h.gate.after_tasks_commit.lock().unwrap() = hook(move |tasks: Vec<ScheduledTask>| {
        let (store, id, tx, fired) = (store.clone(), id.clone(), tx.clone(), fired.clone());
        async move {
            if disabled_in(&tasks, &id) && !fired.swap(true, Ordering::SeqCst) {
                let patch = aiden_schedule::store::RuntimePatch {
                    last_run_at: Some(Some(42)),
                    last_result: Some(ScheduledRunResult::Success),
                    ..Default::default()
                };
                store.update_runtime(&id, patch).await.unwrap();
                tx.send_replace(true);
            }
        }
    });
    let err = h.core.pause(&task.id, options).await.unwrap_err();
    assert!(err.to_ascii_lowercase().contains("cancelled"), "{err}");
    let current = h.store.get(&task.id).await.unwrap();
    assert_eq!(current.last_run_at, Some(42));
    assert!(!current.enabled);
}

/// ts: stopping during startup task lookup preserves the missed run for the next start
#[tokio::test]
async fn stopping_during_startup_task_lookup_preserves_the_missed_run_for_the_next_start() {
    let h = harness();
    let task = add_task(&h).await;
    let overdue = set_next_run_at(&h, &task.id, h.now() - 60_000).await;
    let hold = hold_next_get(&h);

    let starting = h.spawn_start();
    hold.entered.wait().await;
    h.core.stop().await;
    hold.release.open();
    starting.await.unwrap().unwrap();
    settle().await;

    assert_eq!(h.store.get(&task.id).await.unwrap(), overdue);
    assert!(h.store.runs(&task.id, 50).await.is_empty(), "shutdown is not a failed task run");
    assert!(!h.exec.has_pending(&task.id));

    h.start().await;
    settle().await;
    assert!(h.exec.has_pending(&task.id), "a healthy restart must still catch up");
    assert!(h.store.get(&task.id).await.unwrap().next_run_at.unwrap() > h.now());
    h.core.stop().await;
}

/// ts: an obsolete startup task-read failure cannot disable a task after restart
#[tokio::test]
async fn an_obsolete_startup_task_read_failure_cannot_disable_a_task_after_restart() {
    let h = harness();
    let task = add_task(&h).await;
    let (entered, release) = (Latch::new(), Latch::new());
    let armed = Arc::new(AtomicBool::new(true));
    let (e, r, a) = (entered.clone(), release.clone(), armed.clone());
    *h.gate.after_get.lock().unwrap() = hook(move |(_, task): (String, Option<ScheduledTask>)| {
        let (e, r, a) = (e.clone(), r.clone(), a.clone());
        async move {
            if a.swap(false, Ordering::SeqCst) {
                e.open();
                r.wait().await;
                return Err("obsolete task lookup failed".to_string());
            }
            Ok(task)
        }
    });

    let starting = h.spawn_start();
    entered.wait().await;
    h.core.stop().await;
    let restarting = h.spawn_start();
    release.open();
    starting.await.unwrap().unwrap();
    restarting.await.unwrap().unwrap();

    let latest = h.store.get(&task.id).await.unwrap();
    assert!(latest.enabled);
    assert_eq!(latest.last_error, None);
    assert!(latest.next_run_at.is_some());
    h.core.stop().await;
}

/// ts: a current startup task-read failure still disables only the affected task
#[tokio::test]
async fn a_current_startup_task_read_failure_still_disables_only_the_affected_task() {
    let h = harness();
    let broken = add_task(&h).await;
    h.set_time(h.now() + 1);
    let healthy = add_task(&h).await;
    let broken_id = broken.id.clone();
    *h.gate.after_get.lock().unwrap() = hook(move |(id, task): (String, Option<ScheduledTask>)| {
        let broken = id == broken_id;
        async move { if broken { Err("task unavailable".to_string()) } else { Ok(task) } }
    });

    h.start().await;
    let failed = h.store.get(&broken.id).await.unwrap();
    assert!(!failed.enabled);
    assert_eq!(failed.last_error.as_deref(), Some("Needs attention: task unavailable"));
    assert!(h.store.get(&healthy.id).await.unwrap().enabled);
    h.core.stop().await;
}

/// ts: startup quarantine cannot commit after ${invalidation} or overwrite newer runtime state
#[tokio::test]
async fn startup_quarantine_cannot_commit_after_invalidation_or_overwrite_newer_runtime_state() {
    for invalidation in ["restart", "disable"] {
        let h = harness();
        let task = add_task(&h).await;
        let (entered, release) = (Latch::new(), Latch::new());
        let fail_scheduling = Arc::new(AtomicBool::new(true));
        let fail = fail_scheduling.clone();
        *h.gate.before_update_runtime.lock().unwrap() = hook(move |_id: String| {
            let fail = fail.swap(false, Ordering::SeqCst);
            async move { if fail { Err("startup schedule write failed".to_string()) } else { Ok(()) } }
        });
        let (e, r) = (entered.clone(), release.clone());
        *h.gate.before_tasks_commit.lock().unwrap() = hook(move |draft: Vec<ScheduledTask>| {
            let (e, r) = (e.clone(), r.clone());
            let quarantine =
                draft[0].last_error.as_deref().is_some_and(|error| error.contains("startup schedule write failed"));
            async move {
                if quarantine {
                    e.open();
                    r.wait().await;
                }
                Ok(())
            }
        });

        let starting = h.spawn_start();
        entered.wait().await;
        let restarting = if invalidation == "restart" {
            h.core.stop().await;
            Some(h.spawn_start())
        } else {
            h.core.set_global_enabled(false).await.unwrap();
            None
        };
        // Runtime writers are independent of the service's per-task lifecycle queue. A stale
        // failure must never roll back a newer completion or chat claim.
        let newer = h
            .store
            .update_runtime(
                &task.id,
                aiden_schedule::store::RuntimePatch {
                    last_result: Some(ScheduledRunResult::Success),
                    last_run_at: Some(Some(h.now())),
                    chat_id: Some(Some("newer-chat-claim".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        release.open();
        starting.await.unwrap().unwrap();
        if let Some(restarting) = restarting {
            restarting.await.unwrap().unwrap();
        }

        let latest = h.store.get(&task.id).await.unwrap();
        assert!(latest.enabled, "{invalidation}");
        assert_eq!(latest.last_result, Some(ScheduledRunResult::Success), "{invalidation}");
        assert_eq!(latest.last_run_at, newer.last_run_at, "{invalidation}");
        assert_eq!(latest.last_error, None, "{invalidation}");
        assert_eq!(latest.chat_id.as_deref(), Some("newer-chat-claim"), "{invalidation}");
        assert!(latest.updated_at >= newer.updated_at, "{invalidation}");
        h.core.stop().await;
    }
}

/// ts: stopping while startup stages a missed-run claim preserves its due time
#[tokio::test]
async fn stopping_while_startup_stages_a_missed_run_claim_preserves_its_due_time() {
    let h = harness();
    let task = add_task(&h).await;
    let overdue = set_next_run_at(&h, &task.id, h.now() - 60_000).await;
    let (entered, release) = (Latch::new(), Latch::new());
    let (e, r) = (entered.clone(), release.clone());
    *h.gate.before_tasks_commit.lock().unwrap() = hook(move |_draft: Vec<ScheduledTask>| {
        let (e, r) = (e.clone(), r.clone());
        async move {
            e.open();
            r.wait().await;
            Ok(())
        }
    });

    let starting = h.spawn_start();
    entered.wait().await;
    h.core.stop().await;
    release.open();
    starting.await.unwrap().unwrap();
    settle().await;

    assert_eq!(h.store.get(&task.id).await.unwrap(), overdue);
    assert!(h.store.runs(&task.id, 50).await.is_empty());
    assert!(!h.exec.has_pending(&task.id));
}

/// ts: obsolete Cron errors cannot publish after restart during ${boundary}
#[tokio::test]
async fn obsolete_cron_errors_cannot_publish_after_restart_during_a_boundary() {
    for boundary in ["lookup", "run publication", "runtime publication"] {
        let h = harness();
        let task = add_task(&h).await;
        h.start().await;
        let job = h.job(&task.id);
        let (entered, release) = (Latch::new(), Latch::new());
        match boundary {
            "lookup" => {
                let hold = hold_next_get(&h);
                let (e, r) = (entered.clone(), release.clone());
                tokio::spawn(async move {
                    hold.entered.wait().await;
                    e.open();
                    r.wait().await;
                    hold.release.open();
                });
            }
            "run publication" => {
                let (e, r) = (entered.clone(), release.clone());
                *h.gate.before_runs_commit.lock().unwrap() = hook(move |_draft: Vec<ScheduledRun>| {
                    let (e, r) = (e.clone(), r.clone());
                    async move {
                        e.open();
                        r.wait().await;
                        Ok(())
                    }
                });
            }
            _ => {
                let (e, r) = (entered.clone(), release.clone());
                *h.gate.before_tasks_commit.lock().unwrap() = hook(move |draft: Vec<ScheduledTask>| {
                    let (e, r) = (e.clone(), r.clone());
                    let failure = draft[0].last_error.as_deref() == Some("obsolete cron failure");
                    async move {
                        if failure {
                            e.open();
                            r.wait().await;
                        }
                        Ok(())
                    }
                });
            }
        }
        let recording = {
            let (core, job) = (h.core.clone(), job.clone());
            tokio::spawn(async move { core.catch_job_error(&job, "obsolete cron failure").await })
        };
        entered.wait().await;
        h.core.stop().await;
        h.start().await;
        let newer = h
            .store
            .update_runtime(
                &task.id,
                aiden_schedule::store::RuntimePatch {
                    last_result: Some(ScheduledRunResult::Success),
                    last_run_at: Some(Some(h.now())),
                    chat_id: Some(Some("newer-cron-chat".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let broadcasts = h.broadcasts().len();
        release.open();
        recording.await.unwrap();
        settle().await;

        assert_eq!(h.store.get(&task.id).await.unwrap(), newer, "{boundary}");
        assert_eq!(h.broadcasts().len(), broadcasts, "{boundary}");
        assert!(h.errors().is_empty(), "{boundary}");
        if boundary != "runtime publication" {
            assert!(h.store.runs(&task.id, 50).await.is_empty(), "{boundary}");
        }
        h.core.stop().await;
    }
}

/// ts: a current Cron error still records and broadcasts the failure
#[tokio::test]
async fn a_current_cron_error_still_records_and_broadcasts_the_failure() {
    let h = harness();
    let task = add_task(&h).await;
    h.start().await;
    let job = h.job(&task.id);
    h.core.catch_job_error(&job, "current cron failure").await;
    settle().await;
    assert_eq!(h.store.get(&task.id).await.unwrap().last_error.as_deref(), Some("current cron failure"));
    assert_eq!(h.store.runs(&task.id, 50).await.len(), 1);
    assert_eq!(h.broadcasts().last().unwrap(), &json!({ "taskId": task.id }));
    h.core.stop().await;
}

/// ts: an error from a replaced Cron job cannot update the current task
#[tokio::test]
async fn an_error_from_a_replaced_cron_job_cannot_update_the_current_task() {
    let h = harness();
    let task = add_task(&h).await;
    h.start().await;
    let old_job = h.job(&task.id);
    h.core.pause(&task.id, ServiceMutationOptions::default()).await.unwrap();
    let resumed = h.core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap();
    let broadcasts = h.broadcasts().len();

    h.core.catch_job_error(&old_job, "replaced cron failure").await;
    settle().await;

    assert_eq!(h.store.get(&task.id).await.unwrap(), resumed);
    assert!(h.store.runs(&task.id, 50).await.is_empty());
    assert_eq!(h.broadcasts().len(), broadcasts);
    assert!(h.errors().is_empty());
    h.core.stop().await;
}

/// ts: cancelled startup catch-up at ${boundary} remains due and runs after restart
#[tokio::test]
async fn cancelled_startup_catch_up_at_a_boundary_remains_due_and_runs_after_restart() {
    for boundary in ["lookup", "claim publication"] {
        let h = harness();
        let task = add_task(&h).await;
        let overdue = set_next_run_at(&h, &task.id, h.now() - 60_000).await;
        let (entered, release) = (Latch::new(), Latch::new());
        let held = Arc::new(AtomicBool::new(false));
        let hold_catch_up = {
            let (core, id) = (h.core.clone(), task.id.clone());
            let (e, r) = (entered.clone(), release.clone());
            move || {
                let take = !held.load(Ordering::SeqCst) && core.try_is_running(&id);
                if take {
                    held.store(true, Ordering::SeqCst);
                }
                let (e, r) = (e.clone(), r.clone());
                async move {
                    if take {
                        e.open();
                        r.wait().await;
                    }
                }
            }
        };
        if boundary == "lookup" {
            *h.gate.after_get.lock().unwrap() = hook(move |(_, task): (String, Option<ScheduledTask>)| {
                let hold = hold_catch_up();
                async move {
                    hold.await;
                    Ok(task)
                }
            });
        } else {
            *h.gate.before_tasks_commit.lock().unwrap() = hook(move |_draft: Vec<ScheduledTask>| {
                let hold = hold_catch_up();
                async move {
                    hold.await;
                    Ok(())
                }
            });
        }

        h.start().await;
        entered.wait().await;
        h.core.stop().await;
        let restarting = h.spawn_start();
        release.open();
        restarting.await.unwrap().unwrap();
        settle().await;

        assert!(h.exec.has_pending(&task.id), "{boundary}: restart must execute the missed run");
        assert!(h.store.runs(&task.id, 50).await.is_empty(), "{boundary}");
        assert!(h.errors().is_empty(), "{boundary}");
        assert!(h.store.get(&task.id).await.unwrap().next_run_at.unwrap() > overdue.next_run_at.unwrap());
        h.core.stop().await;
    }
}

/// ts: cancelling a catch-up claim leaves the durable missed-run timestamp unchanged
#[tokio::test]
async fn cancelling_a_catch_up_claim_leaves_the_durable_missed_run_timestamp_unchanged() {
    let h = harness();
    let task = add_task(&h).await;
    let overdue = set_next_run_at(&h, &task.id, h.now() - 60_000).await;
    let (entered, release) = (Latch::new(), Latch::new());
    let (core, id, e, r) = (h.core.clone(), task.id.clone(), entered.clone(), release.clone());
    *h.gate.before_tasks_commit.lock().unwrap() = hook(move |_draft: Vec<ScheduledTask>| {
        let running = core.try_is_running(&id);
        let (e, r) = (e.clone(), r.clone());
        async move {
            if running {
                e.open();
                r.wait().await;
            }
            Ok(())
        }
    });

    h.start().await;
    entered.wait().await;
    h.core.stop().await;
    release.open();
    settle().await;

    assert_eq!(h.store.get(&task.id).await.unwrap(), overdue);
    assert!(!h.exec.has_pending(&task.id));
    assert!(h.store.runs(&task.id, 50).await.is_empty());
    assert!(h.errors().is_empty());
}

/// ts: replacement Cron can run when predecessor ${staleOnArrival ? "arrives stale" : "loses ownership during lookup"}
#[tokio::test]
async fn replacement_cron_can_run_when_its_predecessor_is_stale_or_loses_ownership() {
    for stale_on_arrival in [true, false] {
        let h = harness();
        let task = add_task(&h).await;
        h.start().await;
        let old_job = h.job(&task.id);
        let hold = hold_next_get(&h);
        hold.armed.store(false, Ordering::SeqCst);
        if stale_on_arrival {
            h.core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap();
        }
        let reads_before = hold.reads.load(Ordering::SeqCst);
        // TS `invokingOld`: only the old job's own lookup is held.
        hold.armed.store(!stale_on_arrival, Ordering::SeqCst);
        let mut obsolete = Some(h.fire_when_due(&old_job));
        if stale_on_arrival {
            obsolete.take().unwrap().await.unwrap();
            assert_eq!(hold.reads.load(Ordering::SeqCst), reads_before, "a stale job never looks its task up");
        } else {
            hold.entered.wait().await;
            let err = h.core.run_now(&task.id, ServiceMutationOptions::default()).await.unwrap_err();
            assert!(err.contains("already running"), "{err}");
            h.core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap();
        }
        let current = h.fire_when_due(&h.job(&task.id));
        settle().await;

        assert!(h.exec.has_pending(&task.id), "obsolete lookup must not block replacement execution");
        hold.release.open();
        if let Some(obsolete) = obsolete {
            obsolete.await.unwrap();
        }
        settle().await;
        assert!(h.core.is_running(&task.id).await, "obsolete cleanup must preserve the replacement slot");
        let err = h.core.run_now(&task.id, ServiceMutationOptions::default()).await.unwrap_err();
        assert!(err.contains("already running"), "{err}");
        assert!(h.errors().is_empty());
        assert!(h.store.runs(&task.id, 50).await.is_empty());
        h.core.stop().await;
        current.await.unwrap();
    }
}

/// ts: delayed workspace cancellation cannot cancel a replacement run through the old slot
#[tokio::test]
async fn delayed_workspace_cancellation_cannot_cancel_a_replacement_run_through_the_old_slot() {
    let h = harness();
    let task = h.store.save(&daily_input("Workspace brief", Some("workspace-handoff"))).await.unwrap();
    h.start().await;
    let old_job = h.job(&task.id);
    let hold = hold_next_get(&h);
    let obsolete = h.fire_when_due(&old_job);
    hold.entered.wait().await;
    let cancelling = {
        let core = h.core.clone();
        tokio::spawn(async move { core.cancel_workspace("workspace-handoff").await })
    };
    settle().await;
    h.core.resume_workspace("workspace-handoff").await.unwrap();
    let current = h.fire_when_due(&h.job(&task.id));
    settle().await;
    assert!(h.exec.has_pending(&task.id));
    hold.release.open();
    obsolete.await.unwrap();
    cancelling.await.unwrap().unwrap();

    assert!(h.exec.has_pending(&task.id), "cancelling the obsolete snapshot must not cancel the new owner");
    assert!(h.core.is_running(&task.id).await);
    assert!(h.errors().is_empty());
    assert!(h.store.runs(&task.id, 50).await.is_empty());
    h.core.stop().await;
    current.await.unwrap();
}

/// ts: a pending manual run keeps its reservation when Cron ownership changes
#[tokio::test]
async fn a_pending_manual_run_keeps_its_reservation_when_cron_ownership_changes() {
    let h = harness();
    let task = add_task(&h).await;
    h.start().await;
    let hold = hold_next_get(&h);
    let running = h.spawn_run_now(&task.id);
    hold.entered.wait().await;
    h.core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap();
    let err = h.core.run_now(&task.id, ServiceMutationOptions::default()).await.unwrap_err();
    assert!(err.contains("already running"), "{err}");
    hold.release.open();
    h.wait_pending(&task.id).await;
    assert!(h.exec.has_pending(&task.id));
    h.core.stop().await;
    drop(running.await.unwrap());
}

/// ts: replacement Cron reclaims an obsolete pending claim without stale publication or cleanup
#[tokio::test]
async fn replacement_cron_reclaims_an_obsolete_pending_claim_without_stale_publication_or_cleanup() {
    let h = harness();
    let task = add_task(&h).await;
    h.start().await;
    let old_job = h.job(&task.id);
    let (entered, release) = (Latch::new(), Latch::new());
    let armed = Arc::new(AtomicBool::new(true));
    let (core, id, e, r) = (h.core.clone(), task.id.clone(), entered.clone(), release.clone());
    *h.gate.before_tasks_commit.lock().unwrap() = hook(move |_draft: Vec<ScheduledTask>| {
        let take = armed.load(Ordering::SeqCst) && core.try_is_running(&id);
        if take {
            armed.store(false, Ordering::SeqCst);
        }
        let (e, r) = (e.clone(), r.clone());
        async move {
            if take {
                e.open();
                r.wait().await;
            }
            Ok(())
        }
    });
    let obsolete = h.fire_when_due(&old_job);
    entered.wait().await;
    h.core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap();
    let current = h.fire_when_due(&h.job(&task.id));
    settle().await;
    assert!(h.exec.has_pending(&task.id));
    let newer = h.store.get(&task.id).await.unwrap();
    release.open();
    obsolete.await.unwrap();

    assert_eq!(h.store.get(&task.id).await.unwrap(), newer);
    assert!(h.core.is_running(&task.id).await);
    assert!(h.exec.has_pending(&task.id));
    assert!(h.errors().is_empty());
    assert!(h.store.runs(&task.id, 50).await.is_empty());
    h.core.stop().await;
    current.await.unwrap();
}
