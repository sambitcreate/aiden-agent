//! The slot a run holds while it runs.

use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;

use super::{IsCurrent, ScheduleServiceCore};
use crate::types::{ScheduledTask, ScheduledTaskInput};

/// TS `RunningTask`: the run slot a dispatch reserves before its task lookup.
pub(super) struct RunningTask {
    pub(super) cancel_requested: AtomicBool,
    /// An edit that leaves the task on is what cancels the run.
    pub(super) edited: AtomicBool,
    pub(super) automatic: bool,
    pub(super) execution_started: AtomicBool,
    /// An automatic dispatch's owner (`options.isCurrent`).
    pub(super) owner: Option<IsCurrent>,
    pub(super) workspace_id: std::sync::Mutex<Option<String>>,
    pub(super) workspace_ready: watch::Sender<bool>,
    pub(super) done: watch::Sender<bool>,
}

impl RunningTask {
    pub(super) fn new(automatic_owner: Option<IsCurrent>) -> Self {
        Self {
            cancel_requested: AtomicBool::new(false),
            edited: AtomicBool::new(false),
            automatic: automatic_owner.is_some(),
            execution_started: AtomicBool::new(false),
            owner: automatic_owner,
            workspace_id: std::sync::Mutex::new(None),
            workspace_ready: watch::channel(false).0,
            done: watch::channel(false).0,
        }
    }

    /// TS `state.isCurrent`: `!cancelRequested && (!automatic || options.isCurrent())`.
    pub(super) fn is_current(&self) -> bool {
        !self.cancel_requested.load(Ordering::SeqCst) && self.owner.as_ref().is_none_or(|owner| owner())
    }

    pub(super) async fn settled(&self) {
        let mut done = self.done.subscribe();
        drop(done.wait_for(|done| *done).await);
    }

    /// Awaits `run`, passing on a cancel that came before the execution had listed the run: whoever
    /// cancels sets `cancel_requested` and then looks for the listed run, the run lists itself when
    /// it is polled, and the flag is read after that, so one of the two sees the other. `cancel`
    /// says whether it found the run. Losing the slot otherwise is no cancel: a one-time routine
    /// gives its job up before it runs.
    pub(super) async fn passing_cancel_on<T>(&self, run: impl Future<Output = T>, cancel: impl Fn() -> bool) -> T {
        let mut run = std::pin::pin!(run);
        let mut passed_on = false;
        std::future::poll_fn(|context| {
            let polled = run.as_mut().poll(context);
            if polled.is_pending() && !passed_on && self.cancel_requested.load(Ordering::SeqCst) {
                passed_on = cancel();
            }
            polled
        })
        .await
    }

    pub(super) async fn workspace_resolved(&self) {
        let mut ready = self.workspace_ready.subscribe();
        drop(ready.wait_for(|ready| *ready).await);
    }
}

/// Whether `after` is `before` with nothing changed but what a run writes on its own task. The first
/// chat of a task is such a change, a switch to another chat is not.
pub(super) fn differs_only_by_its_run(before: &ScheduledTask, after: &ScheduledTask) -> bool {
    let as_before = ScheduledTask {
        next_run_at: before.next_run_at,
        last_run_at: before.last_run_at,
        last_result: before.last_result,
        last_error: before.last_error.clone(),
        pending_routine_fires: before.pending_routine_fires.clone(),
        chat_id: before.chat_id.as_ref().and(after.chat_id.clone()),
        updated_at: before.updated_at,
        ..after.clone()
    };
    as_before == *before
}

impl ScheduleServiceCore {
    /// Tells the task's run that `edit` is about to cancel it. An edit that turns the task off counts
    /// as a pause.
    pub(super) fn note_edit(&self, task_id: &str, edit: &ScheduledTaskInput) {
        if edit.enabled != Some(false)
            && let Some(run) = self.st().running.get(task_id)
        {
            run.edited.store(true, Ordering::SeqCst);
        }
    }

    /// Whether the task's run is cancelled because the task was edited, not because it should stop.
    pub fn is_being_edited(&self, task_id: &str) -> bool {
        self.st().running.get(task_id).is_some_and(|run| run.edited.load(Ordering::SeqCst))
    }
}
