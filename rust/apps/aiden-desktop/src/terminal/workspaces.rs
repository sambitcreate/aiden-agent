//! Each workspace's terminals. The drawer shows the workspace the person is in; the others' shells
//! run on, and are there again on the way back (`workspace-terminal-provider.tsx`).

use aiden_terminal::sessions::WORKSPACE_EXIT_TIMEOUT;
use aiden_terminal::{LocalPty, TerminalPhase, admit_terminal_session};
use rune::Tx;

use super::{DrawerPhase, SpawnCtx, SplitDirection, TerminalPlacement, TerminalState, panes};
use crate::app::App;
use crate::quick_view::active_workspace_info;

/// The quit step (`terminalService.shutdown()`): every shell is hung up as closing its window does,
/// and one that ignores that is killed before the app goes.
pub(crate) fn shutdown(s: &mut App) -> Option<aiden_kernel::TeardownWork> {
    let panes = std::mem::take(&mut s.terminal.panes);
    let parked = std::mem::take(&mut s.terminal.parked);
    let sessions = s.terminal.sessions.clone();
    Some(Box::new(move || {
        drop((panes, parked));
        if !sessions.wait_for_exits(WORKSPACE_EXIT_TIMEOUT) {
            eprintln!("aiden: a terminal did not close before Aiden quit");
        }
    }))
}

/// Closes the drawer when the person went to another workspace, and keeps the terminals it showed.
pub(super) fn follow(s: &mut App, tx: &mut Tx) -> bool {
    s.terminal.parked.retain(|pane| pane.phase() != TerminalPhase::Exited);
    if s.terminal.workspace_id.is_none() {
        return false;
    }
    let Some((workspace_id, ..)) = active_workspace_info(s) else { return false };
    if !s.terminal.reset_if_workspace_changed(&workspace_id) {
        return false;
    }
    if s.terminal.is_visible() {
        s.terminal.hovered_link = None;
        s.terminal.find.close();
        s.terminal.phase = DrawerPhase::Closed;
        if s.terminal.placement == TerminalPlacement::Side {
            s.close_environment_terminal_tab(tx);
        }
    }
    true
}

/// Shows the workspace's terminals, starting its first one. `false`, and a message, when as many
/// as may run are open already.
pub(super) fn show_pane(s: &mut App, ctx: &SpawnCtx) -> bool {
    s.terminal.reset_if_workspace_changed(&ctx.workspace_id);
    if s.terminal.panes.is_empty()
        && let Err(error) = s.terminal.admit_session()
    {
        s.toast_error_now(&error, None);
        return false;
    }
    s.terminal.ensure_pane(ctx);
    true
}

impl TerminalState {
    /// Every open terminal, whatever workspace it belongs to.
    pub fn all_panes(&self) -> impl Iterator<Item = &LocalPty> {
        self.panes.iter().chain(&self.parked)
    }

    /// `closeWorkspaceTerminals(id)`: a deleted workspace's shells end with it.
    pub fn close_workspace(&mut self, workspace_id: &str) {
        if self.workspace_id.as_deref() == Some(workspace_id) {
            self.panes.clear();
            self.reset_if_workspace_changed("");
            self.workspace_id = None;
        }
        self.parked.retain(|pane| pane.workspace_id != workspace_id);
    }

    /// `closeForWorkspaceAndWait(id)`: ends the workspace's shells and waits for them, refusing
    /// while one is still exiting or left a job behind.
    pub fn close_workspace_and_wait(&mut self, workspace_id: &str) -> Result<(), String> {
        self.close_workspace(workspace_id);
        self.sessions.wait_for_workspace(workspace_id, WORKSPACE_EXIT_TIMEOUT)
    }

    /// Whether one more shell may start beside the running ones, those of other workspaces included.
    pub(super) fn admit_session(&self) -> Result<(), String> {
        let running = |pane: &&LocalPty| pane.phase() != TerminalPhase::Exited;
        admit_terminal_session(self.all_panes().filter(running).count())
    }

    /// Shows `workspace_id`'s terminals in place of another workspace's. Returns whether it did.
    pub(super) fn reset_if_workspace_changed(&mut self, workspace_id: &str) -> bool {
        if self.workspace_id.as_deref() == Some(workspace_id) {
            return false;
        }
        let left = std::mem::take(&mut self.panes);
        left.iter().for_each(LocalPty::release_spare_memory);
        self.parked.extend(left);
        self.panes = self.parked.extract_if(.., |pane| pane.workspace_id == workspace_id).collect();
        self.row_caches.take();
        self.drawn = panes::DrawnPanes::default();
        self.active_pane_id = self.panes.first().map(|pane| pane.id);
        self.layout_ids = self.active_pane_id.into_iter().collect();
        self.split_direction = SplitDirection::Single;
        self.context_menu = None;
        self.pending_close = None;
        self.workspace_id = Some(workspace_id.to_owned());
        true
    }
}
