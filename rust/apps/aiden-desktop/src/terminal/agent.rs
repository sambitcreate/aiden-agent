//! What a chat's `terminal_panel` tool does to its workspace's terminals (`listOwnedForWorkspace`,
//! `create`, `snapshot`, `write` and `close` of `terminal.ts`).

use std::path::PathBuf;

use aiden_chat_orchestration::app_tools::terminal_panel::{TerminalOutput, TerminalSession};
use aiden_terminal::{LocalPty, TerminalPhase};

use super::{SplitDirection, TerminalState, spawn_ctx_in, workspaces};
use crate::app::App;
use crate::quick_view::active_workspace_info;

const NONE_OPEN: &str = "No open terminal session in this workspace.";
const NOT_HERE: &str = "Terminal session does not belong to this workspace.";

fn session_id(pane: &LocalPty) -> String {
    format!("terminal-{}", pane.id)
}

fn describe(pane: &LocalPty) -> TerminalSession {
    TerminalSession {
        id: session_id(pane),
        workspace_id: pane.workspace_id.clone(),
        cwd: pane.cwd.to_string_lossy().into_owned(),
        resolved_shell: pane.resolved_shell.clone(),
        foreground_command: pane.foreground_command(),
    }
}

/// Starts a shell in `cwd`. The person finds it as one more tab; the tab they use stays in front and
/// a closed drawer stays closed.
pub(crate) fn open(s: &mut App, workspace_id: String, cwd: PathBuf) -> Result<TerminalSession, String> {
    workspaces::admit_shell(s, &workspace_id)?;
    if active_workspace_info(s).is_some_and(|(id, ..)| id == workspace_id) {
        s.terminal.enter_workspace(&workspace_id);
    }
    let ctx = spawn_ctx_in(s, workspace_id, cwd);
    let terminal = &mut s.terminal;
    let mut pane = terminal.new_pane(&ctx, LocalPty::spawn_deferred);
    pane.ensure_started();
    if pane.phase() == TerminalPhase::Exited {
        return Err(format!("Could not start a terminal in {}.", pane.cwd.display()));
    }
    let session = describe(&pane);
    terminal.opened_by_chat(pane.id);
    if terminal.workspace_id.as_ref() != Some(&ctx.workspace_id) {
        terminal.parked.push(pane);
        return Ok(session);
    }
    if terminal.active_pane_id.is_none() {
        terminal.active_pane_id = Some(pane.id);
        terminal.layout_ids = vec![pane.id];
        terminal.split_direction = SplitDirection::Single;
    }
    terminal.panes.push(pane);
    Ok(session)
}

/// Ends a terminal and what runs in it. The question whether to close it goes with it.
pub(crate) fn close(s: &mut App, workspace_id: &str, id: &str) -> Result<(), String> {
    let pane = s.terminal.session(workspace_id, id)?.id;
    if s.terminal.pending_close.as_ref().is_some_and(|pending| pending.pane_id == pane) {
        s.terminal.close_dialog_state.close(&mut s.shell.layers);
    }
    s.terminal.parked.retain(|other| other.id != pane);
    drop(s.terminal.remove_pane(pane));
    Ok(())
}

impl TerminalState {
    fn running_in<'a>(&'a self, workspace_id: &str) -> impl Iterator<Item = &'a LocalPty> {
        let workspace_id = workspace_id.to_owned();
        self.all_panes().filter(move |pane| pane.workspace_id == workspace_id && pane.phase() != TerminalPhase::Exited)
    }

    /// The workspace's open terminals, oldest first.
    pub(crate) fn sessions_in(&self, workspace_id: &str) -> Vec<TerminalSession> {
        let mut panes: Vec<&LocalPty> = self.running_in(workspace_id).collect();
        panes.sort_by_key(|pane| pane.id);
        panes.into_iter().map(describe).collect()
    }

    fn session(&self, workspace_id: &str, id: &str) -> Result<&LocalPty, String> {
        let mut open = self.running_in(workspace_id).peekable();
        if open.peek().is_none() {
            return Err(NONE_OPEN.to_owned());
        }
        open.find(|pane| session_id(pane) == id).ok_or_else(|| NOT_HERE.to_owned())
    }

    /// The last `max_chars` characters a terminal shows.
    pub(crate) fn read_session(
        &self,
        workspace_id: &str,
        id: &str,
        max_chars: usize,
    ) -> Result<TerminalOutput, String> {
        let output = self.session(workspace_id, id)?.output_snapshot(max_chars);
        Ok(TerminalOutput { text: output.text, sequence: output.sequence, truncated: output.truncated })
    }

    /// Types `input` into a terminal.
    pub(crate) fn send_to_session(&mut self, workspace_id: &str, id: &str, input: &str) -> Result<(), String> {
        let pane = self.session(workspace_id, id)?.id;
        if let Some(pane) = self.panes.iter_mut().chain(&mut self.parked).find(|other| other.id == pane) {
            pane.write_input(input.as_bytes());
        }
        Ok(())
    }
}
