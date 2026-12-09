//! port-of: main/services/first-message-worktree.test.ts
//!
//! The first-message envelope's `worktree` field: validated by
//! `aiden_worktrees::params::parse_first_message_worktree_request` and tied to the draft that
//! carries it and to the workspace the chat is created in.

use aiden_chat_orchestration::parse_chat_first_message;
use aiden_json::json;

const DRAFT_ID: &str = "11111111-1111-4111-8111-111111111111";

/// ts: the first-message parser ties a worktree request to its draft and workspace
#[test]
fn the_first_message_parser_ties_a_worktree_request_to_its_draft_and_workspace() {
    let valid = json!({
        "draftId": DRAFT_ID,
        "workspaceId": "workspace-source",
        "turnId": "turn-1",
        "message": { "role": "user", "content": "Hi" },
        "worktree": {
            "sourceWorkspaceId": "workspace-source",
            "baseRef": "main",
            "fromOrigin": true,
            "idempotencyKey": DRAFT_ID,
        },
    });
    let parsed = parse_chat_first_message(Some(&valid)).expect("a valid worktree request");
    let worktree = parsed.worktree.expect("the request is kept");
    assert_eq!(worktree.source_workspace_id, "workspace-source");
    assert_eq!(worktree.base_ref, "main");
    assert!(worktree.from_origin);
    assert_eq!(worktree.branch_name, None);
    assert_eq!(worktree.idempotency_key, DRAFT_ID);

    let mut without = valid.clone();
    without.as_object_mut().unwrap().remove("worktree");
    assert!(parse_chat_first_message(Some(&without)).expect("no worktree").worktree.is_none());

    for worktree in [
        json!({ "sourceWorkspaceId": "workspace-source", "baseRef": "main", "fromOrigin": true, "idempotencyKey": "22222222-2222-4222-8222-222222222222" }),
        json!({ "sourceWorkspaceId": "workspace-other", "baseRef": "main", "fromOrigin": true, "idempotencyKey": DRAFT_ID }),
        json!({ "sourceWorkspaceId": "workspace-source", "baseRef": "a b", "fromOrigin": true, "idempotencyKey": DRAFT_ID }),
        json!({ "sourceWorkspaceId": "workspace-source", "baseRef": "main", "fromOrigin": true, "branchName": "bad..name", "idempotencyKey": DRAFT_ID }),
        json!({ "sourceWorkspaceId": "workspace-source", "baseRef": "main", "fromOrigin": "yes", "idempotencyKey": DRAFT_ID }),
        json!({ "sourceWorkspaceId": "workspace-source", "baseRef": "main", "fromOrigin": true, "idempotencyKey": DRAFT_ID, "path": "/tmp" }),
    ] {
        let mut value = valid.clone();
        value.as_object_mut().unwrap().insert("worktree", worktree.clone());
        assert!(parse_chat_first_message(Some(&value)).is_err(), "{worktree:?}");
    }
}
