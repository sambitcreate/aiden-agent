//! The app's one workspace gate, as design apps and boards ask it.

use std::sync::Arc;

use aiden_design_canvas::app_server_b::launch_support::{
    AppMutationGate, CancelToken as AppCancelToken, GateAdmission,
};
use aiden_design_canvas::components::board_server_main::{BoardGateAdmission, BoardMutationGate};
use aiden_design_canvas::components::common::CancellationToken as BoardCancelToken;
use aiden_skills::workspace_gate::{WORKSPACE_CHANGED_DURING_PREPARATION, WorkspaceMutationGate};

/// `gate: workspaceMutationGate` (`design-canvas/main.ts:453`): the app's one gate.
#[derive(Clone)]
pub(super) struct DesignMutationGate(pub(super) Arc<WorkspaceMutationGate>);

impl BoardMutationGate for DesignMutationGate {
    fn admit(&self, workspace_id: &str) -> Option<BoardGateAdmission> {
        let admission = self.0.admit(workspace_id).ok()?;
        let signal = BoardCancelToken::new();
        let abort = signal.clone();
        admission.on_abort(move || abort.cancel());
        Some(BoardGateAdmission { signal, release: Box::new(move || admission.release()) })
    }
}

impl AppMutationGate for DesignMutationGate {
    fn admit(&self, workspace_id: &str) -> Result<GateAdmission, String> {
        let admission = self.0.admit(workspace_id).map_err(|refusal| refusal.to_string())?;
        let signal = AppCancelToken::new();
        let abort = signal.clone();
        admission.on_abort(move || abort.abort(Some(WORKSPACE_CHANGED_DURING_PREPARATION)));
        Ok(GateAdmission::new(signal, Box::new(move || admission.release())))
    }
}
