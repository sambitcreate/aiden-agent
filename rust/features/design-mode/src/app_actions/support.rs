//! Shared runtime support for `app_actions` controllers and Rune views, delegating all
//! stores and history primitives to canonical `canvas_core` and `frame_helpers` modules.

use aiden_ui::toast::{ToastId, ToastKind, ToastSpec};

use crate::app_actions::app_page_actions::PageActionKind;

pub use crate::canvas_core::canvas_history::{
    CANVAS_HISTORY_LIMIT, CanvasHistory, HistoryEntryId, HistoryStep, TakeInChange, record, redo, take_in, undo,
};
pub use crate::canvas_core::direction_chips::{
    AdoptChipOutcome, DesignAdoptRefusal as DirectionChipRefusal, ExploreChipOutcome, add_adopt_chip, add_explore_chip,
};
pub use crate::canvas_core::element_chip_store::{
    AddChipOutcome, CHIP_STORE_FULL_MESSAGE, ChipRoom, DesignChipCrop, DesignCropMime, DesignElementChipTicket,
    ElementChipStore, PeekedDesignChips,
};
pub use crate::frame_helpers::app_frame_feedback::{FrameFeedbackStore, PageActionWriteId};
pub use crate::frame_helpers::use_app_save_feedback::{APP_SAVE_WINDOW_MS, app_saved_toast_id};

/// Toast id for a locked direction's Adopt refusal (`design-adopt-locked:<frameId>`).
pub fn adopt_locked_toast_id(frame_id: &str) -> String {
    format!("design-adopt-locked:{frame_id}")
}

/// A toast action registered in [`NamedToastStack`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppToastAction {
    /// Adopt's Undo action bound to a specific canonical [`HistoryEntryId`].
    AdoptUndo { entry_id: HistoryEntryId },
    /// Trash's Undo action bound to the canvas snapshot token shown when the toast opened.
    TrashUndo { doc_token: u64 },
    /// Ask Aiden action from a copy/trash refusal (note built at click time from the latest doc).
    AskAiden { frame_id: String, action: PageActionKind },
    /// Generic custom action id.
    Custom(String),
}

/// Canonical named toast stack specialized for [`AppToastAction`], backed directly by
/// `aiden_ui::toast::ToastStack::replace` (no clock-advance hack).
pub type NamedToastStack = crate::frame_helpers::use_app_save_feedback::NamedToastStack<AppToastAction>;

/// Convenience helpers for [`NamedToastStack`].
pub trait AppToastStackExt {
    /// Pushes an error toast.
    fn error(&mut self, title: impl Into<String>, now_ms: f64) -> ToastId;

    /// Returns all currently live (non-dismissed) toast specs, newest first.
    fn live_toasts(&self) -> Vec<(ToastId, &ToastSpec)>;
}

impl AppToastStackExt for NamedToastStack {
    fn error(&mut self, title: impl Into<String>, now_ms: f64) -> ToastId {
        self.push_named(None, ToastKind::Error, title, None, now_ms)
    }

    fn live_toasts(&self) -> Vec<(ToastId, &ToastSpec)> {
        self.stack()
            .placements()
            .into_iter()
            .filter(|pl| !pl.removed)
            .filter_map(|pl| self.stack().spec(pl.id).map(|spec| (pl.id, spec)))
            .collect()
    }
}
