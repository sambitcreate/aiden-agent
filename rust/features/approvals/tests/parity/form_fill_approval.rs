//! port-of: renderer/components/form-fill-approval.test.tsx

use aiden_feature_approvals::fake::{self, FakeApprovalsHost};
use aiden_feature_approvals::{ApprovalsState, CARD_KEY, PendingApproval};
use aiden_rune_test::Harness;
use serde_json::json;

use crate::subtree_texts;

fn form_fill_pending() -> PendingApproval {
    let mut p = PendingApproval::new("ff-1", "form_fill", "Fill 2 fields in Safari");
    p.details = Some(
        json!({
            "kind": "form-fill-batch",
            "planId": "plan_abc",
            "sourceDocument": "patient.txt",
            "sourceHashPrefix": "4f43b442e79b",
            "targetApp": "Safari",
            "targetTitle": "Registration",
            "rows": [
                {
                    "order": 0,
                    "elementIndex": 3,
                    "label": "First name",
                    "value": "Ada",
                    "sourceLabel": "First name",
                    "sourceLine": 1
                },
                {
                    "order": 1,
                    "elementIndex": 4,
                    "label": "Last name",
                    "value": "Lovelace",
                    "sourceLabel": "Last name",
                    "sourceLine": 2
                }
            ],
            "skippedRows": [
                { "label": "Submit", "reason": "Submit is never part of a fill batch." }
            ],
            "fillCount": 2,
            "reviewCount": 1,
            "submitExcluded": true
        })
        .into(),
    );
    p
}

/// ts: form-fill review card lists every mutation and the no-submit statement
#[test]
fn form_fill_review_card_lists_every_mutation_and_the_no_submit_statement() {
    let mut state = ApprovalsState::default();
    state.present(form_fill_pending(), 1);
    let mut h = Harness::mount(FakeApprovalsHost::new(state), fake::view, (540.0, 680.0), false);
    h.settle();

    let joined = subtree_texts(&h, CARD_KEY).join("\n");
    assert!(joined.contains("Safari — Registration"), "missing target app/title: {joined}");
    assert!(joined.contains("patient.txt"), "missing source doc: {joined}");
    assert!(joined.contains("4f43b442e79b"), "missing hash prefix: {joined}");
    assert!(joined.contains("First name"), "missing First name: {joined}");
    assert!(joined.contains("Ada"), "missing Ada: {joined}");
    assert!(joined.contains("Last name"), "missing Last name: {joined}");
    assert!(joined.contains("Lovelace"), "missing Lovelace: {joined}");
    assert!(joined.contains("line 1"), "missing line 1: {joined}");
    assert!(joined.contains("Submit is never part of a fill batch."), "missing skipped reason: {joined}");
    assert!(joined.contains("This will not submit the form."), "missing no-submit statement: {joined}");

    assert!(h.by_role("list", "Fields to fill").is_some());
    assert!(h.by_role("list", "Fields left unchanged").is_some());

    // Every fill row is a deselectable checkbox.
    let checkboxes = h.all_by_role("checkbox");
    assert_eq!(checkboxes.len(), 2);
    assert!(h.by_role("button", "Fill 2 fields").is_some());
    assert!(h.by_role("button", "Cancel").is_some());

    // Deselecting row 1 updates the allow count and sends excluded order [1] with Allow.
    h.click("form-fill-row-1");
    assert!(h.by_role("button", "Fill 1 field").is_some());
    h.click("approval-allow");
    assert_eq!(h.state().decisions(), vec![("allow", None)]);
    assert_eq!(h.state().sent_form_fill_excluded, vec![vec![1]]);
}
