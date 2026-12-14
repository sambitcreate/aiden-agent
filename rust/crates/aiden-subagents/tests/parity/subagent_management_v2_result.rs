//! port-of: renderer/shared/subagent-management-v2.test.ts
use aiden_subagents::management_v2::parse_subagent_management_result_v2;
use serde_json::{Value, json};

fn snapshot(overrides: Value) -> Value {
    let mut base = json!({
        "version": 2,
        "runId": "run-one",
        "groupId": "group-one",
        "generationId": "generation-one",
        "childId": "child-one",
        "chatId": "chat-one",
        "workspaceId": "workspace-one",
        "revision": 1,
        "role": "reviewer",
        "label": "Review",
        "taskPreview": "Review the owner boundary.",
        "state": "running",
        "activity": "Reviewing workspace context",
        "startedAt": 100,
        "updatedAt": 100,
        "modelId": "model-one",
        "turns": 0,
        "tools": 0,
        "tokens": 0,
        "warnings": [],
        "depth": 1,
        "execution": "foreground",
        "context": "fresh",
        "authorityRevision": 3,
    });
    for (k, v) in overrides.as_object().unwrap() {
        if v.is_null() {
            base.as_object_mut().unwrap().remove(k);
        } else {
            base[k] = v.clone();
        }
    }
    base
}

fn with(base: &Value, extra: Value) -> Value {
    let mut out = base.clone();
    for (k, v) in extra.as_object().unwrap() {
        out[k] = v.clone();
    }
    out
}

/// ts: management results are exact and renderer-safe
#[test]
fn management_results_are_exact_and_renderer_safe() {
    let run = snapshot(json!({}));
    assert_eq!(
        parse_subagent_management_result_v2(&json!({ "version": 2, "action": "status", "snapshot": run })),
        Some(json!({ "version": 2, "action": "status", "snapshot": run }))
    );
    assert_eq!(
        parse_subagent_management_result_v2(
            &json!({ "version": 2, "action": "wait", "snapshot": run, "timedOut": true })
        ),
        Some(json!({ "version": 2, "action": "wait", "snapshot": run, "timedOut": true }))
    );
    assert_eq!(
        parse_subagent_management_result_v2(&json!({
            "version": 2, "action": "stop", "snapshot": run, "changed": true, "privateGrant": "never"
        })),
        None
    );
    assert_eq!(
        parse_subagent_management_result_v2(
            &json!({ "version": 2, "action": "wait", "snapshot": run, "timedOut": "yes" })
        ),
        None
    );
}

/// ts: retry results require exact lineage and owner identity
#[test]
fn retry_results_require_exact_lineage_and_owner_identity() {
    let source = snapshot(json!({ "state": "completed", "activity": null, "finishedAt": 200, "updatedAt": 200 }));
    let retry = snapshot(json!({
        "runId": "run-retry", "childId": "child-retry", "groupId": "group-retry", "retryOfRunId": "run-one", "state": "queued"
    }));
    assert!(
        parse_subagent_management_result_v2(&json!({
            "version": 2, "action": "retry", "sourceSnapshot": source, "snapshot": retry
        }))
        .is_some()
    );
    assert_eq!(
        parse_subagent_management_result_v2(&json!({
            "version": 2, "action": "retry", "sourceSnapshot": source,
            "snapshot": with(&retry, json!({ "retryOfRunId": "run-other" }))
        })),
        None
    );
}

/// ts: resume, detach, and discard_worktree results enforce exact shapes and invariants
#[test]
fn resume_detach_and_discard_worktree_results_enforce_exact_shapes_and_invariants() {
    let fg_source = snapshot(json!({ "runId": "run-fg", "execution": "foreground", "state": "running" }));
    let bg_detached = snapshot(json!({ "runId": "run-bg", "execution": "background", "state": "queued" }));
    assert!(
        parse_subagent_management_result_v2(&json!({
            "version": 2, "action": "detach", "sourceSnapshot": fg_source, "snapshot": bg_detached
        }))
        .is_some()
    );
    assert_eq!(
        parse_subagent_management_result_v2(&json!({
            "version": 2, "action": "detach", "sourceSnapshot": fg_source,
            "snapshot": with(&bg_detached, json!({ "execution": "foreground" }))
        })),
        None
    );

    let terminal_bg = snapshot(json!({
        "runId": "run-bg-done", "execution": "background", "state": "completed", "activity": null,
        "finishedAt": 300, "updatedAt": 300
    }));
    let resumed_bg = snapshot(json!({ "runId": "run-bg-resumed", "execution": "background", "state": "queued" }));
    assert!(
        parse_subagent_management_result_v2(&json!({
            "version": 2, "action": "resume", "sourceSnapshot": terminal_bg, "snapshot": resumed_bg
        }))
        .is_some()
    );
    assert_eq!(
        parse_subagent_management_result_v2(&json!({
            "version": 2, "action": "resume", "sourceSnapshot": terminal_bg,
            "snapshot": with(&resumed_bg, json!({ "runId": "run-bg-done" }))
        })),
        None
    );

    let discarded = json!({
        "branch": "aiden/subagent-test", "disposition": "discarded", "changedFileCount": 0,
        "aheadCommitCount": 0, "changedFiles": []
    });
    assert!(
        parse_subagent_management_result_v2(&json!({
            "version": 2, "action": "discard_worktree",
            "snapshot": with(&terminal_bg, json!({ "worktreeSummary": discarded })),
            "worktreeSummary": discarded
        }))
        .is_some()
    );
    assert_eq!(
        parse_subagent_management_result_v2(&json!({
            "version": 2, "action": "discard_worktree", "snapshot": terminal_bg,
            "worktreeSummary": with(&discarded, json!({ "disposition": "retained_dirty" }))
        })),
        None
    );
}
