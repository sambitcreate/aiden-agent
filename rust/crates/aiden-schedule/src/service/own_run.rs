//! What a run may change about its own task.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::ScheduleServiceCore;

impl ScheduleServiceCore {
    /// A run's own check returned `done`: turn its task off.
    ///
    /// Unlike [`ScheduleServiceCore::complete_task`] this takes no lifecycle lock. A pause, save or
    /// remove holds that lock while it waits for this very run to settle, so taking it here would
    /// leave both waiting forever (as main's `completeTask` does). The mutation cancels the run
    /// before it waits, and a cancelled run publishes nothing, so the person's change wins.
    pub async fn complete_task_of_run(&self, task_id: &str, reason: &str) -> Result<(), String> {
        let Some(run) = self.st().running.get(task_id).cloned() else { return Ok(()) };
        let job = self.job(task_id);
        let Some(current) = self.store.get_checked(task_id).await? else { return Ok(()) };
        if !current.enabled && current.completed_at.is_some() {
            return Ok(());
        }
        let patch = Self::finished_patch(self.store.now_ms());
        let owns_task = || !run.cancel_requested.load(Ordering::SeqCst);
        if let Err(error) = self.store.update_runtime_if(task_id, patch, &owns_task).await {
            return if owns_task() { Err(error) } else { Ok(()) };
        }
        // Only the job the finished task still had: a change that came after may have made another.
        if let (Some(job), Some(live)) = (job, self.job(task_id))
            && Arc::ptr_eq(&job, &live)
        {
            self.stop_job(task_id);
        }
        self.events.broadcast(serde_json::json!({ "taskId": task_id, "completed": true, "reason": reason }));
        Ok(())
    }
}
