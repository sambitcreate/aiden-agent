//! port-of: renderer/lib/remote-approval.test.ts

use aiden_peer::hosts::remote_approval::{
    RemoteApprovalPromptInput, is_latest_remote_approval_refresh, merge_remote_approval,
};
use aiden_peer::hosts::remote_stream_translator::RemoteRunApprovalPrompt;
use aiden_shared::tool_approval_scope::ToolApprovalScope;

fn base_remote() -> RemoteApprovalPromptInput {
    RemoteApprovalPromptInput {
        approval_id: "approval-remote".to_owned(),
        tool_call_id: "tool-1".to_owned(),
        tool_name: "run_command".to_owned(),
        summary: "Run this command?".to_owned(),
        can_allow: true,
        scopes: None,
        details: None,
        reading: None,
        expires_at: "2026-08-22T19:05:00.000Z".to_owned(),
    }
}

fn parse_ms(iso: &str) -> i64 {
    let dt = time::OffsetDateTime::parse(iso, &time::format_description::well_known::Rfc3339).unwrap();
    (dt.unix_timestamp_nanos() / 1_000_000) as i64
}

/// ts: remote approval reconciliation preserves local prompts and replaces stale remote state
#[test]
fn remote_approval_reconciliation_preserves_local_prompts_and_replaces_stale_remote_state() {
    let local = RemoteRunApprovalPrompt {
        approval_id: "approval-local".to_owned(),
        tool_call_id: "tool-local".to_owned(),
        tool_name: "write".to_owned(),
        summary: "Write this file?".to_owned(),
        can_allow: true,
        scopes: None,
        details: None,
        reading: None,
        source: None,
    };
    let mut stale_remote = local.clone();
    stale_remote.approval_id = "approval-old".to_owned();
    stale_remote.source = Some("remote".to_owned());

    let remote = base_remote();
    let merged = merge_remote_approval(
        &[local.clone(), stale_remote.clone()],
        Some(&remote),
        parse_ms("2026-08-22T19:00:00.000Z"),
    );
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0], local);
    assert_eq!(merged[1].approval_id, "approval-remote");
    assert_eq!(merged[1].tool_call_id, "tool-1");
    assert_eq!(merged[1].tool_name, "run_command");
    assert_eq!(merged[1].summary, "Run this command?");
    assert!(merged[1].can_allow);
    assert_eq!(merged[1].source.as_deref(), Some("remote"));

    let expired =
        merge_remote_approval(&[local.clone(), stale_remote.clone()], Some(&remote), parse_ms(&remote.expires_at));
    assert_eq!(expired, vec![local.clone()]);

    let cleared = merge_remote_approval(&[local.clone(), stale_remote], None, parse_ms("2026-08-22T19:00:00.000Z"));
    assert_eq!(cleared, vec![local]);
}

/// ts: remote approval reconciliation keeps offered scopes only while the approval can be allowed
#[test]
fn remote_approval_reconciliation_keeps_offered_scopes_only_while_the_approval_can_be_allowed() {
    let now = parse_ms("2026-08-22T19:00:00.000Z");
    let scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Always];

    let mut allowable_in = base_remote();
    allowable_in.scopes = Some(scopes.clone());
    let allowable = merge_remote_approval(&[], Some(&allowable_in), now);
    assert_eq!(allowable[0].scopes, Some(scopes.clone()));

    let mut deny_only_in = base_remote();
    deny_only_in.can_allow = false;
    deny_only_in.scopes = Some(scopes);
    let deny_only = merge_remote_approval(&[], Some(&deny_only_in), now);
    assert_eq!(deny_only[0].scopes, None);

    let legacy = merge_remote_approval(&[], Some(&base_remote()), now);
    assert_eq!(legacy[0].scopes, None);
}

/// ts: remote approval reconciliation preserves validated privileged details and deny-only state
#[test]
fn remote_approval_reconciliation_preserves_validated_privileged_details_and_deny_only_state() {
    let details = serde_json::json!({
        "kind": "subagent-shell",
        "childLabel": "Checks",
        "command": "npm test",
        "initialCwd": "/Users/example/project",
        "shell": "/bin/zsh -f -c",
        "argumentDigestPrefix": "a".repeat(12),
        "rootDigestPrefix": "b".repeat(12),
        "effectDigestPrefix": "c".repeat(12),
        "timeoutMs": 120_000,
        "stdoutLimitBytes": 512 * 1024,
        "stderrLimitBytes": 512 * 1024,
        "workspaceLabel": "Project",
        "isManagedWorktree": false,
        "worktreeLabel": null,
        "environmentProfile": "minimal-private-0700-v1",
        "osSandboxed": false,
        "rollbackAvailable": false,
        "outputSentToModel": true,
        "arbitraryNetworkAvailable": true,
        "detachedProcessesMaySurvive": true,
    });
    let mut input = base_remote();
    input.can_allow = false;
    input.details = Some(details.clone());
    let merged = merge_remote_approval(&[], Some(&input), parse_ms("2026-08-22T19:00:00.000Z"));
    assert_eq!(merged.len(), 1);
    assert!(!merged[0].can_allow);
    assert_eq!(merged[0].source.as_deref(), Some("remote"));
    let got_details = merged[0].details.as_ref().expect("details preserved");
    assert_eq!(got_details.get("kind").and_then(aiden_json::Value::as_str), Some("subagent-shell"));
    assert_eq!(got_details.get("command").and_then(aiden_json::Value::as_str), Some("npm test"));
}

/// ts: only the newest remote approval refresh may mutate UI state
#[test]
fn only_the_newest_remote_approval_refresh_may_mutate_ui_state() {
    assert!(is_latest_remote_approval_refresh(2, 2));
    assert!(!is_latest_remote_approval_refresh(1, 2));
}
