//! Review comments in the composer's draft (`composer.tsx` `receiveReviewComment`,
//! `removeReviewComment`).

use aiden_composer_core::review_comments::{ReviewComment, add_review_comment};

use crate::ComposerState;
use crate::grab::GrabReceipt;

/// `receiveReviewComment`: adds a comment to the next message. `available` is whether the message
/// box takes anything now. The keyboard stays where the comment was written.
pub fn receive_review_comment(state: &mut ComposerState, comment: ReviewComment, available: bool) -> GrabReceipt {
    if !available || state.sending {
        return GrabReceipt { delivered: false, status: None, toast: None, focus: false };
    }
    let added = format!("Added review comment for {} {}.", comment.file_name(), comment.range_label);
    let (status, toast) = match add_review_comment(&mut state.chips.review_comments, comment) {
        Ok(()) => {
            state.client_send_blocked_reason = None;
            (added, None)
        }
        Err(refusal) => (refusal.message(), Some(refusal.message())),
    };
    state.grabbed_status = Some(status.clone());
    GrabReceipt { delivered: true, status: Some(status), toast, focus: false }
}

/// `removeReviewComment`.
pub fn remove_review_comment(state: &mut ComposerState, id: &str) -> bool {
    let Some(index) = state.chips.review_comments.iter().position(|comment| comment.id == id) else {
        return false;
    };
    let removed = state.chips.review_comments.remove(index);
    state.client_send_blocked_reason = None;
    state.grabbed_status = Some(format!("Removed review comment for {} {}.", removed.file_name(), removed.range_label));
    true
}
