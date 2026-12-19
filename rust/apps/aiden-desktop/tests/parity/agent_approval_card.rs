//! port-of: renderer/components/agent-approval-card.test.tsx
//!
//! The cards of real agent requests. The unknown tool's heading is in the approvals feature.

use aiden_acp::generation_host::{approval_card_tool, approval_summary};
use aiden_acp::host::{AcpApprovalKind, AcpApprovalRequest, AcpFileChangeKind};
use aiden_feature_approvals::fake::{FakeApprovalsHost, view};
use aiden_feature_approvals::{ApprovalsState, PendingApproval};
use aiden_rune_test::Harness;

fn request(kind: AcpApprovalKind, file_change: Option<AcpFileChangeKind>, title: &str) -> AcpApprovalRequest {
    AcpApprovalRequest {
        tool_call_id: "1".into(),
        activity_id: None,
        kind,
        file_change,
        title: title.into(),
        paths: Vec::new(),
        warning: None,
        offers_always: true,
    }
}

/// Whether the card for `request` is titled `heading`.
fn titled(request: &AcpApprovalRequest, heading: &str) -> bool {
    let mut state = ApprovalsState::default();
    let tool = approval_card_tool(request.kind, request.file_change);
    state.present(PendingApproval::new("agent", tool, &approval_summary("Google Antigravity", request)), 1);
    let h = Harness::mount(FakeApprovalsHost::new(state), view, (560.0, 480.0), false);
    h.by_label(heading).is_some()
}

/// ts: each kind of agent approval names its action the way Aiden's own cards do
#[test]
fn each_kind_of_agent_approval_names_its_action_like_aidens_own_cards() {
    use AcpApprovalKind::{Command, Fetch, FileChange, FileRead, Other};
    for (kind, change, title, heading) in [
        (Command, None, "npm test", "Run on your Mac?"),
        (FileChange, None, "Edit a.ts", "Change files on your Mac?"),
        // Removing or relocating files is not presented as an edit: the title says files change, and
        // the summary says how.
        (FileChange, Some(AcpFileChangeKind::Delete), "Delete old.ts", "Change files on your Mac?"),
        (FileChange, Some(AcpFileChangeKind::Move), "Move a.ts", "Change files on your Mac?"),
        (FileRead, None, "Read .env", "Review before Read file"),
        (Fetch, None, "https://example.com/docs", "Review before Fetch web page → example.com"),
        (Other, None, "Lookup", "Review before Agent tool"),
    ] {
        assert!(titled(&request(kind, change, title), heading), "{title}: {heading}");
    }
}

/// ts: a delete approval says it deletes, in the summary too
#[test]
fn a_delete_approval_says_it_deletes_in_the_summary_too() {
    let mut delete = request(AcpApprovalKind::FileChange, Some(AcpFileChangeKind::Delete), "Delete old.ts");
    delete.paths = vec!["old.ts".into()];
    delete.offers_always = false;
    assert_eq!(
        approval_summary("Google Antigravity", &delete),
        "Google Antigravity wants to delete files: Delete old.ts\nFiles: old.ts"
    );
}
