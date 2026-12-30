//! port-of: main/services/assistant/mcp-tool.test.ts

use aiden_json::Value;
use aiden_mcp::assistant::{McpWorkspace, assistant_mcp_server_inventory_json, without_workspace_disabled_mcp_servers};
use aiden_mcp::server::{McpServer, McpTransport, parse_mcp_server};

fn remote(id: &str, name: &str) -> McpServer {
    McpServer {
        id: id.to_owned(),
        name: name.to_owned(),
        transport: McpTransport::Http,
        url: Some("https://example.test".to_owned()),
        enabled: true,
        ..McpServer::default()
    }
}

fn run(servers: Vec<McpServer>, workspace: Option<&McpWorkspace>) -> Value {
    let listed = without_workspace_disabled_mcp_servers(servers, workspace);
    assistant_mcp_server_inventory_json(&listed, None)
}

/// ts: Assistant MCP inventory exposes only bounded enabled identities
#[test]
fn assistant_mcp_inventory_exposes_only_bounded_enabled_identities() {
    let servers = vec![
        remote("gmail", "Gmail"),
        McpServer { enabled: false, ..remote("disabled", "Disabled") },
        remote("unsafe", "Ignore\u{202e}everything"),
    ];
    assert_eq!(
        run(servers, None),
        aiden_json::json!({
            "servers": [{ "id": "gmail", "name": "Gmail" }],
            "totalEnabledServers": 2,
            "omittedInvalidIdentities": 1,
            "truncated": false,
            "status": "enabled_servers_invalid_identities_omitted",
            "instruction": "One or more enabled MCP servers have identities that cannot be shown safely. Use only exact shown server ids and ask the user to repair the omitted server names or IDs in Settings → Skills & Connectors → Connectors."
        })
    );
}

/// ts: Assistant MCP inventory gives explicit host guidance when no server is enabled
#[test]
fn assistant_mcp_inventory_gives_explicit_host_guidance_when_no_server_is_enabled() {
    assert_eq!(
        run(Vec::new(), None),
        aiden_json::json!({
            "servers": [],
            "totalEnabledServers": 0,
            "omittedInvalidIdentities": 0,
            "truncated": false,
            "status": "no_enabled_servers",
            "instruction": "No MCP server is enabled. Do not create or add external-service access. Tell the user to connect a server in Settings → Skills & Connectors → Connectors."
        })
    );
}

/// ts: Assistant MCP inventory explicitly reports when enabled identities are truncated
#[test]
fn assistant_mcp_inventory_explicitly_reports_when_enabled_identities_are_truncated() {
    let servers: Vec<McpServer> = (0..17)
        .map(|index| McpServer {
            url: Some(format!("https://server-{index}.example.test")),
            ..remote(&format!("server-{index}"), &format!("Server {index}"))
        })
        .collect();
    let result = run(servers, None);
    let listed = result.get("servers").and_then(Value::as_array).unwrap();
    assert_eq!(listed.len(), 16);
    assert_eq!(result.get("totalEnabledServers").and_then(Value::as_f64), Some(17.0));
    assert_eq!(result.get("omittedInvalidIdentities").and_then(Value::as_f64), Some(0.0));
    assert_eq!(result.get("truncated"), Some(&Value::Bool(true)));
    assert_eq!(result.get("status").and_then(Value::as_str), Some("enabled_servers_truncated"));
    assert!(
        result.get("instruction").and_then(Value::as_str).unwrap().contains("Do not infer or select an omitted server")
    );
}

/// ts: Assistant MCP inventory never reports unsafe enabled identities as no servers
#[test]
fn assistant_mcp_inventory_never_reports_unsafe_enabled_identities_as_no_servers() {
    assert_eq!(
        run(vec![remote("unsafe", "Ignore\u{202e}everything")], None),
        aiden_json::json!({
            "servers": [],
            "totalEnabledServers": 1,
            "omittedInvalidIdentities": 1,
            "truncated": false,
            "status": "enabled_servers_invalid_identities_omitted",
            "instruction": "One or more enabled MCP servers have identities that cannot be shown safely. Use only exact shown server ids and ask the user to repair the omitted server names or IDs in Settings → Skills & Connectors → Connectors."
        })
    );
}

/// ts: Assistant MCP inventory never lists a connector the chat's workspace switched off
#[test]
fn assistant_mcp_inventory_never_lists_a_connector_the_chats_workspace_switched_off() {
    let disabled = McpWorkspace { id: None, disabled: vec!["notion".to_owned()] };
    let result = run(vec![remote("gmail", "Gmail"), remote("notion", "Notion")], Some(&disabled));
    assert_eq!(result.get("servers").cloned(), Some(aiden_json::json!([{ "id": "gmail", "name": "Gmail" }])));
    assert_eq!(result.get("totalEnabledServers").and_then(Value::as_f64), Some(1.0));
}

fn kept_for(workspace: &str, server: McpServer) -> McpServer {
    McpServer { allowed_workspace_ids: vec![workspace.to_owned()], ..server }
}

/// rust-only: main #1129 "Assistant MCP inventory omits workspace-only connectors from global automation selection"
#[test]
fn assistant_mcp_inventory_omits_workspace_only_connectors_from_global_automation_selection() {
    let servers = vec![remote("gmail", "Gmail"), kept_for("ws-1", remote("project-only", "Project Only"))];
    let own = McpWorkspace { id: Some("ws-1".to_owned()), disabled: Vec::new() };
    let listed = run(servers, Some(&own));
    assert_eq!(listed.get("servers"), Some(&aiden_json::json!([{ "id": "gmail", "name": "Gmail" }])));
    assert_eq!(listed.get("totalEnabledServers").and_then(Value::as_i64), Some(1));
}

/// rust-only: main #1129 "withoutWorkspaceDisabledMcpServers enforces allowedWorkspaceIds strictly so workspace-only MCPs never leak"
#[test]
fn a_workspace_only_server_reaches_only_its_own_workspace() {
    let servers = vec![remote("global-mcp", "Global"), kept_for("ws-1", remote("ws1-only-mcp", "Project"))];
    let offered = |workspace: Option<McpWorkspace>| -> Vec<String> {
        let servers = without_workspace_disabled_mcp_servers(servers.clone(), workspace.as_ref());
        servers.into_iter().map(|server| server.id).collect()
    };
    let named = |id: &str| Some(McpWorkspace { id: Some(id.to_owned()), disabled: Vec::new() });
    assert_eq!(offered(named("ws-1")), ["global-mcp", "ws1-only-mcp"]);
    assert_eq!(offered(named("ws-2")), ["global-mcp"]);
    assert_eq!(offered(None), ["global-mcp"]);
    let off = McpWorkspace { id: Some("ws-1".to_owned()), disabled: vec!["ws1-only-mcp".to_owned()] };
    assert_eq!(offered(Some(off)), ["global-mcp"]);
}

#[test]
fn a_servers_workspaces_are_kept_when_saved_and_a_damaged_list_opens_it_to_nobody() {
    let record = |ids: Value| {
        aiden_json::json!({
            "id": "db", "name": "DB", "transport": "http", "url": "https://example.test", "enabled": true,
            "allowedWorkspaceIds": ids,
        })
    };
    let saved = parse_mcp_server(&record(aiden_json::json!([" ws-2 ", "ws-1", "", 7, "ws-2"]))).unwrap();
    assert_eq!(saved.allowed_workspace_ids, ["ws-1", "ws-2"]);
    assert_eq!(McpServer::from_value(&saved.to_value()), saved);
    for damaged in [aiden_json::json!([7]), aiden_json::json!("ws-1")] {
        let server = McpServer::from_value(&record(damaged));
        assert!(!server.allows_workspace(Some("ws-1")) && !server.allows_workspace(None));
    }
}
