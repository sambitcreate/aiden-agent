//! A cancel that comes after the scheduler's last look and before the execution has listed the
//! run. No TS twin: Node runs that stretch in one turn, so nothing can come between.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use aiden_schedule::service::{
    NoopScheduleEvents, ScheduleExecutionPort, ScheduleServiceCore, ScheduledRunTrigger, ServiceMutationOptions,
};
use aiden_schedule::store::ScheduleStore;
use aiden_schedule::types::{
    BotRoutineSchedule, ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode,
};
use async_trait::async_trait;
use tokio::sync::watch;

const NOW: i64 = 1_780_000_000_000;

/// Lists its runs as the app's execution does. `pause_first` pauses the task from another thread
/// at the start of `run`, and lists the run only once that pause has looked for it.
struct Listing {
    core: OnceLock<Weak<ScheduleServiceCore>>,
    pause_first: bool,
    listed: Mutex<Option<watch::Sender<bool>>>,
    cancels: AtomicUsize,
    looked: AtomicBool,
    finished: AtomicUsize,
}

#[async_trait]
impl ScheduleExecutionPort for Listing {
    async fn run(
        &self,
        task: ScheduledTask,
        _run_id: Option<String>,
        _trigger: ScheduledRunTrigger,
    ) -> Result<ScheduledRun, String> {
        if self.pause_first {
            let (core, id) = (self.core.get().and_then(Weak::upgrade).unwrap(), task.id.clone());
            let runtime = tokio::runtime::Handle::current();
            std::thread::spawn(move || runtime.block_on(core.pause(&id, ServiceMutationOptions::default())));
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while !self.looked.load(Ordering::SeqCst) {
                assert!(tokio::time::Instant::now() < deadline, "the pause never cancelled the run");
                std::thread::yield_now();
            }
        }
        let (cancel, mut cancelled) = watch::channel(false);
        *self.listed.lock().unwrap() = Some(cancel);
        let stopped = if self.pause_first {
            cancelled.wait_for(|cancelled| *cancelled).await.is_ok()
        } else {
            tokio::task::yield_now().await;
            *cancelled.borrow()
        };
        self.listed.lock().unwrap().take();
        self.finished.fetch_add(1, Ordering::SeqCst);
        Ok(ScheduledRun {
            id: "run".into(),
            task_id: task.id,
            started_at: NOW,
            finished_at: NOW,
            result: if stopped { ScheduledRunResult::Blocked } else { ScheduledRunResult::Success },
            output: String::new(),
            error: None,
            chat_id: None,
            cancelled: stopped.then_some(true),
            skip_reason: None,
            by_hand: None,
        })
    }
    fn cancel(&self, _task_id: &str) -> bool {
        self.cancels.fetch_add(1, Ordering::SeqCst);
        let found = self.listed.lock().unwrap().clone().is_some_and(|cancel| cancel.send(true).is_ok());
        self.looked.store(true, Ordering::SeqCst);
        found
    }
    fn cancel_all(&self) {
        self.cancel("");
    }
}

fn scheduler(store: &Arc<ScheduleStore>, pause_first: bool) -> (Arc<ScheduleServiceCore>, Arc<Listing>) {
    let exec = Arc::new(Listing {
        core: OnceLock::new(),
        pause_first,
        listed: Mutex::default(),
        cancels: AtomicUsize::new(0),
        looked: AtomicBool::new(false),
        finished: AtomicUsize::new(0),
    });
    let core = Arc::new(ScheduleServiceCore::new(store.clone(), exec.clone(), Arc::new(NoopScheduleEvents)));
    exec.core.set(Arc::downgrade(&core)).unwrap();
    (core, exec)
}

fn input() -> ScheduledTaskInput {
    ScheduledTaskInput {
        name: "Daily".into(),
        mode: Some(ScheduledTaskMode::Llm),
        cron: "0 9 * * *".into(),
        timezone: Some("UTC".into()),
        prompt: Some("Summarize.".into()),
        ..ScheduledTaskInput::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pause_between_the_last_look_and_the_listed_run_still_stops_it() {
    let store = Arc::new(ScheduleStore::in_memory(Some(Arc::new(|| NOW))));
    let (core, exec) = scheduler(&store, true);
    let task = store.save(&input()).await.unwrap();
    core.start().await.unwrap();
    let run = tokio::time::timeout(Duration::from_secs(10), core.run_now(&task.id, ServiceMutationOptions::default()));
    let run = run.await.expect("the run hears the cancel").unwrap();
    assert_eq!(run.cancelled, Some(true));
    assert_eq!(exec.cancels.load(Ordering::SeqCst), 2, "the pause's own cancel and the one passed on");
    tokio::time::timeout(Duration::from_secs(10), async {
        while store.get(&task.id).await.unwrap().enabled {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the pause settles");
}

/// A one-time routine's job is gone once its only fire is claimed. That is not a cancel.
#[tokio::test(flavor = "multi_thread")]
async fn a_one_time_routine_that_gave_up_its_job_still_runs() {
    let now = Arc::new(AtomicI64::new(NOW));
    let clock = Arc::clone(&now);
    let store = Arc::new(ScheduleStore::in_memory(Some(Arc::new(move || clock.load(Ordering::SeqCst)))));
    let (core, exec) = scheduler(&store, false);
    let task = store
        .save(&ScheduledTaskInput {
            bot_id: Some("bot-chef".into()),
            routine_schedule: Some(BotRoutineSchedule::Once { date: "2026-06-01".into(), time: "09:00".into() }),
            ..input()
        })
        .await
        .unwrap();
    now.store(task.next_run_at.expect("its only fire") + 1_000, Ordering::SeqCst);
    core.start().await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while exec.finished.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the routine runs");
    assert_eq!(exec.cancels.load(Ordering::SeqCst), 0);
    assert!(!store.get(&task.id).await.unwrap().enabled, "it was its only run");
}
