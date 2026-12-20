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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_core::{Clock, EnvSnapshot};
use aiden_json::{Object, Value};
use aiden_mcp::admission::McpAdmissionQueue;
use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::assistant::{assistant_mcp_server_inventory_json, without_workspace_disabled_mcp_servers};
use aiden_mcp::config_lease::McpConfigurationLeaseRegistry;
use aiden_mcp::connection::{ConnectionBounds, ConnectionCacheOptions, Current, GenerationBoundConnectionCache};
use aiden_mcp::credentials::{
    McpConnectionCredentialDependencies, mcp_credential_connection_snapshot, resolve_mcp_connection_credentials,
};
use aiden_mcp::discovery::{
    Dependency, DiscoveryServer, MCP_DISCOVERY_DEADLINES, MCP_RECENT_FAILURE_MS, MCP_TOOL_CALL_TIMEOUT_MS,
    McpBuiltToolsMemo, McpConnectionActivity, McpRecentFailures, McpServerDiscoveryResult, Settled,
    mcp_request_deadline, mcp_server_discovery_budget_ms, merge_mcp_server_discovery, race_deadline,
};
use aiden_mcp::exposure::{mark_mcp_tool_exposure, mcp_server_offers_tools, plan_mcp_server_exposure};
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
use aiden_mcp::resources::{
    LiveResourceClient, McpResourceClient, McpResourcePart, McpResourceTool, create_mcp_resource_tool,
};
use aiden_mcp::result::mcp_agent_tool_presentation_for_tool;
use aiden_mcp::rpc::{AbortSignal, CallOptions, McpClient, McpError, McpFuture, Transport};
use aiden_mcp::schema::normalize_mcp_tool_input_schema;
use aiden_mcp::selection::selected_mcp_servers;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::status::{GenerationBoundConnectionAttempts, McpStatusView, inspect_initialized_mcp_status};
use aiden_mcp::status_events::{McpLiveStatus, McpLiveStatusRegistry, McpToolSummary, record_mcp_connection_lifecycle};
use aiden_mcp::transport::{McpStdioTransportOptions, StdioTransport};
use aiden_mcp::turn::{McpRemoteToolEntry, build_mcp_tool, mcp_namespace};
use aiden_pi_ai::{Content, ImageContent, TextContent};
use aiden_tools::mcp_tool_result::execute_mcp_agent_tool_async;
use aiden_tools::tool_output_context::ToolContent;
use aiden_tools::tool_output_store::ToolOutputError;
use async_trait::async_trait;
use futures_util::future::BoxFuture;

use crate::generation::{ContextTool, ContextToolDiscovery};
use crate::prompt::snapshot_mcp_server_instructions;

const CLIENT_NAME: &str = "aiden-agent";
const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Loads configured MCP servers from `~/.aiden/config.json` (never starts any server).
pub type McpServersLoader = Arc<dyn Fn() -> Vec<McpServer> + Send + Sync>;

/// Writes one MCP diagnostics event (the desktop's bounded diagnostics journal).
pub type McpDiagnosticsWriter = Arc<dyn Fn(&aiden_mcp::failure_diagnostics::McpDiagnosticEvent) + Send + Sync>;

/// One server's memoized tools (`BuiltMcpTools`): the executable tools in build order, their MCP
/// metadata, and the frozen discovery record the per-turn resources tool is marked with.
struct BuiltMcpTools {
    tools: Vec<Arc<dyn AgentTool>>,
    metadata: Vec<McpAgentTool>,
    discovery: ToolDiscoveryMetadata,
}

/// One turn's MCP tools and the host-owned facts each carries (`markMcpAgentTool`, discovery
/// namespace, instructions), for the `mcp_servers` section and the context meter.
#[derive(Clone, Default)]
pub struct McpTurnTools {
    /// The executable tools the turn declares, in merge order.
    pub tools: Vec<Arc<dyn AgentTool>>,
    /// The same tools' MCP metadata (name, identity, discovery), in the same order.
    pub metadata: Vec<McpAgentTool>,
    /// `lateMcpDiscovery`: in the workspace codemode lane, servers that were still discovering
    /// when the admission window closed. They keep discovering and join the turn behind
    /// codemode / tool_search as they finish (`lateDeferredTools`). `None` outside that lane.
    pub late: Option<McpLateTurnTools>,
}

/// Each discovered tool's executable, by `(server id, tool name)`.
type McpToolExecutables = Arc<Mutex<HashMap<(String, String), Arc<dyn AgentTool>>>>;

/// `McpLateDiscovery` with each late tool's executable: the tools servers admitted after the turn
/// started, how many servers are still discovering, and a wait for them all to settle.
#[derive(Clone)]
pub struct McpLateTurnTools {
    late: aiden_mcp::discovery::McpLateDiscovery,
    exec: McpToolExecutables,
    exposed: Arc<Mutex<HashMap<String, Arc<dyn AgentTool>>>>,
    shared: Arc<McpExposedTools>,
    namespaces: Arc<Vec<(String, String)>>,
}

impl McpLateTurnTools {
    /// `late.tools()`: the accepted late tools' MCP metadata, in completion order.
    pub fn metadata(&self) -> Vec<McpAgentTool> {
        self.late.tools()
    }

    /// The accepted late tools, executable and carrying their codemode/discovery/identity facts.
    /// The same tool object is returned on every call.
    pub fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        let mut out = Vec::new();
        for tool in self.late.tools() {
            if let Some(existing) = lock(&self.exposed).get(&tool.name) {
                out.push(Arc::clone(existing));
                continue;
            }
            let server_id = mcp_tool_server_id(&tool, |namespace| {
                self.namespaces.iter().find(|(ns, _)| ns == namespace).map(|(_, id)| id.clone())
            });
            let Some(executable) = lock(&self.exec).get(&(server_id, tool.name.clone())).cloned() else { continue };
            let exposed = self.shared.expose(executable, &tool);
            lock(&self.exposed).insert(tool.name.clone(), Arc::clone(&exposed));
            out.push(exposed);
        }
        out
    }

    /// `late.pending()`: servers still discovering.
    pub fn pending(&self) -> usize {
        self.late.pending()
    }

    /// `late.settled(signal)`: resolves once no server is still discovering; `signal` stops only
    /// this wait.
    pub fn settled(&self, signal: CancelSignal) -> BoxFuture<'static, Result<(), String>> {
        let late = self.late.clone();
        Box::pin(async move {
            if signal.is_cancelled() {
                return Err("This operation was aborted".to_owned());
            }
            tokio::select! {
                result = late.settled(None) => result.map_err(|error| error.to_string()),
                () = signal.cancelled() => Err("This operation was aborted".to_owned()),
            }
        })
    }
}

/// The configured server a merged MCP tool belongs to: its identity, else its namespace.
fn mcp_tool_server_id(tool: &McpAgentTool, by_namespace: impl Fn(&str) -> Option<String>) -> String {
    tool.identity
        .as_ref()
        .map(|identity| identity.server_id.clone())
        .or_else(|| by_namespace(&tool.discovery.as_ref()?.namespace))
        .unwrap_or_default()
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

/// Context-meter descriptors for `tools`, each carrying its MCP discovery and identity from
/// `metadata` (matched by name), so connector tools and server guidance count as `mcp-tools`.
pub fn mcp_context_tools(tools: &[Arc<dyn AgentTool>], metadata: &[McpAgentTool]) -> Vec<ContextTool> {
    tools
        .iter()
        .map(|tool| {
            let mut context = ContextTool::from_agent_tool(tool.as_ref());
            if let Some(mcp) = metadata.iter().find(|entry| entry.name == context.name) {
                context.codemode = mcp.codemode;
                // TS MCP agent tools carry `alwaysDeclared` themselves; the codemode-lane estimate
                // counts only these ("Always visible" servers).
                context.always_declared = context.always_declared || mcp.always_declared;
                context.discovery = mcp.discovery.as_ref().map(|discovery| ContextToolDiscovery {
                    namespace: discovery.namespace.clone(),
                    label: discovery.label.clone(),
                    alias: discovery.alias.clone(),
                    description: discovery.description.clone(),
                    instructions: discovery.instructions.clone(),
                });
                context.mcp_identity =
                    mcp.identity.as_ref().map(|identity| (identity.server_id.clone(), identity.tool_name.clone()));
            }
            context
        })
        .collect()
}

/// TS `MCP_IDLE_CONNECTION_MS` (`main/services/mcp.ts:94`): close idle connections after 10 min.
pub const MCP_IDLE_CONNECTION_MS: i64 = 10 * 60_000;
/// TS `MCP_IDLE_SWEEP_MS` (`main/services/mcp.ts:95`): periodic idle sweep cadence (60 s).
pub const MCP_IDLE_SWEEP_MS: u64 = 60_000;

/// Manages on-demand MCP server connections, guarded tool inventories, and `AgentTool` wrappers
/// for both desktop and headless server turns.
pub struct McpManager {
    servers_loader: McpServersLoader,
    approvals: Arc<McpStdioApprovalStore>,
    env: EnvSnapshot,
    /// `clients`: one live connection per server, bound to its connection generation.
    clients: Arc<GenerationBoundConnectionCache<McpClient, McpError>>,
    /// The credential snapshot each published client connected with (keyed by server id, tagged
    /// with the client's address): a changed snapshot supersedes the live connection.
    snapshots: Arc<Mutex<HashMap<String, (usize, String)>>>,
    /// `statusClients`: one-shot Settings probes (`mcp:status`, `mcp:testDraft`).
    status_clients: GenerationBoundConnectionAttempts<McpClient>,
    /// `built`: tools built for a server, reused while client, inventory, identity and lease hold.
    built: McpBuiltToolsMemo<Arc<BuiltMcpTools>>,
    inventory_cache: Arc<McpToolInventoryCache<GuardedMcpInventory>>,
    admission: Arc<McpAdmissionQueue>,
    leases: Arc<McpConfigurationLeaseRegistry>,
    recent_failures: Arc<McpRecentFailures>,
    /// `markMcpToolExposure` marks the built tool object itself, so a turn, a later turn and
    /// `peekBuiltTools` all see one object: each built tool's exposed wrapper, by its address.
    exposed: Arc<McpExposedTools>,
    activity: Arc<McpConnectionActivity>,
    status_registry: McpLiveStatusRegistry,
    runtime: OnceLock<tokio::runtime::Runtime>,
    /// Set on `Drop` so no idle sweep or transparent reconnect starts during/after shutdown.
    closed: Arc<AtomicBool>,
    /// Single periodic idle-sweep timer handle fenced by a monotonic token so a retiring sweep
    /// cannot clear a newly armed replacement.
    idle_sweep: Arc<Mutex<IdleSweepSlot>>,
    diagnostics_writer: Mutex<Option<McpDiagnosticsWriter>>,
    diagnostics: OnceLock<McpDiagnosticsReporter>,
    /// `aiden serve`: the servers come from `aiden-mcp.json`, which only `aiden mcp add` writes,
    /// so a configured local command is the person's own and runs without a device approval
    /// (`createCliMcpPool`). The desktop always requires its device launch approval.
    config_approves_launch: bool,
    /// Where sealed connector values and preset keys live (`secrets`).
    secrets: Arc<Mutex<Option<Arc<dyn controls::McpSecretStore>>>>,
    /// Browser sign-in for remote servers (`mcp-oauth.ts`); without it an OAuth server is refused.
    oauth: Arc<Mutex<Option<Arc<aiden_mcp_oauth::app::McpOAuthServices>>>>,
    /// Provider-key sharing (`mcp-provider-auth.ts`); without it an `authProvider` server is refused.
    provider_auth: Arc<Mutex<Option<Arc<provider_auth::McpProviderAuthService>>>>,
    /// The durable pending-credential-cleanup journal (`mcp-credential-cleanup.ts`); without it a
    /// save or removal clears credentials immediately instead of journaling the intent.
    cleanup_journal: Mutex<Option<Arc<aiden_mcp_oauth::journal::McpCredentialCleanupJournal>>>,
    /// `portableConfigSafeForCredentialReconciliation(true)`: whether the portable config just read
    /// from disk is authoritative. An unreadable or unsafe config lists no servers, which would
    /// otherwise read as "every server was removed" and delete credentials that are still in use.
    config_safe: Mutex<Option<McpConfigSafety>>,
    /// Test seam: the HTTP transport used for remote connectors (`SystemFetch` when unset), so a
    /// test can drive a loopback service without TLS.
    http_fetch: Arc<Mutex<Option<Arc<dyn McpFetch>>>>,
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
    /// The attempt's `isCurrent` (`resolveAuth(server, isCurrent)`); always current when unset.
    is_current: Option<Current>,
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
        self.is_current.as_ref().is_none_or(|is_current| is_current())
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
        let status_registry = McpLiveStatusRegistry::new();
        // Bound the whole attempt (credential resolution and transport start included), not
        // just initialize.
        let bounds = ConnectionBounds {
            connect_timeout_ms: Some(MCP_DISCOVERY_DEADLINES.connect_ms),
            ..ConnectionBounds::default()
        };
        let lifecycle_registry = status_registry.clone();
        Self {
            servers_loader,
            approvals: Arc::new(McpStdioApprovalStore::new(move || approvals_path.clone())),
            env,
            clients: Arc::new(GenerationBoundConnectionCache::new(ConnectionCacheOptions {
                bounds,
                on_lifecycle: Some(Arc::new(move |id, event| {
                    record_mcp_connection_lifecycle(&lifecycle_registry, id, &event);
                })),
            })),
            snapshots: Arc::new(Mutex::new(HashMap::new())),
            status_clients: GenerationBoundConnectionAttempts::with_bounds(bounds),
            built: McpBuiltToolsMemo::new(),
            inventory_cache: Arc::new(McpToolInventoryCache::new(
                Some(MCP_TOOL_INVENTORY_TTL_MS),
                Arc::clone(&now_i64),
            )),
            admission: Arc::new(McpAdmissionQueue::new()),
            leases: Arc::new(McpConfigurationLeaseRegistry::new()),
            recent_failures: Arc::new(McpRecentFailures::new(MCP_RECENT_FAILURE_MS, Arc::clone(&now_i64))),
            exposed: Arc::new(McpExposedTools::default()),
            activity: Arc::new(McpConnectionActivity::new(now_i64)),
            status_registry,
            runtime: OnceLock::new(),
            closed: Arc::new(AtomicBool::new(false)),
            idle_sweep: Arc::new(Mutex::new(IdleSweepSlot::default())),
            diagnostics_writer: Mutex::new(None),
            diagnostics: OnceLock::new(),
            config_approves_launch: false,
            secrets: Arc::new(Mutex::new(None)),
            oauth: Arc::new(Mutex::new(None)),
            provider_auth: Arc::new(Mutex::new(None)),
            cleanup_journal: Mutex::new(None),
            config_safe: Mutex::new(None),
            http_fetch: Arc::new(Mutex::new(None)),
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

    /// The API key saved for this exact preset connector (`getOrBindLegacyProviderKey`).
    pub fn preset_key_for(&self, server: &McpServer) -> Option<String> {
        let store = lock(&self.secrets).clone()?;
        store
            .legacy_provider_key(
                &aiden_mcp::presets::preset_secret_id(&server.id),
                &aiden_mcp::credentials::mcp_preset_key_binding(server),
            )
            .filter(|key| !key.is_empty())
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
        *lock(&self.http_fetch) = Some(Arc::clone(&fetch));
        // A connector with a browser sign-in connects over the sign-in services' own transport.
        let mut oauth = lock(&self.oauth);
        if let Some(services) = oauth.take() {
            *oauth = Some(Arc::new((*services).clone().with_fetch(Arc::new(move || Arc::clone(&fetch)))));
        }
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
            is_current: None,
        }
    }

    /// Everything `makeTransport` reads, detached from the manager so a connection attempt can
    /// resolve credentials and start its transport inside the cache's own bounded task.
    fn transport_factory(&self) -> TransportFactory {
        TransportFactory {
            env: self.env.clone(),
            oauth: self.oauth(),
            provider_auth: self.provider_auth(),
            http_fetch: self.http_fetch(),
            status_registry: self.status_registry.clone(),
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
        let Some((active, naming)) = self.turn_servers(scope, disabled_ids, allow_provider_auth) else {
            return McpTurnTools::default();
        };
        self.run_on_runtime(|| self.discover_turn_tools(&active, &naming, codemode))
    }

    /// `collectMcpAgentTools(servers, { deferral })` for a turn in the workspace codemode lane,
    /// where the turn's MCP tools sit behind codemode / tool_search: the turn starts with the
    /// servers ready within `MCP_DEFERRED_ADMISSION_WINDOW_MS` ("Always visible" servers are
    /// declared at turn start, so the turn waits for them); the others keep discovering on the
    /// MCP runtime and are handed over through [`McpTurnTools::late`].
    pub fn turn_tools_deferring(
        self: &Arc<Self>,
        scope: Option<&[String]>,
        disabled_ids: Option<&[String]>,
        allow_provider_auth: bool,
    ) -> McpTurnTools {
        self.turn_tools_deferring_within(
            scope,
            disabled_ids,
            allow_provider_auth,
            aiden_mcp::discovery::MCP_DEFERRED_ADMISSION_WINDOW_MS,
        )
    }

    /// [`McpManager::turn_tools_deferring`] with an explicit admission window (`deferral.windowMs`).
    pub fn turn_tools_deferring_within(
        self: &Arc<Self>,
        scope: Option<&[String]>,
        disabled_ids: Option<&[String]>,
        allow_provider_auth: bool,
        window_ms: u64,
    ) -> McpTurnTools {
        let Some((active, naming)) = self.turn_servers(scope, disabled_ids, allow_provider_auth) else {
            return McpTurnTools::default();
        };
        let manager = Arc::clone(self);
        self.run_on_runtime(move || manager.admit_turn_tools(active, naming, window_ms))
    }

    /// The servers a turn discovers and the naming set their tool prefixes are drawn against, or
    /// `None` when the turn contacts no connector.
    fn turn_servers(
        &self,
        scope: Option<&[String]>,
        disabled_ids: Option<&[String]>,
        allow_provider_auth: bool,
    ) -> Option<(Vec<McpServer>, Vec<McpToolNamingServer>)> {
        // `withConfiguredMcp`: a cleanup still pending (a failed or interrupted one) finishes
        // before any connector is admitted; until it does, no connector is contacted.
        if self.reconcile_for_admission().is_err() {
            return None;
        }
        let all_configured = self.configured_servers();
        let configured = without_workspace_disabled_mcp_servers(all_configured.clone(), disabled_ids);
        let Ok(selected) = selected_mcp_servers(&configured, scope) else {
            return None;
        };
        let active: Vec<McpServer> = selected
            .into_iter()
            .filter(|server| allow_provider_auth || server.auth_provider.is_none())
            .filter(|server| server.enabled && mcp_server_offers_tools(Some(server.exposure)))
            .collect();
        if active.is_empty() {
            return None;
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
        Some((active, naming))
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

    /// Closes one server's live connection and supersedes its in-flight attempts and Settings
    /// probes (`disconnect`: save, sign-in, key changes and external edits all disconnect, so the
    /// server is retried at once).
    pub fn disconnect(&self, server_id: &str) {
        drop(self.leases.invalidate(server_id));
        self.recent_failures.clear(server_id);
        self.built.delete(server_id);
        lock(&self.snapshots).remove(server_id);
        // No runtime means nothing ever connected, probed or captured a generation.
        if self.runtime.get().is_some() {
            self.run_on_runtime(|| async {
                futures_util::future::join(
                    self.clients.disconnect(server_id),
                    self.status_clients.disconnect(server_id),
                )
                .await;
            });
        }
        self.stop_idle_sweep_if_empty();
    }

    /// Disconnects a removed server and drops its per-id bookkeeping (`forget`).
    pub fn forget(&self, server_id: &str) {
        drop(self.leases.invalidate(server_id));
        self.recent_failures.clear(server_id);
        self.built.delete(server_id);
        lock(&self.snapshots).remove(server_id);
        if self.runtime.get().is_some() {
            self.run_on_runtime(|| async {
                futures_util::future::join(self.clients.forget(server_id), self.status_clients.forget(server_id)).await;
            });
        }
        self.activity.forget(server_id);
        self.stop_idle_sweep_if_empty();
    }

    /// Closes every live connection and probe and clears recent-failure caches (`mcp:reconnect`,
    /// `closeAll`): every server is retried, including ones that never connected.
    pub fn reconnect_all(&self) {
        self.stop_idle_sweep();
        self.recent_failures.clear_all();
        self.built.clear();
        let mut ids: Vec<String> = self.clients.ids();
        for id in self.status_clients.ids() {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        for id in ids {
            self.disconnect(&id);
        }
    }

    /// `closeIdleConnections()` (`main/services/mcp.ts:510-514`): closes connections with no call
    /// in flight that have been idle for at least [`MCP_IDLE_CONNECTION_MS`], without superseding
    /// their generation, and stops the idle sweep once no connections remain.
    pub async fn close_idle_connections(&self) -> usize {
        let closed = close_idle_connections_on(&self.clients, &self.activity, MCP_IDLE_CONNECTION_MS).await;
        self.stop_idle_sweep_if_empty();
        closed
    }

    /// Synchronous wrapper around [`Self::close_idle_connections`] for callers outside the MCP
    /// runtime. Does not start the runtime if it has never connected anything.
    pub fn close_idle_connections_now(&self) -> usize {
        if self.runtime.get().is_none() {
            return 0;
        }
        self.run_on_runtime(|| self.close_idle_connections())
    }

    /// Whether the periodic idle sweep timer is currently scheduled.
    pub fn has_idle_sweep(&self) -> bool {
        lock(&self.idle_sweep).active.is_some()
    }

    fn schedule_idle_sweep(&self) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        schedule_idle_sweep_on(
            &handle,
            Arc::clone(&self.clients),
            Arc::clone(&self.activity),
            Arc::clone(&self.closed),
            Arc::clone(&self.idle_sweep),
        );
    }

    fn stop_idle_sweep(&self) {
        if let Some((_, handle)) = lock(&self.idle_sweep).active.take() {
            handle.abort();
        }
    }

    fn stop_idle_sweep_if_empty(&self) {
        let mut guard = lock(&self.idle_sweep);
        if self.clients.ids().is_empty()
            && let Some((_, handle)) = guard.active.take()
        {
            handle.abort();
        }
    }

    fn live_reconnector(&self) -> LiveClientReconnector {
        LiveClientReconnector {
            clients: Arc::clone(&self.clients),
            snapshots: Arc::clone(&self.snapshots),
            inventory_cache: Arc::clone(&self.inventory_cache),
            admission: Arc::clone(&self.admission),
            leases: Arc::clone(&self.leases),
            recent_failures: Arc::clone(&self.recent_failures),
            activity: Arc::clone(&self.activity),
            status_registry: self.status_registry.clone(),
            approvals: Arc::clone(&self.approvals),
            env: self.env.clone(),
            config_approves_launch: self.config_approves_launch,
            secrets: Arc::clone(&self.secrets),
            oauth: Arc::clone(&self.oauth),
            provider_auth: Arc::clone(&self.provider_auth),
            http_fetch: Arc::clone(&self.http_fetch),
            closed: Arc::clone(&self.closed),
            idle_sweep: Arc::clone(&self.idle_sweep),
        }
    }

    /// Whether `server_id` has an initialized live connection (`hasExistingConnector`). Never
    /// connects.
    pub fn has_existing_connector(&self, server_id: &str) -> bool {
        self.clients.peek_connected(server_id).is_some()
    }

    /// Calls one tool on a server whose connection is already open (`peek_connected`), never
    /// connecting, spawning or signing in. The scheduled connected-app check reads Mail through
    /// exactly this: an open connection the person made in Settings → Connectors.
    pub fn call_existing_tool(&self, server_id: &str, tool: &str, arguments: Option<Value>) -> Result<Value, String> {
        let client = self
            .clients
            .peek_connected(server_id)
            .ok_or_else(|| format!("The connector \"{server_id}\" isn't open."))?;
        let end_activity = self.activity.begin(server_id);
        let outcome = self.run_on_runtime(|| async move {
            let result = aiden_mcp::inventory::call_mcp_tool(
                client.as_ref(),
                aiden_mcp::inventory::McpToolCallParams { name: tool.to_owned(), arguments },
                aiden_mcp::rpc::CallOptions { timeout_ms: Some(15_000), ..Default::default() },
            )
            .await
            .map_err(|error| error.to_string())?;
            Ok(result.to_value())
        });
        end_activity();
        outcome
    }

    /// The server's live-connection generation (`connectionGeneration`); a disconnect advances it.
    pub fn connection_generation(&self, server_id: &str) -> u64 {
        self.clients.generation(server_id)
    }

    /// The server's Settings-probe generation (`statusGeneration`); a disconnect advances it.
    pub fn status_generation(&self, server_id: &str) -> u64 {
        self.status_clients.generation(server_id)
    }

    /// MCP tools already built for these servers in this process, for passive context estimates
    /// (`peekBuiltTools`). Never connects, lists or builds anything; a server whose configuration
    /// lease is no longer current (disconnect, save, credential change) has none.
    pub fn peek_built_tools(&self, server_ids: &[String]) -> Vec<Arc<dyn AgentTool>> {
        server_ids
            .iter()
            .filter_map(|id| self.built.peek(id))
            .flat_map(|built| built.tools.to_vec())
            .map(|tool| self.exposed.peek(&tool).unwrap_or(tool))
            .collect()
    }

    /// [`McpManager::peek_built_tools`] as context-meter descriptors carrying each tool's MCP
    /// discovery and identity. Never connects, lists or builds anything.
    pub fn peek_built_context_tools(&self, server_ids: &[String]) -> Vec<ContextTool> {
        server_ids
            .iter()
            .filter_map(|id| self.built.peek(id))
            .flat_map(|built| mcp_context_tools(&built.tools, &built.metadata))
            .collect()
    }

    /// The live client for `server` when it connected with this credential snapshot.
    fn reusable(&self, server_id: &str, snapshot: &str) -> Option<(Arc<McpClient>, u64)> {
        let client = self.clients.peek_connected(server_id)?;
        if client.is_closed() {
            return None;
        }
        let address = Arc::as_ptr(&client) as usize;
        let same = lock(&self.snapshots)
            .get(server_id)
            .is_some_and(|(connected, credentials)| *connected == address && credentials == snapshot);
        same.then(|| (client, self.clients.generation(server_id)))
    }

    /// `ensureConnected`: this generation's live client, connecting through the connection cache
    /// (one attempt per server, bounded by the discovery connect deadline, published only while it
    /// still owns its generation).
    ///
    /// A connected-app watch only ever uses the connection the person already approved.
    async fn ensure_connected(&self, server: &McpServer) -> Result<(Arc<McpClient>, u64), McpError> {
        aiden_mcp::client_boundary::existing_or_connect(
            || {
                let client = self.clients.peek_connected(&server.id).filter(|client| !client.is_closed())?;
                Some((client, self.clients.generation(&server.id)))
            },
            self.connect_or_reuse(server),
        )
        .await
    }

    async fn connect_or_reuse(&self, server: &McpServer) -> Result<(Arc<McpClient>, u64), McpError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(McpError::io("The MCP manager is closed."));
        }
        let snapshot = aiden_json::to_string(&mcp_credential_connection_snapshot(server));
        if let Some(found) = self.reusable(&server.id, &snapshot) {
            self.activity.touch(&server.id);
            self.schedule_idle_sweep();
            return Ok(found);
        }

        self.admission
            .shared(&server.id, async {
                if let Some(found) = self.reusable(&server.id, &snapshot) {
                    return Ok(found);
                }
                if let Some(stale) = self.clients.peek_connected(&server.id) {
                    if stale.is_closed() {
                        // Transport loss expires the client, not the configuration.
                        self.clients.close_idle(&server.id).await;
                    } else {
                        // Different credentials: supersede the live connection.
                        self.built.delete(&server.id);
                        self.clients.disconnect(&server.id).await;
                    }
                }

                let generation = self.clients.generation(&server.id);
                if let Some((recent, _retry_in)) = self.recent_failures.recent(&server.id, generation) {
                    return Err(recent);
                }

                let lease = self.leases.acquire(&server.id).map_err(McpError::io)?;
                let factory = self.transport_factory();
                let mut deps = self.connection_deps();
                let target = server.clone();
                let connect_lease = lease.clone();
                let watch_cache = Arc::clone(&self.inventory_cache);
                let close_cache = Arc::clone(&self.inventory_cache);
                let end_activity = self.activity.begin(&server.id);
                let connected = self
                    .clients
                    .get_or_connect(
                        &server.id,
                        || McpClient::new(CLIENT_NAME, CLIENT_VERSION),
                        move |client, connection_is_current, on_closed| {
                            // A closed client's inventory is never reused, even by a waiter that
                            // still holds the client. Registered before connect: closure during
                            // initialization must also keep a dead client out of the cache.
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
                            Box::pin(
                                async move { factory.connect(&target, &deps, &client, is_current, Some(closed)).await },
                            )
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
                let client = match connected {
                    Ok(client) => client,
                    Err(error) => {
                        // `recordFailure`: cancellation says nothing about the server, and a
                        // superseded generation's failure is never remembered.
                        if !matches!(error.kind(), aiden_mcp::rpc::McpErrorKind::Cancelled)
                            && self.clients.generation(&server.id) == generation
                        {
                            self.recent_failures.record(&server.id, generation, error.clone());
                        }
                        return Err(error);
                    }
                };

                if lease.assert_current().is_err() {
                    // Credentials were republished mid-connect: never reuse this session.
                    if self.clients.is_connected(&server.id, &client) {
                        self.clients.close_idle(&server.id).await;
                    }
                    return Err(McpError::io("The MCP server configuration changed while connecting."));
                }
                lock(&self.snapshots).insert(server.id.clone(), (Arc::as_ptr(&client) as usize, snapshot));
                self.activity.touch(&server.id);
                self.schedule_idle_sweep();
                Ok((client, generation))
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
        // NOTE S-final2: `publicInventory`: a Composio connection's live status shows the one
        // service tool (and no resources), never its raw operations.
        let composio = aiden_composio::service_tool::is_composio_service_server(server);
        let summaries = if composio && !summaries.is_empty() {
            let descriptor = aiden_composio::service_tool::composio_service_tool_descriptor();
            vec![McpToolSummary { name: descriptor.name, title: descriptor.annotations.and_then(|a| a.title) }]
        } else {
            summaries
        };
        self.status_registry.inventory(
            &server.id,
            summaries.len(),
            !composio && has_resources(client),
            Some(&summaries),
        );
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
        let lease = self.leases.acquire(&server.id).map_err(McpError::io)?;
        let ports = ServerDiscovery { manager: self, server, naming, lease };
        aiden_mcp::client_boundary::admit_connector_discovery(&ports).await
    }

    async fn assemble_server(
        &self,
        server: &McpServer,
        naming: &[McpToolNamingServer],
    ) -> Result<ServerTools, McpError> {
        let (client, generation) = self.ensure_connected(server).await?;
        let reconnector = self.live_reconnector();
        let lease = self.leases.acquire(&server.id).map_err(McpError::io)?;
        let guarded = self.load_guarded_inventory(server, &client).await?;
        lease.assert_current().map_err(McpError::io)?;
        // NOTE R-github: the catalog Composio connection offers one `composio` service tool over
        // its live inventory (`createComposioServiceAgentTool`), never its raw operations, and no
        // resources tool.
        let composio = aiden_composio::service_tool::is_composio_service_server(server);
        let guarded = if composio { composio_service_inventory(server, guarded) } else { guarded };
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
        // Tool names depend on the configured servers only through this prefix.
        let tool_prefix = mcp_server_tool_prefix(&self_naming, naming);
        // The resource tool keeps a per-turn resource listing, so it is always new.
        let resource_tool = (!composio && has_resources(&client)).then(|| {
            Arc::new(create_mcp_resource_tool(
                server,
                Arc::new(ReconnectingResourceClient {
                    server: server.clone(),
                    generation,
                    cached_client: Arc::clone(&client),
                    reconnector: reconnector.clone(),
                }),
                lease.clone(),
            ))
        });

        // Same client, same inventory, same server identity and a still-current lease: reuse the
        // very same tool objects, so per-tool work is not redone. A provider-authenticated
        // connector runs per attended operation (no cached client in `agentContextFor`), so it is
        // never memoized.
        let memoize = server.auth_provider.is_none();
        let key = Value::Array(vec![
            Value::from(server.id.as_str()),
            Value::from(server.name.as_str()),
            server.description.as_deref().map_or(Value::Null, Value::from),
            Value::from(tool_prefix.as_str()),
            Value::from(server.exposure.as_str()),
            Value::Array(server.hidden_tools.iter().map(|tool| Value::from(tool.as_str())).collect()),
        ]);
        let dependencies = [
            Dependency::identity(client.clone()),
            Dependency::identity(guarded.guard.identity()),
            Dependency::equal(key),
            Dependency::equal(Value::Bool(resource_tool.is_some())),
            // Tools built for a watch keep its transport boundary, so they are never an attended
            // turn's.
            Dependency::equal(
                aiden_mcp::inventory::bot_connector_inventory_server()
                    .map_or(Value::Null, |id| Value::from(id.as_str())),
            ),
        ];
        let reused = if memoize { self.built.get(&server.id, &dependencies) } else { None };
        let built = match reused {
            Some(built) => built,
            None => {
                let mut built = self.build_server_tools(
                    server,
                    &client,
                    generation,
                    &reconnector,
                    &guarded,
                    &plan,
                    &raw_names,
                    naming,
                    tool_prefix,
                    resource_tool.as_ref().map(|tool| tool.name().to_owned()),
                    &lease,
                );
                if composio {
                    built.tools = built
                        .tools
                        .iter()
                        .map(|tool| {
                            Arc::new(ComposioMcpAgentTool {
                                name: tool.name().to_owned(),
                                label: tool.label().to_owned(),
                                description: tool.description().to_owned(),
                                parameters: tool.parameters().clone(),
                                server: server.clone(),
                                client: Arc::clone(&client),
                                generation,
                                reconnector: reconnector.clone(),
                                inventory_cache: Arc::clone(&self.inventory_cache),
                                lease: lease.clone(),
                            }) as Arc<dyn AgentTool>
                        })
                        .collect();
                }
                let built = Arc::new(built);
                if memoize {
                    let lease = lease.clone();
                    self.built.set(
                        &server.id,
                        &dependencies,
                        Arc::new(move || lease.assert_current().is_ok()),
                        Arc::clone(&built),
                    );
                }
                built
            }
        };

        let mut metadata = built.metadata.clone();
        let mut exec: HashMap<String, Arc<dyn AgentTool>> =
            built.metadata.iter().map(|tool| tool.name.clone()).zip(built.tools.iter().cloned()).collect();
        if let Some(resource_tool) = resource_tool {
            let name = resource_tool.name().to_owned();
            metadata.push(mark_mcp_tool_exposure(
                McpAgentTool {
                    label: Some(resource_tool.label().to_owned()),
                    description: resource_tool.description().to_owned(),
                    ..McpAgentTool::host(name.clone())
                },
                built.discovery.clone(),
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

    /// Build one server's agent tools (the non-memoized half of `agentContextFor`): each carries
    /// its MCP identity and the exact `tools/list` entry it was built from.
    #[allow(clippy::too_many_arguments, reason = "the TS closure's captured inputs, kept explicit")]
    fn build_server_tools(
        &self,
        server: &McpServer,
        client: &Arc<McpClient>,
        generation: u64,
        reconnector: &LiveClientReconnector,
        guarded: &GuardedMcpInventory,
        plan: &aiden_mcp::exposure::McpServerExposurePlan,
        raw_names: &[String],
        naming: &[McpToolNamingServer],
        tool_prefix: String,
        resource_tool_name: Option<String>,
        lease: &aiden_mcp::config_lease::McpConfigurationLease,
    ) -> BuiltMcpTools {
        let self_naming = McpToolNamingServer::new(server.id.clone(), server.name.clone());
        // Named against the full inventory, so hiding one tool never renames another.
        let names = mcp_agent_tool_names(&self_naming, naming, raw_names);
        let mut offered: Vec<(String, &Value)> = Vec::new();
        for tool_name in &plan.tools {
            let Some(raw_tool) =
                guarded.tools.iter().find(|entry| entry.get("name").and_then(Value::as_str) == Some(tool_name))
            else {
                continue;
            };
            let Some(generated_name) = names.get(tool_name).cloned() else {
                continue;
            };
            offered.push((generated_name, raw_tool));
        }
        let mut snapshot_names: Vec<String> = offered.iter().map(|(name, _)| name.clone()).collect();
        if let Some(resource_tool_name) = resource_tool_name {
            snapshot_names.push(resource_tool_name);
        }
        let instructions = snapshot_mcp_server_instructions(
            &server.id,
            &server.name,
            &snapshot_names,
            client.instructions().as_deref(),
        );
        // One namespace record per server: every tool references it.
        let discovery = ToolDiscoveryMetadata {
            namespace: mcp_namespace(&server.id),
            // JS `slice` counts UTF-16 code units.
            label: Some(utf16_prefix(&server.name, 64))
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| "MCP service".to_owned()),
            // The tool-name prefix doubles as a namespace alias (`describeNamespace("github")`).
            alias: Some(tool_prefix),
            description: server
                .description
                .as_deref()
                .filter(|description| !description.is_empty())
                .map(|description| utf16_prefix(description, 1024)),
            instructions: instructions.map(|snapshot| snapshot.instructions),
        };

        let mut metadata: Vec<McpAgentTool> = Vec::new();
        let mut tools: Vec<Arc<dyn AgentTool>> = Vec::new();
        for (generated_name, raw_tool) in offered {
            let tool_name = raw_tool.get("name").and_then(Value::as_str).unwrap_or_default();
            let input_schema = raw_tool.get("inputSchema");
            let presentation = mcp_agent_tool_presentation_for_tool(&server.name, raw_tool);
            metadata.push(build_mcp_tool(
                server,
                tool_name,
                generated_name.clone(),
                &discovery,
                plan,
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
            tools.push(Arc::new(LiveMcpAgentTool {
                name: generated_name,
                label: presentation.label,
                description: presentation.description,
                parameters,
                remote_name: tool_name.to_owned(),
                server: server.clone(),
                generation,
                client: Arc::clone(client),
                reconnector: reconnector.clone(),
                guard: guarded.guard.clone(),
                inventory_cache: Arc::clone(&self.inventory_cache),
                lease: lease.clone(),
            }) as Arc<dyn AgentTool>);
        }
        BuiltMcpTools { tools, metadata, discovery }
    }

    async fn discover_turn_tools(
        &self,
        servers: &[McpServer],
        naming: &[McpToolNamingServer],
        codemode: bool,
    ) -> McpTurnTools {
        let budget_ms = mcp_server_discovery_budget_ms(MCP_DISCOVERY_DEADLINES);
        let recent: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
        // The connection generation each discovery started under (`recordFailure(id, generation,
        // error)`): a failure a disconnect superseded is never remembered for the replacement.
        let started: Mutex<HashMap<String, u64>> = Mutex::new(HashMap::new());
        let attempts = servers.iter().map(|server| {
            let recent = &recent;
            let started = &started;
            async move {
                let generation = self.clients.generation(&server.id);
                lock(started).insert(server.id.clone(), generation);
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
            // A missed deadline is remembered like any failure (a later success clears it);
            // cancellation says nothing about the server.
            let generation = lock(&started).get(&server.id).copied();
            if generation == Some(self.clients.generation(&server.id))
                && !matches!(error.kind(), aiden_mcp::rpc::McpErrorKind::Cancelled)
            {
                self.recent_failures.record(&server.id, self.clients.generation(&server.id), error.clone());
            }
            self.diagnostics().degraded(
                Some(&diagnostic),
                &error,
                &McpFailureReport::new(McpDiagnosticPhase::ToolDiscovery),
            );
        };
        let merged =
            merge_mcp_server_discovery(&discovery_servers, &settled, false, Some(&on_unavailable)).unwrap_or_default();

        // `collectMcpAgentTools` returns every admitted tool: Auto servers' tools carry codemode
        // and discovery metadata, and the turn's prompt assembly (`partitionPiCodemodeTools`)
        // defers them behind codemode / tool_search in the workspace codemode lane. Dropping them
        // here would leave a codemode turn with no way to reach its connectors.
        // Late admission (`admitMcpServerDiscovery`) is [`McpManager::turn_tools_deferring`]'s
        // path; this one awaits every server within its discovery budget.
        let _ = codemode;
        let mut turn = McpTurnTools::default();
        for tool in merged {
            let server_id = mcp_tool_server_id(&tool, |namespace| {
                servers.iter().find(|server| mcp_namespace(&server.id) == namespace).map(|server| server.id.clone())
            });
            if let Some(executable) = exec.remove(&(server_id, tool.name.clone())) {
                turn.tools.push(self.exposed.expose(executable, &tool));
                turn.metadata.push(tool);
            }
        }
        turn
    }

    /// `admitMcpServerDiscovery(enabled, discover, { budgetMs, windowMs, awaitServer, onUnavailable })`:
    /// every server discovers concurrently under its own budget on the MCP runtime. The turn takes
    /// the servers settled once the window has passed and every "Always visible" server has
    /// settled (or once all have); the rest keep going, and each one that finishes later is
    /// accepted into [`McpTurnTools::late`] unless its names collide.
    async fn admit_turn_tools(
        self: Arc<Self>,
        servers: Vec<McpServer>,
        naming: Vec<McpToolNamingServer>,
        window_ms: u64,
    ) -> McpTurnTools {
        let budget_ms = mcp_server_discovery_budget_ms(MCP_DISCOVERY_DEADLINES);
        let servers = Arc::new(servers);
        let naming = Arc::new(naming);
        let recent: Arc<Mutex<HashSet<String>>> = Arc::default();
        // The connection generation each discovery started under (`recordFailure(id, generation,
        // error)`): a failure a disconnect superseded is never remembered for the replacement.
        let started: Arc<Mutex<HashMap<String, u64>>> = Arc::default();
        let exec: McpToolExecutables = Arc::default();

        let discover = {
            let (manager, servers, naming) = (Arc::clone(&self), Arc::clone(&servers), Arc::clone(&naming));
            let (recent, started, exec) = (Arc::clone(&recent), Arc::clone(&started), Arc::clone(&exec));
            move |entry: DiscoveryServer| -> McpFuture<'static, Result<McpServerDiscoveryResult, McpError>> {
                let (manager, servers, naming) = (Arc::clone(&manager), Arc::clone(&servers), Arc::clone(&naming));
                let (recent, started, exec) = (Arc::clone(&recent), Arc::clone(&started), Arc::clone(&exec));
                Box::pin(async move {
                    let Some(server) = servers.iter().find(|server| server.id == entry.name).cloned() else {
                        return Ok(McpServerDiscoveryResult::default());
                    };
                    let generation = manager.clients.generation(&server.id);
                    lock(&started).insert(server.id.clone(), generation);
                    if manager.recent_failures.recent(&server.id, generation).is_some() {
                        lock(&recent).insert(server.id.clone());
                    }
                    let tools = manager.discover_server(&server, &naming).await?;
                    manager.recent_failures.clear(&server.id);
                    manager.diagnostics().recovered(&McpDiagnosticServer::from(&server));
                    let mut exec = lock(&exec);
                    for (name, tool) in tools.exec {
                        exec.insert((server.id.clone(), name), tool);
                    }
                    Ok(McpServerDiscoveryResult { tools: tools.metadata })
                })
            }
        };
        let on_unavailable: Arc<aiden_mcp::discovery::UnavailableHandler<'static>> = {
            let (manager, servers) = (Arc::clone(&self), Arc::clone(&servers));
            let (recent, started) = (Arc::clone(&recent), Arc::clone(&started));
            Arc::new(move |entry: &DiscoveryServer, error: McpError| {
                let Some(server) = servers.iter().find(|server| server.id == entry.name) else { return };
                let diagnostic = McpDiagnosticServer::from(server);
                if lock(&recent).contains(&server.id) {
                    manager.diagnostics().degraded(
                        Some(&diagnostic),
                        &error,
                        &McpFailureReport::new(McpDiagnosticPhase::RecentFailure),
                    );
                    return;
                }
                // A missed deadline is remembered like any failure (a later success clears it);
                // cancellation says nothing about the server.
                let generation = lock(&started).get(&server.id).copied();
                if generation == Some(manager.clients.generation(&server.id))
                    && !matches!(error.kind(), aiden_mcp::rpc::McpErrorKind::Cancelled)
                {
                    manager.recent_failures.record(&server.id, manager.clients.generation(&server.id), error.clone());
                }
                manager.diagnostics().degraded(
                    Some(&diagnostic),
                    &error,
                    &McpFailureReport::new(McpDiagnosticPhase::ToolDiscovery),
                );
            })
        };
        // "Always visible" servers are declared at turn start, so the turn waits for them.
        let await_server: Arc<aiden_mcp::discovery::AwaitServerHandler> = {
            let servers = Arc::clone(&servers);
            Arc::new(move |entry: &DiscoveryServer| {
                servers.iter().find(|server| server.id == entry.name).is_some_and(|server| {
                    aiden_mcp::exposure::mcp_server_exposure(Some(server.exposure))
                        == aiden_mcp::exposure::McpExposure::Direct
                })
            })
        };
        let entries: Vec<DiscoveryServer> =
            servers.iter().map(|server| DiscoveryServer::new(server.id.clone())).collect();
        let admission = aiden_mcp::discovery::admit_mcp_server_discovery(
            &entries,
            discover,
            budget_ms,
            window_ms,
            None,
            Some(on_unavailable),
            Some(await_server),
        )
        .await;

        let namespaces: Arc<Vec<(String, String)>> =
            Arc::new(servers.iter().map(|server| (mcp_namespace(&server.id), server.id.clone())).collect());
        let mut turn = McpTurnTools::default();
        for tool in admission.tools {
            let server_id = mcp_tool_server_id(&tool, |namespace| {
                namespaces.iter().find(|(ns, _)| ns == namespace).map(|(_, id)| id.clone())
            });
            let executable = lock(&exec).get(&(server_id, tool.name.clone())).cloned();
            if let Some(executable) = executable {
                turn.tools.push(self.exposed.expose(executable, &tool));
                turn.metadata.push(tool);
            }
        }
        turn.late = Some(McpLateTurnTools {
            late: admission.late,
            exec,
            exposed: Arc::default(),
            shared: Arc::clone(&self.exposed),
            namespaces,
        });
        turn
    }

    /// One Settings probe (`status` → `statusClients.run`): a fresh client connects and is
    /// inspected under this server's probe generation, then always closes. A disconnect during
    /// either step supersedes it, so its status is never returned for the replacement.
    async fn run_status_probe(
        &self,
        server_id: &str,
        connect: impl FnOnce(Arc<McpClient>, Current) -> BoxFuture<'static, Result<(), McpError>>,
        is_current: Current,
    ) -> Result<(McpStatusView, bool), McpError> {
        let expected = self.status_clients.generation(server_id);
        self.status_clients
            .run(
                server_id,
                expected,
                || McpClient::new(CLIENT_NAME, CLIENT_VERSION),
                connect,
                move |client: Arc<McpClient>, connection_is_current: Current| {
                    Box::pin(async move {
                        let active: Current = Arc::new(move || is_current() && connection_is_current());
                        let view = inspect_initialized_mcp_status(client.as_ref(), active).await?;
                        Ok((view, has_resources(&client)))
                    }) as BoxFuture<'static, Result<(McpStatusView, bool), McpError>>
                },
                |client: Arc<McpClient>| {
                    Box::pin(async move {
                        client.close().await.ok();
                    }) as BoxFuture<'static, ()>
                },
            )
            .await
    }

    /// A Settings probe of an already resolved draft (`mcp:testDraft` with draft credentials):
    /// the same one-shot, generation-bound attempt as [`McpManager::status`].
    pub(crate) async fn probe_resolved_status(
        &self,
        resolved: &McpServer,
        is_current: Current,
    ) -> Result<McpStatusView, McpError> {
        let factory = self.transport_factory();
        let target = resolved.clone();
        let transport_current = Arc::clone(&is_current);
        self.run_status_probe(
            &resolved.id,
            move |client, connection_is_current| {
                let active: Current = Arc::new(move || transport_current() && connection_is_current());
                Box::pin(async move {
                    let transport = factory.make_transport(&target, active)?;
                    client.connect(transport).await
                })
            },
            is_current,
        )
        .await
        .map(|(view, _resources)| view)
    }

    async fn inspect_server_status(&self, server: &McpServer, is_draft: bool) -> McpStatusView {
        let factory = self.transport_factory();
        let mut deps = ManagerCredentialDeps { approve_draft: is_draft, ..self.connection_deps() };
        let target = server.clone();
        let probe = self
            .run_status_probe(
                &server.id,
                move |client, connection_is_current| {
                    deps.is_current = Some(Arc::clone(&connection_is_current));
                    Box::pin(async move { factory.connect(&target, &deps, &client, connection_is_current, None).await })
                },
                Arc::new(|| true),
            )
            .await;
        let (view, resources) = match probe {
            Ok(probe) => probe,
            Err(error) => (not_connected(error.message(), None), false),
        };
        if !is_draft {
            if view.connected {
                let summaries: Vec<McpToolSummary> =
                    view.tools.iter().map(|name| McpToolSummary { name: name.clone(), title: None }).collect();
                self.status_registry.inventory(&server.id, view.tool_count, resources, Some(&summaries));
            } else if let Some(error) = &view.error {
                self.status_registry.failed(&server.id, error);
            }
        }
        view
    }
}

/// Everything `makeTransport` reads (`McpManager::transport_factory`), owned so a connection
/// attempt can resolve credentials and start its transport on the cache's own task.
#[derive(Clone)]
struct TransportFactory {
    env: EnvSnapshot,
    oauth: Option<Arc<aiden_mcp_oauth::app::McpOAuthServices>>,
    provider_auth: Option<Arc<provider_auth::McpProviderAuthService>>,
    http_fetch: Arc<dyn McpFetch>,
    status_registry: McpLiveStatusRegistry,
}

impl TransportFactory {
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
            let Some(oauth) = self.oauth.clone() else {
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
        let mut options = McpFetchPolicyOptions::new(url, Arc::clone(&self.http_fetch));
        for (name, value) in &resolved.headers {
            options.service_headers.set(name.clone(), value.clone());
        }
        options.is_current = Some(Arc::clone(&is_current));
        if resolved.auth_provider.is_some() {
            // `mcpProviderAuthenticatedFetch`: the provider's saved key, only for a granted
            // connection, re-resolved on every request; a refusal is final (no browser, no retry).
            let Some(service) = self.provider_auth.clone() else {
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

    /// One attempt's connect (`connectMcpClient(client, makeTransport(await resolveAuth(server,
    /// isCurrent), isCurrent), mcpRequestDeadline(connectMs))`): credentials resolve inside the
    /// attempt, so the attempt's deadline also bounds credential resolution and transport start.
    async fn connect(
        &self,
        server: &McpServer,
        deps: &ManagerCredentialDeps,
        client: &Arc<McpClient>,
        is_current: Current,
        on_terminal_failure: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<(), McpError> {
        let resolved = resolve_mcp_connection_credentials(server, deps).await.map_err(McpError::io)?;
        let transport = self.make_transport(&resolved, is_current)?;
        // `makeTransport(..., { onTerminalFailure: closed })`: a proven session loss releases the
        // cached client at once, before the transport finishes closing.
        if let Some(on_terminal_failure) = on_terminal_failure {
            transport.set_terminal_failure_listener(on_terminal_failure);
        }
        client.connect(transport).await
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

async fn close_idle_connections_on(
    clients: &GenerationBoundConnectionCache<McpClient, McpError>,
    activity: &McpConnectionActivity,
    idle_ms: i64,
) -> usize {
    let connected = clients.connected_ids();
    let refs: Vec<&str> = connected.iter().map(String::as_str).collect();
    let idle = activity.idle(&refs, idle_ms);
    let mut closed = 0usize;
    for id in idle {
        if clients.close_idle(&id).await {
            closed += 1;
        }
    }
    closed
}

#[derive(Default)]
struct IdleSweepSlot {
    next_token: u64,
    active: Option<(u64, tokio::task::AbortHandle)>,
}

impl IdleSweepSlot {
    fn clear_if_token(&mut self, token: u64) -> bool {
        if self.active.as_ref().is_some_and(|(active_token, _)| *active_token == token) {
            self.active = None;
            true
        } else {
            false
        }
    }
}

fn schedule_idle_sweep_on(
    runtime: &tokio::runtime::Handle,
    clients: Arc<GenerationBoundConnectionCache<McpClient, McpError>>,
    activity: Arc<McpConnectionActivity>,
    closed: Arc<AtomicBool>,
    slot: Arc<Mutex<IdleSweepSlot>>,
) {
    if closed.load(Ordering::SeqCst) {
        return;
    }
    let mut guard = lock(&slot);
    if guard.active.is_some() {
        return;
    }
    guard.next_token = guard.next_token.wrapping_add(1);
    let token = guard.next_token;
    let slot_for_task = Arc::clone(&slot);
    let task = runtime.spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(MCP_IDLE_SWEEP_MS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume the immediate first tick so the first sweep fires after MCP_IDLE_SWEEP_MS.
        interval.tick().await;
        loop {
            interval.tick().await;
            if closed.load(Ordering::SeqCst) {
                lock(&slot_for_task).clear_if_token(token);
                break;
            }
            let _closed = close_idle_connections_on(&clients, &activity, MCP_IDLE_CONNECTION_MS).await;
            // Hold the slot mutex across the emptiness check and slot clear so a concurrent
            // `connect` + `schedule_idle_sweep_on` cannot be wiped out by a retiring task.
            let mut guard = lock(&slot_for_task);
            if closed.load(Ordering::SeqCst) || clients.ids().is_empty() {
                guard.clear_if_token(token);
                break;
            }
        }
    });
    guard.active = Some((token, task.abort_handle()));
}

/// Detached reconnection handle (`withLiveClient` in `main/services/mcp.ts:404-419`): lets built
/// tools and resource clients transparently reconnect a connection closed by idle expiry under
/// the same generation without keeping `McpManager` or its tokio runtime alive past `Drop`.
#[derive(Clone)]
struct LiveClientReconnector {
    clients: Arc<GenerationBoundConnectionCache<McpClient, McpError>>,
    snapshots: Arc<Mutex<HashMap<String, (usize, String)>>>,
    inventory_cache: Arc<McpToolInventoryCache<GuardedMcpInventory>>,
    admission: Arc<McpAdmissionQueue>,
    leases: Arc<McpConfigurationLeaseRegistry>,
    recent_failures: Arc<McpRecentFailures>,
    activity: Arc<McpConnectionActivity>,
    status_registry: McpLiveStatusRegistry,
    approvals: Arc<McpStdioApprovalStore>,
    env: EnvSnapshot,
    config_approves_launch: bool,
    secrets: Arc<Mutex<Option<Arc<dyn controls::McpSecretStore>>>>,
    oauth: Arc<Mutex<Option<Arc<aiden_mcp_oauth::app::McpOAuthServices>>>>,
    provider_auth: Arc<Mutex<Option<Arc<provider_auth::McpProviderAuthService>>>>,
    http_fetch: Arc<Mutex<Option<Arc<dyn McpFetch>>>>,
    closed: Arc<AtomicBool>,
    idle_sweep: Arc<Mutex<IdleSweepSlot>>,
}

impl LiveClientReconnector {
    fn assert_generation(&self, server_id: &str, generation: u64) -> Result<(), McpError> {
        if self.closed.load(Ordering::SeqCst) || self.clients.generation(server_id) != generation {
            return Err(McpError::io("The MCP connection was superseded."));
        }
        Ok(())
    }

    async fn resolve_live(
        &self,
        server: &McpServer,
        generation: u64,
        cached: &Arc<McpClient>,
    ) -> Result<Arc<McpClient>, McpError> {
        self.assert_generation(&server.id, generation)?;
        if self.clients.is_connected(&server.id, cached) && !cached.is_closed() {
            return Ok(Arc::clone(cached));
        }
        // Idle expiry (or transport loss) closed this client without superseding its generation:
        // reconnect transparently under `generation`. A configuration change still fails above.
        self.reconnect_for_generation(server, generation).await
    }

    async fn reconnect_for_generation(&self, server: &McpServer, generation: u64) -> Result<Arc<McpClient>, McpError> {
        self.assert_generation(&server.id, generation)?;
        let snapshot = aiden_json::to_string(&mcp_credential_connection_snapshot(server));
        self.admission
            .shared(&server.id, async {
                self.assert_generation(&server.id, generation)?;
                if let Some(existing) = self.clients.peek_connected(&server.id)
                    && !existing.is_closed()
                {
                    let addr = Arc::as_ptr(&existing) as usize;
                    let same = lock(&self.snapshots)
                        .get(&server.id)
                        .is_some_and(|(connected, credentials)| *connected == addr && *credentials == snapshot);
                    if same {
                        self.activity.touch(&server.id);
                        return Ok(existing);
                    }
                }
                if let Some((recent, _)) = self.recent_failures.recent(&server.id, generation) {
                    return Err(recent);
                }
                let lease = self.leases.acquire(&server.id).map_err(McpError::io)?;
                let http_fetch: Arc<dyn McpFetch> =
                    lock(&self.http_fetch).clone().unwrap_or_else(|| SystemFetch::new());
                let factory = TransportFactory {
                    env: self.env.clone(),
                    oauth: lock(&self.oauth).clone(),
                    provider_auth: lock(&self.provider_auth).clone(),
                    http_fetch,
                    status_registry: self.status_registry.clone(),
                };
                let mut deps = ManagerCredentialDeps {
                    approvals: Arc::clone(&self.approvals),
                    approve_draft: false,
                    enforce_launch_rules: !self.config_approves_launch,
                    secrets: lock(&self.secrets).clone(),
                    is_current: None,
                };
                let target = server.clone();
                let connect_lease = lease.clone();
                let watch_cache = Arc::clone(&self.inventory_cache);
                let close_cache = Arc::clone(&self.inventory_cache);
                let connected = self
                    .clients
                    .get_or_connect(
                        &server.id,
                        || McpClient::new(CLIENT_NAME, CLIENT_VERSION),
                        move |client, connection_is_current, on_closed| {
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
                            Box::pin(
                                async move { factory.connect(&target, &deps, &client, is_current, Some(closed)).await },
                            )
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
                let client = match connected {
                    Ok(client) => client,
                    Err(error) => {
                        if !matches!(error.kind(), aiden_mcp::rpc::McpErrorKind::Cancelled)
                            && self.clients.generation(&server.id) == generation
                        {
                            self.recent_failures.record(&server.id, generation, error.clone());
                        }
                        return Err(error);
                    }
                };
                if lease.assert_current().is_err() || self.clients.generation(&server.id) != generation {
                    if self.clients.is_connected(&server.id, &client) {
                        self.clients.close_idle(&server.id).await;
                    }
                    return Err(McpError::io("The MCP connection was superseded."));
                }
                lock(&self.snapshots).insert(server.id.clone(), (Arc::as_ptr(&client) as usize, snapshot));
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
                Ok(client)
            })
            .await
    }

    /// `withLiveClient`: tracks in-flight activity so the sweep never closes mid-call, and
    /// transparently reconnects an idle-closed connection under `generation`.
    async fn with_live_client<R, F, Fut>(
        &self,
        server: &McpServer,
        generation: u64,
        cached: &Arc<McpClient>,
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
struct ReconnectingResourceClient {
    server: McpServer,
    generation: u64,
    cached_client: Arc<McpClient>,
    reconnector: LiveClientReconnector,
}

impl McpResourceClient for ReconnectingResourceClient {
    fn list_resources<'a>(
        &'a self,
        params: Option<Value>,
        options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>> {
        Box::pin(async move {
            self.reconnector
                .with_live_client(&self.server, self.generation, &self.cached_client, |live| async move {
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
                .with_live_client(&self.server, self.generation, &self.cached_client, |live| async move {
                    LiveResourceClient(live).list_resource_templates(params, options).await
                })
                .await
        })
    }

    fn read_resource<'a>(&'a self, params: Value, options: CallOptions) -> McpFuture<'a, Result<Value, McpError>> {
        Box::pin(async move {
            self.reconnector
                .with_live_client(&self.server, self.generation, &self.cached_client, |live| async move {
                    LiveResourceClient(live).read_resource(params, options).await
                })
                .await
        })
    }
}

impl Drop for McpManager {
    fn drop(&mut self) {
        // Close everything, cancel the periodic idle sweep, and refuse later connections
        // (application shutdown).
        self.closed.store(true, Ordering::SeqCst);
        self.stop_idle_sweep();
        if self.runtime.get().is_some() {
            self.run_on_runtime(|| async {
                futures_util::future::join(self.clients.shutdown(), self.status_clients.shutdown()).await;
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
    server: McpServer,
    generation: u64,
    client: Arc<McpClient>,
    reconnector: LiveClientReconnector,
    guard: McpToolCallGuard,
    inventory_cache: Arc<McpToolInventoryCache<GuardedMcpInventory>>,
    lease: aiden_mcp::config_lease::McpConfigurationLease,
}

/// `projectComposioServiceInventory` over the guarded listing: the one service descriptor while
/// any operation is offered, nothing otherwise. The guard stays the live listing's.
fn composio_service_inventory(server: &McpServer, guarded: GuardedMcpInventory) -> GuardedMcpInventory {
    let remote = composio_remote_tools(&guarded.tools);
    let shown = aiden_composio::service_tool::project_composio_service_inventory(server, &remote);
    let tools = shown
        .iter()
        .filter_map(|tool| serde_json::to_string(tool).ok())
        .filter_map(|raw| aiden_json::parse(&raw).ok())
        .collect();
    GuardedMcpInventory { tools, guard: guarded.guard }
}

/// `mcpRemoteToolDescriptor` for each listed tool.
fn composio_remote_tools(tools: &[Value]) -> Vec<aiden_composio::service_tool::ComposioRemoteTool> {
    tools.iter().filter_map(|tool| serde_json::from_str(&aiden_json::to_string(tool)).ok()).collect()
}

/// The live Composio operations one `inspect` saw, called through that listing's guard.
struct ComposioLivePort {
    tools: Vec<aiden_composio::service_tool::ComposioRemoteTool>,
    guard: McpToolCallGuard,
    client: Arc<McpClient>,
    lease: aiden_mcp::config_lease::McpConfigurationLease,
    abort: AbortSignal,
    runtime: tokio::runtime::Handle,
}

impl aiden_composio::service_tool::ComposioServiceCallPort for ComposioLivePort {
    fn tools(&self) -> Vec<aiden_composio::service_tool::ComposioRemoteTool> {
        self.tools.clone()
    }

    fn call(
        &self,
        name: &str,
        args: &serde_json::Value,
    ) -> Result<aiden_composio::service_tool::ComposioToolResult, String> {
        self.lease.assert_current()?;
        let arguments: Value = aiden_json::parse(&args.to_string()).map_err(|error| error.to_string())?;
        let result = self
            .runtime
            .block_on(aiden_mcp::inventory::guarded_mcp_tool_call(
                &self.guard,
                self.client.as_ref(),
                McpToolCallParams { name: name.to_owned(), arguments: Some(arguments) },
                McpGuardedCallOptions {
                    call: CallOptions {
                        timeout_ms: Some(MCP_TOOL_CALL_TIMEOUT_MS),
                        signal: Some(self.abort.clone()),
                        ..CallOptions::default()
                    },
                    output_schema: McpOutputSchemaMode::Advisory,
                    on_output_schema_diagnostic: None,
                },
            ))
            .map_err(|error| error.message().to_owned())?;
        let value: serde_json::Value =
            serde_json::from_str(&aiden_json::to_string(&result.to_value())).map_err(|error| error.to_string())?;
        Ok(aiden_composio::service_tool::ComposioToolResult {
            content: value.get("content").and_then(serde_json::Value::as_array).cloned().unwrap_or_default(),
            structured_content: value.get("structuredContent").cloned(),
        })
    }
}

/// One server's discovery, ordinary or for a connected-app watch.
struct ServerDiscovery<'a> {
    manager: &'a McpManager,
    server: &'a McpServer,
    naming: &'a [McpToolNamingServer],
    lease: aiden_mcp::config_lease::McpConfigurationLease,
}

impl aiden_mcp::client_boundary::ConnectorDiscoveryPorts<ServerTools> for ServerDiscovery<'_> {
    fn server_id(&self) -> &str {
        &self.server.id
    }

    fn assert_existing(&self) -> Result<(), McpError> {
        self.lease.assert_current().map_err(McpError::io)?;
        if self.server.auth_provider.is_some() || !self.manager.has_existing_connector(&self.server.id) {
            return Err(McpError::io("Connect this selected app in the foreground before using the watch."));
        }
        Ok(())
    }

    /// Saving a server's configuration ends its leases, so a current lease is the saved one.
    async fn assert_configured(&self) -> Result<(), McpError> {
        self.lease.assert_current().map_err(|_| McpError::io("This selected connector's configuration changed."))
    }

    async fn run_existing(&self) -> Result<ServerTools, McpError> {
        self.manager.assemble_server(self.server, self.naming).await
    }

    async fn normal_admission(&self) -> Result<ServerTools, McpError> {
        self.manager.assemble_server(self.server, self.naming).await
    }
}

/// `createComposioServiceAgentTool` as an agent tool: `describe` the enabled operations, then
/// `call` one with arguments matching its current schema, re-listed fresh for each use.
struct ComposioMcpAgentTool {
    name: String,
    label: String,
    description: String,
    parameters: Value,
    server: McpServer,
    client: Arc<McpClient>,
    generation: u64,
    reconnector: LiveClientReconnector,
    inventory_cache: Arc<McpToolInventoryCache<GuardedMcpInventory>>,
    lease: aiden_mcp::config_lease::McpConfigurationLease,
}

#[async_trait]
impl AgentTool for ComposioMcpAgentTool {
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
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let abort = AbortSignal::new();
        let cancel_task = {
            let cancelled = Arc::clone(&cancelled);
            let abort = abort.clone();
            tokio::spawn(async move {
                signal.cancelled().await;
                cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
                abort.abort(McpError::cancelled("The tool call was aborted."));
            })
        };
        let runtime = tokio::runtime::Handle::current();
        let inspect: aiden_composio::service_tool::ComposioInspectFn = {
            let server = self.server.clone();
            let generation = self.generation;
            let cached_client = Arc::clone(&self.client);
            let reconnector = self.reconnector.clone();
            let cache = Arc::clone(&self.inventory_cache);
            let lease = self.lease.clone();
            let abort = abort.clone();
            let runtime = runtime.clone();
            Arc::new(move || {
                lease.assert_current()?;
                let (live_client, current) = runtime
                    .block_on(reconnector.with_live_client(&server, generation, &cached_client, |live| {
                        let cache = Arc::clone(&cache);
                        let abort = abort.clone();
                        async move {
                            let inv_client: Arc<dyn McpInventoryClient> = live.clone();
                            let current = cache.load(&inv_client, inventory_reader(&live), Some(abort), true).await?;
                            Ok((live, current))
                        }
                    }))
                    .map_err(|error| error.message().to_owned())?;
                lease.assert_current()?;
                Ok(Arc::new(ComposioLivePort {
                    tools: composio_remote_tools(&current.tools),
                    guard: current.guard,
                    client: live_client,
                    lease: lease.clone(),
                    abort: abort.clone(),
                    runtime: runtime.clone(),
                }) as Arc<dyn aiden_composio::service_tool::ComposioServiceCallPort>)
            })
        };
        let tool = aiden_composio::service_tool::ComposioServiceAgentTool::new(self.server.clone(), inspect)
            .map_err(ToolFailure)?;
        let input: serde_json::Value = serde_json::from_str(&aiden_json::to_string(&Value::Object(arguments)))
            .map_err(|error| ToolFailure(error.to_string()))?;
        let flag = Arc::clone(&cancelled);
        let outcome = tokio::task::spawn_blocking(move || tool.execute(&input, Some(&flag))).await;
        cancel_task.abort();
        let result = outcome.map_err(|error| ToolFailure(error.to_string()))?.map_err(ToolFailure)?;
        let content = result
            .content
            .iter()
            .filter_map(|item| match item.get("type").and_then(serde_json::Value::as_str) {
                Some("text") => item
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .map(|text| Content::Text(TextContent { text: text.to_owned(), text_signature: None })),
                Some("image") => Some(Content::Image(ImageContent {
                    data: item.get("data").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned(),
                    mime_type: item.get("mimeType").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned(),
                })),
                _ => None,
            })
            .collect();
        let structured_content = result.structured_content.and_then(|value| aiden_json::parse(&value.to_string()).ok());
        Ok(AgentToolResult { content, structured_content, ..AgentToolResult::default() })
    }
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

/// Each built MCP tool's [`ExposedMcpAgentTool`], keyed by the built tool's address. An entry holds
/// its built tool, so the address is never reused while the entry lives; entries whose built tool
/// nothing else holds any more are dropped on the next insert.
#[derive(Default)]
struct McpExposedTools(Mutex<HashMap<usize, McpExposedTool>>);

struct McpExposedTool {
    built: Arc<dyn AgentTool>,
    codemode: bool,
    always_declared: bool,
    exposed: Arc<dyn AgentTool>,
}

impl McpExposedTools {
    fn address(tool: &Arc<dyn AgentTool>) -> usize {
        Arc::as_ptr(tool).cast::<()>() as usize
    }

    /// The exposed wrapper a turn built for `built`, if any.
    fn peek(&self, built: &Arc<dyn AgentTool>) -> Option<Arc<dyn AgentTool>> {
        lock(&self.0).get(&Self::address(built)).map(|entry| Arc::clone(&entry.exposed))
    }

    /// `markMcpToolExposure(tool, exposure)`: the same object for the same built tool and exposure.
    fn expose(&self, built: Arc<dyn AgentTool>, metadata: &McpAgentTool) -> Arc<dyn AgentTool> {
        let mut entries = lock(&self.0);
        let address = Self::address(&built);
        if let Some(entry) = entries.get(&address)
            && entry.codemode == metadata.codemode
            && entry.always_declared == metadata.always_declared
        {
            return Arc::clone(&entry.exposed);
        }
        entries.retain(|_, entry| Arc::strong_count(&entry.built) > 1);
        let exposed: Arc<dyn AgentTool> = Arc::new(ExposedMcpAgentTool::new(Arc::clone(&built), metadata));
        entries.insert(
            address,
            McpExposedTool {
                built,
                codemode: metadata.codemode,
                always_declared: metadata.always_declared,
                exposed: Arc::clone(&exposed),
            },
        );
        exposed
    }
}

/// A turn's MCP tool with the exposure facts `markMcpToolExposure` puts on the TS tool object
/// (`codemode`, `alwaysDeclared`, `discovery`, the MCP identity), so the harness's
/// `partitionPiCodemodeTools`, `tool_search` and codemode see an Auto server's tools as deferred and
/// a Direct server's as always declared.
struct ExposedMcpAgentTool {
    inner: Arc<dyn AgentTool>,
    codemode: bool,
    always_declared: bool,
    discovery: Option<aiden_agent_core::ToolDiscoveryMetadata>,
    identity: Option<(String, String)>,
}

impl ExposedMcpAgentTool {
    fn new(inner: Arc<dyn AgentTool>, metadata: &McpAgentTool) -> Self {
        Self {
            inner,
            codemode: metadata.codemode,
            always_declared: metadata.always_declared,
            discovery: metadata.discovery.as_ref().map(|discovery| aiden_agent_core::ToolDiscoveryMetadata {
                namespace: discovery.namespace.clone(),
                label: discovery.label.clone(),
                alias: discovery.alias.clone(),
                description: discovery.description.clone(),
                instructions: discovery.instructions.clone(),
            }),
            identity: metadata
                .identity
                .as_ref()
                .map(|identity| (identity.server_id.clone(), identity.tool_name.clone())),
        }
    }
}

#[async_trait]
impl AgentTool for ExposedMcpAgentTool {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn label(&self) -> &str {
        self.inner.label()
    }

    fn description(&self) -> &str {
        self.inner.description()
    }

    fn parameters(&self) -> &Value {
        self.inner.parameters()
    }

    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        self.inner.execution_mode()
    }

    fn replay(&self) -> Option<aiden_tools::seam::ReplayPolicy> {
        self.inner.replay()
    }

    fn output_schema(&self) -> Option<&Value> {
        self.inner.output_schema()
    }

    fn codemode(&self) -> Option<bool> {
        if self.codemode { Some(true) } else { self.inner.codemode() }
    }

    fn always_declared(&self) -> bool {
        self.always_declared || self.inner.always_declared()
    }

    fn discovery(&self) -> Option<aiden_agent_core::ToolDiscoveryMetadata> {
        self.discovery.clone().or_else(|| self.inner.discovery())
    }

    fn mcp_identity(&self) -> Option<(String, String)> {
        self.identity.clone().or_else(|| self.inner.mcp_identity())
    }

    fn prepare_arguments(&self, arguments: &Object) -> Option<Object> {
        self.inner.prepare_arguments(arguments)
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.inner.execute(tool_call_id, arguments, signal, updates).await
    }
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
        let server = self.server.clone();
        let generation = self.generation;
        let cached_client = Arc::clone(&self.client);
        let reconnector = self.reconnector.clone();
        let discovered = self.guard.clone();
        let cache = Arc::clone(&self.inventory_cache);
        let remote_name = self.remote_name.clone();
        let lease = self.lease.clone();

        let output = execute_mcp_agent_tool_async(
            async move {
                lease.assert_current().map_err(ToolOutputError::Detail)?;
                let initial_client = Arc::clone(&cached_client);
                reconnector
                    .with_live_client(&server, generation, &cached_client, |client| async move {
                        lease.assert_current().map_err(McpError::io)?;
                        // A server that does not announce `tools.listChanged` is re-listed before
                        // each call, so a tool whose schema or effect changed since discovery is
                        // refused. Reconnecting after an idle close also re-lists on the new client.
                        let reconnected = !Arc::ptr_eq(&client, &initial_client);
                        let needs_fresh_list = reconnected
                            || client
                                .server_capabilities()
                                .as_ref()
                                .and_then(|caps| caps.get("tools"))
                                .and_then(|tools| tools.get("listChanged"))
                                .and_then(Value::as_bool)
                                != Some(true);
                        let inv_client: Arc<dyn McpInventoryClient> = client.clone();
                        let current =
                            cache.load(&inv_client, inventory_reader(&client), Some(abort.clone()), needs_fresh_list);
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
                                // The model reads this result; a schema mismatch is logged, not
                                // thrown after the side effect.
                                output_schema: McpOutputSchemaMode::Advisory,
                                on_output_schema_diagnostic: None,
                            },
                        )
                        .await?;
                        Ok(result.to_value())
                    })
                    .await
                    .map_err(|err| ToolOutputError::Detail(err.message().to_owned()))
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
                    "tools/call" => aiden_json::parse(r#"{"content":[{"type":"text","text":"ok"}]}"#).unwrap(),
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

    #[test]
    fn idle_sweep_closes_only_after_threshold_respects_in_flight_and_reconnects_transparently() {
        let tools =
            aiden_json::parse(r#"{"tools":[{"name":"lookup","inputSchema":{"type":"object","properties":{}}}]}"#)
                .unwrap();
        let (url, _seen) = serve_http_mcp(tools);
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(aiden_core::FakeClock::new(1_000));
        let server = McpServer {
            id: "idle-srv".to_owned(),
            name: "Idle".to_owned(),
            transport: McpTransport::Http,
            url: Some(url),
            enabled: true,
            ..McpServer::default()
        };
        let mcp = McpManager::new(
            Arc::new(move || vec![server.clone()]),
            dir.path().join("mcp-approvals.json"),
            EnvSnapshot::default(),
            clock.clone(),
        );
        let turn = mcp.turn_tools(None, None, false);
        assert_eq!(turn.tools.len(), 1);
        assert!(mcp.has_existing_connector("idle-srv"));
        assert!(mcp.has_idle_sweep(), "connecting schedules the periodic idle sweep");
        let gen_before = mcp.connection_generation("idle-srv");

        // Just before 10 min threshold: stays open.
        clock.advance((MCP_IDLE_CONNECTION_MS - 1) as u64);
        assert_eq!(mcp.close_idle_connections_now(), 0);
        assert!(mcp.has_existing_connector("idle-srv"));

        // While a call is in flight past 10 min: never closed.
        let end_in_flight = mcp.activity.begin("idle-srv");
        clock.advance(60_000);
        assert_eq!(mcp.close_idle_connections_now(), 0);
        assert!(mcp.has_existing_connector("idle-srv"));
        end_in_flight();

        // Still fresh right after in-flight call ended; advance full 10 min -> idle-closed!
        clock.advance((MCP_IDLE_CONNECTION_MS - 1) as u64);
        assert_eq!(mcp.close_idle_connections_now(), 0);
        clock.advance(1);
        assert_eq!(mcp.close_idle_connections_now(), 1);
        assert!(!mcp.has_existing_connector("idle-srv"), "idle connection closed");
        assert!(!mcp.has_idle_sweep(), "sweep stops when no clients remain");
        assert_eq!(mcp.connection_generation("idle-srv"), gen_before, "idle close does not supersede generation");

        // `call_existing_tool` must NOT reconnect an idle-closed server (scheduled watch rule).
        assert!(mcp.call_existing_tool("idle-srv", "lookup", None).is_err());
        assert!(!mcp.has_existing_connector("idle-srv"));

        // Running the built tool transparently reconnects under the same generation (`withLiveClient`).
        let tool = Arc::clone(&turn.tools[0]);
        let outcome = mcp.run_on_runtime(|| async move {
            tool.execute("call-1", Object::new(), CancelSignal::new(), ToolUpdates::default()).await
        });
        assert!(outcome.is_ok(), "transparent reconnect after idle close should succeed: {outcome:?}");
        assert!(mcp.has_existing_connector("idle-srv"), "reconnected client is cached again");
        assert!(mcp.has_idle_sweep(), "reconnecting re-arms the idle sweep");
        assert_eq!(mcp.connection_generation("idle-srv"), gen_before);

        // Superseding the connection via disconnect (config change) fails the old tool instead of reconnecting.
        mcp.disconnect("idle-srv");
        let tool_after_disconnect = Arc::clone(&turn.tools[0]);
        let superseded = mcp.run_on_runtime(|| async move {
            tool_after_disconnect.execute("call-2", Object::new(), CancelSignal::new(), ToolUpdates::default()).await
        });
        assert!(superseded.is_err(), "superseded generation must fail instead of reconnecting");
        assert!(!mcp.has_existing_connector("idle-srv"));
    }

    #[test]
    fn idle_sweep_slot_stale_token_cannot_clear_newer_scheduled_sweep() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async {
            let mut slot = IdleSweepSlot::default();
            let t1 = tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            });
            slot.next_token = 1;
            slot.active = Some((1, t1.abort_handle()));
            let t2 = tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            });
            slot.next_token = 2;
            slot.active = Some((2, t2.abort_handle()));
            assert!(!slot.clear_if_token(1), "stale retiring sweep must not wipe newer armed sweep");
            assert!(slot.active.is_some());
            assert!(slot.clear_if_token(2), "matching token clears the active sweep");
            assert!(slot.active.is_none());
            t1.abort();
            t2.abort();
        });
    }
}
