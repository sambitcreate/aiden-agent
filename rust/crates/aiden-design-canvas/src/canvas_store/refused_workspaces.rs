//! Cross-window tracker of workspaces with unpersisted refused Design canvas edits
//! (`main/services/design-canvas/refused-workspaces.ts`).
//!
//! Re-exports the canonical implementation from [`aiden_chats::application::design`] and provides
//! the process-wide singleton [`DESIGN_REFUSED_WORKSPACES`].

use std::sync::LazyLock;

pub use aiden_chats::application::design::{
    DesignRefusedWorkspaces, DesignRefusedWorkspacesPort, InvalidSaveSettlement, REFUSED_DESIGN_MOVE_ERROR,
};

/// Creates a new [`DesignRefusedWorkspaces`] tracker.
pub fn create_design_refused_workspaces() -> DesignRefusedWorkspaces {
    DesignRefusedWorkspaces::new()
}

/// Process-wide singleton tracker (`designRefusedWorkspaces`).
pub static DESIGN_REFUSED_WORKSPACES: LazyLock<DesignRefusedWorkspaces> = LazyLock::new(DesignRefusedWorkspaces::new);
