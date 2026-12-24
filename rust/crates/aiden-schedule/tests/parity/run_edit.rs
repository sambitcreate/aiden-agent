//! Editing a task while its run goes on (main v0.74, main/services/schedule-service-core.ts:1535-1594).

use std::sync::{Arc, OnceLock, Weak};

use aiden_schedule::service::{
    NoopScheduleEvents, ScheduleExecutionPort, ScheduleServiceCore, ScheduledRunTrigger, ServiceMutationOptions,
};
use aiden_schedule::store::ScheduleStore;
use aiden_schedule::types::{ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode};
use async_trait::async_trait;
use tokio::sync::Semaphore;

const NOW: i64 = 1_780_000_000_000;

/// A run that goes on until it is cancelled and is then recorded, as a real one is. It notes whether an
/// edit is what cancelled it. `meanwhile` is an edit somebody else makes before the run is recorded.
struct Recorded {
    core: OnceLock<Weak<ScheduleServiceCore>>,
    store: Arc<ScheduleStore>,
    started: Semaphore,
    cancelled: Semaphore,
    edited: OnceLock<bool>,
    meanwhile: Option<&'static str>,
}

#[async_trait]
impl ScheduleExecutionPort for Recorded {
    async fn run(
        &self,
        task: ScheduledTask,
        _run_id: Option<String>,
        _trigger: ScheduledRunTrigger,
    ) -> Result<ScheduledRun, String> {
        self.started.add_permits(1);
        self.cancelled.acquire().await.unwrap().forget();
        let core = self.core.get().and_then(Weak::upgrade).unwrap();
        self.edited.set(core.is_being_edited(&task.id)).unwrap();
        if let Some(cron) = self.meanwhile {
            let _ =
                self.store.save(&ScheduledTaskInput { cron: cron.into(), ..daily(Some(&task.id), "Daily") }).await?;
        }
        let run = ScheduledRun {
            id: "run".into(),
            task_id: task.id,
            started_at: NOW,
            finished_at: NOW,
            result: ScheduledRunResult::Blocked,
            output: String::new(),
            error: Some("Routine was cancelled.".into()),
            chat_id: None,
            cancelled: None,
            skip_reason: None,
            by_hand: None,
        };
        self.store.record_run(run).await
    }
    fn cancel(&self, _task_id: &str) -> bool {
        self.cancelled.add_permits(1);
        true
    }
    fn cancel_all(&self) {
        self.cancelled.add_permits(1);
    }
}

fn daily(id: Option<&str>, name: &str) -> ScheduledTaskInput {
    ScheduledTaskInput {
        id: id.map(ToOwned::to_owned),
        name: name.into(),
        mode: Some(ScheduledTaskMode::Llm),
        cron: "0 9 * * *".into(),
        timezone: Some("UTC".into()),
        prompt: Some("Summarize.".into()),
        ..ScheduledTaskInput::default()
    }
}

/// rust-only: an edit of the revision the person sees is saved although it cuts off a run, whose record
/// is a new revision; main refuses that edit. The run can tell an edit from being turned off. An edit of
/// an older revision is still refused, and so is one that would undo what somebody else saved while the
/// run was being stopped
#[tokio::test]
async fn an_edit_of_a_running_task_is_saved() {
    let other = Some("0 10 * * *");
    for (enabled, age, meanwhile) in [(None, 0, None), (Some(false), 0, None), (None, 1, None), (None, 0, other)] {
        let store = Arc::new(ScheduleStore::in_memory(Some(Arc::new(|| NOW))));
        let exec = Arc::new(Recorded {
            core: OnceLock::new(),
            store: Arc::clone(&store),
            started: Semaphore::new(0),
            cancelled: Semaphore::new(0),
            edited: OnceLock::new(),
            meanwhile,
        });
        let core = Arc::new(ScheduleServiceCore::new(store.clone(), exec.clone(), Arc::new(NoopScheduleEvents)));
        exec.core.set(Arc::downgrade(&core)).unwrap();
        let task = core.save(daily(None, "Daily"), ServiceMutationOptions::default()).await.unwrap();
        core.start().await.unwrap();
        let task = store.get(&task.id).await.unwrap();
        let run = {
            let (core, id) = (Arc::clone(&core), task.id.clone());
            tokio::spawn(async move { core.run_now(&id, ServiceMutationOptions::default()).await })
        };
        exec.started.acquire().await.unwrap().forget();
        assert!(!core.is_being_edited(&task.id));

        let edit = ScheduledTaskInput { enabled, ..daily(Some(&task.id), "Weekly") };
        let seen = Some(task.updated_at - age);
        let saved = core.save(edit, ServiceMutationOptions { expected_updated_at: seen, ..Default::default() }).await;
        if age == 0 && meanwhile.is_none() {
            let saved = saved.unwrap();
            assert_eq!((saved.name.as_str(), saved.enabled), ("Weekly", enabled.is_none()));
        } else {
            let stale = saved.unwrap_err();
            assert!(stale.contains("changed before the edit was saved"), "{stale}");
            let kept = store.get(&task.id).await.unwrap();
            assert_eq!((kept.name.as_str(), kept.cron.as_str()), ("Daily", meanwhile.unwrap_or("0 9 * * *")));
        }
        assert_eq!(exec.edited.get(), Some(&enabled.is_none()));
        assert_eq!(run.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
        core.stop().await;
    }
}
