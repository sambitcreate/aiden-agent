//! What a saved page asks for that takes a while: its refresh, its approval and its buttons. Each
//! runs beside the window (`workspaces:artifacts:refresh`, `:approve` and `:run` are asynchronous in
//! main/handlers/workspace-artifacts.ts), and its answer changes the screen only while its workspace
//! is still open.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use aiden_agent_core::CancelSignal;
use aiden_artifacts::handlers::WorkspaceArtifactRun;
use aiden_artifacts::runner::WorkspaceArtifactRunContext;
use aiden_feature_transcript::artifacts_panel::{
    ActionSaid, ArtifactAction, artifact_action_ended, artifact_refresh_ended, artifacts_panel_sync,
};
use aiden_skills::workspace_gate::WORKSPACE_CHANGING;

use super::{DESKTOP_OWNER, DesktopArtifacts, on_own_runtime, strip_ipc};
use crate::app::App;
use crate::environment_ui::operations::WorkspaceOperations;

/// What a page's commands need before they start (`runInWorkspace` in main/handlers/index.ts). They
/// end with the window, whose document owns them in main (`rendererDocumentOwner`), and when their
/// workspace changes.
#[derive(Default)]
pub(super) struct PageAdmissions {
    window_gone: CancelSignal,
    workspaces: OnceLock<WorkspaceOperations>,
}

impl PageAdmissions {
    /// A run in `workspace_id`, with what `context` reads once it is admitted.
    pub fn admit(
        &self,
        workspace_id: &str,
        context: impl FnOnce() -> Result<WorkspaceArtifactRunContext, String>,
    ) -> Result<WorkspaceArtifactRun, String> {
        let workspaces = self.workspaces.get().ok_or(WORKSPACE_CHANGING)?;
        let (context, admission) = workspaces.admit(workspace_id, context)?;
        let signal = self.window_gone.child();
        let stopped = signal.clone();
        admission.on_abort(move || stopped.cancel());
        if admission.aborted() {
            signal.cancel();
        }
        Ok(WorkspaceArtifactRun { context, signal, held: Box::new(admission) })
    }
}

/// The commands pages run for the window.
#[derive(Default)]
pub(super) struct PageWork {
    pub admissions: Arc<PageAdmissions>,
    running: Mutex<usize>,
    ended: Condvar,
    /// What was changed on pages and is not on disk yet.
    states: Mutex<VecDeque<PageState>>,
    /// Held while those are written.
    writing: Mutex<()>,
}

/// The workspace, page and revision, and what the page shows.
type PageState = (String, String, u64, serde_json::Value);

impl PageWork {
    fn run<T>(&self, work: impl FnOnce() -> T) -> T {
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        let _running = Running(self);
        work()
    }
}

/// Counts one piece of work until it ends, however it ends.
struct Running<'a>(&'a PageWork);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        *self.0.running.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.ended.notify_all();
    }
}

impl DesktopArtifacts {
    /// Where pages' commands count as work of their workspace. None runs before this is known.
    pub(crate) fn set_workspace_operations(&self, workspaces: WorkspaceOperations) {
        self.page_work.admissions.workspaces.set(workspaces).ok();
    }

    fn refresh_page(&self, workspace_id: &str, artifact_id: &str) -> Result<(), String> {
        self.page_work.run(|| on_own_runtime(self.handlers.refresh(DESKTOP_OWNER, workspace_id, artifact_id))).map(drop)
    }

    fn approve_page(&self, workspace_id: &str, artifact_id: &str, digest: &str) -> Result<(), String> {
        self.page_work.run(|| on_own_runtime(self.handlers.approve(workspace_id, artifact_id, digest))).map(drop)
    }

    /// What the button's command said.
    fn run_page_action(&self, action: &ArtifactAction) -> Result<ActionSaid, String> {
        let ArtifactAction { workspace_id, artifact_id, name, args, digest, .. } = action;
        let run = self.handlers.run(DESKTOP_OWNER, workspace_id, artifact_id, name, args, digest);
        let result = self.page_work.run(|| on_own_runtime(run))?;
        Ok(ActionSaid { ok: result.ok, output: result.output })
    }

    /// Writes the states of pages that wait, in the order they were left.
    fn write_page_states(&self) {
        let _one_after_another = self.page_work.writing.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let next = self.page_work.states.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
            let Some((workspace, page, revision, state)) = next else { return };
            // State is a convenience: the page still works, it just reopens as it was.
            drop(on_own_runtime(self.handlers.save_state(&workspace, &page, revision, &state)));
        }
    }

    /// Quitting: stops the commands pages still run, and waits a moment for them to end. What was
    /// changed on a page is written first.
    pub(crate) fn stop_page_work(&self, budget: Duration) {
        self.page_work.admissions.window_gone.cancel();
        self.write_page_states();
        let running = self.page_work.running.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.page_work.ended.wait_timeout_while(running, budget, |running| *running > 0));
    }
}

impl App {
    pub(super) fn save_page_state(&mut self, page: PageState) {
        let artifacts = Arc::clone(&self.services.artifacts);
        artifacts.page_work.states.lock().unwrap_or_else(PoisonError::into_inner).push_back(page);
        let writer = Arc::clone(&artifacts);
        let started = self.run_apart(
            move || {
                writer.write_page_states();
                Ok(())
            },
            |_, _: Result<(), String>| {},
        );
        if started.is_err() {
            artifacts.write_page_states();
        }
    }

    /// Reads the list again after a page's own work changed it.
    fn reload_artifacts_of(&mut self, workspace_id: &str) {
        if self.composer_snap.active_workspace_id.as_deref() == Some(workspace_id) {
            self.read_artifacts(workspace_id);
            artifacts_panel_sync(self);
        }
    }

    pub(super) fn start_artifact_refresh(&mut self, workspace_id: &str, artifact_id: &str) {
        let artifacts = Arc::clone(&self.services.artifacts);
        let (workspace, page) = (workspace_id.to_owned(), artifact_id.to_owned());
        self.artifacts_ui.work.refresh_started(workspace_id, artifact_id);
        let started = self.run_apart(
            {
                let (workspace, page) = (workspace.clone(), page.clone());
                move || artifacts.refresh_page(&workspace, &page)
            },
            move |s, result| {
                artifact_refresh_ended(s, &workspace, &page, result);
                s.reload_artifacts_of(&workspace);
            },
        );
        if let Err(error) = started {
            artifact_refresh_ended(self, workspace_id, artifact_id, Err(error));
        }
    }

    pub(super) fn start_artifact_approval(&mut self, workspace_id: &str, artifact_id: &str, digest: &str) {
        if self.artifacts_ui.work.approving(artifact_id) {
            return;
        }
        let artifacts = Arc::clone(&self.services.artifacts);
        let (workspace, page, digest) = (workspace_id.to_owned(), artifact_id.to_owned(), digest.to_owned());
        self.artifacts_ui.work.approval_started(artifact_id);
        let started = self.run_apart(
            {
                let (workspace, page) = (workspace.clone(), page.clone());
                move || artifacts.approve_page(&workspace, &page, &digest)
            },
            move |s, result| {
                s.artifacts_ui.work.approval_ended(&page);
                if let Err(error) = result {
                    s.toast_error_now(strip_ipc(&error), None);
                }
                s.reload_artifacts_of(&workspace);
            },
        );
        if let Err(error) = started {
            self.artifacts_ui.work.approval_ended(artifact_id);
            self.toast_error_now(&error, None);
        }
    }

    pub(super) fn start_artifact_action(&mut self, action: &ArtifactAction) {
        let artifacts = Arc::clone(&self.services.artifacts);
        let action = action.clone();
        let started = self.run_apart(
            move || artifacts.run_page_action(&action),
            |s, said| {
                artifact_action_ended(s, said);
                s.sync();
            },
        );
        if let Err(error) = started {
            artifact_action_ended(self, Err(error));
        }
    }
}
