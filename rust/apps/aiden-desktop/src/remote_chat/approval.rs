//! The approval card of a chat on another computer.

use aiden_feature_approvals::{ApprovalsState, PendingApproval};
use aiden_peer::hosts::remote_stream_translator::RemoteRunApprovalPrompt;

/// The approvals that wait ([`aiden_feature_peers::remote_chat_view::answerable_approval`]) as the shared card takes them (`ChatApprovalCard` in
/// `remote-chat-view.tsx`): the first is on the card with its scopes and details. An approval that left the
/// run leaves the card without an answered line.
pub(super) fn present_remote_approvals(
    state: &mut ApprovalsState,
    answerable: Option<(&RemoteRunApprovalPrompt, usize)>,
) {
    let Some((first, waiting)) = answerable else {
        if state.pending.is_some() {
            *state = ApprovalsState::default();
        }
        return;
    };
    let mut pending = PendingApproval::new(&first.approval_id, &first.tool_name, &first.summary);
    pending.scopes = first.scopes.clone().unwrap_or_default();
    pending.can_allow = first.can_allow;
    pending.details.clone_from(&first.details);
    state.present(pending, waiting);
}

#[cfg(test)]
mod tests {
    use aiden_feature_approvals::Decision;
    use aiden_shared::tool_approval_scope::ToolApprovalScope;

    use super::*;

    /// `ChatApprovalCard` of `remote-chat-view.tsx:1112-1127`.
    #[test]
    fn the_card_has_what_the_other_computer_sent_and_starts_afresh_for_the_next_approval() {
        let asked = |id: &str| RemoteRunApprovalPrompt {
            approval_id: id.to_owned(),
            tool_call_id: "call-1".to_owned(),
            tool_name: "run_shell".to_owned(),
            summary: "Push the tag".to_owned(),
            details: Some(aiden_json::json!({ "kind": "note" })),
            reading: None,
            can_allow: true,
            scopes: Some(vec![ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Always]),
            source: None,
        };
        let mut state = ApprovalsState::default();
        present_remote_approvals(&mut state, Some((&asked("ap-1"), 2)));
        let card = state.pending.clone().expect("the first one is on the card");
        assert_eq!((card.approval_id.as_str(), state.pending_count), ("ap-1", 2));
        assert_eq!(card.remember_scopes(), [ToolApprovalScope::Chat, ToolApprovalScope::Always]);
        assert_eq!(card.details, Some(aiden_json::json!({ "kind": "note" })));

        assert!(state.reply.decide("ap-1", Decision::Allow, None).is_some());
        present_remote_approvals(&mut state, Some((&asked("ap-2"), 1)));
        assert_eq!(state.pending.as_ref().map(|next| next.approval_id.as_str()), Some("ap-2"));
        assert!(!state.reply.is_deciding());
        present_remote_approvals(&mut state, None);
        assert!(state.pending.is_none() && state.answered.is_none());
    }
}
