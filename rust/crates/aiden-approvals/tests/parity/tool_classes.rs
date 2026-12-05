//! port-of: main/services/approval-gate/tool-classes.test.ts
//!
//! The name heuristic for connector and MCP tools: send, create, delete, pay…
//! are writes; get, list, search, find, read are reads; unknown is a write.

use std::collections::BTreeSet;

use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass};
use aiden_approvals::gate::GateAccess;
use aiden_approvals::tool_classes::{ConnectorToolEffect, connector_tool_effect};
use aiden_approvals::workspace_tool_approval::{
    ConnectorFacts, RunModeGrants, WorkspaceToolApproval, WorkspaceToolApprovalInput, workspace_tool_approval,
};
use aiden_json::json;

/// ts: connector tool names are classed by their verbs
#[test]
fn connector_tool_names_are_classed_by_their_verbs() {
    use ConnectorToolEffect::{Read, Write};
    let cases: [(&str, ConnectorToolEffect, Option<bool>); 23] = [
        ("send_email", Write, None),
        ("createIssue", Write, None),
        ("delete_file", Write, None),
        ("pay_invoice", Write, None),
        ("calendar.update_event", Write, None),
        ("get_user", Read, None),
        ("list_events", Read, None),
        ("search_threads", Read, None),
        ("findContacts", Read, None),
        ("read_document", Read, None),
        ("calendar_list_events", Read, None),
        ("post_message", Write, None),
        ("get_order", Read, None),
        ("list_labels", Read, None),
        ("get_and_delete_message", Write, None),
        ("sync_contacts", Write, None),
        ("notion_query", Write, None),
        ("summarize", Write, None),
        ("", Write, None),
        ("get_user", Write, Some(false)),
        ("send_message", Write, Some(true)),
        ("frobnicate", Write, Some(true)),
        ("list_files", Read, Some(true)),
    ];
    for (name, expected, hint) in cases {
        assert_eq!(connector_tool_effect(name, hint), expected, "{name} {hint:?}");
    }
}

fn connector_call(
    tool: &str,
    remote: &str,
    hint: Option<bool>,
    approval: Option<RunModeGrants>,
) -> WorkspaceToolApprovalInput {
    let mut input = WorkspaceToolApprovalInput::new(tool, json!({}), GateAccess::Ask);
    input.connector = Some(ConnectorFacts { remote_name: remote.to_owned(), read_only_hint: hint });
    input.approval = approval;
    input
}

fn grants(mode: ApprovalMode, list: &[MacGrantClass]) -> Option<RunModeGrants> {
    Some(RunModeGrants { mode, mac_grants: list.iter().copied().collect::<BTreeSet<_>>() })
}

/// ts: in Ask, a connector write asks and a read runs; legacy (no mode) runs both as before
#[test]
fn in_ask_a_connector_write_asks_and_a_read_runs_legacy_no_mode_runs_both_as_before() {
    let ask = || grants(ApprovalMode::Ask, &[]);
    let outcome = |input: WorkspaceToolApprovalInput| workspace_tool_approval(&input).decision.outcome();
    assert_eq!(outcome(connector_call("gmail_send_email", "send_email", None, ask())), "ask");
    assert_eq!(outcome(connector_call("gmail_search", "search_threads", None, ask())), "allow");
    assert_eq!(outcome(connector_call("gmail_get", "get_thread", Some(false), ask())), "ask");
    let legacy = WorkspaceToolApprovalInput::new("gmail_send_email", json!({}), GateAccess::Ask);
    assert_eq!(outcome(legacy), "allow");
}

/// ts: Never ask runs connector writes and the shell; in Ask the shell asks until allowed in this workspace
#[test]
fn never_ask_runs_connector_writes_and_the_shell_in_ask_the_shell_asks_until_allowed_in_this_workspace() {
    let shell = |approval: Option<RunModeGrants>| {
        let mut input = WorkspaceToolApprovalInput::new("run_command", json!({"command": "ls"}), GateAccess::Ask);
        input.approval = approval;
        input.workspace_id = Some("w1".to_owned());
        workspace_tool_approval(&input).decision
    };
    let send = connector_call("x_send", "send", None, grants(ApprovalMode::Never, &[]));
    assert_eq!(workspace_tool_approval(&send).decision.outcome(), "allow");
    assert_eq!(shell(grants(ApprovalMode::Never, &[])).outcome(), "allow");
    let first = shell(grants(ApprovalMode::Ask, &[]));
    assert_eq!(first.outcome(), "ask");
    assert!(matches!(first, WorkspaceToolApproval::Ask { mac_grant: Some(MacGrantClass::Shell), .. }));
    assert_eq!(shell(grants(ApprovalMode::Ask, &[MacGrantClass::Shell])).outcome(), "allow");
    assert_ne!(shell(grants(ApprovalMode::Ask, &[MacGrantClass::Files])).outcome(), "allow");
}
