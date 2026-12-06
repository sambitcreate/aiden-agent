//! `ApprovalsHost`: the approval card's state and the decision it sends to the gate.

use aiden_composer_core::keys::ShortcutTarget;
use aiden_feature_approvals::{ApprovalReply, ApprovalsHost, ApprovalsState};

use crate::app::App;

impl ApprovalsHost for App {
    fn appearance(&self) -> Option<&aiden_theme::AppliedAppearance> {
        Some(&self.applied)
    }
    fn approvals(&self) -> &ApprovalsState {
        &self.approvals
    }
    fn approvals_mut(&mut self) -> &mut ApprovalsState {
        &mut self.approvals
    }
    fn send_decision(&mut self, reply: &ApprovalReply) {
        self.decide(reply);
    }
    fn shortcut_target(&self, focused: Option<&str>) -> ShortcutTarget {
        let message_box = focused.is_some_and(|f| f.ends_with(aiden_feature_composer::COMPOSER_INPUT_KEY));
        ShortcutTarget {
            reserved_surface: false,
            editable: message_box || crate::commands::is_text_field(focused),
            message_box,
            overlay_open: aiden_feature_composer::ComposerHost::overlay_open(self),
        }
    }
    fn message_drafts(&self) -> Vec<String> {
        vec![self.composer.edit.text.clone()]
    }
}
