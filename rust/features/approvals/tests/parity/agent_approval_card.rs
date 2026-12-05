//! port-of: renderer/components/agent-approval-card.test.tsx

use aiden_feature_approvals::fake::{FakeApprovalsHost, view};
use aiden_feature_approvals::{ApprovalsState, PendingApproval};
use aiden_rune_test::Harness;

/// ts: an unknown tool's heading is sentence case, never a raw snake_case name
#[test]
fn an_unknown_tools_heading_is_sentence_case_never_a_raw_snake_case_name() {
    let mut state = ApprovalsState::default();
    state.present(PendingApproval::new("x", "future_agent_tool", "Do a thing"), 1);
    let h = Harness::mount(FakeApprovalsHost::new(state), view, (560.0, 480.0), false);
    assert!(super::card_named(&h, "Review before Future agent tool"));
    assert!(h.by_label("Review before Future agent tool").is_some(), "the visible title says it too");
}
