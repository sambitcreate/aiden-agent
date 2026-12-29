//! The branch menu's Git changes: switching to a branch and creating one (`GitBranchPicker`'s
//! `checkout` and `create`). Git runs beside the window, with the window's Git controls held; its
//! answer lands on the window.

use std::path::Path;

use aiden_git::{GitError, GitService};
use rune::TextEdit;

use crate::app::App;

impl App {
    /// Checks out `branch` in the active workspace's repository.
    pub fn checkout_branch(&mut self, branch: &str) {
        let branch = branch.to_owned();
        self.change_branch(
            move |git, folder| git.checkout(folder, &branch, None),
            |s| s.environment_ui.branch_picker_open = false,
        );
    }

    /// Creates and checks out a new Git branch `name` in the active workspace's repository.
    pub fn create_and_checkout_branch(&mut self, name: &str) {
        let name = name.trim().to_owned();
        if name.is_empty() || self.environment_ui.git_probe.unborn {
            return;
        }
        self.change_branch(move |git, folder| git.create_branch(folder, &name, None), App::end_branch_picker);
    }

    /// Runs `change`, unless another Git change still runs. `changed` follows when it worked; a
    /// failure is a toast, and the picker stays open. Goes through the shared Git service, so the
    /// change drops the cached display reads.
    fn change_branch(
        &mut self,
        change: impl FnOnce(&GitService, &Path) -> Result<(), GitError> + Send + 'static,
        changed: fn(&mut App),
    ) {
        if self.environment_ui.git_busy {
            return;
        }
        let Some(folder) = self.active_environment_folder() else { return };
        let workspace_id = self.top_bar_workspace_entry().map(|ws| ws.id.clone());
        let git = crate::workspace_folder::shared_git_service(self);
        let started = self.run_apart(
            move || change(&git, &folder).map_err(|error| error.message),
            move |s, done| {
                s.environment_ui.git_busy = false;
                match done {
                    Ok(()) => changed(s),
                    Err(message) => s.toast_error_now(&message, None),
                }
                if let Some(workspace_id) = workspace_id {
                    s.git_changed(&workspace_id);
                }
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
