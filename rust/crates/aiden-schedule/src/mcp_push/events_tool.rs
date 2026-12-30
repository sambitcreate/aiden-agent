//! The agent tool `list_mcp_events`: what the MCP servers that are already connected can push, so a
//! task can be proposed that waits for it (`createListMcpEventsTool` in
//! `main/services/mcp-push-events.ts`).

use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::mcp_push::{McpLiveClientLike, list_mcp_push_events};
use crate::server_requests::ask_servers;

pub const LIST_MCP_EVENTS_TOOL_NAME: &str = "list_mcp_events";
pub const LIST_MCP_EVENTS_TOOL_LABEL: &str = "List MCP Events";
pub const LIST_MCP_EVENTS_TOOL_DESCRIPTION: &str = "List push events, list_changed notifications, and subscribable resources advertised by currently connected MCP servers. Inspects only already-connected servers and never opens new connections.";

pub fn list_mcp_events_tool_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "serverId": {
                "type": "string",
                "description": "Optional configured MCP server ID to inspect. Omit to inspect all currently connected MCP servers."
            }
        },
        "additionalProperties": false
    })
}

/// A configured server whose connection is open.
pub struct ConnectedMcpServer {
    pub id: String,
    pub name: String,
    pub client: Arc<dyn McpLiveClientLike>,
}

/// `execute`: the events of every connected server, or of the one `args` names, in the order of
/// `connected`. A server that does not answer holds up no other.
pub async fn list_connected_mcp_events(args: &Value, connected: Vec<ConnectedMcpServer>) -> Value {
    let requested = args.get("serverId").and_then(Value::as_str).map(str::trim).filter(|id| !id.is_empty());
    let targets: Vec<_> =
        connected.into_iter().filter(|server| requested.is_none_or(|requested| server.id == requested)).collect();
    if let Some(requested) = requested.filter(|_| targets.is_empty()) {
        return json!({
            "serverId": requested,
            "connected": false,
            "events": [],
            "message": format!("MCP server \"{requested}\" is not currently connected. Connect it first to inspect its push events."),
        });
    }
    let (mut servers, mut events, mut errors) = (Vec::new(), Vec::new(), Vec::new());
    let answers = ask_servers(&targets, |server| list_mcp_push_events(&server.id, server.client.as_ref())).await;
    for (server, answer) in targets.iter().zip(answers) {
        let mut listed = Map::from_iter([("serverId".to_owned(), json!(server.id))]);
        if !server.name.is_empty() {
            listed.insert("name".to_owned(), json!(server.name));
        }
        servers.push(Value::Object(listed));
        match answer {
            Ok(found) => events.extend(found),
            Err(error) => errors.push(json!({ "serverId": server.id, "error": error })),
        }
    }
    let mut payload = json!({ "servers": servers, "events": events });
    if !errors.is_empty() {
        payload["errors"] = json!(errors);
    }
    payload
}
