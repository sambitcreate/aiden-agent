//! Who waits for a job: the tool call that settles it, and the chat that started its chat.

use std::time::Duration;

use super::{BackgroundJobView, BackgroundJobs, JOB_TAIL_CHARS, JOB_WAIT_TICK, JobState, pause, read_log_tail, ticks};

impl BackgroundJobs {
    /// `settle`: wait up to `wait` for a job to end.
    /// A job that ends while someone waits is reported to that waiter, not through `on_ended`.
    pub fn settle(&self, chat_id: &str, job_id: &str, wait: Duration) -> Result<BackgroundJobView, String> {
        self.set_watched(job_id, true);
        let mut view = self.inner.view(chat_id, job_id);
        for _ in 0..ticks(wait, JOB_WAIT_TICK) {
            match &view {
                Ok(current) if current.state == JobState::Running => {}
                _ => break,
            }
            pause(JOB_WAIT_TICK);
            view = self.inner.view(chat_id, job_id);
        }
        // Looked at and let go in one step: a job that ends in between is either in this answer or
        // announced, never neither.
        let result = {
            let mut state = self.inner.lock();
            if let Some(job) = state.jobs.iter_mut().find(|job| job.view.id == job_id && job.view.chat_id == chat_id) {
                job.watched = false;
                job.unreported = false;
                Ok(job.view.clone())
            } else {
                view
            }
        };
        if result.as_ref().is_ok_and(|job| job.state != JobState::Running) {
            // A watcher updates in-memory state before `after_end()` saves `running.json`: flush
            // here (after dropping `state`, preserving `LEDGER -> state` lock order) so callers
            // that settled a finished job always observe it removed from the crash-recovery ledger.
            self.inner.write_record().ok();
        }
        result
    }

    /// Whether someone waits on this job and reports its end themselves. A caller that starts a
    /// job without ever settling it says so here, so the job's own end is announced, at once when it
    /// has already ended.
    pub fn set_watched(&self, job_id: &str, watched: bool) {
        let ended = {
            let mut state = self.inner.lock();
            let Some(job) = state.jobs.iter_mut().find(|job| job.view.id == job_id) else { return };
            job.watched = watched;
            (!watched && std::mem::take(&mut job.unreported)).then(|| job.view.clone())
        };
        if let (Some(view), Some(on_ended)) = (ended, &self.inner.on_ended) {
            let (tail, _) = read_log_tail(&self.log_path(job_id), (JOB_TAIL_CHARS as u64) * 4);
            on_ended(&view, &tail);
        }
    }

    /// Whether the chat still waits for a job (`isBlockingBackgroundJob`): one that runs and is not
    /// marked to stop once the chat settles, or one whose end is being told.
    pub fn has_blocking(&self, chat_id: &str) -> bool {
        let state = self.inner.lock();
        state.jobs.iter().any(|job| {
            job.view.chat_id == chat_id && (job.announcing || (job.running() && !job.view.stop_when_chat_settles))
        })
    }
}
