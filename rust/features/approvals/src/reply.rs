//! The reply state machine: Idle → Deciding → (answered | Failed → Deciding again).

use aiden_approvals::card_model::ApprovalStatus;
use aiden_shared::tool_approval_scope::ToolApprovalScope;

/// Allow or deny.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Allow (once, or with a remembered scope).
    Allow,
    /// Deny.
    Deny,
}

/// One reply sent to the gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalReply {
    /// The approval answered.
    pub approval_id: String,
    /// The decision.
    pub decision: Decision,
    /// A remembered scope (`None` is once).
    pub scope: Option<ToolApprovalScope>,
}

/// Where the reply stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ReplyState {
    /// Nothing sent for the approval on the card.
    #[default]
    Idle,
    /// A reply is on its way; the card's buttons are disabled.
    Deciding(ApprovalReply),
    /// The last reply failed; the card shows the error and can be answered again.
    Failed {
        /// The approval.
        approval_id: String,
        /// What went wrong.
        error: String,
    },
}

/// The reply state machine for the card in one chat footer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplyMachine {
    state: ReplyState,
}

impl ReplyMachine {
    /// The current state.
    pub fn state(&self) -> &ReplyState {
        &self.state
    }

    /// A reply is in flight.
    pub fn is_deciding(&self) -> bool {
        matches!(self.state, ReplyState::Deciding(_))
    }

    /// The error of the last failed reply for `approval_id`.
    pub fn error_for(&self, approval_id: &str) -> Option<&str> {
        match &self.state {
            ReplyState::Failed { approval_id: id, error } if id == approval_id => Some(error),
            _ => None,
        }
    }

    /// Starts a reply. Returns it when accepted; a second decision while one is in flight is
    /// ignored, so a double click or a key held through the click never answers twice.
    pub fn decide(
        &mut self,
        approval_id: &str,
        decision: Decision,
        scope: Option<ToolApprovalScope>,
    ) -> Option<ApprovalReply> {
        if self.is_deciding() {
            return None;
        }
        let reply = ApprovalReply { approval_id: approval_id.to_owned(), decision, scope };
        self.state = ReplyState::Deciding(reply.clone());
        Some(reply)
    }

    /// Settles the reply in flight for `approval_id`: the answered status on success.
    pub fn settle(&mut self, approval_id: &str, result: Result<(), String>) -> Option<ApprovalStatus> {
        let ReplyState::Deciding(reply) = &self.state else { return None };
        if reply.approval_id != approval_id {
            return None;
        }
        let status = match (reply.decision, reply.scope) {
            (Decision::Deny, _) => ApprovalStatus::Deny,
            (Decision::Allow, scope) => ApprovalStatus::Allow {
                scope: match scope {
                    None | Some(ToolApprovalScope::Once) => None,
                    Some(ToolApprovalScope::Chat) => Some("chat"),
                    Some(ToolApprovalScope::Workspace) => Some("workspace"),
                    Some(ToolApprovalScope::Always) => Some("always"),
                },
                workspace_always: matches!(scope, Some(ToolApprovalScope::Always)),
            },
        };
        match result {
            Ok(()) => {
                self.state = ReplyState::Idle;
                Some(status)
            }
            Err(error) => {
                self.state = ReplyState::Failed { approval_id: approval_id.to_owned(), error };
                None
            }
        }
    }

    /// Another approval is on the card: anything in flight for the old one no longer applies.
    pub fn present(&mut self, approval_id: &str) {
        let stale = match &self.state {
            ReplyState::Idle => false,
            ReplyState::Deciding(reply) => reply.approval_id != approval_id,
            ReplyState::Failed { approval_id: id, .. } => id != approval_id,
        };
        if stale {
            self.state = ReplyState::Idle;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_is_sent_once_and_settles_to_its_status() {
        let mut m = ReplyMachine::default();
        let reply = m.decide("a", Decision::Allow, Some(ToolApprovalScope::Chat));
        assert!(reply.is_some());
        assert!(m.is_deciding());
        assert_eq!(m.decide("a", Decision::Deny, None), None, "a second decision is ignored");
        assert_eq!(m.settle("b", Ok(())), None, "another approval's answer settles nothing");
        assert_eq!(m.settle("a", Ok(())), Some(ApprovalStatus::Allow { scope: Some("chat"), workspace_always: false }));
        assert_eq!(m.state(), &ReplyState::Idle);
    }

    #[test]
    fn a_failed_reply_keeps_its_error_and_can_be_answered_again() {
        let mut m = ReplyMachine::default();
        m.decide("a", Decision::Deny, None);
        assert_eq!(m.settle("a", Err("Couldn't send".into())), None);
        assert_eq!(m.error_for("a"), Some("Couldn't send"));
        assert!(m.decide("a", Decision::Deny, None).is_some());
        m.present("b");
        assert_eq!(m.state(), &ReplyState::Idle, "a new approval starts fresh");
    }
}
