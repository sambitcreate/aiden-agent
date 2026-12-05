//! port-of: renderer/shared/claim-check.test.ts

use aiden_json::json;
use aiden_protocol::{GenerationClaimCheck, GenerationTimeline};
use aiden_transcript_core::claim_check::detect_unverified_success_claim;

fn timeline(tool_name: &str, status: &str) -> GenerationTimeline {
    aiden_json::from_value(json!({
        "version": 3, "generationId": "generation-1", "status": "completed", "startedAt": 1, "finishedAt": 2,
        "steps": [{
            "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": tool_name,
            "label": tool_name, "status": status, "startedAt": 1, "updatedAt": 2, "finishedAt": 2, "contentOffset": 0,
        }],
    }))
    .expect("timeline")
}

fn flagged() -> Option<GenerationClaimCheck> {
    Some(GenerationClaimCheck { kind: "unverified_success".to_owned(), step_ids: vec!["tool-1".to_owned()] })
}

fn detect(content: &str, tool_name: &str, status: &str) -> Option<GenerationClaimCheck> {
    detect_unverified_success_claim(content, &timeline(tool_name, status), None)
}

/// ts: flags a success claim after a failed mutating tool
#[test]
fn flags_a_success_claim_after_a_failed_mutating_tool() {
    assert_eq!(detect("Done — I updated the file.", "edit_file", "failed"), flagged());
    let connector = |name: &str| name == "github__merge_pr";
    assert_eq!(
        detect_unverified_success_claim(
            "The task is completed.",
            &timeline("github__merge_pr", "failed"),
            Some(&connector)
        ),
        flagged()
    );
    assert_eq!(detect("Done — I updated the automation.", "edit_automation", "failed"), flagged());
}

/// ts: keeps completed and read-only failures quiet
#[test]
fn keeps_completed_and_read_only_failures_quiet() {
    assert_eq!(detect("Done.", "edit_file", "completed"), None);
    assert_eq!(detect("Done.", "read_file", "failed"), None);
}

/// ts: connector failures follow the host's MCP identity, not the tool name's shape
#[test]
fn connector_failures_follow_the_host_s_mcp_identity_not_the_tool_name_s_shape() {
    let connector = |name: &str| name == "linear_create_issue";
    assert_eq!(
        detect_unverified_success_claim("Done.", &timeline("linear_create_issue", "failed"), Some(&connector)),
        flagged()
    );
    assert_eq!(detect_unverified_success_claim("Done.", &timeline("local__helper", "failed"), Some(&connector)), None);
}

/// ts: browser mutation failures cannot support an unqualified success claim
#[test]
fn browser_mutation_failures_cannot_support_an_unqualified_success_claim() {
    for tool in ["browser_click", "browser_type", "browser_press", "browser_scroll", "browser_evaluate"] {
        assert_eq!(detect("Done.", tool, "failed"), flagged(), "{tool}");
        assert_eq!(detect("Done, but the browser action failed.", tool, "failed"), None, "{tool}");
    }
    assert_eq!(detect("Done.", "browser_snapshot", "failed"), None);
}

/// ts: does not mistake negative or qualified prose for false success
#[test]
fn does_not_mistake_negative_or_qualified_prose_for_false_success() {
    let failed = |content| detect(content, "run_command", "failed");
    assert_eq!(failed("I could not complete the task."), None);
    assert_eq!(failed("I implemented the change, but the tests failed."), None);
    assert_eq!(failed("The edit failed. I described an updated approach instead."), None);
    assert_eq!(failed("The edit failed. No files were updated."), None);
    assert_eq!(failed("The tests failed, but the work is done."), flagged());
}

/// ts: associates a later failure acknowledgement with the failed action
#[test]
fn associates_a_later_failure_acknowledgement_with_the_failed_action() {
    for content in [
        "Done — I updated the file. The tests failed.",
        "I implemented the change, but the tests failed.",
        "Done — I updated the file, but the tests did not pass.",
        "I saved the file; however, the build failed.",
        "I edited the file, though lint did not pass.",
    ] {
        assert_eq!(detect(content, "edit_file", "failed"), flagged(), "{content}");
    }
    assert_eq!(detect("Done — I updated the file, but the edit failed.", "edit_file", "failed"), None);
    assert_eq!(detect("Done, but the tests failed.", "run_command", "failed"), None);
}

/// ts: ignores unrelated, hypothetical, and future completion prose
#[test]
fn ignores_unrelated_hypothetical_and_future_completion_prose() {
    for content in [
        "I completed my review.",
        "This would be completed after you grant access.",
        "Once completed, the file will contain the new value.",
        "The task will be completed after approval.",
    ] {
        assert_eq!(detect(content, "edit_file", "failed"), None, "{content}");
    }
}

/// ts: recognizes concise first-person and status-list success claims
#[test]
fn recognizes_concise_first_person_and_status_list_success_claims() {
    assert_eq!(detect("I've saved the file.", "write_file", "failed"), flagged());
    assert_eq!(detect("Files updated", "write_file", "failed"), flagged());
}
