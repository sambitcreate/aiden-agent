//! The detached half of [`super::McpManager`]: reaching a server's live connection from a built tool,
//! a resource read or a background refresh, connecting again when idle expiry closed it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::EnvSnapshot;
use aiden_json::Value;
use aiden_mcp::admission::McpAdmissionQueue;
use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::config_lease::{McpConfigurationLease, McpConfigurationLeaseRegistry};
use aiden_mcp::connection::{Current, GenerationBoundConnectionCache};
use aiden_mcp::discovery::{McpConnectionActivity, McpRecentFailures};
use aiden_mcp::fetch_policy::{McpFetch, SystemFetch};
use aiden_mcp::identity::McpToolNamingServer;
use aiden_mcp::inventory::{GuardedMcpInventory, McpInventoryClient, McpToolInventoryCache};
use aiden_mcp::resources::{LiveResourceClient, McpResourceClient};
use aiden_mcp::rpc::{CallOptions, McpClient, McpError, McpErrorKind, McpFuture};
use aiden_mcp::server::McpServer;
use aiden_mcp::status_events::McpLiveStatusRegistry;

use super::cli_config::{CliConfig, connection_key};
use super::closing::{McpClosings, StdioServers};
use super::tool_catalogs::{LiveListing, McpToolCatalogs, public_tool_summaries, shows_resources};
use super::transport_factory::{ConnectionOwner, TransportFactory};
use super::{
    BuiltTools, CLIENT_NAME, CLIENT_VERSION, IdleSweepSlot, ManagerCredentialDeps, OAuthSlot, ServerCatalog, controls,
    has_resources, inventory_reader, lock, provider_auth, schedule_idle_sweep_on,
};

/// Detached reconnection handle (`withLiveClient` in `main/services/mcp.ts:404-419`): lets built
/// tools and resource clients transparently reconnect a connection closed by idle expiry under
/// the same generation without keeping `McpManager` or its tokio runtime alive past `Drop`.
#[derive(Clone)]
pub(super) struct LiveClientReconnector {
    pub(super) clients: Arc<GenerationBoundConnectionCache<McpClient, McpError>>,
    pub(super) snapshots: Arc<Mutex<HashMap<String, (usize, String)>>>,
    pub(super) inventory_cache: Arc<McpToolInventoryCache<GuardedMcpInventory>>,
    pub(super) admission: Arc<McpAdmissionQueue>,
    pub(super) leases: Arc<McpConfigurationLeaseRegistry>,
    pub(super) recent_failures: Arc<McpRecentFailures>,
    pub(super) activity: Arc<McpConnectionActivity>,
    pub(super) connected: Arc<super::scheduled::ConnectedListeners>,
    pub(super) status_registry: McpLiveStatusRegistry,
    pub(super) approvals: Arc<McpStdioApprovalStore>,
    pub(super) env: EnvSnapshot,
    pub(super) cli: Option<CliConfig>,
    pub(super) connector_apps: bool,
    pub(super) secrets: Arc<Mutex<Option<Arc<dyn controls::McpSecretStore>>>>,
    pub(super) oauth: OAuthSlot,
    pub(super) provider_auth: Arc<Mutex<Option<Arc<provider_auth::McpProviderAuthService>>>>,
    pub(super) http_fetch: Arc<Mutex<Option<Arc<dyn McpFetch>>>>,
    pub(super) closed: Arc<AtomicBool>,
    pub(super) idle_sweep: Arc<Mutex<IdleSweepSlot>>,
    pub(super) catalogs: Option<Arc<McpToolCatalogs>>,
    pub(super) built: Arc<BuiltTools>,
    pub(super) closings: Arc<McpClosings>,
    pub(super) stdio: Arc<StdioServers>,
}

impl LiveClientReconnector {
    fn assert_generation(&self, server_id: &str, generation: u64) -> Result<(), McpError> {
        if self.closed.load(Ordering::SeqCst) || self.clients.generation(server_id) != generation {
            return Err(McpError::io("The MCP connection was superseded."));
        }
        Ok(())
    }

    /// `recordFailure`: remembers a failed discovery or prewarm, so the server is not retried for a
    /// while, and shows it in Settings. Cancellation says nothing about the server, and a superseded
    /// generation's failure says nothing about its replacement.
    pub(super) fn record_failure(&self, server_id: &str, generation: u64, error: &McpError) {
        if matches!(error.kind(), McpErrorKind::Cancelled) || self.clients.generation(server_id) != generation {
            return;
        }
        self.recent_failures.record(server_id, generation, error.clone());
        self.status_registry.failed(server_id, error.message());
    }

    /// What every complete live listing publishes: Settings' tool list and the kept catalog. A
    /// connected-app watch and a provider-authenticated connection keep no catalog.
    pub(super) fn record_live_inventory(
        &self,
        server: &McpServer,
        generation: u64,
        lease: &McpConfigurationLease,
        client: &McpClient,
        inventory: &GuardedMcpInventory,
    ) {
        let resources = has_resources(client);
        let public = public_tool_summaries(server, &inventory.tools);
        self.status_registry.inventory(&server.id, public.len(), shows_resources(server, resources), Some(&public));
        if aiden_mcp::inventory::bot_connector_inventory_server().is_some() {
            return;
        }
        if let Some(catalogs) = &self.catalogs {
            let listing = LiveListing { server, inventory, resources, instructions: client.instructions() };
            catalogs.record(&listing, lease, &|| self.assert_generation(&server.id, generation).is_ok());
        }
    }

    /// Lists `client`'s tools and publishes the listing.
    pub(super) async fn listed(
        &self,
        server: &McpServer,
        generation: u64,
        lease: &McpConfigurationLease,
        client: Arc<McpClient>,
    ) -> Result<ServerCatalog, McpError> {
        lease.assert_current().map_err(McpError::io)?;
        let inv_client: Arc<dyn McpInventoryClient> = client.clone();
        let inventory = self.inventory_cache.load(&inv_client, inventory_reader(&client), None, false).await?;
        lease.assert_current().map_err(McpError::io)?;
        self.record_live_inventory(server, generation, lease, &client, &inventory);
        Ok(ServerCatalog {
            generation,
            identity: inventory.guard.identity(),
            inventory,
            resources: has_resources(&client),
            instructions: client.instructions(),
            client: Some(client),
        })
    }

    /// `discoverMcpServer(server, { forceLive: true })`: connect under `generation`, list, and build
    /// the tools, so the next turn and the context meter have them without waiting.
    pub(super) async fn refresh(
        &self,
        server: &McpServer,
        naming: &[McpToolNamingServer],
        generation: u64,
        lease: &McpConfigurationLease,
    ) -> Result<(), McpError> {
        let catalog = self
            .with_live_client(server, generation, None, |client| self.listed(server, generation, lease, client))
            .await?;
        self.assert_generation(&server.id, generation)?;
        drop(self.server_tools(server, naming, catalog, lease));
        self.recent_failures.clear(&server.id);
        Ok(())
    }

    async fn resolve_live(
        &self,
        server: &McpServer,
        generation: u64,
        cached: Option<&Arc<McpClient>>,
    ) -> Result<Arc<McpClient>, McpError> {
        self.assert_generation(&server.id, generation)?;
        let key = connection_key(self.cli.as_ref(), server).await?;
        if let Some(cached) = cached
            && self.clients.is_connected(&server.id, cached)
            && !cached.is_closed()
            && (self.cli.is_none() || self.connected_with(&server.id, cached, &key))
        {
            return Ok(Arc::clone(cached));
        }
        // Idle expiry (or transport loss) closed this client without superseding its generation:
        // reconnect transparently under `generation`. A configuration change still fails above.
        self.reconnect_for_generation(server, generation, key).await
    }

    /// Whether `client` connected with the settings and sign-in of `key`.
    fn connected_with(&self, server_id: &str, client: &Arc<McpClient>, key: &str) -> bool {
        let address = Arc::as_ptr(client) as usize;
        lock(&self.snapshots).get(server_id).is_some_and(|(connected, with)| *connected == address && with == key)
    }

    /// For a server of `aiden-mcp.json`, that it is still listed as it was.
    pub(super) async fn assert_listed(&self, server: &McpServer) -> Result<(), McpError> {
        if self.cli.is_some() { connection_key(self.cli.as_ref(), server).await.map(drop) } else { Ok(()) }
    }

    async fn reconnect_for_generation(
        &self,
        server: &McpServer,
        generation: u64,
        snapshot: String,
    ) -> Result<Arc<McpClient>, McpError> {
        self.admission
            .shared(&server.id, async {
                self.assert_generation(&server.id, generation)?;
                if let Some(existing) = self.clients.peek_connected(&server.id)
                    && !existing.is_closed()
                {
                    if self.connected_with(&server.id, &existing, &snapshot) {
                        self.activity.touch(&server.id);
                        return Ok(existing);
                    }
                    if self.cli.is_some() {
                        // The person signed in again: the last sign-in's connection is not used.
                        self.clients.close_idle(&server.id).await;
                    }
                }
                // A call connects even when a background attempt just failed: only discovery and
                // prewarm wait out a recent failure, and only they record one.
                self.closings.wait(&server.id).await;
                let lease = self.leases.acquire(&server.id).map_err(McpError::io)?;
                self.connect(server, generation, &lease, snapshot).await
            })
            .await
    }

    /// Opens `server`'s connection under `generation`, through the connection cache: one attempt per
    /// server, bounded by the connect deadline, published only while it still owns its generation.
    /// `snapshot` is the credentials it may be reused for.
    pub(super) async fn connect(
        &self,
        server: &McpServer,
        generation: u64,
        lease: &McpConfigurationLease,
        snapshot: String,
    ) -> Result<Arc<McpClient>, McpError> {
        let http_fetch: Arc<dyn McpFetch> = lock(&self.http_fetch).clone().unwrap_or_else(|| SystemFetch::new());
        let factory = TransportFactory {
            env: self.env.clone(),
            oauth: lock(&self.oauth).clone(),
            provider_auth: lock(&self.provider_auth).clone(),
            http_fetch,
            status_registry: self.status_registry.clone(),
            stdio: Arc::clone(&self.stdio),
            cli: self.cli.clone(),
        };
        let mut deps = ManagerCredentialDeps {
            approvals: Arc::clone(&self.approvals),
            approve_draft: false,
            enforce_launch_rules: self.cli.is_none(),
            secrets: lock(&self.secrets).clone(),
            is_current: None,
        };
        let target = server.clone();
        let connect_lease = lease.clone();
        let watch_cache = Arc::clone(&self.inventory_cache);
        let close_cache = Arc::clone(&self.inventory_cache);
        let recent_failures = Arc::clone(&self.recent_failures);
        let snapshots = Arc::clone(&self.snapshots);
        let connector_apps = self.connector_apps;
        let end_activity = self.activity.begin(&server.id);
        let connected = self
            .clients
            .get_or_connect(
                &server.id,
                || McpClient::new(CLIENT_NAME, CLIENT_VERSION).with_mcp_apps(connector_apps),
                move |client, connection_is_current, on_closed| {
                    // A closed client's inventory is never reused, even by a waiter that still holds
                    // the client. Registered before connect: closure during initialization must also
                    // keep a dead client out of the cache.
                    let closed_client = Arc::downgrade(&client);
                    let closed_cache = Arc::clone(&watch_cache);
                    let closed: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                        if let Some(closed) = closed_client.upgrade() {
                            let closed: Arc<dyn McpInventoryClient> = closed;
                            closed_cache.forget(&closed);
                        }
                        on_closed();
                    });
                    client.on_close(Arc::clone(&closed));
                    let watched: Arc<dyn McpInventoryClient> = client.clone();
                    watch_cache.watch(&watched);
                    let is_current: Current =
                        Arc::new(move || connect_lease.assert_current().is_ok() && connection_is_current());
                    deps.is_current = Some(Arc::clone(&is_current));
                    Box::pin(async move {
                        let owner = ConnectionOwner::Live(closed);
                        factory.connect(&target, &deps, &client, Arc::clone(&is_current), owner).await?;
                        // The attempt outlives a caller that stopped waiting; a late success ends the
                        // back-off its deadline started, and the next turn uses the connection.
                        if is_current() {
                            lock(&snapshots).insert(target.id.clone(), (Arc::as_ptr(&client) as usize, snapshot));
                            recent_failures.clear(&target.id);
                        }
                        Ok(())
                    })
                },
                move |client| {
                    let forgotten: Arc<dyn McpInventoryClient> = client.clone();
                    close_cache.forget(&forgotten);
                    Box::pin(async move {
                        client.close().await.ok();
                    })
                },
                Some(generation),
            )
            .await;
        end_activity();
        let client = connected?;
        if lease.assert_current().is_err() || self.clients.generation(&server.id) != generation {
            // Credentials were republished mid-connect: never reuse this session.
            if self.clients.is_connected(&server.id, &client) {
                self.clients.close_idle(&server.id).await;
            }
            return Err(McpError::io("The MCP connection was superseded."));
        }
        self.activity.touch(&server.id);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            schedule_idle_sweep_on(
                &handle,
                Arc::clone(&self.clients),
                Arc::clone(&self.activity),
                Arc::clone(&self.closed),
                Arc::clone(&self.idle_sweep),
            );
        }
        self.connected.notify(&server.id);
        Ok(client)
    }

    /// `withLiveClient`: tracks in-flight activity so the sweep never closes mid-call, and
    /// transparently reconnects an idle-closed connection under `generation`.
    pub(super) async fn with_live_client<R, F, Fut>(
        &self,
        server: &McpServer,
        generation: u64,
        cached: Option<&Arc<McpClient>>,
        request: F,
    ) -> Result<R, McpError>
    where
        F: FnOnce(Arc<McpClient>) -> Fut,
        Fut: std::future::Future<Output = Result<R, McpError>>,
    {
        let end = self.activity.begin(&server.id);
        let outcome = match self.resolve_live(server, generation, cached).await {
            Ok(live) => request(live).await,
            Err(err) => Err(err),
        };
        end();
        outcome
    }
}

/// Resource client wrapper that routes every paged resource request through `with_live_client`
/// (matching TS `main/services/mcp.ts:734-736`).
pub(super) struct ReconnectingResourceClient {
    pub(super) server: McpServer,
    pub(super) generation: u64,
    pub(super) cached_client: Option<Arc<McpClient>>,
    pub(super) reconnector: LiveClientReconnector,
}

impl McpResourceClient for ReconnectingResourceClient {
    fn list_resources<'a>(
        &'a self,
        params: Option<Value>,
        options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>> {
        Box::pin(async move {
            self.reconnector
                .with_live_client(&self.server, self.generation, self.cached_client.as_ref(), |live| async move {
                    LiveResourceClient(live).list_resources(params, options).await
                })
                .await
        })
    }

    fn list_resource_templates<'a>(
        &'a self,
        params: Option<Value>,
        options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>> {
        Box::pin(async move {
            self.reconnector
                .with_live_client(&self.server, self.generation, self.cached_client.as_ref(), |live| async move {
                    LiveResourceClient(live).list_resource_templates(params, options).await
                })
                .await
        })
    }

    fn read_resource<'a>(&'a self, params: Value, options: CallOptions) -> McpFuture<'a, Result<Value, McpError>> {
        Box::pin(async move {
            self.reconnector
                .with_live_client(&self.server, self.generation, self.cached_client.as_ref(), |live| async move {
                    LiveResourceClient(live).read_resource(params, options).await
                })
                .await
        })
    }
}
