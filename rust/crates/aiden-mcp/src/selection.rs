//! `main/services/mcp-selection.ts`: resolve an exact persisted MCP scope against the current
//! configured identities.

use crate::exposure::mcp_server_offers_tools;
use crate::server::McpServer;

/// `selectedMcpServers`: with no scope, every enabled server; with a scope, exactly those.
///
/// An approved scope that names a server switched off for the model or kept for another workspace
/// fails closed: the run reports it instead of silently running without its tools.
pub fn selected_mcp_servers(
    configured: &[McpServer],
    server_ids: Option<&[String]>,
    workspace_id: Option<&str>,
) -> Result<Vec<McpServer>, String> {
    let Some(server_ids) = server_ids else {
        return Ok(configured.iter().filter(|server| server.enabled).cloned().collect());
    };
    let mut selected = Vec::with_capacity(server_ids.len());
    for id in server_ids {
        let Some(server) = configured.iter().find(|server| &server.id == id) else {
            return Err(format!("The approved MCP server \"{id}\" no longer exists."));
        };
        if !server.enabled {
            return Err(format!("MCP server \"{}\" is disabled.", server.name));
        }
        if !mcp_server_offers_tools(Some(server.exposure)) {
            return Err(format!(
                "MCP server \"{}\" is off for the model. Turn it on in Settings → Skills & Connectors → Connectors or edit this task.",
                server.name
            ));
        }
        if !server.allows_workspace(workspace_id) {
            return Err(format!(
                "MCP server \"{}\" is restricted to a specific workspace and cannot be used here.",
                server.name
            ));
        }
        selected.push(server.clone());
    }
    Ok(selected)
}
