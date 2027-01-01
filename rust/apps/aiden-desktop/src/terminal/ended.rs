//! Tabs whose shell is gone.

use aiden_terminal::pty::TerminalPhase;

use super::{LocalPty, SplitDirection, TerminalState};
use crate::app::App;

impl TerminalState {
    /// Takes a pane out of the drawer. Another tab takes its place: one beside it, if there is
    /// one, or else the first.
    pub(super) fn remove_pane(&mut self, pane_id: usize) -> Option<LocalPty> {
        let at = self.panes.iter().position(|pane| pane.id == pane_id)?;
        let pane = self.panes.remove(at);
        self.layout_ids.retain(|&id| id != pane_id);
        if self.active_pane_id == Some(pane_id) {
            let beside = self.visible_pane_ids().first().copied();
            self.active_pane_id = beside.or_else(|| self.panes.first().map(|pane| pane.id));
        }
        if self.layout_ids.is_empty()
            && let Some(active) = self.active_pane_id
        {
            self.layout_ids = vec![active];
            self.split_direction = SplitDirection::Single;
        }
        if self.context_menu.is_some_and(|menu| menu.pane_id == pane_id) {
            self.context_menu = None;
        }
        if self.pending_close.as_ref().is_some_and(|pending| pending.pane_id == pane_id) {
            self.pending_close = None;
        }
        self.close_check.take_if(|(id, _)| *id == pane_id);
        Some(pane)
    }
}

/// Takes the tabs of ended shells away (`removeExited`), which have saved their last output by
/// then, and says why where a shell did not simply end. Returns whether there were any.
pub(super) fn remove(s: &mut App) -> bool {
    let ended: Vec<usize> =
        s.terminal.panes.iter().filter(|pane| pane.phase() == TerminalPhase::Exited).map(|pane| pane.id).collect();
    let mut failures: Vec<String> = Vec::new();
    for id in &ended {
        if s.terminal.pending_close.as_ref().is_some_and(|pending| pending.pane_id == *id) {
            s.terminal.close_dialog_state.close(&mut s.shell.layers);
        }
        let Some(pane) = s.terminal.remove_pane(*id) else { continue };
        failures.extend(pane.failure().filter(|why| !failures.contains(why)));
        // One that is only out of reach can be come back to.
        s.terminal.hosting.detach([pane]);
    }
    for why in failures {
        s.toast_error_now(&why, None);
    }
    !ended.is_empty()
}
