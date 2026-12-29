//! Giving unsaved canvas edits up.

use super::{DesignCanvasRuntime, DesignCanvasSyncEvent};

impl DesignCanvasRuntime {
    /// Explicitly discards refused canvas edits for `workspace_id` (`discardRefusedDesignCanvas`).
    pub fn discard_refused_design_canvas(&mut self, workspace_id: &str) {
        let ids: Vec<u64> =
            self.refused_workspaces.get(workspace_id).map(|s| s.iter().copied().collect()).unwrap_or_default();
        for sid in ids {
            self.release_closed_refusal_session(sid);
        }
    }

    /// Gives up every canvas's unsaved edits, open, closed or refused. Returns the workspaces whose
    /// refused edits went.
    pub fn discard_unsaved(&mut self) -> Vec<String> {
        let refused: Vec<String> = self.refused_workspaces.keys().cloned().collect();
        let dirty: Vec<u64> = self.guard_states.iter().filter(|(_, guard)| guard.dirty).map(|(id, _)| *id).collect();
        for sid in dirty {
            self.dispatch_session(sid, DesignCanvasSyncEvent::DiscardLocal);
            // A closed canvas takes no more edits, this one included: it is let go.
            if self.guard_states.get(&sid).is_some_and(|guard| guard.dirty) {
                self.release_closed_refusal_session(sid);
            }
        }
        self.reset_closed_refused();
        refused
    }

    /// Clears all stashed closed refused sessions.
    pub fn reset_closed_refused(&mut self) {
        let ids: Vec<u64> = self.closed_refused.values().map(|e| e.session_id).collect();
        self.closed_refused.clear();
        for sid in ids {
            self.release_closed_refusal_session(sid);
        }
        self.refused_workspaces.clear();
    }
}
