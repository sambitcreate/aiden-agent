//! port-of: main/services/subagents/management-v2.test.ts
use aiden_subagents::management_v2::{
    MAX_SUBAGENT_MANAGEMENT_WAIT_MS, SubagentManagementRequestV2, parse_subagent_management_request_v2,
};
use serde_json::json;

/// ts: management V2 accepts only exact action-specific envelopes
#[test]
fn management_v2_accepts_only_exact_action_specific_envelopes() {
    assert_eq!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "stop",
            "runId": "run-1"
        }))
        .unwrap(),
        SubagentManagementRequestV2::Stop { version: 2, run_id: "run-1".to_owned() }
    );
    assert_eq!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "wait",
            "runId": "run-1",
            "timeoutMs": MAX_SUBAGENT_MANAGEMENT_WAIT_MS
        }))
        .unwrap(),
        SubagentManagementRequestV2::Wait {
            version: 2,
            run_id: "run-1".to_owned(),
            timeout_ms: MAX_SUBAGENT_MANAGEMENT_WAIT_MS,
        }
    );
    assert_eq!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "steer",
            "runId": "run-1",
            "instruction": "Recheck the cancellation path."
        }))
        .unwrap(),
        SubagentManagementRequestV2::Steer {
            version: 2,
            run_id: "run-1".to_owned(),
            instruction: "Recheck the cancellation path.".to_owned(),
        }
    );
    assert!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "stop",
            "runId": "run-1",
            "reason": "extra"
        }))
        .unwrap_err()
        .contains("fields")
    );
    assert!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "wait",
            "runId": "run-1",
            "timeoutMs": MAX_SUBAGENT_MANAGEMENT_WAIT_MS + 1
        }))
        .unwrap_err()
        .contains("fields")
    );
    assert!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "steer",
            "runId": "run-1",
            "instruction": "\0"
        }))
        .unwrap_err()
        .contains("instruction")
    );
    assert_eq!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "resume",
            "runId": "run-1",
            "instruction": "Continue from the migration step."
        }))
        .unwrap(),
        SubagentManagementRequestV2::Resume {
            version: 2,
            run_id: "run-1".to_owned(),
            instruction: "Continue from the migration step.".to_owned(),
        }
    );
    assert_eq!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "detach",
            "runId": "run-1"
        }))
        .unwrap(),
        SubagentManagementRequestV2::Detach { version: 2, run_id: "run-1".to_owned() }
    );
    assert_eq!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "discard_worktree",
            "runId": "run-1",
            "confirmed": true
        }))
        .unwrap(),
        SubagentManagementRequestV2::DiscardWorktree { version: 2, run_id: "run-1".to_owned(), confirmed: true }
    );
    assert!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "discard_worktree",
            "runId": "run-1",
            "confirmed": false
        }))
        .unwrap_err()
        .contains("fields")
    );
    assert!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "detach",
            "runId": "run-1",
            "extra": true
        }))
        .unwrap_err()
        .contains("fields")
    );
}
