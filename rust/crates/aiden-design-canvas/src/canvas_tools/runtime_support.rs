//! Canonical canvas runtime re-exports for `canvas_tools`, `artifact_frames`,
//! `mock_home`, `styles_frames`, and `handlers`.
//!
//! All storage, view tracking, grants, lazy-claim, and written-page placement logic lives in
//! [`crate::canvas_store`].

pub use crate::canvas_store::grants::{DesignGrant, DesignGrantRegistry};
pub use crate::canvas_store::lazy_claim::{ClaimWithRoomInput, claim_with_room};
pub use crate::canvas_store::liveness::DesignLiveChats;
pub use crate::canvas_store::store::{
    BeforeWriteHook, BoxFuture, ChatCanvasesStoreBackend, ChatSaveOptions, ChatUpdateOptions,
    DESIGN_CANVAS_BACKUP_PENDING, DESIGN_CANVAS_LAYOUT_MARKER, DESIGN_CANVAS_UPDATED_CHANNEL, DesignCanvasSaveResult,
    DesignCanvasStore, DesignCanvasStoreError, DesignCanvasStoreOptions, DesignCanvasUpdated, DesignChatCanvasRead,
    DesignChatCanvasSave, DesignChatCanvases, DesignChatCanvasesOptions, MAX_DOCUMENT_BYTES, OnCommittedHook,
    SaveOptions, StoreWriteJsonFn, UpdateOptions, WorkspaceIdOfFn, is_workspace_artifact_workspace_id,
};
pub use crate::canvas_store::views::{
    DesignCanvasViews, DesignCanvasViewsOptions, DesignKeptView, DesignTurnPageResolver, DesignTurnPages,
    DesignTurnPagesOptions, design_turn_pages,
};
pub use crate::canvas_store::written_pages::{
    PendingEntries, PlaceWrittenPagesInput, PlaceWrittenPagesOutcome, WrittenAppRoute, place_written_pages_on_canvas,
};

/// Sentinel carried inside [`DesignCanvasStoreError::BeforeWrite`] when a mutator or `before_write`
/// fence aborts an update cleanly without writing or bumping the revision.
pub const UNCHANGED_UPDATE_MARKER: &str = "__aiden_canvas_tools_unchanged__";

/// Build a clean-abort error for [`DesignChatCanvases::update_try`].
pub fn unchanged_update_err() -> DesignCanvasStoreError {
    DesignCanvasStoreError::BeforeWrite(UNCHANGED_UPDATE_MARKER.to_owned())
}

/// True when `err` is the clean-abort sentinel from [`unchanged_update_err`].
pub fn is_unchanged_update_err(err: &DesignCanvasStoreError) -> bool {
    matches!(err, DesignCanvasStoreError::BeforeWrite(msg) if msg == UNCHANGED_UPDATE_MARKER)
}

pub use crate::app_server_b::handler::persisted_chat_workspace_id;
