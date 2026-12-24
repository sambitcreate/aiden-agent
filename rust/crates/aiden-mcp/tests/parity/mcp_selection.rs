//! port-of: main/services/mcp-selection.test.ts

use aiden_mcp::exposure::McpExposure;
use aiden_mcp::selection::selected_mcp_servers;
use aiden_mcp::server::{McpServer, McpTransport};

fn remote(id: &str, enabled: bool) -> McpServer {
    McpServer {
        id: id.to_owned(),
        name: format!("{}{}", id[..1].to_uppercase(), &id[1..]),
        transport: McpTransport::Http,
        url: Some("https://example.test".to_owned()),
        enabled,
        ..McpServer::default()
    }
}

fn configured() -> Vec<McpServer> {
    vec![remote("gmail", true), remote("notion", false)]
}

fn ids(servers: &[McpServer]) -> Vec<String> {
    servers.iter().map(|server| server.id.clone()).collect()
}

/// ts: exact scheduled MCP scope never inherits later enabled servers
#[test]
fn exact_scheduled_mcp_scope_never_inherits_later_enabled_servers() {
    assert_eq!(ids(&selected_mcp_servers(&configured(), Some(&["gmail".to_owned()]), None).unwrap()), ["gmail"]);
    let mut extended = configured();
    extended.push(McpServer { id: "slack".to_owned(), name: "Slack".to_owned(), ..remote("gmail", true) });
    assert_eq!(ids(&selected_mcp_servers(&extended, Some(&["gmail".to_owned()]), None).unwrap()), ["gmail"]);
    assert_eq!(selected_mcp_servers(&configured(), Some(&[]), None).unwrap(), Vec::<McpServer>::new());
}

/// ts: legacy all-server access stays enabled-only and exact access fails closed
#[test]
fn legacy_all_server_access_stays_enabled_only_and_exact_access_fails_closed() {
    assert_eq!(ids(&selected_mcp_servers(&configured(), None, None).unwrap()), ["gmail"]);
    let disabled = selected_mcp_servers(&configured(), Some(&["notion".to_owned()]), None).unwrap_err();
    assert!(disabled.to_lowercase().contains("disabled"), "{disabled}");
    let missing = selected_mcp_servers(&configured(), Some(&["missing".to_owned()]), None).unwrap_err();
    assert!(missing.to_lowercase().contains("no longer exists"), "{missing}");
}

/// ts: an approved schedule naming a server switched off for the model fails instead of running without it
#[test]
fn an_approved_schedule_naming_a_server_switched_off_for_the_model_fails_instead_of_running_without_it() {
    let mut hidden = configured();
    hidden.push(McpServer {
        id: "drive".to_owned(),
        name: "Drive".to_owned(),
        exposure: McpExposure::Hidden,
        ..remote("gmail", true)
    });
    let error = selected_mcp_servers(&hidden, Some(&["gmail".to_owned(), "drive".to_owned()]), None).unwrap_err();
    assert!(error.contains("\"Drive\" is off for the model"), "{error}");
    // A server that only hides some tools still runs.
    let partial = vec![McpServer { hidden_tools: vec!["send".to_owned()], ..remote("gmail", true) }];
    assert_eq!(ids(&selected_mcp_servers(&partial, Some(&["gmail".to_owned()]), None).unwrap()), ["gmail"]);
}

/// rust-only: main #1129 "exact selection enforces allowedWorkspaceIds and rejects no-workspace use of workspace-only servers"
#[test]
fn exact_selection_enforces_allowed_workspace_ids_and_rejects_no_workspace_use_of_workspace_only_servers() {
    let mut servers = configured();
    servers.push(McpServer { allowed_workspace_ids: vec!["ws-1".to_owned()], ..remote("project", true) });
    let project = ["gmail".to_owned(), "project".to_owned()];
    // A scheduled task that names servers has no workspace, so it fails closed too.
    for workspace in [None, Some("ws-2")] {
        let error = selected_mcp_servers(&servers, Some(&project), workspace).unwrap_err();
        assert!(error.contains("restricted to a specific workspace"), "{error}");
    }
    assert_eq!(ids(&selected_mcp_servers(&servers, Some(&project), Some("ws-1")).unwrap()), project);
    assert_eq!(ids(&selected_mcp_servers(&servers, Some(&project[..1]), None).unwrap()), ["gmail"]);
}
