//! What work with exact connectors and MCP push-event triggers need of [`super::McpManager`]: an
//! all-or-nothing tool listing for a Bot's turn, a routine or an unattended check, a hold on a
//! connection that is already open, and word of every connection that opens.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::CancelSignal;
use aiden_mcp::assistant::McpWorkspace;
use aiden_mcp::discovery::{
    DiscoveryServer, MCP_DISCOVERY_DEADLINES, McpServerDiscoveryResult, Settled, mcp_server_discovery_budget_ms,
    merge_mcp_server_discovery, race_deadline,
};
use aiden_mcp::failure_diagnostics::McpDiagnosticServer;
use aiden_mcp::identity::McpToolNamingServer;
use aiden_mcp::inventory::bot_connector_inventory_server;
use aiden_mcp::rpc::McpError;
use aiden_mcp::server::McpServer;

use super::{McpManager, McpTurnTools, lock};

/// Why a stopped caller of [`McpManager::strict_tools`] has no tools.
const STOPPED: &str = "This operation was aborted";

/// How often a caller without a signal of its own is asked whether it still waits.
const ASK_WHETHER_WANTED_EVERY: std::time::Duration = std::time::Duration::from_millis(25);

type ConnectedListener = Arc<dyn Fn(&str) + Send + Sync>;

/// The servers to ask, and the naming set of all.
type AskedServers = (Vec<McpServer>, Vec<McpToolNamingServer>);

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

/// The Stop of a caller that no longer waits.
struct CancelOnDrop(CancelSignal);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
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

    /// `collectMcpAgentTools(servers, { strict: true })`: every server in `scope` (`None` = every
    /// configured one) answers live, or the caller gets the reason and no tools at all. For work that
    /// was given exact connectors: a Bot's turn, a routine or an unattended check.
    ///
    /// Never served from a kept catalog, and tried at once even when the server failed a moment ago.
    /// `workspace_id` is the task's, for a server kept for some workspaces. Cancelling `stop` ends the
    /// wait at once, and every attempt to connect that only this caller waited for.
    pub fn strict_tools(
        &self,
        scope: Option<&[String]>,
        workspace_id: Option<&str>,
        stop: Option<&CancelSignal>,
    ) -> Result<McpTurnTools, String> {
        let Some((servers, naming)) = self.strict_servers(scope, workspace_id)? else {
            return Ok(McpTurnTools::default());
        };
        self.run_on_runtime(|| self.discover_unless_stopped(&servers, &naming, stop))
            .map_err(|error| error.message().to_owned())
    }

    /// [`Self::strict_tools`] that holds no thread. Dropping the future is the Stop.
    pub async fn strict_tools_or_drop(
        self: &Arc<Self>,
        scope: Option<&[String]>,
        workspace_id: Option<&str>,
    ) -> Result<McpTurnTools, String> {
        let Some((servers, naming)) = self.strict_servers(scope, workspace_id)? else {
            return Ok(McpTurnTools::default());
        };
        let dropped = CancelOnDrop(CancelSignal::new());
        let (manager, stop) = (Arc::clone(self), dropped.0.clone());
        let discovery = self
            .mcp_runtime()
            .spawn(async move { manager.discover_unless_stopped(&servers, &naming, Some(&stop)).await });
        discovery.await.map_err(|error| error.to_string())?.map_err(|error| error.message().to_owned())
    }

    /// Asks the servers in `scope` once, as a chat's turn does: one that doesn't answer is remembered
    /// and shown like any other failure, and one that failed a moment ago is left alone. Dropping the
    /// future is the Stop.
    pub async fn try_connectors_or_drop(self: &Arc<Self>, scope: &[String]) {
        let Some((servers, naming)) = self.turn_servers(Some(scope), None, false) else { return };
        let dropped = CancelOnDrop(CancelSignal::new());
        let (manager, stop) = (Arc::clone(self), dropped.0.clone());
        let asked = self.mcp_runtime().spawn(async move {
            manager.unless_stopped(&servers, &stop, manager.discover_turn_tools(&servers, &naming, false)).await;
        });
        drop(asked.await);
    }

    /// The servers `scope` names, or why one of them can't be used here.
    fn strict_servers(
        &self,
        scope: Option<&[String]>,
        workspace_id: Option<&str>,
    ) -> Result<Option<AskedServers>, String> {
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
        let Some((mut active, naming)) = self.turn_servers(scope, workspace.as_ref(), false) else {
            return Ok(None);
        };
        // A watch only uses connections that are already open.
        if bot_connector_inventory_server().is_some() {
            active.retain(|server| self.has_existing_connector(&server.id));
        }
        Ok(Some((active, naming)))
    }

    async fn discover_unless_stopped(
        &self,
        servers: &[McpServer],
        naming: &[McpToolNamingServer],
        stop: Option<&CancelSignal>,
    ) -> Result<McpTurnTools, McpError> {
        let Some(stop) = stop else { return self.discover_strictly(servers, naming).await };
        let found = self.unless_stopped(servers, stop, self.discover_strictly(servers, naming)).await;
        found.unwrap_or_else(|| Err(McpError::io(STOPPED)))
    }

    /// What `discovery` of `servers` found, unless `stop` came first: then nobody waits any more, and
    /// the attempts to connect end too.
    async fn unless_stopped<T>(
        &self,
        servers: &[McpServer],
        stop: &CancelSignal,
        discovery: impl Future<Output = T>,
    ) -> Option<T> {
        tokio::select! {
            biased;
            () = stop.cancelled() => {}
            found = discovery => return Some(found),
        }
        for server in servers {
            let (clients, id) = (Arc::clone(&self.clients), server.id.clone());
            tokio::spawn(async move { clients.end_unwanted_attempt(&id).await });
        }
        None
    }

    /// [`Self::unless_stopped`] for a caller that can only be asked whether it still waits.
    pub(super) async fn unless_given_up<T>(
        &self,
        server: &McpServer,
        given_up: &(dyn Fn() -> bool + Sync),
        look: impl Future<Output = T>,
    ) -> Result<T, McpError> {
        let stop = CancelSignal::new();
        let asked_again = async {
            while !given_up() {
                tokio::time::sleep(ASK_WHETHER_WANTED_EVERY).await;
            }
            stop.cancel();
            std::future::pending::<Option<T>>().await
        };
        let found = tokio::select! {
            found = self.unless_stopped(std::slice::from_ref(server), &stop, look) => found,
            never = asked_again => never,
        };
        found.ok_or_else(|| McpError::io(STOPPED))
    }

    async fn discover_strictly(
        &self,
        servers: &[McpServer],
        naming: &[McpToolNamingServer],
    ) -> Result<McpTurnTools, McpError> {
        let budget_ms = mcp_server_discovery_budget_ms(MCP_DISCOVERY_DEADLINES);
        let attempts = servers.iter().map(|server| async move {
            let generation = self.clients.generation(&server.id);
            let live = async {
                self.ensure_connected(server).await?;
                // The failure of an earlier attempt says nothing about the connection that is open now.
                self.recent_failures.clear(&server.id);
                self.discover_server(server, naming, true).await
            };
            let result = match race_deadline(live, budget_ms, &format!("MCP server \"{}\"", server.name), None).await {
                Ok(result) => result,
                Err(error) => Err(error),
            };
            // `discoverMcpServer` remembers and shows a strict failure like any other.
            match &result {
                Ok(_) => self.diagnostics().recovered(&McpDiagnosticServer::from(server)),
                Err(error) => self.live_reconnector().record_failure(&server.id, generation, error),
            }
            result
        });
        let mut executables = HashMap::new();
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
        let mut turn = McpTurnTools::default();
        for tool in merge_mcp_server_discovery(&named, &settled, true, None)? {
            if let Some(executable) = executables.remove(&tool.name) {
                turn.tools.push(self.exposed.expose(executable, &tool));
                turn.metadata.push(tool);
            }
        }
        Ok(turn)
    }
}
