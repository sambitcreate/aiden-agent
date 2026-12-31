//! The approval halves of main/services/git-manage-tool.test.ts,
//! chat-manage-tool.test.ts, mcp-manage-tool.test.ts, bot-bridge-tool.test.ts
//! github/pull-request-tool.test.ts, terminal-panel-tool.test.ts,
//! voice-control-tool.test.ts and aiden-utility-tools.test.ts.
//!
//! port-of: main/services/aiden-utility-tools.test.ts

use aiden_approvals::app_tool_classes::{AppToolApproval, app_tool_approval};
use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass};
use aiden_approvals::approval_rules::{ApprovalRuleDecision, ApprovalRuleTarget, approval_rule_decisions_for};
use aiden_approvals::gate::GateAccess;
use aiden_approvals::workspace_tool_approval::{
    RunModeGrants, WorkspaceToolApproval, WorkspaceToolApprovalInput, shell_rule_tool, workspace_gate_action,
    workspace_mac_class, workspace_tool_approval,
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
        ("terminal_panel", json!({"action": "list"}), None),
        ("terminal_panel", json!({"action": "open"}), MUTATE),
        ("terminal_panel", json!({"action": "read"}), MUTATE),
        ("terminal_panel", json!({"action": "send"}), MUTATE),
        ("terminal_panel", json!({"action": "close"}), MUTATE),
        ("aiden_voice", json!({"action": "status"}), None),
        ("aiden_voice", json!({"action": "search_dictation_history"}), MUTATE),
        ("create_images_studio", json!({"action": "list_workflows"}), None),
        ("create_images_studio", json!({"action": "run_workflow"}), EXPLICIT),
        ("aiden_usage", json!({"range": "all"}), None),
        ("aiden_window", json!({"action": "minimize"}), None),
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

/// rust-only: "Stop my dev server" is a terminal action, so a files grant or a read is not enough
/// for one, and a `run_command` rule covers it.
#[test]
fn a_terminal_session_needs_the_shell_grant_and_answers_to_the_shell_rule() {
    for action in ["open", "read", "send", "close"] {
        let args = json!({ "action": action });
        assert_eq!(workspace_mac_class("terminal_panel", &args), Some(MacGrantClass::Shell), "{action}");
        assert_eq!(shell_rule_tool("terminal_panel", &args), Some("run_command"), "{action}");
        let files = in_mode("terminal_panel", args.clone(), ApprovalMode::Ask, &[MacGrantClass::Files]);
        assert!(matches!(workspace_tool_approval(&files).decision, WorkspaceToolApproval::Ask { .. }), "{action}");
        let shell = in_mode("terminal_panel", args, ApprovalMode::Ask, &[MacGrantClass::Shell]);
        assert!(matches!(workspace_tool_approval(&shell).decision, WorkspaceToolApproval::Allow { .. }), "{action}");
    }
    let list = json!({"action": "list"});
    assert_eq!(workspace_mac_class("terminal_panel", &list), None);
    assert_eq!(shell_rule_tool("terminal_panel", &list), None);
    assert_eq!(shell_rule_tool("run_command", &json!({"action": "send"})), None);
}

/// ts: create_images_studio is in DISCLOSURE_TOOL_NAMES so Always-allow rules cannot bypass run_workflow
/// port: "create_images_studio is in DISCLOSURE_TOOL_NAMES so Always-allow rules cannot bypass run_workflow"
#[test]
fn no_always_allow_rule_can_be_made_for_the_images_studio() {
    let studio = ApprovalRuleTarget::Tool { tool: "create_images_studio".to_owned() };
    assert_eq!(approval_rule_decisions_for(&studio), [ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block]);
}

#[test]
fn only_the_person_can_push_merge_or_message_a_bot_even_when_nothing_else_asks() {
    for (tool, args) in [
        ("aiden_git", json!({"action": "push"})),
        ("pull_request", json!({"action": "merge", "pullNumber": 7})),
        ("aiden_bots", json!({"action": "message", "botId": "b", "text": "hi"})),
        ("aiden_manage_mcp", json!({"action": "test", "serverId": "s"})),
        ("create_images_studio", json!({"action": "run_workflow", "workflowId": "w"})),
    ] {
        let input = in_mode(tool, args, ApprovalMode::Never, &[MacGrantClass::Shell, MacGrantClass::Files]);
        let decided = workspace_tool_approval(&input);
        assert!(!decided.reads_judge && matches!(decided.decision, WorkspaceToolApproval::Ask { .. }), "{tool}");
    }
    let rename = in_mode("aiden_manage_chats", json!({"action": "rename"}), ApprovalMode::Never, &[]);
    assert!(matches!(workspace_tool_approval(&rename).decision, WorkspaceToolApproval::Allow { .. }));
}
