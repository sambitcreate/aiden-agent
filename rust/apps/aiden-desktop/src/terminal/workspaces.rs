//! Which terminals the drawer shows, which stay out of sight, and how many may be open.
//!
//! On the way to another workspace the window lets go of the terminals the person opened
//! (`clearSessions` in `workspace-terminal-provider.tsx`), so they run on in the helper or end. It
//! does not know of those a chat opened: they stay the window's, and count towards its limit.

use aiden_skills::workspace_gate::WORKSPACE_CHANGING;
use aiden_terminal::{LocalPty, TerminalPhase, admit_terminal_session};

use super::{SpawnCtx, SplitDirection, TerminalState, panes};
use crate::app::App;

/// Whether a shell may run in the workspace now (`workspaceMutationGate.admit`, and `create` in
/// `workspace-terminal-provider.tsx`): not while its access or record is changing, for the change
/// has closed its terminals already, and not without access.
pub(super) fn admit_workspace(s: &App, workspace_id: &str) -> Result<(), String> {
    if s.workspace_is_changing(workspace_id) || s.workspace_changes.mutations.is_changing(Some(workspace_id)) {
        return Err(WORKSPACE_CHANGING.to_owned());
    }
    if s.workspace_permission_for(workspace_id) == "none" {
        return Err("Choose a folder workspace and enable workspace access before opening a terminal.".to_owned());
    }
    Ok(())
}

/// Whether one more shell may start in the workspace.
pub(super) fn admit_shell(s: &App, workspace_id: &str) -> Result<(), String> {
    admit_workspace(s, workspace_id)?;
    s.terminal.admit_session()
}

/// Shows the workspace's terminals, starting its first one. `false`, and a message, when as many
/// as may run are open already or the workspace takes none now.
pub(super) fn show_pane(s: &mut App, ctx: &SpawnCtx) -> bool {
    if let Err(error) = admit_workspace(s, &ctx.workspace_id) {
        s.toast_error_now(&error, None);
        return false;
    }
    s.terminal.enter_workspace(&ctx.workspace_id);
    // Shells still running out of sight come back first.
    drop(s.terminal.resume_detached(ctx).1);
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
    /// The window's terminals, whatever workspace they belong to.
    pub fn all_panes(&self) -> impl Iterator<Item = &LocalPty> {
        self.panes.iter().chain(&self.parked)
    }

    /// The window's running terminals. Shells left in the helper do not count
    /// (`MAX_SESSIONS_PER_WEB_CONTENTS`).
    pub(super) fn open_sessions(&self) -> usize {
        self.all_panes().filter(|pane| pane.phase() != TerminalPhase::Exited).count()
    }

    /// Whether one more shell may start beside the ones still running.
    fn admit_session(&self) -> Result<(), String> {
        admit_terminal_session(self.open_sessions())
    }

    /// Notes that a chat opened `pane`.
    pub(super) fn opened_by_chat(&mut self, pane: usize) {
        let open: Vec<usize> = self.all_panes().map(|pane| pane.id).collect();
        self.opened_by_chats.retain(|id| open.contains(id));
        self.opened_by_chats.insert(pane);
    }

    /// Takes the workspace's panes down. Those a chat opened are parked; the others' shells keep
    /// running if they can.
    pub(super) fn leave_workspace(&mut self) {
        let (kept, left): (Vec<_>, Vec<_>) =
            self.panes.drain(..).partition(|pane| self.opened_by_chats.contains(&pane.id));
        kept.iter().for_each(LocalPty::release_spare_memory);
        self.parked.extend(kept);
        self.hosting.detach(left);
        self.row_caches.take();
        self.drawn = panes::DrawnPanes::default();
        self.layout_ids.clear();
        self.split_direction = SplitDirection::Single;
        self.active_pane_id = None;
        self.context_menu = None;
        self.pending_close = None;
        self.close_check = None;
        self.workspace_id = None;
    }

    /// The panes shown next belong to this workspace, and its parked ones are among them.
    pub(super) fn enter_workspace(&mut self, workspace_id: &str) {
        if self.workspace_id.as_deref() == Some(workspace_id) {
            return;
        }
        self.leave_workspace();
        self.workspace_id = Some(workspace_id.to_owned());
        self.panes = self.parked.extract_if(.., |pane| pane.workspace_id == workspace_id).collect();
        self.active_pane_id = self.panes.first().map(|pane| pane.id);
        self.layout_ids = self.active_pane_id.into_iter().collect();
    }

    pub(super) fn has_parked(&self, workspace_id: &str) -> bool {
        self.parked.iter().any(|pane| pane.workspace_id == workspace_id)
    }

    /// Forgets parked terminals whose shell ended. One that is only out of reach can be come back to.
    pub(super) fn drop_ended_parked(&mut self) {
        let ended = self.parked.extract_if(.., |pane| pane.phase() == TerminalPhase::Exited);
        self.hosting.detach(ended);
    }
}
