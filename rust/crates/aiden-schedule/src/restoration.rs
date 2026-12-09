//! Workspace schedule restoration guard for destructive/permission mutations.
//!
//! 1:1 port of `main/services/workspace-schedule-restoration.ts`.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Handle passed to an operation inside [`with_workspace_schedule_restoration`].
#[derive(Clone)]
pub struct WorkspaceScheduleRestorationControl {
    restore_on_exit: Arc<AtomicBool>,
}

impl WorkspaceScheduleRestorationControl {
    /// Arm a final resume attempt after a mutation has persisted an enabled workspace.
    pub fn ensure_resumed_on_exit(&self) {
        self.restore_on_exit.store(true, Ordering::SeqCst);
    }

    /// The workspace mutation crossed its irreversible boundary; keep schedules paused.
    pub fn keep_paused(&self) {
        self.restore_on_exit.store(false, Ordering::SeqCst);
    }
}

/// Run `operation` while guaranteeing `resume` is called on exit unless `keep_paused()` was called.
/// A failure inside `resume` is passed to `on_resume_error` and never replaces `operation`'s error.
pub async fn with_workspace_schedule_restoration<T, E, ResumeFut, OpFut>(
    restore_on_exit: bool,
    resume: impl FnOnce() -> ResumeFut,
    on_resume_error: impl FnOnce(E),
    operation: impl FnOnce(WorkspaceScheduleRestorationControl) -> OpFut,
) -> Result<T, E>
where
    ResumeFut: Future<Output = Result<(), E>>,
    OpFut: Future<Output = Result<T, E>>,
{
    let flag = Arc::new(AtomicBool::new(restore_on_exit));
    let control = WorkspaceScheduleRestorationControl { restore_on_exit: Arc::clone(&flag) };
    let result = operation(control).await;
    if flag.load(Ordering::SeqCst)
        && let Err(err) = resume().await
    {
        on_resume_error(err);
    }
    result
}
