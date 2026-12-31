//! What the activity lists of the open chat do with the workspace files they name
//! (`environment-panel.tsx` `openFile` and `revealFile`): the main chat's, and a helper's.

use std::path::PathBuf;

use aiden_core::{OpenRequest, Platform};
use aiden_remote_host::workspace_files::resolve_workspace_file_for_reveal;
use aiden_shell::host::TopBarToolTab;
use aiden_ui::components::file_actions::{FileAction, FileActionsOffer};
use aiden_ui::toast::ToastKind;
use rune::Tx;

use crate::app::App;

impl App {
    /// Files opens a file of this computer's workspace, and only a workspace with a folder can
    /// show one. A chat on a paired computer names files of that computer: it offers neither.
    pub(crate) fn offered_activity_file_actions(&self) -> FileActionsOffer {
        let local = !crate::remote_chat::active(self);
        FileActionsOffer {
            open: local,
            reveal: local && self.active_environment_folder().is_some(),
            mac: self.env.platform == Platform::MacOs,
        }
    }

    pub(crate) fn run_activity_file_action(&mut self, action: FileAction, path: &str, tx: &mut Tx) {
        match action {
            FileAction::Open => {
                self.show_environment_tools(TopBarToolTab::Files, None, None, tx);
                self.reveal_workspace_path(path, tx);
            }
            FileAction::Reveal => {
                let shown = self
                    .activity_file_in_workspace(path)
                    .and_then(|file| self.env.opener.open(OpenRequest::Reveal(file)));
                if let Err(reason) = shown {
                    let reason = reason.trim();
                    let fallback = "This file could not be revealed in its folder.";
                    self.toast_now(ToastKind::Info, if reason.is_empty() { fallback } else { reason }, None);
                }
            }
        }
    }

    /// The real path of `path` in the workspace on screen, which must allow access to its files
    /// (`workspace-environment-application-service.ts:47`).
    fn activity_file_in_workspace(&self, path: &str) -> Result<PathBuf, String> {
        let workspace = self.active_environment_workspace().ok_or("This workspace does not have a folder.")?;
        if self.workspace_permission_for(&workspace.id) == "none" {
            return Err(format!("{} does not allow local file access.", workspace.name));
        }
        let folder = PathBuf::from(workspace.folder_path.as_deref().unwrap_or_default());
        resolve_workspace_file_for_reveal(&folder, path).map_err(|error| error.message)
    }
}
