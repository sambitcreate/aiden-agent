//! `terminal_panel`: the terminals of a chat's workspace.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_chat_orchestration::app_tools::terminal_panel::{TerminalOutput, TerminalPanelPort, TerminalSession};
use aiden_json::Value;

use super::super::host::{Host, text};
use crate::app::App;
use crate::terminal::agent;

const NOT_PERMITTED: &str = "Workspace access does not permit opening a terminal.";

/// One workspace's terminals.
pub struct TerminalPort {
    pub host: Arc<Host>,
    pub workspace_id: String,
}

impl TerminalPort {
    /// Runs `task` on the window with the workspace's id.
    fn call<T: Send + 'static>(
        &self,
        task: impl FnOnce(&mut App, &str) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let workspace_id = self.workspace_id.clone();
        self.host.window.call(move |s| task(s, &workspace_id))
    }

    /// The folder a new shell may start in: the access and the folder can change during a reply.
    fn folder(&self) -> Result<PathBuf, String> {
        let workspace = self.host.workspace(&self.workspace_id)?.ok_or(NOT_PERMITTED)?;
        let folder = text(&workspace, "folderPath").ok_or(NOT_PERMITTED)?;
        if matches!(text(&workspace, "permission"), Some("none" | "read-only")) {
            return Err(NOT_PERMITTED.to_owned());
        }
        let folder = PathBuf::from(folder);
        crate::worktree_send::assert_workspace_admission(&workspace)?;
        match crate::workspace_folder::missing_folder_refusal(&Value::Object(workspace), &self.host.home) {
            Some(missing) => Err(missing),
            None => Ok(folder),
        }
    }
}

impl TerminalPanelPort for TerminalPort {
    fn list(&self) -> Result<Vec<TerminalSession>, String> {
        self.call(|s, workspace| Ok(s.terminal.sessions_in(workspace)))
    }

    fn open(&self) -> Result<TerminalSession, String> {
        let folder = self.folder()?;
        self.call(move |s, workspace| agent::open(s, workspace.to_owned(), folder))
    }

    fn read(&self, session_id: &str, max_chars: usize) -> Result<TerminalOutput, String> {
        let id = session_id.to_owned();
        self.call(move |s, workspace| s.terminal.read_session(workspace, &id, max_chars))
    }

    fn send(&self, session_id: &str, input: &str) -> Result<(), String> {
        let (id, input) = (session_id.to_owned(), input.to_owned());
        self.call(move |s, workspace| s.terminal.send_to_session(workspace, &id, &input))
    }

    fn close(&self, session_id: &str) -> Result<(), String> {
        let id = session_id.to_owned();
        self.call(move |s, workspace| crate::terminal::agent::close(s, workspace, &id))
    }
}
