//! What the canvas says when its latest changes are not saved: the save failed, or it does not end.

use aiden_ui::toast::ToastKind;

use crate::canvas_shell::design_canvas_state::DesignCanvasShell;
use crate::canvas_shell::design_canvas_sync::DesignCanvasStatus;

/// How long a save may take before the person hears that it is not done.
pub const LATE_SAVE_MS: u64 = 5_000;

/// What the person was told already.
#[derive(Debug, Default)]
pub(super) struct SaveNotice {
    failed: bool,
    /// When the save told to be late began.
    late: Option<u64>,
}

impl DesignCanvasShell {
    /// Says once that a save failed, and once that a save is late.
    pub(super) fn notice_save(&mut self) {
        let failed = self.sync.view().status == DesignCanvasStatus::Error;
        if failed && !self.save_notice.failed {
            let words = "The canvas couldn't save your latest changes.";
            self.push_toast(ToastKind::Error, words, Some("save-error"), None);
        }
        self.save_notice.failed = failed;

        let began = self.sync.save_began_ms().filter(|began| self.sync.now_ms >= began + LATE_SAVE_MS);
        if began.is_some() && self.save_notice.late != began {
            let words = "The canvas is still saving your latest changes. Keep Aiden open.";
            self.push_toast(ToastKind::Warning, words, Some("save-late"), None);
        }
        if began.is_none() && self.save_notice.late.is_some() {
            self.toasts.dismiss_named("save-late", self.sync.now_ms as f64);
        }
        self.save_notice.late = began;
    }

    /// When the save on its way is late, for a host that arms a wake.
    pub fn late_save_due_ms(&self) -> Option<u64> {
        self.sync.save_began_ms().filter(|_| self.save_notice.late.is_none()).map(|began| began + LATE_SAVE_MS)
    }
}
