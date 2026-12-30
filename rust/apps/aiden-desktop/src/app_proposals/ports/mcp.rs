//! `aiden_manage_mcp`.

use std::sync::Arc;

use aiden_chat_orchestration::app_tools::mcp::McpManagePort;
use aiden_feature_settings::SettingsHost as _;
use aiden_feature_settings::mcp::{McpHostCall, McpSaveOptions};
use aiden_json::{Value, json};
use aiden_mcp::server::{McpServer, McpTransport};

use super::super::host::{AppAction, Host};
use super::record;
use crate::hosts::settings::run_hooks_async;

/// The saved MCP servers, seen from one chat's workspace.
pub struct McpPort {
    pub host: Arc<Host>,
    pub workspace_id: Option<String>,
}

impl McpPort {
    fn find(&self, id: &str) -> Option<McpServer> {
        self.host.mcp.configured_servers().into_iter().find(|server| server.id == id)
    }

    fn need(&self, id: &str) -> Result<McpServer, String> {
        self.find(id).ok_or_else(|| format!("MCP server \"{id}\" was not found."))
    }
}

/// The saved object under `name` holds something.
fn holds(server: &Value, name: &str) -> Value {
    server.get(name).and_then(Value::as_object).is_some_and(|entries| !entries.is_empty()).into()
}

impl McpManagePort for McpPort {
    fn list_servers(&self) -> Result<Vec<Value>, String> {
        let live = self.host.mcp.live_statuses();
        let servers = self.host.mcp.configured_servers();
        Ok(servers
            .iter()
            .map(|server| {
                let stored = server.to_value();
                let live = live.iter().find(|status| status.server_id == server.id);
                record([
                    ("id", stored.get("id").cloned()),
                    ("name", stored.get("name").cloned()),
                    ("transport", stored.get("transport").cloned()),
                    ("enabled", Some(server.enabled.into())),
                    ("url", stored.get("url").cloned()),
                    ("command", stored.get("command").cloned()),
                    ("args", stored.get("args").cloned()),
                    ("presetId", stored.get("presetId").cloned()),
                    ("hasStoredHeaders", Some(holds(&stored, "headers"))),
                    ("hasStoredEnv", Some(holds(&stored, "env"))),
                    ("status", live.and_then(|live| live.state).map(|state| state.as_str().into())),
                    ("toolCount", live.and_then(|live| live.tool_count).map(Value::from)),
                ])
            })
            .collect())
    }

    fn server(&self, id: &str) -> Result<Option<Value>, String> {
        Ok(self.find(id).map(|server| server.to_value()))
    }

    fn test_server(&self, id: &str) -> Result<Value, String> {
        let server = self.need(id)?;
        let name = &server.name;
        if !server.enabled {
            return Err(format!("MCP server \"{name}\" is disabled. Propose enabling it before testing."));
        }
        let workspace = self.workspace_id.as_deref().map(|id| self.host.workspace(id)).transpose()?.flatten();
        let off = workspace.as_ref().and_then(|workspace| workspace.get("disabledMcpServerIds"));
        if off.and_then(Value::as_array).is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(&server.id))) {
            return Err(format!("MCP server \"{name}\" is turned off in this workspace."));
        }
        let allowed = &server.allowed_workspace_ids;
        if !allowed.is_empty() && !self.workspace_id.as_ref().is_some_and(|id| allowed.contains(id)) {
            return Err(format!("MCP server \"{name}\" is restricted to another workspace."));
        }
        if server.transport == McpTransport::Stdio && !run_hooks_async(self.host.mcp.approvals().is_approved(&server)) {
            return Ok(json!({
                "ok": false,
                "error": "This local stdio server has not been launch-approved yet. Ask the person to approve its command in Settings → Skills & Connectors → Connectors; no card can do that.",
            }));
        }
        let status = self.host.mcp.status(&server.id);
        Ok(if status.connected {
            json!({ "ok": true, "toolCount": status.tool_count })
        } else {
            record([("ok", Some(false.into())), ("error", status.error.map(Value::from))])
        })
    }

    fn disable_server(&self, id: &str) -> Result<Value, String> {
        self.host.check(AppAction::Change)?;
        let mut server = self.need(id)?;
        server.enabled = false;
        let name = server.name.clone();
        self.host.window.call(move |s| {
            match s.mcp_save(&server, McpSaveOptions { approve_launch: false, from_editor: false }) {
                McpHostCall::Ready(saved) => saved.map(drop),
                McpHostCall::Pending => Err("The MCP server is still being saved.".to_owned()),
            }
        })?;
        Ok(json!({ "disabled": true, "name": name }))
    }
}
