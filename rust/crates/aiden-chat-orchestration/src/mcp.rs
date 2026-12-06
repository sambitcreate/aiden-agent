//! Shared MCP client manager (`main/services/mcp.ts`) wired into both `aiden-desktop` and
//! `aiden-server`.
//!
//! Servers are NEVER started at app launch or when listing. A server starts only when:
//! - a live turn requests `tools_for_turn` and the server is enabled, non-hidden, selected, and
//!   approved on this device; or
//! - the user explicitly triggers `status` (`mcp:status`) or `test_draft` (`mcp:testDraft`).

pub mod controls;
pub mod provider_auth;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_core::{Clock, EnvSnapshot};
use aiden_json::{Object, Value};
use aiden_mcp::admission::McpAdmissionQueue;
use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::assistant::{assistant_mcp_server_inventory_json, without_workspace_disabled_mcp_servers};
use aiden_mcp::config_lease::McpConfigurationLeaseRegistry;
use aiden_mcp::credentials::{
    McpConnectionCredentialDependencies, mcp_credential_connection_snapshot, resolve_mcp_connection_credentials,
};
use aiden_mcp::discovery::{
    ConnectDeadlineOptions, DiscoveryServer, MCP_DISCOVERY_DEADLINES, MCP_RECENT_FAILURE_MS, MCP_TOOL_CALL_TIMEOUT_MS,
    McpConnectionActivity, McpRecentFailures, McpServerDiscoveryResult, Settled, connect_mcp_within_deadline,
    mcp_request_deadline, mcp_server_discovery_budget_ms, merge_mcp_server_discovery, race_deadline,
};
use aiden_mcp::exposure::{
    mark_mcp_tool_exposure, mcp_server_offers_tools, partition_mcp_tools, plan_mcp_server_exposure,
};
use aiden_mcp::failure_diagnostics::{
    McpDiagnosticPhase, McpDiagnosticServer, McpDiagnosticsReporter, McpFailureReport,
};
use aiden_mcp::fetch_policy::{McpFetch, McpFetchPolicy, McpFetchPolicyOptions, SystemFetch};
use aiden_mcp::http_transport::McpHttpTransport;
use aiden_mcp::identity::{
    McpAgentTool, McpToolNamingServer, ToolDiscoveryMetadata, mcp_agent_tool_names, mcp_server_tool_prefix,
};
use aiden_mcp::inventory::{
    AssertCurrent, GuardedMcpInventory, InventoryRead, MCP_TOOL_INVENTORY_TTL_MS, McpGuardedCallOptions,
    McpInventoryClient, McpOutputSchemaMode, McpToolCallGuard, McpToolCallParams, McpToolInventoryCache,
    McpToolInventoryOptions, McpToolPage, call_mcp_tool_on_live_client, list_mcp_tool_inventory, list_mcp_tool_page,
    read_guarded_mcp_inventory,
};
use aiden_mcp::mac_apps::{McpMacAppProbe as _, SystemMacAppProbe, desktop_stdio_launch};
use aiden_mcp::presets::{McpPresetHost, assert_mcp_preset_server};
use aiden_mcp::resources::{LiveResourceClient, McpResourcePart, McpResourceTool, create_mcp_resource_tool};
use aiden_mcp::result::mcp_agent_tool_presentation_for_tool;
use aiden_mcp::rpc::{AbortSignal, CallOptions, McpClient, McpError, McpFuture, Transport};
use aiden_mcp::schema::normalize_mcp_tool_input_schema;
use aiden_mcp::selection::selected_mcp_servers;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::status::{GenerationBoundConnectionAttempts, McpStatusView, inspect_initialized_mcp_status};
use aiden_mcp::status_events::{McpLiveStatus, McpLiveStatusRegistry, McpToolSummary};
use aiden_mcp::transport::{McpStdioTransportOptions, StdioTransport};
use aiden_mcp::turn::{McpRemoteToolEntry, build_mcp_tool, mcp_namespace};
use aiden_pi_ai::{Content, ImageContent, TextContent};
use aiden_tools::mcp_tool_result::execute_mcp_agent_tool_async;
use aiden_tools::tool_output_context::ToolContent;
use aiden_tools::tool_output_store::ToolOutputError;
use async_trait::async_trait;

use crate::prompt::snapshot_mcp_server_instructions;

const CLIENT_NAME: &str = "aiden-agent";
const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Loads configured MCP servers from `~/.aiden/config.json` (never starts any server).
pub type McpServersLoader = Arc<dyn Fn() -> Vec<McpServer> + Send + Sync>;

/// Writes one MCP diagnostics event (the desktop's bounded diagnostics journal).
pub type McpDiagnosticsWriter = Arc<dyn Fn(&aiden_mcp::failure_diagnostics::McpDiagnosticEvent) + Send + Sync>;

struct LiveConnection {
    client: Arc<McpClient>,
    credential_snapshot: String,
    generation: u64,
}

/// One turn's MCP tools and the host-owned facts each carries (`markMcpAgentTool`, discovery
/// namespace, instructions), for the `mcp_servers` section and the context meter.
#[derive(Clone, Default)]
pub struct McpTurnTools {
    /// The executable tools the turn declares, in merge order.
    pub tools: Vec<Arc<dyn AgentTool>>,
    /// The same tools' MCP metadata (name, identity, discovery), in the same order.
    pub metadata: Vec<McpAgentTool>,
}

impl std::fmt::Debug for McpTurnTools {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpTurnTools").field("metadata", &self.metadata).finish_non_exhaustive()
    }
}

/// One server's built tools before the merge.
struct ServerTools {
    metadata: Vec<McpAgentTool>,
    exec: HashMap<String, Arc<dyn AgentTool>>,
}

/// Manages on-demand MCP server connections, guarded tool inventories, and `AgentTool` wrappers
/// for both desktop and headless server turns.
pub struct McpManager {
    servers_loader: McpServersLoader,
    approvals: Arc<McpStdioApprovalStore>,
    env: EnvSnapshot,
    clients: Arc<Mutex<HashMap<String, LiveConnection>>>,
    inventory_cache: Arc<McpToolInventoryCache<GuardedMcpInventory>>,
    attempts: Arc<GenerationBoundConnectionAttempts<McpStatusView>>,
    admission: Arc<McpAdmissionQueue>,
    leases: McpConfigurationLeaseRegistry,
    recent_failures: Arc<McpRecentFailures>,
    activity: Arc<McpConnectionActivity>,
    status_registry: McpLiveStatusRegistry,
    runtime: OnceLock<tokio::runtime::Runtime>,
    diagnostics_writer: Mutex<Option<McpDiagnosticsWriter>>,
    diagnostics: OnceLock<McpDiagnosticsReporter>,
    /// `aiden serve`: the servers come from `aiden-mcp.json`, which only `aiden mcp add` writes,
    /// so a configured local command is the person's own and runs without a device approval
    /// (`createCliMcpPool`). The desktop always requires its device launch approval.
    config_approves_launch: bool,
    /// Where sealed connector values and preset keys live (`secrets`).
    secrets: Mutex<Option<Arc<dyn controls::McpSecretStore>>>,
    /// Browser sign-in for remote servers (`mcp-oauth.ts`); without it an OAuth server is refused.
    oauth: Mutex<Option<Arc<aiden_mcp_oauth::app::McpOAuthServices>>>,
    /// Provider-key sharing (`mcp-provider-auth.ts`); without it an `authProvider` server is refused.
    provider_auth: Mutex<Option<Arc<provider_auth::McpProviderAuthService>>>,
    /// The durable pending-credential-cleanup journal (`mcp-credential-cleanup.ts`); without it a
    /// save or removal clears credentials immediately instead of journaling the intent.
    cleanup_journal: Mutex<Option<Arc<aiden_mcp_oauth::journal::McpCredentialCleanupJournal>>>,
    /// `portableConfigSafeForCredentialReconciliation(true)`: whether the portable config just read
    /// from disk is authoritative. An unreadable or unsafe config lists no servers, which would
    /// otherwise read as "every server was removed" and delete credentials that are still in use.
    config_safe: Mutex<Option<McpConfigSafety>>,
    /// Test seam: the HTTP transport used for remote connectors (`SystemFetch` when unset), so a
    /// test can drive a loopback service without TLS.
    http_fetch: Mutex<Option<Arc<dyn McpFetch>>>,
}

/// `portableConfigSafeForCredentialReconciliation`, re-reading the portable config from disk.
pub type McpConfigSafety = Arc<dyn Fn() -> bool + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct ManagerCredentialDeps {
    approvals: Arc<McpStdioApprovalStore>,
    approve_draft: bool,
    /// `false` only for `aiden serve`'s own `aiden-mcp.json` (no device approval, plain env).
    enforce_launch_rules: bool,
    secrets: Option<Arc<dyn controls::McpSecretStore>>,
}

#[async_trait]
impl McpConnectionCredentialDependencies for ManagerCredentialDeps {
    async fn is_launch_approved(&self, server: &McpServer) -> bool {
        if self.approve_draft {
            return true;
        }
        self.approvals.is_approved(server).await
    }

    async fn is_mac_app_open(&self, preset: &aiden_mcp::catalog::ConnectorCatalogEntry) -> bool {
        if let Some(app) = &preset.mac_app {
            SystemMacAppProbe::new().is_running(&app.process_name).await
        } else {
            false
        }
    }

    async fn resolve_field_secrets(&self, server: &McpServer) -> Result<McpServer, String> {
        // `resolveStoredMcpFieldSecrets`: sealed header/env values come back from secure storage
        // only here, for the connection; a marker without a store is refused, never sent.
        match &self.secrets {
            Some(store) => controls::resolve_stored_field_secrets(store.as_ref(), server),
            None if aiden_mcp::secrets::mcp_field_secret_markers(server).is_empty() => Ok(server.clone()),
            None => Err("This connector’s saved values are in secure storage, which isn’t available here.".to_owned()),
        }
    }

    async fn preset_key(&self, server: &McpServer, binding: &str) -> Option<String> {
        let store = self.secrets.as_ref()?;
        store.legacy_provider_key(&aiden_mcp::presets::preset_secret_id(&server.id), binding)
    }

    fn enforces_launch_approval(&self) -> bool {
        self.enforce_launch_rules
    }

    fn is_current(&self) -> bool {
        true
    }

    fn missing_key(&self, preset_name: &str) -> String {
        format!("{preset_name} needs an API key — add one in Settings → Connectors.")
    }

    fn host(&self) -> McpPresetHost {
        McpPresetHost::current()
    }
}

fn not_connected(error: impl Into<String>, server_capabilities: Option<Value>) -> McpStatusView {
    McpStatusView { connected: false, tool_count: 0, tools: Vec::new(), server_capabilities, error: Some(error.into()) }
}

/// The guarded `tools/list` reader the inventory cache runs for one live client.
fn inventory_reader(client: &Arc<McpClient>) -> Arc<InventoryRead<GuardedMcpInventory>> {
    let read_client = Arc::clone(client);
    Arc::new(move |assert_current: Arc<AssertCurrent>| {
        let c = Arc::clone(&read_client);
        Box::pin(async move {
            let client_id = Arc::as_ptr(&c) as usize;
            let page_client = Arc::clone(&c);
            let list_page = Arc::new(move |cursor: Option<String>, signal: AbortSignal| {
                let page_client = Arc::clone(&page_client);
                Box::pin(async move {
                    let options = mcp_request_deadline(MCP_DISCOVERY_DEADLINES.list_ms, Some(signal));
                    list_mcp_tool_page(page_client.as_ref(), cursor, options, None, None).await
                }) as McpFuture<'static, Result<McpToolPage, McpError>>
            });
            let read = list_mcp_tool_inventory(McpToolInventoryOptions {
                list_page,
                signal: None,
                assert_current: Arc::clone(&assert_current),
                limits: None,
            });
            read_guarded_mcp_inventory(client_id, read, assert_current).await
        }) as McpFuture<'static, Result<GuardedMcpInventory, McpError>>
    })
}

fn tool_title(tool: &Value) -> Option<&str> {
    tool.get("title").or_else(|| tool.get("annotations").and_then(|a| a.get("title"))).and_then(Value::as_str)
}

fn has_resources(client: &McpClient) -> bool {
    client.server_capabilities().as_ref().and_then(|caps| caps.get("resources")).is_some_and(|value| {
        // `Boolean(client.serverCapabilities?.resources)`.
        !matches!(value, Value::Null | Value::Bool(false))
    })
}

impl McpManager {
    /// Creates a lazy manager. Does NOT start a tokio runtime, read files, or spawn any server.
    pub fn new(
        servers_loader: McpServersLoader,
        approvals_path: PathBuf,
        env: EnvSnapshot,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let now_i64: Arc<dyn Fn() -> i64 + Send + Sync> = {
            let clock = Arc::clone(&clock);
            Arc::new(move || clock.now_ms())
        };
        Self {
            servers_loader,
            approvals: Arc::new(McpStdioApprovalStore::new(move || approvals_path.clone())),
            env,
            clients: Arc::new(Mutex::new(HashMap::new())),
            inventory_cache: Arc::new(McpToolInventoryCache::new(
                Some(MCP_TOOL_INVENTORY_TTL_MS),
                Arc::clone(&now_i64),
            )),
            attempts: Arc::new(GenerationBoundConnectionAttempts::new()),
            admission: Arc::new(McpAdmissionQueue::new()),
            leases: McpConfigurationLeaseRegistry::new(),
            recent_failures: Arc::new(McpRecentFailures::new(MCP_RECENT_FAILURE_MS, Arc::clone(&now_i64))),
            activity: Arc::new(McpConnectionActivity::new(now_i64)),
            status_registry: McpLiveStatusRegistry::new(),
            runtime: OnceLock::new(),
            diagnostics_writer: Mutex::new(None),
            diagnostics: OnceLock::new(),
            config_approves_launch: false,
            secrets: Mutex::new(None),
            oauth: Mutex::new(None),
            provider_auth: Mutex::new(None),
            cleanup_journal: Mutex::new(None),
            config_safe: Mutex::new(None),
            http_fetch: Mutex::new(None),
        }
    }

    /// Install browser sign-in (`mcp-oauth.ts`): `store` is the encrypted `mcp-oauth.json`,
    /// `open_browser` the app's external-open path (only an explicit Authorize calls it). Live
    /// status is this manager's, and credential publications fence its configuration leases.
    pub fn install_oauth(
        &self,
        store: Arc<dyn aiden_mcp_oauth::store::McpOAuthSessionStore>,
        open_browser: aiden_mcp_oauth::provider::OpenBrowser,
        client_version: impl Into<String>,
    ) -> Arc<aiden_mcp_oauth::app::McpOAuthServices> {
        self.install_oauth_services(aiden_mcp_oauth::app::McpOAuthServices::new(self.oauth_options(
            store,
            open_browser,
            client_version.into(),
        )))
    }

    /// The options [`Self::install_oauth`] uses (tests adjust the loopback and fetch).
    pub fn oauth_options(
        &self,
        store: Arc<dyn aiden_mcp_oauth::store::McpOAuthSessionStore>,
        open_browser: aiden_mcp_oauth::provider::OpenBrowser,
        client_version: String,
    ) -> aiden_mcp_oauth::app::McpOAuthServicesOptions {
        let leases = self.leases.clone();
        aiden_mcp_oauth::app::McpOAuthServicesOptions {
            store,
            status: Arc::new(self.status_registry.clone()),
            open_browser,
            // `withMcpConfigurationPublication`: leases before and after the credential write.
            publish: Arc::new(move |server_id, operation| {
                leases.invalidate(server_id).map_err(aiden_mcp_oauth::store::McpOAuthStoreError::plain)?;
                let result = operation();
                leases.invalidate(server_id).map_err(aiden_mcp_oauth::store::McpOAuthStoreError::plain)?;
                result
            }),
            client_version,
        }
    }

    /// Install prepared OAuth services, replacing earlier ones (tests rebind the loopback).
    pub fn install_oauth_services(
        &self,
        services: aiden_mcp_oauth::app::McpOAuthServices,
    ) -> Arc<aiden_mcp_oauth::app::McpOAuthServices> {
        let services = Arc::new(services);
        *lock(&self.oauth) = Some(Arc::clone(&services));
        services
    }

    /// The installed browser sign-in, when any.
    pub fn oauth(&self) -> Option<Arc<aiden_mcp_oauth::app::McpOAuthServices>> {
        lock(&self.oauth).clone()
    }

    /// The secure store turn connections resolve sealed header/env values and preset keys from.
    pub fn set_secret_store(&self, store: Arc<dyn controls::McpSecretStore>) {
        *lock(&self.secrets) = Some(store);
    }

    /// Install provider-key sharing (`mcp-provider-auth.ts`): the opt-in record, the per-connector
    /// grant and the bearer token of a provider-authenticated connection.
    pub fn install_provider_auth(&self, service: Arc<provider_auth::McpProviderAuthService>) {
        *lock(&self.provider_auth) = Some(service);
    }

    /// The installed provider-key sharing, when any.
    pub fn provider_auth(&self) -> Option<Arc<provider_auth::McpProviderAuthService>> {
        lock(&self.provider_auth).clone()
    }

    /// Install the durable credential-cleanup journal (`mcp-credential-cleanup.ts`).
    pub fn install_cleanup_journal(&self, journal: Arc<aiden_mcp_oauth::journal::McpCredentialCleanupJournal>) {
        *lock(&self.cleanup_journal) = Some(journal);
    }

    /// Install the check that the portable config is safe to reconcile credentials against
    /// (`configStore.portableConfigSafeForCredentialReconciliation`). Without it the journal is
    /// reconciled against whatever the server loader returns.
    pub fn install_config_safety(&self, safe: McpConfigSafety) {
        *lock(&self.config_safe) = Some(safe);
    }

    /// Whether the portable config is safe for credential reconciliation (`true` when no check is
    /// installed).
    pub(crate) fn config_safe_for_credential_reconciliation(&self) -> bool {
        let check = lock(&self.config_safe).clone();
        check.is_none_or(|check| check())
    }

    /// `reconcileForAdmission`: when the journal may hold a pending cleanup, finish it before a
    /// connection is admitted, so a crash-interrupted cleanup can never let a stale sign-in, grant
    /// or key reach a connector. Free when the journal is known to be empty.
    pub(crate) fn reconcile_for_admission(&self) -> Result<(), String> {
        let Some(journal) = self.cleanup_journal() else { return Ok(()) };
        if journal.known_empty() {
            return Ok(());
        }
        let store = lock(&self.secrets)
            .clone()
            .ok_or_else(|| "Pending MCP credential cleanup cannot run without the secrets store.".to_owned())?;
        self.reconcile_pending_credential_cleanup(store.as_ref())
    }

    /// The installed cleanup journal, when any.
    pub fn cleanup_journal(&self) -> Option<Arc<aiden_mcp_oauth::journal::McpCredentialCleanupJournal>> {
        lock(&self.cleanup_journal).clone()
    }

    /// Test seam: send every remote connector request through `fetch` (a loopback fake) instead of
    /// the system HTTP client.
    pub fn install_http_fetch(&self, fetch: Arc<dyn McpFetch>) {
        *lock(&self.http_fetch) = Some(fetch);
    }

    fn http_fetch(&self) -> Arc<dyn McpFetch> {
        match lock(&self.http_fetch).clone() {
            Some(fetch) => fetch,
            None => SystemFetch::new(),
        }
    }

    /// `withMcpConfigurationPublication` for a credential-only change (a provider grant): fences the
    /// configuration leases before and after the write, so an in-flight connection admitted on the
    /// old grant cannot dispatch with the new one.
    pub fn publish_credential_change<T>(
        &self,
        server_id: &str,
        change: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        self.leases.invalidate(server_id)?;
        let result = change();
        self.leases.invalidate(server_id)?;
        result
    }

    fn connection_deps(&self) -> ManagerCredentialDeps {
        ManagerCredentialDeps {
            approvals: Arc::clone(&self.approvals),
            approve_draft: false,
            enforce_launch_rules: !self.config_approves_launch,
            secrets: lock(&self.secrets).clone(),
        }
    }

    /// For `aiden serve` only: local servers listed in its own `aiden-mcp.json` (written only by
    /// `aiden mcp add`) run without the desktop's device launch approval, as in `createCliMcpPool`.
    #[must_use]
    pub fn with_cli_config_launches(mut self) -> Self {
        self.config_approves_launch = true;
        self
    }

    /// Where MCP degraded/recovered events go (`mcpDiagnostics`). Without a writer they are
    /// dropped. Set before the first turn; the reporter is built lazily on the MCP runtime.
    pub fn set_diagnostics_writer(&self, write: McpDiagnosticsWriter) {
        *lock(&self.diagnostics_writer) = Some(write);
    }

    /// The coalescing reporter (`mcpDiagnostics`); must be called on the MCP runtime (its windows
    /// are tokio timers).
    fn diagnostics(&self) -> &McpDiagnosticsReporter {
        self.diagnostics.get_or_init(|| {
            let writer = lock(&self.diagnostics_writer).clone();
            McpDiagnosticsReporter::new(move |event| {
                if let Some(write) = &writer {
                    write(event);
                }
            })
        })
    }

    #[allow(clippy::expect_used, reason = "OS thread/runtime creation is an unrecoverable startup fault")]
    fn mcp_runtime(&self) -> &tokio::runtime::Runtime {
        self.runtime.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("aiden-mcp")
                .enable_all()
                .build()
                .expect("aiden-mcp tokio runtime")
        })
    }

    /// Runs an MCP future on the dedicated `aiden-mcp` runtime without calling `block_on` on a
    /// caller that may already be inside another tokio runtime (including current-thread tests).
    #[allow(clippy::expect_used, reason = "re-propagates panic from scoped MCP worker thread")]
    fn run_on_runtime<T, Fut>(&self, make_fut: impl FnOnce() -> Fut + Send) -> T
    where
        T: Send,
        Fut: std::future::Future<Output = T>,
    {
        let rt = self.mcp_runtime();
        if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::scope(|scope| scope.spawn(|| rt.block_on(make_fut())).join().expect("aiden-mcp worker"))
        } else {
            rt.block_on(make_fut())
        }
    }

    /// Reads configured servers from config without connecting or spawning anything.
    pub fn configured_servers(&self) -> Vec<McpServer> {
        (self.servers_loader)()
    }

    /// Current pushed live statuses for Settings → Connectors. Never spawns.
    pub fn live_statuses(&self) -> Vec<McpLiveStatus> {
        self.status_registry.snapshot()
    }

    /// Live status registry for subscribing to pushed changes.
    pub fn status_registry(&self) -> &McpLiveStatusRegistry {
        &self.status_registry
    }

    /// Cached tool summaries from the last discovery (`mcp:toolList`). Never spawns.
    pub fn tool_list(&self, server_id: &str) -> Option<Vec<McpToolSummary>> {
        self.status_registry.tools(server_id)
    }

    /// The device's stdio launch-approval store (`<userData>/mcp-stdio-approvals.json`).
    pub fn approvals(&self) -> &Arc<McpStdioApprovalStore> {
        &self.approvals
    }

    /// Metadata-only `list_mcp_servers` payload for the Assistant (`assistant/mcp-tool.ts`).
    pub fn assistant_list_servers(&self, disabled_ids: Option<&[String]>) -> Value {
        assistant_mcp_server_inventory_json(&self.configured_servers(), disabled_ids)
    }

    /// Discovers and builds `AgentTool`s for one live turn (direct and auto exposure).
    ///
    /// Returns immediately with an empty list if no enabled, non-hidden servers are selected,
    /// without starting the MCP runtime or spawning any child process.
    pub fn tools_for_turn(
        &self,
        scope: Option<&[String]>,
        disabled_ids: Option<&[String]>,
        codemode: bool,
    ) -> Vec<Arc<dyn AgentTool>> {
        self.turn_tools(scope, disabled_ids, codemode).tools
    }

    /// [`McpManager::turn_tools_admitting`] for a turn that may not use provider-authenticated
    /// connectors (`allowProviderAuth: false`): `aiden serve`, remote, headless and diagnostics.
    pub fn turn_tools(
        &self,
        scope: Option<&[String]>,
        disabled_ids: Option<&[String]>,
        codemode: bool,
    ) -> McpTurnTools {
        self.turn_tools_admitting(scope, disabled_ids, codemode, false)
    }

    /// [`McpManager::tools_for_turn`] with each tool's MCP metadata (`collectMcpAgentTools`).
    ///
    /// Servers are discovered concurrently, each within its own budget, and merged in
    /// configuration order by [`merge_mcp_server_discovery`]: one slow, failing or colliding
    /// server only loses its own tools for this turn and is reported to diagnostics.
    ///
    /// `admitMcpProviderAuthServers(servers, allowProviderAuth, false)`: a connector that uses a
    /// built-in provider's API key (`authProvider`) is only discovered when
    /// `allow_provider_auth` — a desktop window attends a workspace chat with access
    /// (`canUseProviderAuthenticatedMcp`). Every other turn never sees it and never contacts it.
    pub fn turn_tools_admitting(
        &self,
        scope: Option<&[String]>,
        disabled_ids: Option<&[String]>,
        codemode: bool,
        allow_provider_auth: bool,
    ) -> McpTurnTools {
        // `withConfiguredMcp`: a cleanup still pending (a failed or interrupted one) finishes
        // before any connector is admitted; until it does, no connector is contacted.
        if self.reconcile_for_admission().is_err() {
            return McpTurnTools::default();
        }
        let all_configured = self.configured_servers();
        let configured = without_workspace_disabled_mcp_servers(all_configured.clone(), disabled_ids);
        let Ok(selected) = selected_mcp_servers(&configured, scope) else {
            return McpTurnTools::default();
        };
        let active: Vec<McpServer> = selected
            .into_iter()
            .filter(|server| allow_provider_auth || server.auth_provider.is_none())
            .filter(|server| server.enabled && mcp_server_offers_tools(Some(server.exposure)))
            .collect();
        if active.is_empty() {
            return McpTurnTools::default();
        }
        // `configuredMcpToolNamingServers`: names are disambiguated against every configured
        // server (enabled or not, selected or not), so enabling, disabling or selecting servers
        // for one turn never renames another server's tools.
        let mut naming: Vec<McpToolNamingServer> = all_configured
            .iter()
            .map(|server| McpToolNamingServer::new(server.id.clone(), server.name.clone()))
            .collect();
        for server in &active {
            if !all_configured.iter().any(|configured| configured.id == server.id) {
                naming.push(McpToolNamingServer::new(server.id.clone(), server.name.clone()));
            }
        }
        self.run_on_runtime(|| self.discover_turn_tools(&active, &naming, codemode))
    }

    /// Inspects one configured server's live status (`mcp:status`), connecting on demand if needed.
    pub fn status(&self, server_id: &str) -> McpStatusView {
        if let Err(error) = self.reconcile_for_admission() {
            return not_connected(error, None);
        }
        let configured = self.configured_servers();
        let Some(server) = configured.iter().find(|entry| entry.id == server_id).cloned() else {
            return not_connected(format!("MCP server \"{server_id}\" was not found."), None);
        };
        self.run_on_runtime(|| self.inspect_server_status(&server, false))
    }

    /// Connects a temporary client to a Settings draft without saving it (`mcp:testDraft`).
    pub fn test_draft(&self, draft: &McpServer) -> McpStatusView {
        self.run_on_runtime(|| self.inspect_server_status(draft, true))
    }

    /// Closes one server's live connection (e.g. after config edit or removal).
    pub fn disconnect(&self, server_id: &str) {
        drop(self.leases.invalidate(server_id));
        self.recent_failures.clear(server_id);
        let removed = lock(&self.clients).remove(server_id);
        if let Some(conn) = removed {
            let inv_client: Arc<dyn McpInventoryClient> = conn.client.clone();
            self.inventory_cache.forget(&inv_client);
            self.status_registry.closed(server_id);
            if self.runtime.get().is_some() {
                let attempts = Arc::clone(&self.attempts);
                let id = server_id.to_owned();
                self.run_on_runtime(|| async move {
                    attempts.disconnect(&id).await;
                    conn.client.close().await.ok();
                });
            }
        }
    }

    /// Closes every live connection and clears recent-failure caches (`mcp:reconnect`).
    pub fn reconnect_all(&self) {
        let ids: Vec<String> = lock(&self.clients).keys().cloned().collect();
        for id in ids {
            self.disconnect(&id);
        }
        self.recent_failures.clear_all();
    }

    /// The transport for a resolved server (`makeTransport`): stdio with only the safe default
    /// environment plus the server's declared env, or Streamable HTTP through the MCP fetch policy
    /// (service headers stay on the service origin; non-public addresses are refused).
    fn make_transport(
        &self,
        resolved: &McpServer,
        is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Arc<dyn Transport>, McpError> {
        if resolved.transport == McpTransport::Stdio {
            // `desktopStdioLaunch`: a Mac app connector runs through the trusted launcher, which
            // verifies the app's signed bundle even if the approved pathname was replaced.
            let launch = desktop_stdio_launch(resolved, imcp_launcher_path).map_err(McpError::io)?;
            return Ok(StdioTransport::new(McpStdioTransportOptions {
                command: launch.command,
                args: launch.args,
                env: launch.env,
                environment: self.env.clone(),
                stderr_pipe: true,
                ..McpStdioTransportOptions::default()
            }));
        }
        let Some(url) = resolved.url.as_deref().filter(|url| !url.trim().is_empty()) else {
            return Err(McpError::io("This MCP server needs a URL."));
        };
        assert_mcp_preset_server(resolved, &McpPresetHost::current()).map_err(McpError::io)?;
        // Browser sign-in attaches the background provider (stored tokens, refreshed); a server
        // without a stored sign-in is not contacted and never opens a browser from a turn.
        if resolved.oauth {
            let Some(oauth) = self.oauth() else {
                return Err(McpError::io("Authorize this server in Settings → Connectors before connecting."));
            };
            if !oauth.sign_in_state(resolved).authorized {
                self.status_registry.background_sign_in_required(&resolved.id, false);
                return Err(McpError::auth_required(None)
                    .with_message(aiden_mcp_oauth::provider::McpOAuthSignInRequiredError.to_string()));
            }
            let transport: Arc<dyn Transport> = oauth.remote_transport(resolved, is_current)?;
            return Ok(transport);
        }
        let mut options = McpFetchPolicyOptions::new(url, self.http_fetch());
        for (name, value) in &resolved.headers {
            options.service_headers.set(name.clone(), value.clone());
        }
        options.is_current = Some(Arc::clone(&is_current));
        if resolved.auth_provider.is_some() {
            // `mcpProviderAuthenticatedFetch`: the provider's saved key, only for a granted
            // connection, re-resolved on every request; a refusal is final (no browser, no retry).
            let Some(service) = self.provider_auth() else {
                return Err(McpError::io(
                    "Approve this provider credential in Settings → Connectors before connecting.",
                ));
            };
            let header = provider_auth::ProviderAuthHeader::new(service, resolved, is_current).map_err(McpError::io)?;
            let policy = McpFetchPolicy::new(options)?;
            return Ok(McpHttpTransport::with_auth(url, policy, Arc::new(header)));
        }
        let policy = McpFetchPolicy::new(options)?;
        Ok(McpHttpTransport::new(url, policy))
    }

    /// Connects a new client over `resolved`'s transport within the discovery connect deadline.
    async fn connect_client(
        &self,
        resolved: &McpServer,
        is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Arc<McpClient>, McpError> {
        let transport = self.make_transport(resolved, is_current)?;
        let client = Arc::new(McpClient::new(CLIENT_NAME, CLIENT_VERSION));
        let connect_client = Arc::clone(&client);
        let close_client = Arc::clone(&client);
        let connecting: McpFuture<'static, Result<(), McpError>> =
            Box::pin(async move { connect_client.connect(transport).await });
        let close: Arc<dyn Fn() -> McpFuture<'static, Result<(), McpError>> + Send + Sync> = Arc::new(move || {
            let c = Arc::clone(&close_client);
            Box::pin(async move {
                c.close().await.ok();
                Ok(())
            })
        });
        connect_mcp_within_deadline(
            connecting,
            close,
            ConnectDeadlineOptions {
                ms: Some(MCP_DISCOVERY_DEADLINES.connect_ms),
                signal: None,
                label: Some(format!("MCP connection to {}", resolved.name)),
            },
        )
        .await?;
        Ok(client)
    }

    /// [`McpManager::connect_client`] for a stdio server (kept for callers that only test local
    /// commands).
    #[allow(dead_code, reason = "used by the controls module's draft tests")]
    async fn connect_stdio_client(&self, resolved: &McpServer) -> Result<Arc<McpClient>, McpError> {
        if resolved.transport != McpTransport::Stdio {
            return Err(McpError::io("This MCP server is not a local command."));
        }
        self.connect_client(resolved, Arc::new(|| true)).await
    }

    async fn ensure_connected(&self, server: &McpServer) -> Result<(Arc<McpClient>, u64), McpError> {
        let snapshot = aiden_json::to_string(&mcp_credential_connection_snapshot(server));
        if let Some(existing) = lock(&self.clients).get(&server.id)
            && !existing.client.is_closed()
            && existing.credential_snapshot == snapshot
        {
            return Ok((Arc::clone(&existing.client), existing.generation));
        }

        self.admission
            .shared(&server.id, async {
                if let Some(existing) = lock(&self.clients).get(&server.id)
                    && !existing.client.is_closed()
                    && existing.credential_snapshot == snapshot
                {
                    return Ok((Arc::clone(&existing.client), existing.generation));
                }

                let generation = self.attempts.generation(&server.id);
                if let Some((recent, _retry_in)) = self.recent_failures.recent(&server.id, generation) {
                    return Err(recent);
                }

                let lease = self.leases.acquire(&server.id).map_err(McpError::io)?;
                let deps = self.connection_deps();
                let resolved = match resolve_mcp_connection_credentials(server, &deps).await {
                    Ok(resolved) => resolved,
                    Err(message) => {
                        self.status_registry.failed(&server.id, &message);
                        return Err(McpError::io(message));
                    }
                };

                self.status_registry.connecting(&server.id);
                let end_activity = self.activity.begin(&server.id);
                let lease_current: Arc<dyn Fn() -> bool + Send + Sync> = {
                    let lease = lease.clone();
                    Arc::new(move || lease.assert_current().is_ok())
                };
                let client = match self.connect_client(&resolved, lease_current).await {
                    Ok(client) => {
                        end_activity();
                        client
                    }
                    Err(err) => {
                        end_activity();
                        self.recent_failures.record(&server.id, generation, err.clone());
                        self.status_registry.failed(&server.id, err.message());
                        return Err(err);
                    }
                };

                if lease.assert_current().is_err() {
                    client.close().await.ok();
                    return Err(McpError::io("The MCP server configuration changed while connecting."));
                }

                let (previous, next_gen) = {
                    let mut guard = lock(&self.clients);
                    let next_gen = guard.get(&server.id).map_or(1, |c| c.generation + 1);
                    let old = guard.insert(
                        server.id.clone(),
                        LiveConnection {
                            client: Arc::clone(&client),
                            credential_snapshot: snapshot,
                            generation: next_gen,
                        },
                    );
                    (old, next_gen)
                };
                if let Some(old) = previous {
                    let old_inv: Arc<dyn McpInventoryClient> = old.client.clone();
                    self.inventory_cache.forget(&old_inv);
                    old.client.close().await.ok();
                }
                let inv_client: Arc<dyn McpInventoryClient> = client.clone();
                self.inventory_cache.watch(&inv_client);
                self.status_registry.connected(&server.id);
                Ok((client, next_gen))
            })
            .await
    }

    async fn load_guarded_inventory(
        &self,
        server: &McpServer,
        client: &Arc<McpClient>,
    ) -> Result<GuardedMcpInventory, McpError> {
        let inv_client: Arc<dyn McpInventoryClient> = client.clone();
        let guarded = self.inventory_cache.load(&inv_client, inventory_reader(client), None, false).await?;
        let summaries: Vec<McpToolSummary> = guarded
            .tools
            .iter()
            .filter_map(|tool| {
                let name = tool.get("name").and_then(Value::as_str)?.to_owned();
                Some(McpToolSummary { name, title: tool_title(tool).map(str::to_owned) })
            })
            .collect();
        self.status_registry.inventory(&server.id, summaries.len(), has_resources(client), Some(&summaries));
        Ok(guarded)
    }

    /// One server's tools (`agentContextFor`): its guarded inventory, the exposure plan, names
    /// against the whole configuration, server instructions and (when the server declares the
    /// capability) its resources tool.
    async fn discover_server(
        &self,
        server: &McpServer,
        naming: &[McpToolNamingServer],
    ) -> Result<ServerTools, McpError> {
        let (client, _generation) = self.ensure_connected(server).await?;
        let lease = self.leases.acquire(&server.id).map_err(McpError::io)?;
        let guarded = self.load_guarded_inventory(server, &client).await?;
        lease.assert_current().map_err(McpError::io)?;
        let raw_names: Vec<String> = guarded
            .tools
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect();
        // Hidden tools are never built; a server that offers the model nothing offers no
        // resources either.
        let Some(plan) = plan_mcp_server_exposure(Some(server.exposure), &server.hidden_tools, &raw_names) else {
            return Ok(ServerTools { metadata: Vec::new(), exec: HashMap::new() });
        };
        let self_naming = McpToolNamingServer::new(server.id.clone(), server.name.clone());
        // Named against the full inventory, so hiding one tool never renames another.
        let names = mcp_agent_tool_names(&self_naming, naming, &raw_names);
        let resource_tool = has_resources(&client).then(|| {
            Arc::new(create_mcp_resource_tool(server, Arc::new(LiveResourceClient(Arc::clone(&client))), lease.clone()))
        });

        let mut built: Vec<(String, &Value)> = Vec::new();
        for tool_name in &plan.tools {
            let Some(raw_tool) =
                guarded.tools.iter().find(|entry| entry.get("name").and_then(Value::as_str) == Some(tool_name))
            else {
                continue;
            };
            let Some(generated_name) = names.get(tool_name).cloned() else {
                continue;
            };
            built.push((generated_name, raw_tool));
        }
        let mut snapshot_names: Vec<String> = built.iter().map(|(name, _)| name.clone()).collect();
        if let Some(resource_tool) = &resource_tool {
            snapshot_names.push(resource_tool.name().to_owned());
        }
        let instructions = snapshot_mcp_server_instructions(
            &server.id,
            &server.name,
            &snapshot_names,
            client.instructions().as_deref(),
        );
        let discovery = ToolDiscoveryMetadata {
            namespace: mcp_namespace(&server.id),
            // JS `slice` counts UTF-16 code units.
            label: Some(utf16_prefix(&server.name, 64))
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| "MCP service".to_owned()),
            // The tool-name prefix doubles as a namespace alias (`describeNamespace("github")`).
            alias: Some(mcp_server_tool_prefix(&self_naming, naming)),
            description: server
                .description
                .as_deref()
                .filter(|description| !description.is_empty())
                .map(|description| utf16_prefix(description, 1024)),
            instructions: instructions.map(|snapshot| snapshot.instructions),
        };

        let mut metadata: Vec<McpAgentTool> = Vec::new();
        let mut exec: HashMap<String, Arc<dyn AgentTool>> = HashMap::new();
        for (generated_name, raw_tool) in built {
            let tool_name = raw_tool.get("name").and_then(Value::as_str).unwrap_or_default();
            let input_schema = raw_tool.get("inputSchema");
            let presentation = mcp_agent_tool_presentation_for_tool(&server.name, raw_tool);
            metadata.push(build_mcp_tool(
                server,
                tool_name,
                generated_name.clone(),
                &discovery,
                &plan,
                McpRemoteToolEntry {
                    title: tool_title(raw_tool),
                    description: raw_tool.get("description").and_then(Value::as_str),
                    input_schema,
                    output_schema: raw_tool.get("outputSchema"),
                },
            ));
            let parameters = input_schema.map(normalize_mcp_tool_input_schema).unwrap_or_else(|| {
                let mut empty = Object::new();
                empty.insert("type", Value::from("object"));
                empty.insert("properties", Value::Object(Object::new()));
                Value::Object(empty)
            });
            exec.insert(
                generated_name.clone(),
                Arc::new(LiveMcpAgentTool {
                    name: generated_name,
                    label: presentation.label,
                    description: presentation.description,
                    parameters,
                    remote_name: tool_name.to_owned(),
                    client: Arc::clone(&client),
                    guard: guarded.guard.clone(),
                    inventory_cache: Arc::clone(&self.inventory_cache),
                    lease: lease.clone(),
                }) as Arc<dyn AgentTool>,
            );
        }
        if let Some(resource_tool) = resource_tool {
            let name = resource_tool.name().to_owned();
            metadata.push(mark_mcp_tool_exposure(
                McpAgentTool {
                    label: Some(resource_tool.label().to_owned()),
                    description: resource_tool.description().to_owned(),
                    ..McpAgentTool::host(name.clone())
                },
                discovery.clone(),
                &plan,
            ));
            exec.insert(
                name,
                Arc::new(McpResourceAgentTool { tool: resource_tool, parameters: McpResourceTool::parameters() })
                    as Arc<dyn AgentTool>,
            );
        }
        Ok(ServerTools { metadata, exec })
    }

    async fn discover_turn_tools(
        &self,
        servers: &[McpServer],
        naming: &[McpToolNamingServer],
        codemode: bool,
    ) -> McpTurnTools {
        let budget_ms = mcp_server_discovery_budget_ms(MCP_DISCOVERY_DEADLINES);
        let recent: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
        let attempts = servers.iter().map(|server| {
            let recent = &recent;
            async move {
                let generation = self.attempts.generation(&server.id);
                if self.recent_failures.recent(&server.id, generation).is_some() {
                    lock(recent).insert(server.id.clone());
                }
                let label = format!("MCP server \"{}\"", server.name);
                match race_deadline(self.discover_server(server, naming), budget_ms, &label, None).await {
                    Ok(Ok(tools)) => {
                        self.recent_failures.clear(&server.id);
                        self.diagnostics().recovered(&McpDiagnosticServer::from(server));
                        Ok(tools)
                    }
                    Ok(Err(error)) | Err(error) => Err(error),
                }
            }
        });
        let results = futures_util::future::join_all(attempts).await;

        let discovery_servers: Vec<DiscoveryServer> =
            servers.iter().map(|server| DiscoveryServer::new(server.id.clone())).collect();
        let mut exec: HashMap<(String, String), Arc<dyn AgentTool>> = HashMap::new();
        let mut settled: Vec<Settled<McpServerDiscoveryResult>> = Vec::new();
        for (server, result) in servers.iter().zip(results) {
            match result {
                Ok(tools) => {
                    for (name, tool) in tools.exec {
                        exec.insert((server.id.clone(), name), tool);
                    }
                    settled.push(Settled::Fulfilled(McpServerDiscoveryResult { tools: tools.metadata }));
                }
                Err(error) => settled.push(Settled::Rejected(error)),
            }
        }
        let on_unavailable = |entry: &DiscoveryServer, error: McpError| {
            let Some(server) = servers.iter().find(|server| server.id == entry.name) else { return };
            let diagnostic = McpDiagnosticServer::from(server);
            if lock(&recent).contains(&server.id) {
                self.diagnostics().degraded(
                    Some(&diagnostic),
                    &error,
                    &McpFailureReport::new(McpDiagnosticPhase::RecentFailure),
                );
                return;
            }
            // A missed deadline is remembered like any failure (a later success clears it).
            let generation = self.attempts.generation(&server.id);
            self.recent_failures.record(&server.id, generation, error.clone());
            self.diagnostics().degraded(
                Some(&diagnostic),
                &error,
                &McpFailureReport::new(McpDiagnosticPhase::ToolDiscovery),
            );
        };
        let merged =
            merge_mcp_server_discovery(&discovery_servers, &settled, false, Some(&on_unavailable)).unwrap_or_default();

        let (declared, _deferred) = partition_mcp_tools(&merged, codemode);
        let mut turn = McpTurnTools::default();
        for tool in declared {
            let server_id = tool
                .identity
                .as_ref()
                .map(|identity| identity.server_id.clone())
                .or_else(|| {
                    let namespace = tool.discovery.as_ref()?.namespace.clone();
                    servers.iter().find(|server| mcp_namespace(&server.id) == namespace).map(|server| server.id.clone())
                })
                .unwrap_or_default();
            if let Some(executable) = exec.remove(&(server_id, tool.name.clone())) {
                turn.tools.push(executable);
                turn.metadata.push(tool);
            }
        }
        turn
    }

    async fn inspect_server_status(&self, server: &McpServer, is_draft: bool) -> McpStatusView {
        if is_draft {
            let deps = ManagerCredentialDeps { approve_draft: true, ..self.connection_deps() };
            let resolved = match resolve_mcp_connection_credentials(server, &deps).await {
                Ok(resolved) => resolved,
                Err(err) => return not_connected(err, None),
            };
            let client = match self.connect_client(&resolved, Arc::new(|| true)).await {
                Ok(client) => client,
                Err(err) => return not_connected(err.message(), None),
            };
            let view = inspect_initialized_mcp_status(client.as_ref(), Arc::new(|| true))
                .await
                .unwrap_or_else(|err| not_connected(err.message(), client.server_capabilities()));
            client.close().await.ok();
            return view;
        }

        let (client, generation) = match self.ensure_connected(server).await {
            Ok(pair) => pair,
            Err(err) => return not_connected(err.message(), None),
        };
        let clients = Arc::clone(&self.clients);
        let id = server.id.clone();
        let is_current: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
            lock(&clients).get(&id).is_some_and(|live| live.generation == generation && !live.client.is_closed())
        });
        let view = match inspect_initialized_mcp_status(client.as_ref(), is_current).await {
            Ok(view) => view,
            Err(err) => not_connected(err.message(), client.server_capabilities()),
        };
        if view.connected {
            let summaries: Vec<McpToolSummary> =
                view.tools.iter().map(|name| McpToolSummary { name: name.clone(), title: None }).collect();
            self.status_registry.inventory(&server.id, view.tool_count, has_resources(&client), Some(&summaries));
        } else if let Some(error) = &view.error {
            self.status_registry.failed(&server.id, error);
        }
        view
    }
}

/// `imcpLauncherPath`: the `aiden-imcp-launcher` helper shipped beside the app executable.
fn imcp_launcher_path() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("aiden-imcp-launcher")))
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "aiden-imcp-launcher".to_owned())
}

/// JS `value.slice(0, units)`: the first `units` UTF-16 code units (a split surrogate is dropped).
fn utf16_prefix(value: &str, units: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for ch in value.chars() {
        used += ch.len_utf16();
        if used > units {
            break;
        }
        out.push(ch);
    }
    out
}

impl Drop for McpManager {
    fn drop(&mut self) {
        let drained: Vec<LiveConnection> = lock(&self.clients).drain().map(|(_, conn)| conn).collect();
        if !drained.is_empty() && self.runtime.get().is_some() {
            self.run_on_runtime(|| async move {
                for conn in drained {
                    conn.client.close().await.ok();
                }
            });
        }
    }
}

struct LiveMcpAgentTool {
    name: String,
    label: String,
    description: String,
    parameters: Value,
    remote_name: String,
    client: Arc<McpClient>,
    guard: McpToolCallGuard,
    inventory_cache: Arc<McpToolInventoryCache<GuardedMcpInventory>>,
    lease: aiden_mcp::config_lease::McpConfigurationLease,
}

fn cancel_on(signal: CancelSignal) -> (AbortSignal, tokio::task::JoinHandle<()>) {
    let abort = AbortSignal::new();
    let abort_for_cancel = abort.clone();
    let task = tokio::spawn(async move {
        signal.cancelled().await;
        abort_for_cancel.abort(McpError::cancelled("The tool call was aborted."));
    });
    (abort, task)
}

#[async_trait]
impl AgentTool for LiveMcpAgentTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let (abort, cancel_task) = cancel_on(signal);
        let client = Arc::clone(&self.client);
        let discovered = self.guard.clone();
        let cache = Arc::clone(&self.inventory_cache);
        let remote_name = self.remote_name.clone();
        let lease = self.lease.clone();

        let output = execute_mcp_agent_tool_async(
            async move {
                lease.assert_current().map_err(ToolOutputError::Detail)?;
                // A server that does not announce `tools.listChanged` is re-listed before each
                // call, so a tool whose schema or effect changed since discovery is refused.
                let needs_fresh_list = client
                    .server_capabilities()
                    .as_ref()
                    .and_then(|caps| caps.get("tools"))
                    .and_then(|tools| tools.get("listChanged"))
                    .and_then(Value::as_bool)
                    != Some(true);
                let inv_client: Arc<dyn McpInventoryClient> = client.clone();
                let current = cache.load(&inv_client, inventory_reader(&client), Some(abort.clone()), needs_fresh_list);
                let result = call_mcp_tool_on_live_client(
                    &discovered,
                    async move { current.await.map(|inventory| inventory.guard) },
                    McpToolCallParams { name: remote_name, arguments: Some(Value::Object(arguments)) },
                    client.as_ref(),
                    McpGuardedCallOptions {
                        call: CallOptions {
                            timeout_ms: Some(MCP_TOOL_CALL_TIMEOUT_MS),
                            signal: Some(abort),
                            ..CallOptions::default()
                        },
                        // The model reads this result; a schema mismatch is logged, not thrown
                        // after the side effect.
                        output_schema: McpOutputSchemaMode::Advisory,
                        on_output_schema_diagnostic: None,
                    },
                )
                .await
                .map_err(|err| ToolOutputError::Detail(err.message().to_owned()))?;
                Ok(result.to_value())
            },
            None,
        )
        .await;

        cancel_task.abort();

        let output = output.map_err(|err| ToolFailure(err.to_string()))?;
        let content: Vec<Content> = output
            .content
            .into_iter()
            .map(|item| match item {
                ToolContent::Text(text) => Content::Text(TextContent { text, text_signature: None }),
                ToolContent::Image { mime_type, data } => Content::Image(ImageContent { data, mime_type }),
            })
            .collect();
        Ok(AgentToolResult {
            content,
            details: output.details,
            structured_content: output.structured_content,
            ..AgentToolResult::default()
        })
    }
}

/// `createMcpResourceTool` as an agent tool: list, then read a returned handle.
struct McpResourceAgentTool {
    tool: Arc<McpResourceTool>,
    parameters: Value,
}

#[async_trait]
impl AgentTool for McpResourceAgentTool {
    fn name(&self) -> &str {
        self.tool.name()
    }

    fn label(&self) -> &str {
        self.tool.label()
    }

    fn description(&self) -> &str {
        self.tool.description()
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let (abort, cancel_task) = cancel_on(signal);
        let result = self.tool.execute(&Value::Object(arguments), Some(&abort)).await;
        cancel_task.abort();
        let result = result.map_err(|error| ToolFailure(error.message().to_owned()))?;
        let content = result
            .content
            .into_iter()
            .map(|part| match part {
                McpResourcePart::Text(text) => Content::Text(TextContent { text, text_signature: None }),
                McpResourcePart::Image { mime_type, data } => Content::Image(ImageContent { data, mime_type }),
            })
            .collect();
        Ok(AgentToolResult { content, ..AgentToolResult::default() })
    }
}

/// Loads `mcpServers` from a portable `config.json` document (`McpServer::from_value`).
pub fn load_mcp_servers_from_value(portable_doc: &Value) -> Vec<McpServer> {
    portable_doc
        .get("mcpServers")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(McpServer::from_value).filter(|s| !s.id.is_empty()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::TcpListener;

    use super::*;

    /// A loopback Streamable HTTP MCP server answering JSON (one request per connection). It
    /// records each request's header block so a test can see what reached the service.
    fn serve_http_mcp(tools: Value) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/mcp", listener.local_addr().unwrap().port());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).ok();
                lock(&record).push(head);
                let message = aiden_json::parse(std::str::from_utf8(&body).unwrap_or("{}")).unwrap_or(Value::Null);
                let Some(id) = message.get("id").cloned() else {
                    stream.write_all(b"HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").ok();
                    continue;
                };
                let result = match message.get("method").and_then(Value::as_str).unwrap_or_default() {
                    "initialize" => aiden_json::parse(
                        r#"{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"remote","version":"1"}}"#,
                    )
                    .unwrap(),
                    "tools/list" => tools.clone(),
                    _ => Value::Object(Object::new()),
                };
                let mut reply = Object::new();
                reply.insert("jsonrpc", Value::from("2.0"));
                reply.insert("id", id);
                reply.insert("result", result);
                let text = aiden_json::to_string(&Value::Object(reply));
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
                stream.write_all(response.as_bytes()).ok();
            }
        });
        (url, seen)
    }

    fn manager(servers: Vec<McpServer>, dir: &tempfile::TempDir) -> McpManager {
        McpManager::new(
            Arc::new(move || servers.clone()),
            dir.path().join("mcp-stdio-approvals.json"),
            EnvSnapshot::default(),
            Arc::new(aiden_core::SystemClock::default()),
        )
    }

    /// `makeTransport`: a remote server is reached over Streamable HTTP through the MCP fetch
    /// policy, with its configured service headers, and its tools reach the turn.
    #[test]
    fn a_remote_server_connects_over_streamable_http_with_its_headers() {
        let tools =
            aiden_json::parse(r#"{"tools":[{"name":"lookup","inputSchema":{"type":"object","properties":{}}}]}"#)
                .unwrap();
        let (url, seen) = serve_http_mcp(tools);
        let dir = tempfile::tempdir().unwrap();
        let server = McpServer {
            id: "remote".to_owned(),
            name: "Remote".to_owned(),
            transport: McpTransport::Http,
            url: Some(url),
            headers: std::collections::BTreeMap::from([("X-Fixture".to_owned(), "service-only".to_owned())]),
            enabled: true,
            ..McpServer::default()
        };
        let mcp = manager(vec![server], &dir);
        let turn = mcp.turn_tools(None, None, false);
        let names: Vec<&str> = turn.metadata.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, vec!["remote__lookup"], "live: {:?}", mcp.live_statuses());
        let heads = lock(&seen).clone();
        assert!(!heads.is_empty());
        assert!(
            heads.iter().all(|head| head.to_ascii_lowercase().contains("x-fixture: service-only")),
            "the service header reaches the service: {heads:?}"
        );
    }

    /// `resolveAuth` + `makeTransport`: a browser sign-in server without a stored session is never
    /// contacted; the turn simply has no tools from it.
    #[test]
    fn an_oauth_server_without_a_session_is_never_contacted() {
        let (url, seen) = serve_http_mcp(aiden_json::parse(r#"{"tools":[]}"#).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let server = McpServer {
            id: "signin".to_owned(),
            name: "Sign in".to_owned(),
            transport: McpTransport::Http,
            url: Some(url),
            oauth: true,
            enabled: true,
            ..McpServer::default()
        };
        let mcp = manager(vec![server], &dir);
        assert!(mcp.turn_tools(None, None, false).tools.is_empty());
        assert!(lock(&seen).is_empty(), "no request reached the service");
    }

    /// Lazy-only: building the manager and listing never starts the MCP runtime.
    #[test]
    fn listing_servers_never_starts_the_mcp_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let server = McpServer {
            id: "local".to_owned(),
            name: "Local".to_owned(),
            transport: McpTransport::Stdio,
            command: Some("/bin/false".to_owned()),
            enabled: true,
            ..McpServer::default()
        };
        let mcp = manager(vec![server], &dir);
        assert_eq!(mcp.configured_servers().len(), 1);
        assert!(mcp.live_statuses().is_empty());
        assert!(mcp.runtime.get().is_none(), "no runtime until a turn or the person asks");
    }
}
