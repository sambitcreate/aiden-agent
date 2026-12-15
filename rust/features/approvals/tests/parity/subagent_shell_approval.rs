//! port-of: renderer/components/subagent-shell-approval.test.tsx

use aiden_feature_approvals::fake::{FakeApprovalsHost, view};
use aiden_feature_approvals::subagent::{
    is_subagent_shell_approval_shell, parse_subagent_run_grant_approval_details, parse_subagent_shell_approval_details,
};
use aiden_feature_approvals::{ApprovalsState, CARD_KEY, PendingApproval};
use aiden_json::{Value, json};
use aiden_rune_test::Harness;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use pretty_assertions::assert_eq;

use super::{button_names, subtree_texts};

fn shell_details() -> Value {
    json!({
        "kind": "subagent-shell",
        "childLabel": "Run checks",
        "command": "printf 'one'\nprintf 'two'",
        "initialCwd": "/Users/example/project",
        "shell": "/bin/zsh -f -c",
        "argumentDigestPrefix": "a".repeat(12),
        "rootDigestPrefix": "b".repeat(12),
        "effectDigestPrefix": "c".repeat(12),
        "timeoutMs": 120_000,
        "stdoutLimitBytes": 512 * 1024,
        "stderrLimitBytes": 512 * 1024,
        "workspaceLabel": "Project",
        "isManagedWorktree": true,
        "worktreeLabel": "feature/shell",
        "environmentProfile": "minimal-private-0700-v1",
        "osSandboxed": false,
        "rollbackAvailable": false,
        "outputSentToModel": true,
        "arbitraryNetworkAvailable": true,
        "detachedProcessesMaySurvive": true,
    })
}

fn with_field(mut value: Value, key: &str, field: Value) -> Value {
    value.as_object_mut().expect("object").insert(key, field);
    value
}

fn render_card(details: Value, scopes: Vec<ToolApprovalScope>) -> Harness<FakeApprovalsHost> {
    let mut p = PendingApproval::new("approval-1", "run_command", "summary");
    p.details = Some(details);
    p.scopes = scopes;
    let mut state = ApprovalsState::default();
    state.present(p, 1);
    let mut h = Harness::mount(FakeApprovalsHost::new(state), view, (560.0, 720.0), false);
    h.settle();
    h
}

/// ts: shell approval parser is exact and malformed claims fail closed
#[test]
fn shell_approval_parser_is_exact_and_malformed_claims_fail_closed() {
    let d = shell_details();
    assert!(parse_subagent_shell_approval_details(&d).is_some());
    assert!(is_subagent_shell_approval_shell("/bin/zsh -f -c"));
    assert!(is_subagent_shell_approval_shell("/bin/sh -c"));
    assert!(parse_subagent_shell_approval_details(&with_field(d.clone(), "shell", json!("/bin/sh -c"))).is_some());
    assert!(!is_subagent_shell_approval_shell("/bin/bash -c"));
    assert!(parse_subagent_shell_approval_details(&with_field(d.clone(), "shell", json!("/bin/bash -c"))).is_none());
    assert!(parse_subagent_shell_approval_details(&with_field(d.clone(), "rollbackAvailable", json!(true))).is_none());
    assert!(
        parse_subagent_shell_approval_details(&with_field(d.clone(), "command", json!("echo\u{202e}bad"))).is_none()
    );
    assert!(parse_subagent_shell_approval_details(&with_field(d, "extra", json!(true))).is_none());
}

/// ts: shell approval renders the complete command and full-host warning
#[test]
fn shell_approval_renders_the_complete_command_and_full_host_warning() {
    let h = render_card(shell_details(), Vec::new());
    let joined = subtree_texts(&h, CARD_KEY).join("\n");
    assert!(joined.contains("Complete exact command"), "{joined}");
    assert!(joined.contains("printf 'one'\nprintf 'two'"), "{joined}");
    assert!(joined.contains("not OS-sandboxed"), "{joined}");
    assert!(joined.contains("Keychain/API"), "{joined}");
    assert!(joined.contains("no rollback"), "{joined}");
    assert!(joined.contains("detached processes may survive"), "{joined}");
}

/// ts: chat approval surface claims shell details before generic approval and keeps Deny first
#[test]
fn chat_approval_surface_claims_shell_details_before_generic_approval_and_keeps_deny_first() {
    let shell = render_card(shell_details(), Vec::new());
    let text = subtree_texts(&shell, CARD_KEY).join("\n");
    assert!(text.contains("Run checks wants to run a full-host command"));
    assert!(text.contains("Complete exact command"));
    assert_eq!(button_names(&shell, CARD_KEY), ["Deny", "Allow once"]);

    // A details payload that claims the shell kind but fails its guard can only be denied.
    let malformed = render_card(with_field(shell_details(), "shell", json!("/bin/bash -c")), Vec::new());
    let mtext = subtree_texts(&malformed, CARD_KEY).join("\n");
    assert!(mtext.contains("Invalid privileged approval blocked"));
    assert!(!mtext.contains("Complete exact command"));
    assert_eq!(button_names(&malformed, CARD_KEY), ["Deny"]);
}

/// rust-only: `approvalStatusText` names the helper, and says a malformed request is blocked.
#[test]
fn the_status_line_names_the_helper_and_says_a_malformed_request_is_blocked() {
    let shell = render_card(shell_details(), Vec::new());
    assert_eq!(subtree_texts(&shell, "approval-live-status"), ["Approval needed for Run checks"]);
    let malformed = render_card(with_field(shell_details(), "shell", json!("/bin/bash -c")), Vec::new());
    assert_eq!(subtree_texts(&malformed, "approval-live-status"), ["Invalid privileged approval blocked"]);
}

/// ts: run grant card states its whole-run scope and rejects malformed host claims
#[test]
fn run_grant_card_states_its_whole_run_scope_and_rejects_malformed_host_claims() {
    let grant = json!({
        "kind": "subagent-run-grant",
        "lane": "shell",
        "runId": "run-1",
        "childLabel": "Implement checks",
        "workspaceLabel": "Project",
        "worktreeLabel": null,
        "isManagedWorktree": false,
        "workspaceRevisionPrefix": "a".repeat(12),
        "fullHostAccess": true,
        "noRollback": true,
    });
    assert!(parse_subagent_run_grant_approval_details(&grant).is_some());
    assert!(
        parse_subagent_run_grant_approval_details(&with_field(grant.clone(), "fullHostAccess", json!(false))).is_none()
    );
    assert!(parse_subagent_run_grant_approval_details(&with_field(grant.clone(), "extra", json!("x"))).is_none());
    assert!(
        parse_subagent_run_grant_approval_details(&with_field(grant.clone(), "childLabel", json!("bad\u{202e}name")))
            .is_none()
    );

    let shell_card = render_card(grant.clone(), vec![ToolApprovalScope::Chat, ToolApprovalScope::Always]);
    let shell_text = subtree_texts(&shell_card, CARD_KEY).join("\n");
    assert!(shell_text.contains("Later commands will not ask again"));
    assert!(shell_text.contains("not OS sandboxed"));
    assert!(shell_text.contains("Allow shell for Implement checks"));
    assert_eq!(button_names(&shell_card, CARD_KEY), ["Deny", "Allow for run"], "a run grant is never remembered");

    let write_grant = with_field(
        with_field(with_field(grant.clone(), "lane", json!("write")), "fullHostAccess", json!(false)),
        "noRollback",
        json!(false),
    );
    let write_card = render_card(write_grant, Vec::new());
    let write_text = subtree_texts(&write_card, CARD_KEY).join("\n");
    assert!(write_text.contains("Later file changes will not ask again"));

    let malformed = render_card(with_field(grant, "fullHostAccess", json!(false)), Vec::new());
    assert_eq!(button_names(&malformed, CARD_KEY), ["Deny"]);
}
