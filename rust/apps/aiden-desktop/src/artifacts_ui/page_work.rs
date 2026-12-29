//! What a saved page asks for that takes a while: its refresh, its approval and its buttons. Each
//! runs beside the window (`workspaces:artifacts:refresh`, `:approve` and `:run` are asynchronous in
//! main/handlers/workspace-artifacts.ts), and its answer changes the screen only while its workspace
//! is still open.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use aiden_agent_core::CancelSignal;
use aiden_feature_transcript::artifacts_panel::{
    ArtifactAction, artifact_action_ended, artifact_refresh_ended, artifacts_panel_sync,
};

use super::{DESKTOP_OWNER, DesktopArtifacts, on_own_runtime, strip_ipc};
use crate::app::App;

/// The commands pages run for the window. They end with it: in main the window's document owns them
/// (`rendererDocumentOwner`).
#[derive(Default)]
pub(super) struct PageWork {
    pub window_gone: CancelSignal,
    running: Mutex<usize>,
    ended: Condvar,
}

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
    fn refresh_page(&self, workspace_id: &str, artifact_id: &str) -> Result<(), String> {
        self.page_work.run(|| on_own_runtime(self.handlers.refresh(DESKTOP_OWNER, workspace_id, artifact_id))).map(drop)
    }

    fn approve_page(&self, workspace_id: &str, artifact_id: &str, digest: &str) -> Result<(), String> {
        self.page_work.run(|| on_own_runtime(self.handlers.approve(workspace_id, artifact_id, digest))).map(drop)
    }

    /// What the button's command said; a command that failed is an error with its output.
    fn run_page_action(&self, action: &ArtifactAction) -> Result<Option<String>, String> {
        let ArtifactAction { workspace_id, artifact_id, name, label, args, digest } = action;
        let run = self.handlers.run(DESKTOP_OWNER, workspace_id, artifact_id, name, args, digest);
        let result = self.page_work.run(|| on_own_runtime(run))?;
        match (result.ok, result.output) {
            (true, output) => Ok(Some(output)),
            (false, output) if output.is_empty() => Err(format!("{label} failed")),
            (false, output) => Err(format!("{label} failed: {output}")),
        }
    }

    /// Quitting: stops the commands pages still run, and waits a moment for them to end.
    pub(crate) fn stop_page_work(&self, budget: Duration) {
        self.page_work.window_gone.cancel();
        let running = self.page_work.running.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.page_work.ended.wait_timeout_while(running, budget, |running| *running > 0));
    }
}

impl App {
    /// `workspaces:artifacts:list` for a workspace whose pages changed, unless another one is open.
    fn reload_artifacts_of(&mut self, workspace_id: &str) {
        if self.composer_snap.active_workspace_id.as_deref() == Some(workspace_id) {
            let pages = self.services.artifacts.list_sync(workspace_id);
            self.artifacts_tab.apply_list_result(workspace_id, pages);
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
