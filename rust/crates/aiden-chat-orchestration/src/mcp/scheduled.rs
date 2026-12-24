//! What scheduled checks and MCP push-event triggers need of [`super::McpManager`]: an all-or-nothing
//! tool listing for an unattended check, a hold on a connection that is already open, and word of
//! every connection that opens.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentTool;
use aiden_mcp::assistant::McpWorkspace;
use aiden_mcp::discovery::{
    DiscoveryServer, MCP_DISCOVERY_DEADLINES, McpServerDiscoveryResult, Settled, mcp_server_discovery_budget_ms,
    merge_mcp_server_discovery, race_deadline,
};
use aiden_mcp::identity::McpToolNamingServer;
use aiden_mcp::rpc::McpError;
use aiden_mcp::server::McpServer;

use super::{McpManager, lock};

type ConnectedListener = Arc<dyn Fn(&str) + Send + Sync>;

/// `connectedListeners`.
#[derive(Default)]
pub(super) struct ConnectedListeners {
    next: AtomicU64,
    listeners: Mutex<Vec<(u64, ConnectedListener)>>,
}

impl ConnectedListeners {
    pub(super) fn notify(&self, server_id: &str) {
        let listeners: Vec<ConnectedListener> = lock(&self.listeners).iter().map(|(_, l)| Arc::clone(l)).collect();
        for listener in listeners {
            listener(server_id);
        }
    }
}

impl McpManager {
    /// `onConnected(listener)`: called with the server's id whenever a connection opens. The
    /// returned function ends it.
    pub fn on_connected(&self, listener: ConnectedListener) -> impl FnOnce() + Send + 'static {
        let id = self.connected.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.connected.listeners).push((id, listener));
        let connected = Arc::downgrade(&self.connected);
        move || {
            if let Some(connected) = connected.upgrade() {
                lock(&connected.listeners).retain(|(entry, _)| *entry != id);
            }
        }
    }

    /// `retainExistingConnector(id)`: keeps an open connection from being closed as idle until the
    /// returned function is called. `None` when the server isn't connected; it never connects.
    pub fn retain_existing_connector(&self, server_id: &str) -> Option<impl Fn() + Send + Sync + 'static> {
        self.has_existing_connector(server_id).then(|| self.activity.begin(server_id))
    }

    /// `collectMcpAgentTools(servers, { strict: true })` for an unattended check: every server in
    /// `scope` (`None` = every configured one) answers live, or the check has no tools at all.
    /// Never served from a kept catalog. `workspace_id` is the task's, for a server kept for some.
    pub fn strict_tools(
        &self,
        scope: Option<&[String]>,
        workspace_id: Option<&str>,
    ) -> Result<Vec<Arc<dyn AgentTool>>, String> {
        self.reconcile_for_admission()?;
        let all = self.configured_servers();
        let selected = aiden_mcp::selection::selected_mcp_servers(&all, scope, workspace_id)?;
        // `admitMcpProviderAuthServers(…, strict)`.
        if selected.iter().any(|server| server.auth_provider.is_some()) {
            return Err(
                "Provider-authenticated MCP servers need a workspace chat you have open in Aiden Agent.".to_owned()
            );
        }
        let workspace = workspace_id.map(|id| McpWorkspace { id: Some(id.to_owned()), disabled: Vec::new() });
        let Some((active, naming)) = self.turn_servers(scope, workspace.as_ref(), false) else { return Ok(Vec::new()) };
        self.run_on_runtime(|| self.discover_strictly(&active, &naming)).map_err(|error| error.message().to_owned())
    }

    async fn discover_strictly(
        &self,
        servers: &[McpServer],
        naming: &[McpToolNamingServer],
    ) -> Result<Vec<Arc<dyn AgentTool>>, McpError> {
        let budget_ms = mcp_server_discovery_budget_ms(MCP_DISCOVERY_DEADLINES);
        let attempts = servers.iter().map(|server| async move {
            self.recent_failures.clear(&server.id);
            let generation = self.clients.generation(&server.id);
            let live = async {
                self.ensure_connected(server).await?;
                let tools = self.discover_server(server, naming).await?;
                if tools.from_cache { Err(McpError::io("The MCP connection was superseded.")) } else { Ok(tools) }
            };
            let result = match race_deadline(live, budget_ms, &format!("MCP server \"{}\"", server.name), None).await {
                Ok(result) => result,
                Err(error) => Err(error),
            };
            // `discoverMcpServer` remembers and shows a strict failure like any other.
            if let Err(error) = &result {
                self.live_reconnector().record_failure(&server.id, generation, error);
            }
            result
        });
        let mut executables = std::collections::HashMap::new();
        let mut settled = Vec::new();
        for result in futures_util::future::join_all(attempts).await {
            settled.push(match result {
                Ok(tools) => {
                    executables.extend(tools.exec);
                    Settled::Fulfilled(McpServerDiscoveryResult { tools: tools.metadata })
                }
                Err(error) => Settled::Rejected(error),
            });
        }
        let named: Vec<DiscoveryServer> =
            servers.iter().map(|server| DiscoveryServer::new(server.name.clone())).collect();
        let merged = merge_mcp_server_discovery(&named, &settled, true, None)?;
        Ok(merged.iter().filter_map(|tool| executables.remove(&tool.name)).collect())
    }
}
