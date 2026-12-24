//! Replaying a fire a Bot routine already claimed (`queuePendingRecovery` in `schedule-service-core.ts`).

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use tokio::sync::watch;

use super::{RunningTask, ScheduleServiceCore};

impl ScheduleServiceCore {
    /// Runs `replay` in the task's run slot, so no other run of the task starts meanwhile and a pause,
    /// save or remove cancels it and waits for it. `None` while the task runs, scheduling is off or the app quits.
    pub async fn replay_claimed<F>(self: &Arc<Self>, task_id: &str, replay: F) -> Option<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let slot = Arc::new(RunningTask {
            execution_started: AtomicBool::new(true),
            workspace_ready: watch::channel(true).0,
            ..RunningTask::new(None)
        });
        {
            let mut st = self.st();
            if !st.started || !st.globally_enabled || st.quitting || st.running.contains_key(task_id) {
                return None;
            }
            st.running.insert(task_id.to_owned(), Arc::clone(&slot));
        }
        let (core, id) = (Arc::clone(self), task_id.to_owned());
        let running = tokio::spawn(async move {
            let _release = ReleaseSlot { core, id, slot };
            replay.await
        });
        running.await.ok()
    }
}

/// Frees the run slot even when the replay panics.
struct ReleaseSlot {
    core: Arc<ScheduleServiceCore>,
    id: String,
    slot: Arc<RunningTask>,
}

impl Drop for ReleaseSlot {
    fn drop(&mut self) {
        self.core.st().running.remove(&self.id);
        self.slot.done.send_replace(true);
        self.core.notify_wake();
    }
}
