//! The approval halves of main/services/git-manage-tool.test.ts,
//! chat-manage-tool.test.ts, mcp-manage-tool.test.ts, bot-bridge-tool.test.ts
//! and github/pull-request-tool.test.ts.

use aiden_approvals::app_tool_classes::{AppToolApproval, app_tool_approval};
use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass};
use aiden_approvals::gate::GateAccess;
use aiden_approvals::workspace_tool_approval::{
    RunModeGrants, WorkspaceToolApproval, WorkspaceToolApprovalInput, workspace_gate_action, workspace_mac_class,
    workspace_tool_approval,
};
use aiden_json::{Value, json};

const MUTATE: Option<AppToolApproval> = Some(AppToolApproval::Mutate);
const EXPLICIT: Option<AppToolApproval> = Some(AppToolApproval::Explicit);

/// rust-only: the classifier assertions of each tool's test.
#[test]
fn each_app_tool_action_has_its_approval_tier() {
    for (tool, args, expected) in [
        ("aiden_git", json!({"action": "status"}), None),
        ("aiden_git", json!({"action": "diff"}), None),
        ("aiden_git", json!({"action": "commit"}), MUTATE),
        ("aiden_git", json!({"action": "push"}), EXPLICIT),
        ("pull_request", json!({"action": "read"}), None),
        ("pull_request", json!({"action": "checks"}), None),
        ("pull_request", json!({"action": "job_logs"}), None),
        ("pull_request", json!({"action": "rerun_failed"}), MUTATE),
        ("pull_request", json!({"action": "reply_thread", "isHumanThread": false}), MUTATE),
        ("pull_request", json!({"action": "reply_thread", "isHumanThread": true}), EXPLICIT),
        ("pull_request", json!({"action": "merge"}), EXPLICIT),
        ("pull_request", json!({"action": "enable_auto_merge"}), EXPLICIT),
        ("aiden_manage_chats", json!({"action": "list"}), None),
        ("aiden_manage_chats", json!({"action": "rename"}), MUTATE),
        ("aiden_manage_chats", json!({"action": "configure", "thinkingLevel": "high"}), MUTATE),
        ("aiden_manage_chats", json!({"action": "configure", "providerId": "p", "model": "m"}), EXPLICIT),
        ("aiden_manage_mcp", json!({"action": "test"}), EXPLICIT),
        ("aiden_manage_mcp", json!({"action": "list"}), None),
        ("aiden_bots", json!({"action": "list"}), None),
        ("aiden_bots", json!({"action": "pause"}), None),
        ("aiden_bots", json!({"action": "message"}), EXPLICIT),
        ("aiden_bots", json!({"action": "resume"}), EXPLICIT),
        ("read_file", json!({"action": "push"}), None),
    ] {
        assert_eq!(app_tool_approval(tool, &args), expected, "{tool} {args:?}");
    }
}

fn in_mode(tool: &str, args: Value, mode: ApprovalMode, mac: &[MacGrantClass]) -> WorkspaceToolApprovalInput {
    let mut input = WorkspaceToolApprovalInput::new(tool, args, GateAccess::Ask);
    input.workspace_id = Some("w1".to_owned());
    input.approval = Some(RunModeGrants { mode, mac_grants: mac.iter().copied().collect() });
    input.judge_available = true;
    input
}

/// rust-only: Hook-executing git mutations classify as "shell" (never "files"), preventing files-only RCE via .githooks.
#[test]
fn git_changes_need_a_shell_grant_because_they_can_run_repository_hooks() {
    for action in ["commit", "checkout", "create_branch", "push"] {
        assert_eq!(workspace_mac_class("aiden_git", &json!({ "action": action })), Some(MacGrantClass::Shell));
    }
    assert_eq!(workspace_mac_class("aiden_git", &json!({"action": "status"})), None);

    let commit = json!({"action": "commit", "message": "test"});
    let files_only =
        workspace_gate_action(&in_mode("aiden_git", commit.clone(), ApprovalMode::Ask, &[MacGrantClass::Files]));
    assert_eq!((files_only.mac_class, files_only.mac_granted), (Some(MacGrantClass::Shell), None));
    let shell = workspace_gate_action(&in_mode("aiden_git", commit, ApprovalMode::Ask, &[MacGrantClass::Shell]));
    assert_eq!(shell.mac_granted, Some(true));
}

#[test]
fn only_the_person_can_push_merge_or_message_a_bot_even_when_nothing_else_asks() {
    for (tool, args) in [
        ("aiden_git", json!({"action": "push"})),
        ("pull_request", json!({"action": "merge", "pullNumber": 7})),
        ("aiden_bots", json!({"action": "message", "botId": "b", "text": "hi"})),
        ("aiden_manage_mcp", json!({"action": "test", "serverId": "s"})),
    ] {
        let input = in_mode(tool, args, ApprovalMode::Never, &[MacGrantClass::Shell, MacGrantClass::Files]);
        let decided = workspace_tool_approval(&input);
        assert!(!decided.reads_judge && matches!(decided.decision, WorkspaceToolApproval::Ask { .. }), "{tool}");
    }
    let rename = in_mode("aiden_manage_chats", json!({"action": "rename"}), ApprovalMode::Never, &[]);
    assert!(matches!(workspace_tool_approval(&rename).decision, WorkspaceToolApproval::Allow { .. }));
}
