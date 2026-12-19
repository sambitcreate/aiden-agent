//! port-of: renderer/lib/switch-to-auto.test.tsx
//!
//! The first case, which clicks the offer and saves the mode, runs in the real app
//! (`apps/aiden-desktop/tests/e2e/switch_to_auto.rs`).

use aiden_feature_approvals::PendingApproval;
use aiden_feature_approvals::repeat_nudge::{RepeatNudgeContext, WorkspaceAllows, workspace_repeat_nudge};
use aiden_json::{Value, json};

const TOOL: &str = "gmail_send_email";

/// Main marks a card Auto would hand to the judge.
fn prompt() -> PendingApproval {
    PendingApproval { auto_would_judge: true, ..PendingApproval::new("a-1", TOOL, "Send the update.") }
}

fn allow(allows: &mut WorkspaceAllows, times: usize, workspace_id: &str, tool: &str) {
    for _ in 0..times {
        allows.note(workspace_id, tool);
    }
}

struct Case {
    settings: Value,
    workspace: Value,
    pending: PendingApproval,
    usable_judge: bool,
}

impl Default for Case {
    fn default() -> Self {
        Self {
            settings: json!({ "approvalMode": "ask" }),
            workspace: json!({ "id": "w-1", "permission": "ask" }),
            pending: prompt(),
            usable_judge: true,
        }
    }
}

impl Case {
    fn offer(&self, allows: &WorkspaceAllows) -> Option<u32> {
        let context = RepeatNudgeContext {
            settings: &self.settings,
            usable_judge: self.usable_judge,
            workspace_id: "w-1",
            workspace: &self.workspace,
        };
        workspace_repeat_nudge(allows, &self.pending, &context)
    }
}

/// ts: two allows, another workspace's allows or another action's allows offer nothing yet
#[test]
fn two_allows_another_workspaces_allows_or_another_actions_allows_offer_nothing_yet() {
    let mut allows = WorkspaceAllows::default();
    allow(&mut allows, 2, "w-1", TOOL);
    allow(&mut allows, 5, "w-2", TOOL);
    allow(&mut allows, 5, "w-1", "slack_post_message");
    assert_eq!(Case::default().offer(&allows), None);
    allow(&mut allows, 1, "w-1", TOOL);
    assert_eq!(Case::default().offer(&allows), Some(3));
}

/// ts: no offer in Auto or Never ask, for a workspace with its own mode or Chat only, or on a card Auto would not spare
#[test]
fn no_offer_in_auto_or_never_ask_for_a_workspace_with_its_own_mode_or_on_a_card_auto_would_not_spare() {
    let mut allows = WorkspaceAllows::default();
    allow(&mut allows, 3, "w-1", TOOL);
    assert_eq!(Case::default().offer(&allows), Some(3));
    let workspace = |workspace: Value| Case { workspace, ..Case::default() };
    let settings = |settings: Value| Case { settings, ..Case::default() };
    for (name, case) in [
        ("the Mac is in Auto", settings(json!({ "approvalMode": "auto" }))),
        ("the Mac is in Never ask", settings(json!({ "approvalMode": "never" }))),
        (
            "the workspace keeps its own Ask",
            workspace(json!({ "id": "w-1", "permission": "ask", "approvalMode": "ask" })),
        ),
        ("a legacy Full workspace", workspace(json!({ "id": "w-1", "permission": "full" }))),
        ("Chat only", workspace(json!({ "id": "w-1", "permission": "none" }))),
        // A paired host's card, and one Auto asks about too, both arrive without the mark.
        (
            "a card Auto would not spare",
            Case { pending: PendingApproval::new("a-1", TOOL, "Send the update."), ..Case::default() },
        ),
        ("only an agent-runtime provider, which can't judge", Case { usable_judge: false, ..Case::default() }),
    ] {
        assert_eq!(case.offer(&allows), None, "{name}");
    }
}
