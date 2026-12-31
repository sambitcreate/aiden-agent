//! Clients of the connectors the person already opened (`withBotConnectorMcpClient` in
//! `main/services/mcp.ts`), for the watches of Bots and of tasks.

use std::sync::Arc;

use aiden_bot_routine_events::composio_source_inspection::{
    BotConnectorMcpClientPort, ClientAction, ClientOutput, HostResult,
};
use aiden_bot_routine_events::connector_types::BotConnectorWatchError;
use aiden_bot_routine_events::util::{AbortSignal, BoxFuture};
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_chat_orchestration::mcp::controls::McpSecretStore;
use aiden_core::EnvSnapshot;
use aiden_json::Value as JsonValue;
use aiden_mcp::credentials::resolve_mcp_connection_credentials;
use aiden_mcp::exposure::mcp_server_offers_tools;
use aiden_mcp::inventory::{
    McpToolCallParams, McpToolInventoryLimits, call_mcp_tool, list_mcp_tool_inventory, list_mcp_tool_page,
};
use aiden_mcp::rpc::{CallOptions, McpClient, McpError};
use aiden_mcp::secret_groups::McpServerSecretScope;
use aiden_mcp::server::McpServer;
use async_trait::async_trait;

use crate::app::App;
use crate::bots::connector_transport::{DesktopCredentialDeps, build_mcp_transport};

type ConfiguredServers = Arc<dyn Fn() -> Vec<McpServer> + Send + Sync>;
type ExistingConnector = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// What a grant stores for a saved connector (`BotMcpIdentities::fingerprint`). It may read a
/// credential, so it is asked off the async threads.
pub type ConnectionFingerprint = Arc<dyn Fn(&str, &BotAbortSignal) -> Result<Option<String>, String> + Send + Sync>;

/// The saved connectors, and the connections among them that are already open.
#[derive(Clone)]
pub struct OpenConnectors {
    pub configured_servers: ConfiguredServers,
    pub existing_connector: ExistingConnector,
    pub with_client: DesktopWithConnectorClient,
}

impl OpenConnectors {
    /// The app's own.
    pub fn of(app: &App) -> Self {
        let mcp = Arc::clone(&app.services.mcp);
        let configured_servers: ConfiguredServers = Arc::new(move || mcp.configured_servers());
        let mcp = Arc::clone(&app.services.mcp);
        let existing_connector: ExistingConnector =
            Arc::new(move |server_id: &str| mcp.has_existing_connector(server_id));
        let identities = app.services.bots.runtime.catalog.mcp_identities();
        let with_client = production_with_connector_client(
            Arc::clone(&configured_servers),
            Arc::clone(&existing_connector),
            Some(crate::hosts::mcp_controls::mcp_secret_store(app)),
            Some(Arc::clone(app.services.mcp.approvals())),
            app.env.env_snapshot.clone(),
            Arc::new(move |server_id, signal| identities.fingerprint(server_id, signal)),
        );
        Self { configured_servers, existing_connector, with_client }
    }
}

/// `trustedComposioServer`: the saved Composio connector, as its preset made it and already
/// connected. `validate_preset` is off only where a loopback server stands in for it.
pub(crate) fn trusted_calendar_server(
    configured_servers: &ConfiguredServers,
    existing_connector: &ExistingConnector,
    validate_preset: bool,
    server_id: &str,
) -> HostResult<McpServer> {
    let review = "Review the saved Composio connection in Settings → Skills & Connectors → Connectors.";
    let Some(server) = configured_servers().into_iter().find(|candidate| candidate.id == server_id) else {
        return Err(BotConnectorWatchError::unavailable(review));
    };
    if !server.enabled || !mcp_server_offers_tools(Some(server.exposure)) || !server.hidden_tools.is_empty() {
        return Err(BotConnectorWatchError::unavailable(review));
    }
    if validate_preset && !aiden_composio::service_tool::is_composio_service_server(&server) {
        return Err(BotConnectorWatchError::unavailable("Restore the trusted Composio preset."));
    }
    if !existing_connector(&server.id) {
        return Err(BotConnectorWatchError::unavailable(
            "Connect Composio in the foreground first. Calendar watches never reconnect it.",
        ));
    }
    Ok(server)
}

/// Opens a live client for one configured connector and runs `action` on its port. The desktop
/// implementation requires an already-open connection and opens a disposable real client; tests
/// point the same client port at a loopback MCP server.
pub type DesktopWithConnectorClient = Arc<
    dyn Fn(McpServer, AbortSignal, bool, ClientAction) -> BoxFuture<'static, HostResult<ClientOutput>> + Send + Sync,
>;

fn server_connection_snapshot(server: &McpServer) -> JsonValue {
    aiden_mcp::credentials::mcp_credential_connection_snapshot(server)
}

/// The production connector client opener: refuses when the person has not connected the server
/// in the foreground, otherwise resolves the saved credentials, connects a disposable real MCP
/// client and runs `action` under the live configuration check.
pub fn production_with_connector_client(
    configured_servers: Arc<dyn Fn() -> Vec<McpServer> + Send + Sync>,
    existing_connector: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    secrets: Option<Arc<dyn McpSecretStore>>,
    approvals: Option<Arc<aiden_mcp::approvals::McpStdioApprovalStore>>,
    environment: EnvSnapshot,
    connection_fingerprint: ConnectionFingerprint,
) -> DesktopWithConnectorClient {
    Arc::new(move |server, signal, _foreground, action| {
        let configured_servers = Arc::clone(&configured_servers);
        let existing_connector = Arc::clone(&existing_connector);
        let secrets = secrets.clone();
        let approvals = approvals.clone();
        let environment = environment.clone();
        let connection_fingerprint = Arc::clone(&connection_fingerprint);
        Box::pin(async move {
            if !existing_connector(&server.id) {
                return Err(BotConnectorWatchError::unavailable(
                    "Connect this connector in Settings → Skills & Connectors → Connectors first. Watches never open a new approval session.",
                ));
            }
            let expected = server_connection_snapshot(&server);
            let server_id = server.id.clone();
            let current_servers = Arc::clone(&configured_servers);
            let check_configured = Arc::new(move || {
                let found = (current_servers)().into_iter().find(|candidate| candidate.id == server_id);
                match found {
                    Some(candidate) if server_connection_snapshot(&candidate) == expected => Ok(()),
                    _ => Err("This connector's saved configuration changed.".to_owned()),
                }
            });
            // This connection's runtime secrets, removed when the operation ends.
            let scope = McpServerSecretScope::open(&server.id);
            let client = open_mcp_client(&server, &signal, &secrets, &approvals, &environment, &scope)
                .await
                .map_err(BotConnectorWatchError::unavailable)?;
            // After the connection: a sign-in or key that changed since then has another identity.
            let fingerprint = fingerprint_of(connection_fingerprint, server.id.clone(), signal.clone()).await;
            let fingerprint = match fingerprint.and_then(|found| check_configured().map(|()| found)) {
                Ok(fingerprint) => fingerprint,
                Err(error) => {
                    client.close().await.ok();
                    return Err(BotConnectorWatchError::unavailable(error));
                }
            };
            let port: Arc<dyn BotConnectorMcpClientPort> = Arc::new(DesktopMcpClientPort {
                client,
                signal: signal.clone(),
                fingerprint,
                assert_current: check_configured,
                close_runtime: tokio::runtime::Handle::try_current().ok(),
            });
            action(port).await
        })
    })
}

/// Opens one disposable real MCP client to `server` (never the network except the configured
/// endpoint; tests drive it against a loopback MCP server).
async fn open_mcp_client(
    server: &McpServer,
    signal: &AbortSignal,
    secrets: &Option<Arc<dyn McpSecretStore>>,
    approvals: &Option<Arc<aiden_mcp::approvals::McpStdioApprovalStore>>,
    environment: &EnvSnapshot,
    scope: &McpServerSecretScope,
) -> Result<Arc<McpClient>, String> {
    let signal = signal.clone();
    let deps = DesktopCredentialDeps {
        secrets: secrets.clone(),
        approvals: approvals.clone(),
        is_current: {
            let signal = signal.clone();
            Arc::new(move || !signal.is_aborted())
        },
    };
    let resolved = resolve_mcp_connection_credentials(server, &deps).await?;
    scope.replace(&resolved)?;
    let abort = signal.for_mcp();
    let current = {
        let signal = signal.clone();
        Arc::new(move || !signal.is_aborted())
    };
    let transport = build_mcp_transport(&resolved, environment, current)?;
    let client = Arc::new(McpClient::new("aiden-desktop-bot-routines", "0.5.0"));
    client.connect(transport).await.map_err(|error| error.message().to_owned())?;
    if signal.is_aborted() {
        client.close().await.ok();
        return Err("This operation was aborted".to_owned());
    }
    drop(abort);
    Ok(client)
}

async fn fingerprint_of(
    find: ConnectionFingerprint,
    server_id: String,
    signal: AbortSignal,
) -> Result<Option<String>, String> {
    let stop = BotAbortSignal::new();
    let work = {
        let stop = stop.clone();
        tokio::task::spawn_blocking(move || find(&server_id, &stop))
    };
    tokio::select! {
        found = work => found.map_err(|error| error.to_string())?,
        reason = signal.cancelled() => {
            stop.abort(reason.clone());
            Err(reason)
        }
    }
}

/// One real live client wrapped as the connector watch client port.
pub(super) struct DesktopMcpClientPort {
    pub(super) client: Arc<McpClient>,
    pub(super) signal: AbortSignal,
    pub(super) fingerprint: Option<String>,
    pub(super) assert_current: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    pub(super) close_runtime: Option<tokio::runtime::Handle>,
}

impl Drop for DesktopMcpClientPort {
    fn drop(&mut self) {
        let Some(runtime) = self.close_runtime.clone() else { return };
        let client = Arc::clone(&self.client);
        drop(runtime.spawn(async move {
            client.close().await.ok();
        }));
    }
}

impl DesktopMcpClientPort {
    fn check(&self) -> Result<(), String> {
        self.signal.check()?;
        if self.client.is_closed() {
            return Err("The approved connector session ended.".to_owned());
        }
        (self.assert_current)()
    }
}

fn mcp_call_options(signal: &AbortSignal, abort: &aiden_mcp::rpc::AbortSignal, timeout_ms: u64) -> CallOptions {
    CallOptions {
        timeout_ms: Some(timeout_ms),
        signal: Some(abort.clone()),
        on_progress: None,
        before_send: Some({
            let signal = signal.clone();
            Arc::new(move || signal.check().map_err(McpError::io))
        }),
    }
}

#[async_trait]
impl BotConnectorMcpClientPort for DesktopMcpClientPort {
    fn assert_current(&self) -> Result<(), String> {
        self.check()
    }

    fn connection_fingerprint(&self) -> Option<String> {
        self.fingerprint.clone()
    }

    fn attest_connection_fingerprint(&self, _fingerprint: &str) {}

    async fn list(
        &self,
        limits: Option<McpToolInventoryLimits>,
    ) -> Result<Vec<aiden_bots::mcp_inventory::BotMcpRemoteTool>, String> {
        self.check()?;
        let abort = self.signal.for_mcp();
        let client = Arc::clone(&self.client);
        let list_signal = abort.signal.clone();
        let assert_current = {
            let current = self.assert_current.clone();
            let signal = self.signal.clone();
            let client = Arc::clone(&self.client);
            Arc::new(move || -> Result<(), McpError> {
                signal.check().map_err(McpError::io)?;
                if client.is_closed() {
                    return Err(McpError::io("The approved connector session ended."));
                }
                current().map_err(McpError::io)
            })
        };
        let list_page_client = Arc::clone(&client);
        let tools = list_mcp_tool_inventory(aiden_mcp::inventory::McpToolInventoryOptions {
            list_page: Arc::new(move |cursor, _page_signal| {
                let client = Arc::clone(&list_page_client);
                let list_signal = list_signal.clone();
                Box::pin(async move {
                    let options = CallOptions {
                        timeout_ms: Some(15_000),
                        signal: Some(list_signal.clone()),
                        on_progress: None,
                        before_send: None,
                    };
                    list_mcp_tool_page(client.as_ref(), cursor, options, None, None).await
                })
            }),
            signal: Some(abort.signal.clone()),
            assert_current,
            limits,
        })
        .await
        .map_err(|error| error.message().to_owned())?;
        tools
            .into_iter()
            .map(|tool| {
                aiden_json::from_value::<aiden_bots::mcp_inventory::BotMcpRemoteTool>(tool).map_err(|e| e.to_string())
            })
            .collect()
    }

    async fn call(&self, name: &str, args: JsonValue) -> Result<JsonValue, String> {
        self.check()?;
        let abort = self.signal.for_mcp();
        let options = mcp_call_options(&self.signal, &abort.signal, 15_000);
        let result = call_mcp_tool(
            self.client.as_ref(),
            McpToolCallParams { name: name.to_owned(), arguments: Some(args) },
            options,
        )
        .await
        .map_err(|error| error.message().to_owned())?;
        self.check()?;
        Ok(result.to_value())
    }
}
