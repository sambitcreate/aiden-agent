//! A run that finishes its own task, and what waits while catch-up is deferred.
//! Main v0.74, main/services/schedule-service-core.ts:457, 1000 and 1747

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use aiden_schedule::service::{
    CATCH_UP_STAGGER_MS, CatchUpAdmission, NoopScheduleEvents, ScheduleExecutionPort, ScheduleServiceCore,
    ScheduledRunTrigger, ServiceMutationOptions,
};
use aiden_schedule::store::ScheduleStore;
use aiden_schedule::types::{ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode};
use async_trait::async_trait;
use tokio::sync::Semaphore;

const NOW: i64 = 1_780_000_000_000;

/// A run whose pre-check returns `done` once `gate` opens or the run is cancelled.
struct Finishing {
    core: OnceLock<Weak<ScheduleServiceCore>>,
    started: Semaphore,
    gate: Semaphore,
    completed: Mutex<Vec<Result<(), String>>>,
}

#[async_trait]
impl ScheduleExecutionPort for Finishing {
    async fn run(
        &self,
        task: ScheduledTask,
        _run_id: Option<String>,
        _trigger: ScheduledRunTrigger,
    ) -> Result<ScheduledRun, String> {
        self.started.add_permits(1);
        self.gate.acquire().await.unwrap().forget();
        let core = self.core.get().and_then(Weak::upgrade).unwrap();
        let completed = core.complete_task_of_run(&task.id, "done").await;
        self.completed.lock().unwrap().push(completed);
        Ok(ScheduledRun {
            id: "run".into(),
            task_id: task.id,
            started_at: NOW,
            finished_at: NOW,
            result: ScheduledRunResult::Silent,
            output: String::new(),
            error: None,
            chat_id: None,
            cancelled: None,
            skip_reason: None,
            by_hand: None,
        })
    }
    fn cancel(&self, _task_id: &str) -> bool {
        self.gate.add_permits(1);
        true
    }
    fn cancel_all(&self) {
        self.gate.add_permits(1);
    }
}

async fn running() -> (Arc<ScheduleStore>, Arc<ScheduleServiceCore>, Arc<Finishing>, ScheduledTask) {
    let store = Arc::new(ScheduleStore::in_memory(Some(Arc::new(|| NOW))));
    let exec = Arc::new(Finishing {
        core: OnceLock::new(),
        started: Semaphore::new(0),
        gate: Semaphore::new(0),
        completed: Mutex::default(),
    });
    let core = Arc::new(ScheduleServiceCore::new(store.clone(), exec.clone(), Arc::new(NoopScheduleEvents)));
    exec.core.set(Arc::downgrade(&core)).unwrap();
    let input = ScheduledTaskInput {
        name: "Daily".into(),
        mode: Some(ScheduledTaskMode::Llm),
        cron: "0 9 * * *".into(),
        timezone: Some("UTC".into()),
        prompt: Some("Summarize.".into()),
        ..ScheduledTaskInput::default()
    };
    let task = store.save(&input).await.unwrap();
    core.start().await.unwrap();
    let (runner, id) = (core.clone(), task.id.clone());
    drop(tokio::spawn(async move { runner.run_now(&id, ServiceMutationOptions::default()).await }));
    exec.started.acquire().await.unwrap().forget();
    (store, core, exec, task)
}

#[tokio::test]
async fn a_pause_that_waits_for_a_finishing_run_neither_hangs_nor_loses_to_it() {
    let (store, core, exec, task) = running().await;
    let pause = core.pause(&task.id, ServiceMutationOptions::default());
    let paused = tokio::time::timeout(Duration::from_secs(5), pause).await.expect("the pause settles").unwrap();
    assert!(!paused.enabled && paused.completed_at.is_none(), "paused by the person, not finished");
    assert_eq!(*exec.completed.lock().unwrap(), vec![Ok(())]);
    assert_eq!(store.get(&task.id).await.unwrap().completed_at, None);
}

#[tokio::test]
async fn a_delete_that_waits_for_a_finishing_run_removes_the_task() {
    let (store, core, exec, task) = running().await;
    let remove = core.remove(&task.id, ServiceMutationOptions::default());
    tokio::time::timeout(Duration::from_secs(5), remove).await.expect("the delete settles").unwrap();
    assert_eq!(*exec.completed.lock().unwrap(), vec![Ok(())]);
    assert!(store.get(&task.id).await.is_none());
}

#[tokio::test]
async fn a_run_left_alone_turns_its_task_off_for_good() {
    let (store, core, exec, task) = running().await;
    assert!(core.job(&task.id).is_some());
    exec.gate.add_permits(1);
    while core.try_is_running(&task.id) {
        tokio::task::yield_now().await;
    }
    let finished = store.get(&task.id).await.unwrap();
    assert!(!finished.enabled && finished.completed_at.is_some());
    assert!(core.job(&task.id).is_none(), "it doesn't fire again");
}

/// A watch's `done` answers the task it checked: one edited meanwhile stays on and armed
/// (`completeTask(taskId, reason, expectedUpdatedAt)`).
#[tokio::test]
async fn a_check_that_is_done_finishes_only_the_task_it_checked() {
    let store = Arc::new(ScheduleStore::in_memory(Some(Arc::new(|| NOW))));
    let exec = Arc::new(Finishing {
        core: OnceLock::new(),
        started: Semaphore::new(0),
        gate: Semaphore::new(0),
        completed: Mutex::default(),
    });
    let core = Arc::new(ScheduleServiceCore::new(store.clone(), exec, Arc::new(NoopScheduleEvents)));
    let input = ScheduledTaskInput {
        name: "Daily".into(),
        mode: Some(ScheduledTaskMode::Llm),
        cron: "0 9 * * *".into(),
        timezone: Some("UTC".into()),
        prompt: Some("Summarize.".into()),
        ..ScheduledTaskInput::default()
    };
    let checked = store.save(&input).await.unwrap();
    core.start().await.unwrap();
    let edit = ScheduledTaskInput { id: Some(checked.id.clone()), name: "Daily digest".into(), ..input };
    let edited = core.save(edit, ServiceMutationOptions::default()).await.unwrap();
    assert_ne!(edited.updated_at, checked.updated_at);

    assert_eq!(core.complete_task(&checked.id, Some("done"), Some(checked.updated_at)).await, Ok(false));
    let kept = store.get(&checked.id).await.unwrap();
    assert!(kept.enabled && kept.completed_at.is_none(), "{kept:?}");
    assert!(core.job(&checked.id).is_some() && core.next_wall_clock_delay_ms(NOW).is_some(), "it still fires");

    assert_eq!(core.complete_task(&checked.id, Some("done"), Some(edited.updated_at)).await, Ok(true));
    let finished = store.get(&checked.id).await.unwrap();
    assert!(!finished.enabled && finished.completed_at == Some(NOW), "{finished:?}");
    assert!(core.job(&checked.id).is_none(), "it doesn't fire again");
}

/// Main's quit aborts the replies first (`llmClient.abortAll()`, main/index.ts:830) and stops the
/// scheduler only in `cleanupApplication` (main/index.ts:632), so a run whose reply the quit cut
/// off records that itself instead of being cancelled.
#[tokio::test]
async fn quitting_lets_a_run_record_its_end_and_starts_no_other() {
    let (store, core, exec, task) = running().await;
    let another = ScheduledTaskInput {
        name: "Another".into(),
        mode: Some(ScheduledTaskMode::Llm),
        cron: "0 9 * * *".into(),
        timezone: Some("UTC".into()),
        prompt: Some("Summarize.".into()),
        ..ScheduledTaskInput::default()
    };
    let another = store.save(&another).await.unwrap();

    core.stop_starting_runs(|id| id == task.id);
    assert!(!core.try_is_active());
    let refused = core.run_now(&another.id, ServiceMutationOptions::default()).await;
    assert_eq!(refused.unwrap_err(), "Aiden is quitting.");
    assert_eq!(core.replay_claimed(&another.id, async {}).await, None, "a fire claimed before stays claimed");
    assert!(core.try_is_running(&task.id));
    assert_eq!(exec.gate.available_permits(), 0, "the run was not cancelled");

    exec.gate.add_permits(1);
    tokio::time::timeout(Duration::from_secs(5), core.runs_settled()).await.expect("the run ends by itself");
    assert!(!core.try_is_running(&task.id));
    assert!(store.get(&task.id).await.unwrap().completed_at.is_some(), "what the run decided is kept");
}

#[tokio::test]
async fn quitting_cancels_a_run_that_waits_for_no_reply() {
    let (_store, core, _exec, task) = running().await;
    core.stop_starting_runs(|_| false);
    tokio::time::timeout(Duration::from_secs(5), core.runs_settled()).await.expect("the run was cancelled");
    assert!(!core.try_is_running(&task.id));
}

/// Main arms no timer while catch-up is deferred (`pump` returns on `shouldDefer`); a wake time in
/// the past would make the timer loop scan ten times a second for as long as the screen is locked.
#[test]
fn deferred_catch_up_asks_for_no_wake_until_it_may_start() {
    let locked = Arc::new(AtomicBool::new(false));
    let mut queue = CatchUpAdmission::new(2, CATCH_UP_STAGGER_MS);
    let deferral = locked.clone();
    queue.set_defer_policy(move || deferral.load(Ordering::SeqCst));
    queue.enqueue(0, || true);
    queue.enqueue(1, || true);
    assert_eq!(queue.admit(NOW).len(), 1);
    assert_eq!(queue.next_start_at(), Some(NOW + CATCH_UP_STAGGER_MS));
    locked.store(true, Ordering::SeqCst);
    assert_eq!(queue.next_start_at(), None);
    locked.store(false, Ordering::SeqCst);
    assert_eq!(queue.admit(NOW + CATCH_UP_STAGGER_MS).len(), 1, "unlocking pumps what waited");
}
