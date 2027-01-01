//! The branch menu's Git changes: switching to a branch and creating one (`GitBranchPicker`'s
//! `checkout` and `create`). Git runs beside the window, with the window's Git controls held; its
//! answer lands on the window.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_artifacts::types::WorkspaceArtifactPermission;
use aiden_config::PortableConfigStores;
use aiden_git::{CancelToken, GitError, GitService};
use rune::TextEdit;

use crate::app::App;
use crate::artifacts_ui::find_workspace_in_local;
use crate::environment_ui::operations::WorkspaceOperations;

/// The folder Git may change in a workspace as it is saved now (`resolve` in
/// workspace-environment-application-service.ts).
pub(crate) fn usable_folder(stores: &PortableConfigStores, workspace_id: &str) -> Result<PathBuf, String> {
    let (folder, permission) =
        find_workspace_in_local(stores, workspace_id).ok_or("This workspace no longer exists.")?;
    if permission == WorkspaceArtifactPermission::None {
        return Err("This workspace does not allow local file access.".to_owned());
    }
    folder.ok_or_else(|| "This workspace does not have a folder.".to_owned())
}

impl App {
    /// Checks out `branch` in the active workspace's repository.
    pub fn checkout_branch(&mut self, branch: &str) {
        let branch = branch.to_owned();
        self.change_branch(
            move |git, folder, cancel| git.checkout(folder, &branch, Some(cancel)),
            |s| s.environment_ui.branch_picker_open = false,
        );
    }

    /// Creates and checks out a new Git branch `name` in the active workspace's repository.
    pub fn create_and_checkout_branch(&mut self, name: &str) {
        let name = name.trim().to_owned();
        if name.is_empty() || self.environment_ui.git_probe.unborn {
            return;
        }
        self.change_branch(
            move |git, folder, cancel| git.create_branch(folder, &name, Some(cancel)),
            App::end_branch_picker,
        );
    }

    /// Runs `change`, unless another Git change still runs. `changed` follows when it worked; a
    /// failure is a toast, and the picker stays open. Goes through the shared Git service, so the
    /// change drops the cached display reads.
    fn change_branch(
        &mut self,
        change: impl FnOnce(&GitService, &Path, &CancelToken) -> Result<(), GitError> + Send + 'static,
        changed: fn(&mut App),
    ) {
        if self.environment_ui.git_busy {
            return;
        }
        let Some(workspace_id) = self.active_environment_workspace().map(|ws| ws.id.clone()) else { return };
        let git = crate::workspace_folder::shared_git_service(self);
        let (workspaces, stores) = (WorkspaceOperations::of(self), Arc::clone(&self.services.stores));
        let admitted = workspace_id.clone();
        let started = self.run_apart(
            move || {
                // Held until Git has ended: a change of the workspace waits for that.
                let (folder, admission) = workspaces.admit(&admitted, || usable_folder(&stores, &admitted))?;
                let cancel = CancelToken::new();
                let stopped = cancel.clone();
                admission.on_abort(move || stopped.cancel());
                if admission.aborted() {
                    cancel.cancel();
                }
                change(&git, &folder, &cancel).map_err(|error| error.message)
            },
            move |s, done| {
                s.environment_ui.git_busy = false;
                let still_open = s.active_environment_workspace().is_some_and(|ws| ws.id == workspace_id);
                match done {
                    // The picker of the workspace the person went to meanwhile is not this change's.
                    Ok(()) if still_open => changed(s),
                    Ok(()) => {}
                    Err(message) => s.toast_error_now(&message, None),
                }
                s.git_changed(&workspace_id);
                s.refresh_workspace_git_probe();
                s.sync();
            },
        );
        match started {
            Ok(()) => self.environment_ui.git_busy = true,
            Err(error) => self.toast_error_now(&error, None),
        }
        self.sync();
    }

    /// Closes the picker and forgets what was typed into it (`setOpen(false)` and `reset()`).
    pub(super) fn end_branch_picker(&mut self) {
        let ui = &mut self.environment_ui;
        ui.create_worktree_open = false;
        ui.create_branch_open = false;
        ui.branch_picker_open = false;
        ui.branch_picker_programmatic = false;
        ui.create_name_focused = false;
        ui.branch_search = TextEdit::new("");
        ui.new_branch_name = TextEdit::new("");
    }
}
