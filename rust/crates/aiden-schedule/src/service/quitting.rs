//! What quitting does to the scheduler: nothing new starts, what is under way is recorded.

use super::*;

impl ScheduleServiceCore {
    /// Quitting: no run starts any more, for good. A run `ends_by_itself` names (its reply is being
    /// stopped by the quit) goes on to record how it ended; every other run is cancelled.
    pub fn stop_starting_runs(&self, ends_by_itself: impl Fn(&str) -> bool) {
        let cancelled: Vec<String> = {
            let mut st = self.st();
            st.quitting = true;
            let ending = st.running.iter().filter(|(task_id, _)| !ends_by_itself(task_id));
            ending
                .map(|(task_id, run)| {
                    run.cancel_requested.store(true, Ordering::SeqCst);
                    task_id.clone()
                })
                .collect()
        };
        self.wall_clock_lock().timer.stop();
        lock_std(&self.missed_runs).clear();
        for task_id in cancelled {
            self.execution.cancel(&task_id);
        }
    }

    /// Waits for the runs under way to end, without stopping any.
    pub async fn runs_settled(&self) {
        let running: Vec<Arc<RunningTask>> = self.st().running.values().map(Arc::clone).collect();
        for run in running {
            run.settled().await;
        }
    }

    /// TS `stopAndSettle()`: stop, then wait (at most five seconds) for the cancelled runs.
    pub async fn stop_and_settle(&self) {
        self.stop_now();
        if tokio::time::timeout(STOP_SETTLE_TIMEOUT, self.cancel_and_settle(None)).await.is_err() {
            let left = self.st().running.len();
            self.events.warn(&format!("Timed out waiting for {left} scheduled task run(s) during shutdown."));
        }
    }
}
