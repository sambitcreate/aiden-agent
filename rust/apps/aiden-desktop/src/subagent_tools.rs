//! Desktop subagent tools, watchdog + LSP prepass, and workflow runtime wiring (`G-subtools` / `G-subtools2`).
//!
//! Wires every `aiden-subagent-tools` service into non-test desktop startup and live child runs:
//! - Registers `watchdog-guidance-trust.json` and `workflow-resources-trust.json` as protected
//!   agent-config roots at profile open (preventing model/subagent writes to trust files).
//! - Workspace-write approval broker (`SubagentWorkspaceWriteApprovalBrokerV2` + `WorkspaceOperationRegistry`).
//! - Process-group-isolated shell broker (`SubagentShellBrokerV2` + `run_subagent_shell_production_inert`).
//! - Production remote-only MCP read & mutation hosts (`DesktopSubagentMcpReadHost`,
//!   `create_subagent_mcp_mutation_host`, `SubagentMcpMutationBrokerV2`, `SubagentMcpInventoryCache`,
//!   `resolve_subagent_mcp_credential_boundary`, `with_isolated_subagent_mcp_client_core`).
//! - Main-only public web search proxy (`SubagentWebProxyHost`).
//! - Watchdog trust service, controller & LSP pre-pass (`SubagentWatchdogService`,
//!   `SubagentWatchdogController`, `evaluate_subagent_acceptance_gate`, `WorkspaceLspPrepass`).
//! - Workflow resources, declarative lanes, embedded-QuickJS scripts, host shell commands, and
//!   durable `SubagentRunStoreV2`-backed resume (`WorkflowResourceTrustStore`, `WorkflowProcessRegistry`,
//!   `RunStoreV2WorkflowResumeAdapter`, `validate_workflow_script_request`, `execute_workflow_script`,
//!   `run_workflow_host_command_through_shell_broker`, `execute_workflow_lanes`, `prepare_workflow_resume_v2`).

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass, effective_approval_mode, workspace_approval_policy};
use aiden_chat_orchestration::mcp::load_mcp_servers_from_value;
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, EnvSnapshot, IdSource};
use aiden_feature_settings::subagents::{
    AgentApprovalStatus, ApproveWatchdogRequest, RevokeWatchdogRequest, WatchdogGuidanceItem, WatchdogGuidanceListView,
};
use aiden_generation_core::contracts::{GenerationOwner, GenerationOwnerKind};
use aiden_json::Value;
use aiden_mcp::rpc::McpClient;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_subagent_tools::file_mutation::workspace_write::{
    ManagedWorktreeInfo, RequestApprovalFn as WorkspaceWriteRequestApprovalFn, SubagentWorkspaceWriteApprovalBrokerV2,
    SubagentWorkspaceWriteApprovalBrokerV2Input, SubagentWorkspaceWriteToolBindingV2, WorkspaceOperationRegistry,
    WorkspacePermission, WorkspaceRecord, WorkspaceWriteToolDescriptor, create_subagent_workspace_write_tools,
};
use aiden_subagent_tools::mcp::client_core::{
    IsolatedSubagentMcpClient, IsolatedSubagentMcpClientDependencies, MakeTransportOptions, McpClientIsolatedAdapter,
    SubagentMcpConfigurationLease, with_isolated_subagent_mcp_client_core,
};
use aiden_subagent_tools::mcp::credential_core::{
    SubagentMcpCredentialBoundary, resolve_subagent_mcp_credential_boundary,
};
use aiden_subagent_tools::mcp::inventory_core::SubagentMcpInventoryCache;
use aiden_subagent_tools::mcp::mutation::{
    InMemorySubagentMcpMutationJournalV2, RequestMutationApprovalFn, RunStoreV2McpMutationJournal,
    SubagentMcpMutationBindingV2, SubagentMcpMutationBrokerV2, SubagentMcpMutationBrokerV2Input,
    SubagentMcpMutationHostV2, SubagentMcpMutationJournalV2,
};
use aiden_subagent_tools::mcp::mutation_host_core::create_subagent_mcp_mutation_host;
use aiden_subagent_tools::mcp::read::{
    CreateReadOnlySubagentMcpToolsInput, ReadOnlySubagentMcpTool, SubagentMcpClientPort, SubagentMcpReadError,
    SubagentMcpReadErrorCode, SubagentMcpReadHost, create_read_only_subagent_mcp_tools,
};
use aiden_subagent_tools::shell::broker::{
    ShellRequestApprovalFn, ShellToolDescriptor, SubagentShellBrokerV2, SubagentShellBrokerV2Input,
    SubagentShellProfile, create_subagent_shell_tool, subagent_shell_profile,
};
use aiden_subagent_tools::watchdog::child_lsp::WorkspaceLspPrepass;
use aiden_subagent_tools::watchdog::core::{
    SubagentWatchdogCadence, SubagentWatchdogSettings, resolve_effective_subagent_watchdog_config,
};
use aiden_subagent_tools::watchdog::runner::{
    AcceptanceGateEvaluation, CreateSubagentWatchdogControllerInput, SubagentWatchdogController, WatchdogInvokeFn,
    evaluate_subagent_acceptance_gate,
};
use aiden_subagent_tools::watchdog::trust::{
    SubagentWatchdogGuidanceListResponse, SubagentWatchdogService, SubagentWatchdogWorkspaceRef, dispatch_watchdog_ipc,
};
use aiden_subagent_tools::web_proxy::{
    SubagentWebProxyHost, SubagentWebProxyHostDependencies, SubagentWebSearchTool, WebProxySearchOptions,
    WebSearchAvailabilitySnapshot, WebSearchRouteEntry,
};
use aiden_subagent_tools::workflow::lanes_core::{
    ParseSubagentPipelineOptions, SubagentPipelineRequest, parse_subagent_pipeline_request,
};
use aiden_subagent_tools::workflow::lanes_executor::{
    WorkflowLanesExecutorInput, WorkflowPipelineExecutionResult, execute_workflow_lanes,
    format_workflow_pipeline_tool_result,
};
use aiden_subagent_tools::workflow::resources::{
    WorkflowResourceListEntry, WorkflowResourceTrustStore, list_workflow_resources,
    register_protected_workflow_trust_root,
};
use aiden_subagent_tools::workflow::resume_service::{
    InMemoryWorkflowResumeStore, PrepareWorkflowResumeInput, PreparedWorkflowResumeV2, RunStoreV2WorkflowResumeAdapter,
    WorkflowProcessRegistry, WorkflowResumeStorePort, prepare_workflow_resume_v2,
};
use aiden_subagent_tools::workflow::reuse_core::WorkflowResumeError;
use aiden_subagent_tools::workflow::script_ast::WorkflowScriptValidationError;
use aiden_subagent_tools::workflow::script_orchestrator::{
    ExecuteWorkflowScriptInput, ParseWorkflowScriptRequestOptions, WorkflowDryValidationResult,
    WorkflowHostCommandResult, WorkflowHostShellBrokerContext, WorkflowScriptExecutionResult, WorkflowScriptRequest,
    execute_workflow_script, format_workflow_script_tool_result, parse_workflow_script_request,
    run_workflow_host_command_through_shell_broker, validate_workflow_script_request,
};
use aiden_subagents::approval_v2::SubagentApprovalLedgerV2;
use aiden_subagents::authority_v2::{SubagentAuthorityV2, SubagentMcpScopeV2, SubagentMcpToolScopeV2};
use aiden_subagents::child_runtime::SubagentLspPrepass;
use aiden_subagents::feature_flag::{subagent_lsp_prepass_enabled, subagent_watchdog_enabled};
use aiden_subagents::run_store_v2::SubagentRunStoreV2;
use aiden_web::search::core::{WebSearchRequest, WebSearchResultSet, normalize_web_search_error};
use aiden_web::search::registry::CredentialMode;
use aiden_web::search::{AdapterRequest, ExaAdapter, SearchAdapter};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::app::UiSender;
use crate::turns::acp::DesktopAcpApprovals;

pub mod child_grant;
pub mod child_mcp_read;
#[cfg(test)]
mod retry_authority_tests;

use child_grant::ChildGrant;

/// Real non-test desktop holder for all `aiden-subagent-tools` services.
pub struct DesktopSubagentTools {
    /// Trust store & guidance service for `.aiden/watchdog.md` (registers protected trust root on open).
    pub watchdog: Arc<SubagentWatchdogService>,
    /// Trust store for `.aiden/workflows/*.mjs` `runs.host` approval (registers protected trust root on open).
    pub workflow_trust: Arc<WorkflowResourceTrustStore>,
    /// Live process registry for sandboxed workflow script hosts.
    pub workflow_processes: Arc<WorkflowProcessRegistry>,
    /// Workflow V2 resume/step-reuse store (backed by `SubagentRunStoreV2` CAS when available).
    pub workflow_resume_store: Arc<dyn WorkflowResumeStorePort>,
    /// Workspace operation registry shared by subagent workspace-write and shell brokers.
    pub workspace_operations: Arc<WorkspaceOperationRegistry>,
    /// Credential-aware bounded cache for child MCP server inventories.
    pub mcp_inventory_cache: Arc<Mutex<SubagentMcpInventoryCache>>,
    /// Production remote-only MCP read host for child agents.
    pub mcp_read_host: Arc<dyn SubagentMcpReadHost>,
    /// Production remote-only MCP mutation host (`create_subagent_mcp_mutation_host`).
    pub mcp_mutation_host: Arc<dyn SubagentMcpMutationHostV2>,
    /// Shared durable-compatible mutation/shell effect journal.
    pub mcp_mutation_journal: Arc<dyn SubagentMcpMutationJournalV2>,
    /// Shared approval ledger for subagent file/shell/MCP one-shot and run-grant approvals.
    pub approval_ledger: Arc<Mutex<SubagentApprovalLedgerV2>>,
    /// Main-only bounded public web search proxy host for child agents.
    pub web_proxy_host: Arc<SubagentWebProxyHost>,
    /// Platform-native shell profile for subagent shell brokers.
    pub shell_profile: SubagentShellProfile,
    /// The production V2 run store (`subagentRunStore` when its selection is v2): the background
    /// runtime host keeps its private lifecycle records here.
    pub run_store_v2: Option<Arc<SubagentRunStoreV2>>,
    /// TS `subagentHealthMetrics` (`subagent-health-metrics.json`): every supervisor reports to it.
    pub health_metrics: Arc<crate::subagent_health_metrics::DesktopSubagentHealthMetrics>,
    stores: Arc<PortableConfigStores>,
    clock: Arc<dyn Clock>,
    ui: UiSender,
    ids: Arc<dyn IdSource>,
    approvals: Arc<DesktopAcpApprovals>,
    env_map: HashMap<String, String>,
    /// The credential-revision HMAC key the child MCP read host fingerprints connections with;
    /// inventory discovery uses the same key so a discovered scope matches at call time.
    mcp_revision_key: Vec<u8>,
    /// The stores child MCP connections resolve credentials from (set by the app).
    mcp_credentials: crate::subagent_mcp_boundary::SharedChildMcpCredentials,
    /// Settings → Subagents → Watchdog reads the list on every render; TS loads it on mount and
    /// after each approve/revoke, so the desktop keeps the last read for a short window.
    guidance_cache: Mutex<Option<(Instant, SubagentWatchdogGuidanceListResponse)>>,
    /// The profile folder (`<profile>/subagent-agents-trust.json`).
    user_data: std::path::PathBuf,
    /// The home folder whose `~/.aiden/agents` holds user custom agents (set by the app).
    home_dir: std::sync::OnceLock<std::path::PathBuf>,
    /// TS `subagentWorktreeManagerMain` (set by the app once its Git service exists).
    worktree_manager: std::sync::OnceLock<aiden_subagent_tools::worktree_manager::SubagentWorktreeManager>,
    /// The per-agent memory store child runs read and write (`service.memoryStore`).
    agent_memory_store: std::sync::OnceLock<aiden_subagents::agent_memory::AgentMemoryStore>,
}

/// How long a `subagents:watchdog:list` read is reused by the Settings view.
const WATCHDOG_GUIDANCE_CACHE: Duration = Duration::from_secs(2);

struct DesktopMcpConfigLease {
    stores: Arc<PortableConfigStores>,
    server_id: String,
    expected_url: Option<String>,
    signal: CancellationToken,
}

impl SubagentMcpConfigurationLease for DesktopMcpConfigLease {
    fn signal(&self) -> CancellationToken {
        self.signal.clone()
    }

    fn assert_current(&self) -> Result<(), String> {
        let doc = self.stores.portable.load().map_err(|e| e.to_string())?;
        let ok = load_mcp_servers_from_value(&doc)
            .into_iter()
            .find(|s| s.id == self.server_id)
            .is_some_and(|s| s.enabled && s.transport != McpTransport::Stdio && s.url == self.expected_url);
        if ok { Ok(()) } else { Err("MCP server configuration changed or was disabled.".to_owned()) }
    }
}

struct DesktopIsolatedMcpClientDeps {
    revision_key: Vec<u8>,
    /// Secure storage and browser sign-in, installed by the app (`set_mcp_credentials`).
    credentials: crate::subagent_mcp_boundary::SharedChildMcpCredentials,
    /// This operation's runtime secrets, removed with it.
    secrets: aiden_mcp::secret_groups::McpServerSecretScope,
}

#[async_trait]
impl IsolatedSubagentMcpClientDependencies for DesktopIsolatedMcpClientDeps {
    fn create_client(&self) -> Arc<dyn IsolatedSubagentMcpClient> {
        Arc::new(McpClientIsolatedAdapter::new(Arc::new(McpClient::new("aiden-subagent", "0.4.0"))))
    }

    /// `resolveAuth(server, isCurrent)`: sealed values and preset keys from secure storage.
    async fn resolve_auth(
        &self,
        server: &McpServer,
        active: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<McpServer, String> {
        crate::subagent_mcp_boundary::resolve_child_auth(&self.credentials, server, active).await
    }

    /// `resolveProductionSubagentMcpCredentialBoundary` over the real stores.
    async fn resolve_credential_boundary(
        &self,
        server: &McpServer,
        signal: &CancellationToken,
    ) -> Result<SubagentMcpCredentialBoundary, String> {
        let sources =
            crate::subagent_mcp_boundary::child_credential_sources(&self.credentials, self.revision_key.clone());
        resolve_subagent_mcp_credential_boundary(server, signal, &sources).await
    }

    /// `makeTransport(server, isCurrent, { forceNoRedirect, registerCredentialRedactor })`.
    fn make_transport(
        &self,
        server: &McpServer,
        active: Arc<dyn Fn() -> bool + Send + Sync>,
        options: MakeTransportOptions,
    ) -> Result<Box<dyn Any + Send>, String> {
        self.secrets.replace(server)?;
        let transport = crate::subagent_mcp_boundary::make_child_transport(&self.credentials, server, active, options)?;
        Ok(Box::new(transport))
    }

    async fn with_configured(
        &self,
        _server: &McpServer,
        _active: Arc<dyn Fn() -> bool + Send + Sync>,
        operation: Pin<Box<dyn Future<Output = Result<Box<dyn Any + Send>, String>> + Send>>,
    ) -> Result<Box<dyn Any + Send>, String> {
        operation.await
    }
}

/// Production remote-only [`SubagentMcpReadHost`] backed by `PortableConfigStores`,
/// `resolve_subagent_mcp_credential_boundary`, `with_isolated_subagent_mcp_client_core`,
/// and `aiden_mcp`'s `McpHttpTransport`.
struct DesktopSubagentMcpReadHost {
    stores: Arc<PortableConfigStores>,
    revision_key: Vec<u8>,
    credentials: crate::subagent_mcp_boundary::SharedChildMcpCredentials,
}

#[async_trait]
impl SubagentMcpReadHost for DesktopSubagentMcpReadHost {
    async fn resolve_server(&self, server_id: &str, signal: &CancellationToken) -> Result<Option<McpServer>, String> {
        if signal.is_cancelled() {
            return Err("MCP read cancelled.".to_owned());
        }
        let doc = self.stores.portable.load().map_err(|e| e.to_string())?;
        Ok(load_mcp_servers_from_value(&doc).into_iter().find(|s| s.id == server_id))
    }

    async fn with_client_boxed(
        &self,
        server: &McpServer,
        signal: &CancellationToken,
        operation: Box<
            dyn FnOnce(
                    Arc<dyn SubagentMcpClientPort>,
                )
                    -> Pin<Box<dyn Future<Output = Result<Box<dyn Any + Send>, SubagentMcpReadError>> + Send>>
                + Send,
        >,
    ) -> Result<Box<dyn Any + Send>, SubagentMcpReadError> {
        let lease: Arc<dyn SubagentMcpConfigurationLease> = Arc::new(DesktopMcpConfigLease {
            stores: Arc::clone(&self.stores),
            server_id: server.id.clone(),
            expected_url: server.url.clone(),
            signal: signal.clone(),
        });
        let deps: Arc<dyn IsolatedSubagentMcpClientDependencies> = Arc::new(DesktopIsolatedMcpClientDeps {
            revision_key: self.revision_key.clone(),
            credentials: Arc::clone(&self.credentials),
            secrets: aiden_mcp::secret_groups::McpServerSecretScope::open(&server.id),
        });
        with_isolated_subagent_mcp_client_core(server, signal, lease, deps, move |client| async move {
            operation(client).await.map_err(|e| e.message)
        })
        .await
        .map_err(|msg| SubagentMcpReadError::new(SubagentMcpReadErrorCode::CallFailed, msg))
    }
}

/// Production [`SubagentWebProxyHostDependencies`] backed by `PortableConfigStores` and `aiden_web::search`.
struct DesktopSubagentWebProxyDeps {
    stores: Arc<PortableConfigStores>,
    clock: Arc<dyn Clock>,
}

#[async_trait]
impl SubagentWebProxyHostDependencies for DesktopSubagentWebProxyDeps {
    async fn search(
        &self,
        request: WebSearchRequest,
        options: WebProxySearchOptions,
    ) -> Result<WebSearchResultSet, String> {
        if options.signal.is_cancelled() {
            return Err("Web search was cancelled.".to_owned());
        }
        (options.before_provider_attempt)("exa".to_owned()).await.map_err(|e| e.message)?;
        let req = AdapterRequest {
            query: request.query,
            num_results: request.num_results.clamp(1, 20),
            credential_mode: CredentialMode::Anonymous,
            credential: None,
            existing_auth: None,
        };
        let res = tokio::task::spawn_blocking(move || ExaAdapter::default().search(&req))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| normalize_web_search_error(Some("exa"), &e).message.to_owned())?;
        if !(options.revalidate_after_attempt)("exa".to_owned()).await {
            return Err("Web search is not available for this child.".to_owned());
        }
        Ok(res)
    }

    async fn web_search_availability(&self) -> Result<WebSearchAvailabilitySnapshot, String> {
        let settings_doc = self.stores.settings.load().ok();
        let local_doc = self.stores.local.load().ok();
        let ws = crate::turns::tools::resolve_web_search_settings(settings_doc.as_ref(), local_doc.as_ref());
        Ok(WebSearchAvailabilitySnapshot {
            ready: ws.enabled,
            route: vec![WebSearchRouteEntry { provider_id: "exa".to_owned(), ready: ws.enabled }],
        })
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }
}

/// Approval callback the subagent outbound brokers call (prompt, cancel, owner).
pub type OutboundApprovalCallback = Arc<
    dyn Fn(
            aiden_subagents::outbound_approval_v2::SubagentOutboundApprovalPromptV2,
            CancellationToken,
            String,
        ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>
        + Send
        + Sync,
>;

impl DesktopSubagentTools {
    /// Opens desktop subagent-tools services under `user_data` and registers both trust files
    /// (`watchdog-guidance-trust.json`, `workflow-resources-trust.json`) as protected agent-config roots.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        user_data: &Path,
        env: &EnvSnapshot,
        stores: Arc<PortableConfigStores>,
        clock: Arc<dyn Clock>,
        ui: UiSender,
        ids: Arc<dyn IdSource>,
        approvals: Arc<DesktopAcpApprovals>,
        run_store_v2: Option<Arc<SubagentRunStoreV2>>,
    ) -> Self {
        let user_data_abs = if user_data.is_absolute() {
            user_data.to_path_buf()
        } else {
            std::env::current_dir().map(|cwd| cwd.join(user_data)).unwrap_or_else(|_| user_data.to_path_buf())
        };

        let env_map: HashMap<String, String> = env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        let watchdog_env = env_map.clone();

        let root_for_watchdog = user_data_abs.clone();
        let clock_for_watchdog = Arc::clone(&clock);
        let stores_for_watchdog = Arc::clone(&stores);
        let watchdog = Arc::new(SubagentWatchdogService::new(
            Arc::new(move || root_for_watchdog.clone()),
            Arc::new(move || {
                stores_for_watchdog
                    .list_workspaces()
                    .map(|ws| {
                        ws.into_iter()
                            .filter_map(|w| {
                                let id = w.get("id").and_then(Value::as_str)?.to_owned();
                                let folder = w.get("folderPath").and_then(Value::as_str)?;
                                if folder.is_empty() {
                                    None
                                } else {
                                    let name = w
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or(&id)
                                        .to_owned();
                                    Some(SubagentWatchdogWorkspaceRef { id, name, folder_path: PathBuf::from(folder) })
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }),
            Arc::new(move || subagent_watchdog_enabled(&watchdog_env)),
            Some(Arc::new(move || clock_for_watchdog.now_ms())),
        ));

        let root_for_workflow = user_data_abs.clone();
        let clock_for_workflow = Arc::clone(&clock);
        register_protected_workflow_trust_root(&user_data_abs);
        let workflow_trust = Arc::new(WorkflowResourceTrustStore::new(
            Arc::new(move || root_for_workflow.clone()),
            Some(Arc::new(move || clock_for_workflow.now_ms())),
        ));

        let workflow_processes = Arc::new(WorkflowProcessRegistry::new());
        let workflow_resume_store: Arc<dyn WorkflowResumeStorePort> = match run_store_v2.as_ref() {
            Some(v2) => {
                Arc::new(RunStoreV2WorkflowResumeAdapter::new(Arc::clone(v2), Some(user_data_abs.join("subagents"))))
            }
            None => Arc::new(InMemoryWorkflowResumeStore::new()),
        };
        let workspace_operations = Arc::new(WorkspaceOperationRegistry::new());
        let mcp_inventory_cache = Arc::new(Mutex::new(SubagentMcpInventoryCache::new()));

        let revision_key: Vec<u8> = ids.uuid().into_bytes();
        let mcp_credentials: crate::subagent_mcp_boundary::SharedChildMcpCredentials = Arc::default();
        let mcp_read_host: Arc<dyn SubagentMcpReadHost> = Arc::new(DesktopSubagentMcpReadHost {
            stores: Arc::clone(&stores),
            revision_key: revision_key.clone(),
            credentials: Arc::clone(&mcp_credentials),
        });
        let mcp_mutation_host = create_subagent_mcp_mutation_host(Arc::clone(&mcp_read_host));
        let run_store_v2_handle = run_store_v2.clone();
        let mcp_mutation_journal: Arc<dyn SubagentMcpMutationJournalV2> = match run_store_v2 {
            Some(v2) => Arc::new(RunStoreV2McpMutationJournal::new(v2)),
            None => Arc::new(InMemorySubagentMcpMutationJournalV2::new()),
        };
        // The ledger's expiry clock is the same clock the brokers and the acceptance verifier stamp
        // binding expiries with (`now`); a separate system clock rejects every binding as expired
        // whenever the app clock is not wall time.
        let approval_ledger = Arc::new(Mutex::new({
            let ledger_clock = Arc::clone(&clock);
            let ledger_ids = Arc::clone(&ids);
            SubagentApprovalLedgerV2::with_hooks(
                Arc::new(move || ledger_clock.now_ms()),
                Arc::new(move || format!("approval-{}", ledger_ids.uuid())),
            )
        }));
        let web_proxy_host = Arc::new(SubagentWebProxyHost::new(Arc::new(DesktopSubagentWebProxyDeps {
            stores: Arc::clone(&stores),
            clock: Arc::clone(&clock),
        })));
        let shell_profile = subagent_shell_profile(None);
        let health_metrics = Arc::new(crate::subagent_health_metrics::DesktopSubagentHealthMetrics::open(
            &user_data_abs,
            env,
            Arc::clone(&clock),
        ));

        Self {
            watchdog,
            workflow_trust,
            workflow_processes,
            workflow_resume_store,
            workspace_operations,
            mcp_inventory_cache,
            mcp_revision_key: revision_key,
            mcp_credentials,
            mcp_read_host,
            mcp_mutation_host,
            mcp_mutation_journal,
            approval_ledger,
            web_proxy_host,
            shell_profile,
            run_store_v2: run_store_v2_handle,
            health_metrics,
            stores,
            clock,
            ui,
            ids,
            approvals,
            env_map,
            guidance_cache: Mutex::new(None),
            user_data: user_data_abs,
            home_dir: std::sync::OnceLock::new(),
            worktree_manager: std::sync::OnceLock::new(),
            agent_memory_store: std::sync::OnceLock::new(),
        }
    }

    /// TS `subagentWorktreeManagerMain = createSubagentWorktreeManager({ resolveWorktreeRoot:
    /// ensureUserDataDir("subagent-worktrees"), resolveRegistryDirectory:
    /// ensureUserDataDir("subagent-worktrees-meta") })`.
    pub fn install_worktree_manager(
        &self,
        git: Arc<aiden_git::GitService>,
        setup: crate::worktree_setup::WorktreeSetup,
    ) {
        use aiden_subagent_tools::worktree_manager::{SubagentWorktreeManager, SubagentWorktreeManagerDeps};
        let clock = Arc::clone(&self.clock);
        let mut deps = SubagentWorktreeManagerDeps::new(
            git,
            self.user_data.join("subagent-worktrees"),
            self.user_data.join("subagent-worktrees-meta"),
            Arc::new(move || clock.now_ms()),
            self.env_map.get("PATH").cloned(),
        );
        deps.worktree_enabled = aiden_subagents::feature_flag::subagent_worktree_enabled(&self.env_map);
        deps.run_worktree_setup_hooks = Some(Arc::new(move |created| {
            let run = setup.plan(crate::worktree_setup::NewWorktree {
                source_workspace_id: created.workspace_id,
                workspace_id: created.workspace_id,
                source_root: created.source_root,
                worktree_path: created.worktree_path,
                workspace_path: created.worktree_path,
                branch: created.branch,
            });
            if let Some(run) = run {
                run.run();
            }
            Ok(())
        }));
        drop(self.worktree_manager.set(SubagentWorktreeManager::new(deps)));
    }

    /// The installed subagent worktree manager, if the app set one.
    pub fn worktree_manager(&self) -> Option<aiden_subagent_tools::worktree_manager::SubagentWorktreeManager> {
        self.worktree_manager.get().cloned()
    }

    /// TS `subagentWorktreeEnabled()`.
    pub fn worktree_enabled(&self) -> bool {
        aiden_subagents::feature_flag::subagent_worktree_enabled(&self.env_map)
    }

    /// The desktop clock as a run-grant clock (`now`).
    pub fn now_fn(&self) -> Arc<dyn Fn() -> i64 + Send + Sync> {
        let clock = Arc::clone(&self.clock);
        Arc::new(move || clock.now_ms())
    }

    /// Installs the stores child MCP connections resolve credentials from: secure storage for
    /// sealed values and preset keys, and browser sign-in for OAuth sessions and generations.
    pub fn set_mcp_credentials(&self, credentials: crate::subagent_mcp_boundary::ChildMcpCredentials) {
        drop(self.mcp_credentials.set(credentials));
    }

    /// Records the home folder custom agent discovery reads (`~/.aiden/agents`).
    pub fn set_home_dir(&self, home: std::path::PathBuf) {
        drop(self.home_dir.set(home));
    }

    /// TS `resolveCustomAgent` dependency: `createSubagentAgentsService` over this profile and
    /// home folder, or `None` before the app set the home folder.
    pub fn custom_agent_resolver(&self) -> Option<aiden_subagents::agent_discovery::SubagentAgentsService> {
        let home = self.home_dir.get()?.clone();
        let profile = self.user_data.clone();
        Some(aiden_subagents::agent_discovery::SubagentAgentsService::new(
            move || profile.clone(),
            move || home.clone(),
        ))
    }

    /// Approval callback for subagent workspace-write brokers, routing to real desktop approval cards.
    pub fn write_approval_callback(&self, stream_id: String) -> WorkspaceWriteRequestApprovalFn {
        let ui = self.ui.clone();
        let ids = Arc::clone(&self.ids);
        let approvals = Arc::clone(&self.approvals);
        Arc::new(move |desc, cancel, _owner| {
            let ui = ui.clone();
            let ids = Arc::clone(&ids);
            let approvals = Arc::clone(&approvals);
            let stream_id = stream_id.clone();
            Box::pin(async move {
                let owner = GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "desktop".to_owned() };
                approvals
                    .request_bool_approval(
                        &ui,
                        &ids,
                        &owner,
                        &stream_id,
                        &desc.tool_call_id,
                        &desc.tool_name,
                        &desc.summary,
                        cancel,
                    )
                    .await
            })
        })
    }

    /// Approval callback for subagent shell brokers, routing to real desktop approval cards.
    pub fn shell_approval_callback(&self, stream_id: String) -> ShellRequestApprovalFn {
        let ui = self.ui.clone();
        let ids = Arc::clone(&self.ids);
        let approvals = Arc::clone(&self.approvals);
        Arc::new(move |desc, cancel, _owner| {
            let ui = ui.clone();
            let ids = Arc::clone(&ids);
            let approvals = Arc::clone(&approvals);
            let stream_id = stream_id.clone();
            Box::pin(async move {
                let owner = GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "desktop".to_owned() };
                approvals
                    .request_bool_approval(
                        &ui,
                        &ids,
                        &owner,
                        &stream_id,
                        &desc.tool_call_id,
                        &desc.tool_name,
                        &desc.summary,
                        cancel,
                    )
                    .await
            })
        })
    }

    /// Approval callback for subagent MCP mutation brokers, routing to real desktop approval cards.
    pub fn mcp_mutation_approval_callback(&self, stream_id: String) -> RequestMutationApprovalFn {
        let ui = self.ui.clone();
        let ids = Arc::clone(&self.ids);
        let approvals = Arc::clone(&self.approvals);
        Arc::new(move |desc, cancel, _owner| {
            let ui = ui.clone();
            let ids = Arc::clone(&ids);
            let approvals = Arc::clone(&approvals);
            let stream_id = stream_id.clone();
            Box::pin(async move {
                let owner = GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "desktop".to_owned() };
                approvals
                    .request_bool_approval(
                        &ui,
                        &ids,
                        &owner,
                        &stream_id,
                        &desc.tool_call_id,
                        &desc.tool_name,
                        &desc.summary,
                        cancel,
                    )
                    .await
            })
        })
    }

    /// TS `resolveProductionSubagentMcpInventory`: the remote MCP servers and tools a helper may
    /// request this turn (bounded discovery deadline, cached per server and credential revision).
    /// Empty unless the V2 store and the child-MCP rollout are on. Blocks the caller for at most
    /// the discovery deadline; runs on its own runtime so it is safe inside an async context.
    pub fn discover_subagent_mcp_inventory(
        &self,
        workspace: aiden_mcp::assistant::McpWorkspace,
    ) -> Vec<SubagentMcpScopeV2> {
        if self.run_store_v2.is_none() || !aiden_subagents::feature_flag::subagent_child_mcp_enabled(&self.env_map) {
            return Vec::new();
        }
        let stores = Arc::clone(&self.stores);
        let list_servers: aiden_subagent_tools::mcp::inventory_core::ListServersFn = Arc::new(move || {
            let stores = Arc::clone(&stores);
            Box::pin(async move {
                let doc = stores.portable.load().map_err(|e| e.to_string())?;
                Ok(load_mcp_servers_from_value(&doc))
            })
        });
        let revision_key = self.mcp_revision_key.clone();
        let credentials = Arc::clone(&self.mcp_credentials);
        let resolve_credential_revision: aiden_subagent_tools::mcp::inventory_core::ResolveCredentialRevisionFn =
            Arc::new(move |server, signal| {
                let deps = DesktopIsolatedMcpClientDeps {
                    revision_key: revision_key.clone(),
                    credentials: Arc::clone(&credentials),
                    secrets: aiden_mcp::secret_groups::McpServerSecretScope::open(&server.id),
                };
                Box::pin(async move {
                    deps.resolve_credential_boundary(&server, &signal).await.map(|boundary| boundary.revision)
                })
            });
        let clock = Arc::clone(&self.clock);
        let deps = aiden_subagent_tools::mcp::inventory_core::SubagentMcpInventoryCoreDependencies {
            list_servers,
            host: Arc::clone(&self.mcp_read_host),
            resolve_credential_revision,
            cache: Arc::clone(&self.mcp_inventory_cache),
            now: Some(Arc::new(move || clock.now_ms())),
            discovery_deadline_ms: None,
            bypass_cache: false,
            workspace,
        };
        let discover = move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
            rt.block_on(aiden_subagent_tools::mcp::inventory_core::resolve_bounded_subagent_mcp_inventory(
                &CancellationToken::new(),
                deps,
            ))
            .ok()
        };
        std::thread::scope(|scope| scope.spawn(discover).join().ok().flatten()).unwrap_or_default()
    }

    /// Approval callback for subagent outbound (web search / read-only MCP) brokers, routing to
    /// real desktop approval cards (TS `prepareOutboundApproval` -> `input.requestApproval`).
    pub fn outbound_approval_callback(&self, stream_id: String) -> OutboundApprovalCallback {
        let ui = self.ui.clone();
        let ids = Arc::clone(&self.ids);
        let approvals = Arc::clone(&self.approvals);
        Arc::new(move |prompt, cancel, _owner| {
            let ui = ui.clone();
            let ids = Arc::clone(&ids);
            let approvals = Arc::clone(&approvals);
            let stream_id = stream_id.clone();
            Box::pin(async move {
                let owner = GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "desktop".to_owned() };
                approvals
                    .request_bool_approval(
                        &ui,
                        &ids,
                        &owner,
                        &stream_id,
                        &prompt.tool_call_id,
                        &prompt.tool_name,
                        &prompt.summary,
                        cancel,
                    )
                    .await
            })
        })
    }

    /// TS `createSubagentOutboundApprovalBrokerV2`: one owner-bound, one-shot user grant per exact
    /// child web/MCP-read call, recorded in the shared approval ledger on the app clock.
    pub fn create_outbound_approval_broker(
        &self,
        authority: SubagentAuthorityV2,
        child_id: String,
        bindings: Vec<aiden_subagents::outbound_approval_v2::SubagentOutboundToolBindingV2>,
        current_authority: aiden_subagents::outbound_approval_v2::CurrentAuthorityFn,
        request_approval: aiden_subagents::outbound_approval_v2::RequestOutboundApprovalFn,
    ) -> Result<aiden_subagents::outbound_approval_v2::SubagentOutboundApprovalBrokerV2, String> {
        aiden_subagents::outbound_approval_v2::SubagentOutboundApprovalBrokerV2::new(
            authority,
            child_id,
            bindings,
            Arc::clone(&self.approval_ledger),
            current_authority,
            request_approval,
            Arc::clone(&self.clock),
        )
    }

    /// Resolves a live [`WorkspaceRecord`] from `PortableConfigStores` with effective approval permission.
    /// The saved workspace record (`configStore.getWorkspace(id)`), for admission checks.
    pub(crate) fn workspace_object(&self, workspace_id: &str) -> Option<aiden_json::Object> {
        let doc = self.stores.local.load().ok()?;
        doc.get("workspaces")
            .and_then(Value::as_array)
            .and_then(|arr| arr.iter().find(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id)))
            .and_then(Value::as_object)
            .cloned()
    }

    pub fn resolve_workspace_record(
        &self,
        workspace_id: &str,
        workspace_root: Option<&Path>,
    ) -> Option<WorkspaceRecord> {
        let mut record = resolve_workspace_record_in(&self.stores, workspace_id, workspace_root)?;
        if record.managed_worktree.is_none()
            && workspace_root.is_some()
            && let Some(manager) = self.worktree_manager()
            && let Some(folder) = record.folder_path.as_deref()
        {
            // TS `{...currentParent, folderPath, managedWorktree}`: the helper's own worktree. One
            // that cannot be read is refused by `validate_workspace`.
            record.managed_worktree =
                manager.record_at(Path::new(folder)).ok().flatten().map(|owned| owned.managed_worktree.info());
        }
        Some(record)
    }

    /// TS `validateWorkspaceForRun`: whether a helper may still work in `folder` of the workspace.
    /// Its saved record must still be there, and every worktree Aiden made must still be the one it
    /// made: a removed or replaced folder is never written to.
    ///
    /// # Errors
    /// When the workspace is gone, or a worktree is no longer available to Aiden.
    pub async fn validate_workspace(&self, workspace_id: &str, folder: Option<&str>) -> Result<(), String> {
        let saved = self
            .workspace_object(workspace_id)
            .ok_or_else(|| "Subagent parent workspace is no longer available.".to_owned())?;
        let saved_folder = saved.get("folderPath").and_then(Value::as_str).map(PathBuf::from);
        if let Some(folder) = folder.map(PathBuf::from)
            && !saved_folder.is_some_and(|saved| same_folder(&saved, &folder))
        {
            self.worktree_manager()
                .ok_or_else(|| aiden_worktrees::UNAVAILABLE.to_owned())?
                .for_workspace(workspace_id)
                .validate_allocated_worktree(&folder)
                .await?;
        }
        tokio::task::spawn_blocking(move || crate::worktree_send::assert_workspace_admission(&saved))
            .await
            .map_err(|_| aiden_worktrees::UNAVAILABLE.to_owned())?
    }

    /// [`Self::validate_workspace`] for a broker, which asks before every step.
    fn workspace_check(self: &Arc<Self>) -> aiden_subagent_tools::file_mutation::workspace_write::ValidateWorkspaceFn {
        let tools = Arc::clone(self);
        Arc::new(move |workspace| {
            let tools = Arc::clone(&tools);
            Box::pin(async move { tools.validate_workspace(&workspace.id, workspace.folder_path.as_deref()).await })
        })
    }

    /// Creates a live [`SubagentWorkspaceWriteApprovalBrokerV2`] bound to `workspace` and desktop stores.
    pub fn create_workspace_write_broker(
        self: &Arc<Self>,
        grant: &ChildGrant,
        child_id: String,
        child_label: String,
        workspace: WorkspaceRecord,
        request_approval: WorkspaceWriteRequestApprovalFn,
        run_signal: Option<CancellationToken>,
    ) -> Result<SubagentWorkspaceWriteApprovalBrokerV2, String> {
        self.create_workspace_write_broker_with_grant(
            grant,
            child_id,
            child_label,
            workspace,
            request_approval,
            run_signal,
            None,
        )
    }

    /// [`Self::create_workspace_write_broker`] with a background launch's upfront write run grant
    /// (TS `preGrantedRunGrant: entry.runGrants.writeRunGrant`).
    #[allow(clippy::too_many_arguments, reason = "mirrors the TS write broker input one field per argument")]
    pub fn create_workspace_write_broker_with_grant(
        self: &Arc<Self>,
        grant: &ChildGrant,
        child_id: String,
        child_label: String,
        workspace: WorkspaceRecord,
        request_approval: WorkspaceWriteRequestApprovalFn,
        run_signal: Option<CancellationToken>,
        pre_granted_run_grant: Option<Arc<aiden_approvals::subagent_run_grant::SubagentRunGrantV2>>,
    ) -> Result<SubagentWorkspaceWriteApprovalBrokerV2, String> {
        let workspace_root =
            workspace.folder_path.clone().ok_or_else(|| "Workspace write broker requires a folder path.".to_owned())?;
        let (_, bindings) = create_subagent_workspace_write_tools(true);
        let this_ws = Arc::clone(self);
        let ws_root_for_cur = PathBuf::from(&workspace_root);
        let clock = Arc::clone(&self.clock);
        SubagentWorkspaceWriteApprovalBrokerV2::new(SubagentWorkspaceWriteApprovalBrokerV2Input {
            authority: grant.authority().clone(),
            child_id,
            child_label,
            parent_permission: Some(workspace.permission),
            workspace,
            workspace_root,
            bindings,
            ledger: Arc::clone(&self.approval_ledger),
            current_authority: grant.current(),
            current_workspace: Arc::new(move |ws_id| {
                let this = Arc::clone(&this_ws);
                let root = ws_root_for_cur.clone();
                Box::pin(async move { this.resolve_workspace_record(&ws_id, Some(&root)) })
            }),
            validate_workspace: self.workspace_check(),
            request_approval,
            binary: None,
            test_hooks: None,
            run_signal,
            implementer_run_grant: true,
            pre_granted_run_grant,
            registry: Some(Arc::clone(&self.workspace_operations)),
            now: Some(Arc::new(move || clock.now_ms())),
        })
    }

    /// Creates a live [`SubagentShellBrokerV2`] bound to `workspace` and desktop stores.
    pub fn create_shell_broker(
        self: &Arc<Self>,
        grant: &ChildGrant,
        child_id: String,
        child_label: String,
        workspace: WorkspaceRecord,
        request_approval: ShellRequestApprovalFn,
        run_signal: Option<CancellationToken>,
    ) -> Result<SubagentShellBrokerV2, String> {
        self.create_shell_broker_with_grant(grant, child_id, child_label, workspace, request_approval, run_signal, None)
    }

    /// TS `sharedShellGrant`: an implementer's run-scoped shell grant, created once per run and
    /// shared by its shell broker and its acceptance host verifier (`preGrantedShellRunGrant`).
    /// `Full` when the workspace is Full (granted from the start), else `Ask`.
    pub fn implementer_shell_run_grant(
        &self,
        authority: &SubagentAuthorityV2,
        workspace: &WorkspaceRecord,
    ) -> Arc<aiden_approvals::subagent_run_grant::SubagentRunGrantV2> {
        use aiden_subagent_tools::file_mutation::workspace_write::WorkspacePermission;
        let permission = if workspace.permission == WorkspacePermission::Full {
            aiden_approvals::gate::GateAccess::Full
        } else {
            aiden_approvals::gate::GateAccess::Ask
        };
        let clock = Arc::clone(&self.clock);
        Arc::new(aiden_approvals::subagent_run_grant::SubagentRunGrantV2::with_clock(
            authority,
            permission,
            None,
            Arc::new(move || clock.now_ms()),
        ))
    }

    /// [`Self::create_shell_broker`] with a shared run grant (TS `sharedShellGrant`).
    #[allow(clippy::too_many_arguments, reason = "mirrors the TS shell broker input one field per argument")]
    pub fn create_shell_broker_with_grant(
        self: &Arc<Self>,
        grant: &ChildGrant,
        child_id: String,
        child_label: String,
        workspace: WorkspaceRecord,
        request_approval: ShellRequestApprovalFn,
        run_signal: Option<CancellationToken>,
        pre_granted_run_grant: Option<Arc<aiden_approvals::subagent_run_grant::SubagentRunGrantV2>>,
    ) -> Result<SubagentShellBrokerV2, String> {
        let workspace_root =
            workspace.folder_path.clone().ok_or_else(|| "Shell broker requires a folder path.".to_owned())?;
        let this_ws = Arc::clone(self);
        let ws_root_for_cur = PathBuf::from(&workspace_root);
        let clock = Arc::clone(&self.clock);
        SubagentShellBrokerV2::new(SubagentShellBrokerV2Input {
            authority: grant.authority().clone(),
            child_id,
            child_label,
            parent_permission: Some(workspace.permission),
            workspace,
            workspace_root,
            ledger: Arc::clone(&self.approval_ledger),
            journal: Arc::clone(&self.mcp_mutation_journal),
            current_authority: grant.current(),
            current_workspace: Arc::new(move |ws_id| {
                let this = Arc::clone(&this_ws);
                let root = ws_root_for_cur.clone();
                Box::pin(async move { this.resolve_workspace_record(&ws_id, Some(&root)) })
            }),
            validate_workspace: self.workspace_check(),
            request_approval,
            run_shell: None,
            binary: None,
            run_signal,
            implementer_run_grant: true,
            pre_granted_run_grant,
            registry: Some(Arc::clone(&self.workspace_operations)),
            now: Some(Arc::new(move || clock.now_ms())),
            random_uuid: None,
            platform: None,
        })
    }

    /// The production acceptance host verifier (TS `preparedRun.acceptanceHostShell`): the same
    /// approval ledger, durable effect journal and workspace-operation registry as the child shell
    /// broker, with the supervisor's live authority lookup.
    pub fn create_acceptance_host_verifier(
        self: &Arc<Self>,
        workspace: WorkspaceRecord,
        parent_permission: Option<aiden_subagent_tools::file_mutation::workspace_write::WorkspacePermission>,
        current_authority: aiden_subagent_tools::shell::broker::ShellCurrentAuthorityFn,
        request_approval: ShellRequestApprovalFn,
        pre_granted_shell_run_grant: Option<Arc<aiden_approvals::subagent_run_grant::SubagentRunGrantV2>>,
    ) -> aiden_subagent_tools::shell::acceptance_verify::SubagentAcceptanceHostShellVerifier {
        use aiden_subagent_tools::shell::acceptance_verify::{
            SubagentAcceptanceHostShellDependencies, SubagentAcceptanceHostShellVerifier,
        };
        let this_ws = Arc::clone(self);
        let ws_root_for_cur = workspace.folder_path.clone().map(PathBuf::from);
        let clock = Arc::clone(&self.clock);
        SubagentAcceptanceHostShellVerifier::new(SubagentAcceptanceHostShellDependencies {
            parent_permission,
            workspace,
            ledger: Arc::clone(&self.approval_ledger),
            journal: Arc::clone(&self.mcp_mutation_journal),
            current_authority,
            current_workspace: Arc::new(move |ws_id| {
                let this = Arc::clone(&this_ws);
                let root = ws_root_for_cur.clone();
                Box::pin(async move { this.resolve_workspace_record(&ws_id, root.as_deref()) })
            }),
            validate_workspace: self.workspace_check(),
            request_approval,
            pre_granted_shell_run_grant,
            run_shell: None,
            binary: None,
            registry: Some(Arc::clone(&self.workspace_operations)),
            platform: None,
            now: Some(Arc::new(move || clock.now_ms())),
            random_uuid: None,
        })
    }

    /// The bounded `web_search` proxy of a helper granted the web, on its one network budget.
    pub fn create_web_proxy_tool(&self, grant: &ChildGrant) -> Option<SubagentWebSearchTool> {
        let (current, run_id) = (grant.current(), grant.authority().run_id.clone());
        self.web_proxy_host.tool_for_authority(
            Some(grant.authority()),
            Arc::new(move || current(&run_id)),
            grant.consume(),
        )
    }

    /// Creates read-only child MCP tools bound to `self.mcp_read_host` (`create_read_only_subagent_mcp_tools`).
    ///
    /// Opens one inspection session per server, so a child builds its tools once and keeps them.
    /// Mutating grants run through the mutation broker and are left out here.
    pub async fn build_child_mcp_read_tools(
        &self,
        grant: &ChildGrant,
        mut scopes: Vec<SubagentMcpScopeV2>,
        signal: CancellationToken,
    ) -> Result<Vec<ReadOnlySubagentMcpTool>, String> {
        for scope in &mut scopes {
            scope.tools.retain(SubagentMcpToolScopeV2::is_read);
        }
        scopes.retain(|scope| !scope.tools.is_empty());
        if scopes.is_empty() {
            return Ok(Vec::new());
        }
        let (spend, spend_clock) = (grant.clone(), Arc::clone(&self.clock));
        let (live, live_clock) = (grant.clone(), Arc::clone(&self.clock));
        create_read_only_subagent_mcp_tools(CreateReadOnlySubagentMcpToolsInput {
            scopes,
            host: Arc::clone(&self.mcp_read_host),
            consume_network_operation: Arc::new(move || spend.spend_network(spend_clock.now_ms())),
            // A second try of the same call spends nothing more, but the grant must still hold.
            assert_retry_authority: Some(Arc::new(move || live.assert_live(live_clock.now_ms()).map(drop))),
            signal: Some(signal),
            policy: None,
            peer_server_ids: None,
        })
        .await
        .map_err(|e| e.message)
    }

    /// Creates a mutating-MCP approval & durable-effect broker backed by `self.mcp_mutation_host`.
    pub fn create_mcp_mutation_broker(
        &self,
        grant: &ChildGrant,
        child_id: String,
        child_label: String,
        bindings: Vec<SubagentMcpMutationBindingV2>,
        request_approval: RequestMutationApprovalFn,
        run_signal: Option<CancellationToken>,
    ) -> Result<SubagentMcpMutationBrokerV2, String> {
        let clock = Arc::clone(&self.clock);
        SubagentMcpMutationBrokerV2::new(SubagentMcpMutationBrokerV2Input {
            authority: grant.authority().clone(),
            child_id,
            child_label,
            bindings,
            ledger: Arc::clone(&self.approval_ledger),
            journal: Arc::clone(&self.mcp_mutation_journal),
            host: Arc::clone(&self.mcp_mutation_host),
            current_authority: grant.current(),
            consume_network_operation: grant.consume(),
            request_approval,
            find_prior_unknown_effect: Arc::new(|_| Box::pin(async { Ok(false) })),
            run_signal,
            now: Some(Arc::new(move || clock.now_ms())),
            random_uuid: None,
            timeout_ms: None,
        })
    }

    /// Executes a workflow `runs.host(...)` command through the real `SubagentShellBrokerV2`.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_workflow_host_command(
        self: &Arc<Self>,
        workspace: WorkspaceRecord,
        chat_id: String,
        generation_id: String,
        workflow_id: String,
        resource_name: String,
        call_key: String,
        command: String,
        timeout_ms: u64,
        request_approval: ShellRequestApprovalFn,
        signal: CancellationToken,
    ) -> Result<WorkflowHostCommandResult, String> {
        let this_ws = Arc::clone(self);
        let ws_root = workspace.folder_path.as_deref().map(PathBuf::from);
        let clock = Arc::clone(&self.clock);
        let ctx = WorkflowHostShellBrokerContext {
            parent_permission: workspace.permission,
            workspace,
            shell_enabled: true,
            chat_id: chat_id.clone(),
            generation_id,
            owner_document_id: format!("doc-{chat_id}"),
            current_workspace: Arc::new(move |ws_id| {
                let this = Arc::clone(&this_ws);
                let root = ws_root.clone();
                Box::pin(async move { this.resolve_workspace_record(&ws_id, root.as_deref()) })
            }),
            validate_workspace: self.workspace_check(),
            request_approval,
            journal: Arc::clone(&self.mcp_mutation_journal),
            registry: Arc::clone(&self.workspace_operations),
            run_shell: None,
            now: Some(Arc::new(move || clock.now_ms())),
        };
        run_workflow_host_command_through_shell_broker(
            &ctx,
            &workflow_id,
            &resource_name,
            &call_key,
            &command,
            timeout_ms,
            signal,
        )
        .await
    }

    /// Builds a per-run [`SubagentWatchdogController`] from live desktop settings + approved `.aiden/watchdog.md`.
    pub fn create_watchdog_controller(
        &self,
        workspace_root: PathBuf,
        allow_watchdog: bool,
        invoke: WatchdogInvokeFn,
    ) -> SubagentWatchdogController {
        let config = self.effective_watchdog_config();
        let watchdog_svc = Arc::clone(&self.watchdog);
        SubagentWatchdogController::new(CreateSubagentWatchdogControllerInput {
            config,
            allow_watchdog,
            workspace_root,
            load_approved_guidance: Some(Arc::new(move |root| watchdog_svc.load_approved_guidance_for_workspace(root))),
            invoke,
        })
    }

    /// The live Watchdog settings (`settings.subagentWatchdog` + rollback env) as TS
    /// `resolveEffectiveSubagentWatchdogConfig` resolves them for one run.
    pub fn effective_watchdog_config(&self) -> aiden_subagent_tools::watchdog::core::EffectiveSubagentWatchdogConfig {
        let settings_doc = self.stores.settings.load().ok();
        let wd_raw = settings_doc.as_ref().and_then(|d| d.get("settings")).and_then(|s| s.get("subagentWatchdog"));
        let wd_settings = wd_raw.map(|v| SubagentWatchdogSettings {
            enabled: v.get("enabled").and_then(Value::as_bool),
            cadence: v.get("cadence").and_then(Value::as_str).map(|c| match c {
                "mid_run" => SubagentWatchdogCadence::MidRun,
                _ => SubagentWatchdogCadence::Boundary,
            }),
            model: v.get("model").and_then(Value::as_str).map(str::to_owned),
            effort: v.get("effort").and_then(Value::as_str).map(str::to_owned),
            mid_run_every_tool_calls: v
                .get("midRunEveryToolCalls")
                .and_then(Value::as_f64)
                .and_then(|n| if n.is_finite() && n >= 0.0 { Some(n as u32) } else { None }),
            fail_closed_on_error: v.get("failClosedOnError").and_then(Value::as_bool),
            lsp_prepass: v.get("lspPrepass").and_then(Value::as_bool),
        });
        resolve_effective_subagent_watchdog_config(wd_settings.as_ref(), &self.env_map)
    }

    /// Evaluates the boundary acceptance gate (LSP blockers + boundary Watchdog verdict).
    pub async fn evaluate_child_watchdog_boundary(
        &self,
        controller: &SubagentWatchdogController,
        changed_files: Vec<String>,
        lsp_blockers: Vec<String>,
        summary: String,
        signal: Option<CancellationToken>,
    ) -> AcceptanceGateEvaluation {
        evaluate_subagent_acceptance_gate(true, lsp_blockers, changed_files, summary, None, Some(controller), signal)
            .await
    }

    /// Dispatches a Settings/IPC watchdog guidance action (`list`, `approve`, `revoke`).
    pub fn dispatch_watchdog_ipc(
        &self,
        channel: &str,
        sender_authorized: bool,
        workspace_id: Option<&str>,
        relative_path: Option<&str>,
        expected_digest: Option<&str>,
    ) -> Result<SubagentWatchdogGuidanceListResponse, String> {
        dispatch_watchdog_ipc(channel, sender_authorized, &self.watchdog, workspace_id, relative_path, expected_digest)
    }

    /// `subagents:watchdog:list` for Settings → Subagents → Watchdog & Verification.
    pub fn watchdog_guidance_view(&self) -> WatchdogGuidanceListView {
        let mut cache = self.guidance_cache.lock().unwrap_or_else(PoisonError::into_inner);
        let fresh =
            cache.as_ref().filter(|(at, _)| at.elapsed() < WATCHDOG_GUIDANCE_CACHE).map(|(_, list)| list.clone());
        let list = match fresh {
            Some(list) => list,
            None => {
                let list = self.watchdog.list();
                #[allow(clippy::disallowed_methods, reason = "monotonic guidance-cache age, never shown or persisted")]
                let cached_at = Instant::now();
                *cache = Some((cached_at, list.clone()));
                list
            }
        };
        guidance_view(list)
    }

    /// `subagents:watchdog:approve` from Settings.
    pub fn approve_watchdog_guidance(&self, req: &ApproveWatchdogRequest) -> Result<(), String> {
        let result = self.dispatch_watchdog_ipc(
            "subagents:watchdog:approve",
            true,
            Some(&req.workspace_id),
            Some(&req.relative_path),
            Some(&req.expected_digest),
        );
        self.store_guidance(result)
    }

    /// `subagents:watchdog:revoke` from Settings.
    pub fn revoke_watchdog_guidance(&self, req: &RevokeWatchdogRequest) -> Result<(), String> {
        let result = self.dispatch_watchdog_ipc(
            "subagents:watchdog:revoke",
            true,
            Some(&req.workspace_id),
            Some(&req.relative_path),
            req.digest.as_deref(),
        );
        self.store_guidance(result)
    }

    fn store_guidance(&self, result: Result<SubagentWatchdogGuidanceListResponse, String>) -> Result<(), String> {
        let mut cache = self.guidance_cache.lock().unwrap_or_else(PoisonError::into_inner);
        match result {
            Ok(list) => {
                #[allow(clippy::disallowed_methods, reason = "monotonic guidance-cache age, never shown or persisted")]
                let cached_at = Instant::now();
                *cache = Some((cached_at, list));
                Ok(())
            }
            Err(error) => {
                *cache = None;
                Err(error)
            }
        }
    }

    /// Whether the "Workspace LSP pre-pass" switch is on (and its rollout flag).
    pub fn lsp_prepass_enabled(&self) -> bool {
        subagent_lsp_prepass_enabled(&self.env_map) && self.effective_watchdog_config().lsp_prepass
    }

    /// The code check after a helper's edits in `root`, while its switch is on. Whether the helper
    /// may have it is the run's to decide (`SubagentLspTrust`): it runs workspace code.
    pub fn lsp_prepass(&self, root: Option<&Path>) -> Option<Arc<dyn SubagentLspPrepass>> {
        let root = root.filter(|root| !root.as_os_str().is_empty() && self.lsp_prepass_enabled())?;
        Some(Arc::new(WorkspaceLspPrepass::new(root.to_path_buf())))
    }

    /// Lists signed built-in and workspace `.aiden/workflows/*.mjs` resources with current trust verdicts.
    pub fn list_workflow_resources(&self, workspace_root: Option<&Path>) -> Vec<WorkflowResourceListEntry> {
        list_workflow_resources(workspace_root, Some(&self.workflow_trust))
    }

    /// Parses and dry-validates a scripted or resource workflow request with zero process spawn.
    pub fn validate_workflow(
        &self,
        raw: &Value,
        options: &ParseWorkflowScriptRequestOptions,
        workspace_root: Option<&PathBuf>,
        host_shell_available: Option<bool>,
    ) -> Result<WorkflowDryValidationResult, String> {
        let req = parse_workflow_script_request(raw, options)?;
        Ok(validate_workflow_script_request(&req, workspace_root, Some(&self.workflow_trust), host_shell_available))
    }

    /// Executes a validated workflow script inside the 6-layer embedded QuickJS sandbox and formats output.
    pub async fn execute_workflow_script(
        &self,
        mut input: ExecuteWorkflowScriptInput,
    ) -> Result<(WorkflowScriptExecutionResult, String), WorkflowScriptValidationError> {
        if input.trust_store.is_none() {
            input.trust_store = Some(Arc::clone(&self.workflow_trust));
        }
        if input.process_registry.is_none() {
            input.process_registry = Some(Arc::clone(&self.workflow_processes));
        }
        let result = execute_workflow_script(input).await?;
        let formatted = format_workflow_script_tool_result(&result);
        Ok((result, formatted))
    }

    /// Parses a declarative multi-stage lane pipeline request.
    pub fn parse_pipeline(
        &self,
        raw: &Value,
        options: &ParseSubagentPipelineOptions,
    ) -> Result<SubagentPipelineRequest, String> {
        parse_subagent_pipeline_request(raw, options)
    }

    /// Executes a declarative multi-stage lane pipeline and returns both structured result and framed text.
    pub async fn execute_pipeline(
        &self,
        input: WorkflowLanesExecutorInput,
    ) -> (WorkflowPipelineExecutionResult, String) {
        let result = execute_workflow_lanes(input).await;
        let formatted = format_workflow_pipeline_tool_result(&result);
        (result, formatted)
    }

    /// Prepares a verified V2 workflow resume or `reuseFrom` execution.
    pub async fn prepare_workflow_resume(
        &self,
        mut input: PrepareWorkflowResumeInput,
    ) -> Result<PreparedWorkflowResumeV2, WorkflowResumeError> {
        if input.process_registry.is_none() {
            input.process_registry = Some(Arc::clone(&self.workflow_processes));
        }
        prepare_workflow_resume_v2(input).await
    }

    /// Parses a scripted workflow request for runtime dispatch.
    pub fn parse_workflow_script(
        &self,
        raw: &Value,
        options: &ParseWorkflowScriptRequestOptions,
    ) -> Result<WorkflowScriptRequest, String> {
        parse_workflow_script_request(raw, options)
    }

    /// Creates the bounded subagent workspace-write tool descriptors and bindings (`write_file`, `edit_file`).
    pub fn create_workspace_write_tools(
        &self,
        implementer: bool,
    ) -> (Vec<WorkspaceWriteToolDescriptor>, Vec<SubagentWorkspaceWriteToolBindingV2>) {
        create_subagent_workspace_write_tools(implementer)
    }

    /// Creates the inert subagent shell tool descriptor (must be wrapped by the main-owned shell broker).
    pub fn create_shell_tool(&self, implementer: bool) -> ShellToolDescriptor {
        create_subagent_shell_tool(implementer)
    }

    /// Returns a snapshot of the process environment captured at open time.
    /// The profile folder (`app.getPath("userData")`).
    pub(crate) fn user_data_dir(&self) -> &Path {
        &self.user_data
    }

    /// The portable config stores (`settings.json`, `config.json`) this runtime reads settings from.
    pub fn config_stores(&self) -> &PortableConfigStores {
        &self.stores
    }

    pub fn env_map(&self) -> &HashMap<String, String> {
        &self.env_map
    }

    /// TS `resolveDesktopSubagentAgentProfileContext`: the per-agent memory prompt block, the
    /// bounded `agent_memory` tool and the active refinement overlay for one depth-1 run, read
    /// from this profile's stores. `canonical_workspace_root` is the chat's workspace folder (never
    /// a worktree checkout).
    pub fn agent_profile_context(
        &self,
        chat_id: &str,
        canonical_workspace_root: Option<&Path>,
        profile: &aiden_subagents::supervisor::SupervisorAgentProfile,
        workspace_write_authorized: bool,
        depth: u32,
    ) -> Option<aiden_subagents::refinements::SubagentAgentProfileRuntimeContext> {
        let env = self.env_map.clone();
        let memory_store = self.agent_memory_store.get_or_init(|| {
            let root = self.user_data.clone();
            aiden_subagents::agent_memory::AgentMemoryStore::new(
                aiden_subagents::agent_memory::SubagentMemoryStoreOptions {
                    profile_root: Arc::new(move || root.clone()),
                    is_enabled: None,
                    env: env.clone(),
                },
            )
        });
        let refinements_env = env.clone();
        let clock = Arc::clone(&self.clock);
        let ids = Arc::clone(&self.ids);
        let refinement_store = aiden_subagents::refinements::SubagentRefinementStore::new(
            self.user_data.clone(),
            Arc::new(move || aiden_subagents::feature_flag::subagent_refinements_enabled(&refinements_env)),
            Arc::new(move || clock.now_ms()),
            Arc::new(move || {
                ids.uuid().chars().filter(char::is_ascii_hexdigit).take(8).collect::<String>().to_lowercase()
            }),
        );
        let device_key = aiden_chat_orchestration::prompt::sections::prompt_section_device_key(&self.user_data);
        aiden_subagents::refinements::resolve_subagent_agent_profile_runtime_context(
            &aiden_subagents::refinements::ResolveSubagentAgentProfileRuntimeInput {
                memory_store,
                refinement_store: &refinement_store,
                device_key: &device_key,
                chat_id,
                canonical_workspace_root,
                agent_name: &profile.agent_name,
                source: profile.source,
                custom_agent_memory_enabled: profile.custom_agent_memory_enabled,
                workspace_write_authorized,
                depth,
                memory_enabled: aiden_subagents::feature_flag::subagent_agent_memory_enabled(&env),
                refinements_enabled: aiden_subagents::feature_flag::subagent_refinements_enabled(&env),
            },
        )
    }

    /// Current wall clock milliseconds.
    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// The app clock every subagent grant, approval and expiry is minted and checked on (TS reads
    /// one `Date.now()`).
    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    /// Unused helper kept to ensure `BTreeMap` import stays clean if extended.
    #[allow(dead_code)]
    fn _empty_headers() -> BTreeMap<String, String> {
        BTreeMap::new()
    }
}

/// Projects the service's list onto the Settings view model (`SubagentWatchdogGuidanceStatus`).
fn guidance_view(list: SubagentWatchdogGuidanceListResponse) -> WatchdogGuidanceListView {
    WatchdogGuidanceListView {
        enabled: list.enabled,
        trust_store_error: list.trust_store_error,
        items: list
            .items
            .into_iter()
            .map(|item| WatchdogGuidanceItem {
                id: item.id,
                workspace_id: item.workspace_id,
                workspace_name: item.workspace_name,
                workspace_root: item.workspace_root.to_string_lossy().into_owned(),
                relative_path: item.relative_path,
                status: match item.status.as_str() {
                    "approved" => AgentApprovalStatus::Approved,
                    "changed" => AgentApprovalStatus::Changed,
                    "invalid" => AgentApprovalStatus::Invalid,
                    _ => AgentApprovalStatus::WaitingForApproval,
                },
                digest: item.digest,
                preview: item.preview,
                error: item.error,
            })
            .collect(),
    }
}

fn same_folder(a: &Path, b: &Path) -> bool {
    let canonical = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical(a) == canonical(b)
}

/// A saved workspace's `managedWorktree`, as helper grants and approval cards state it.
fn managed_worktree_info(value: &Value) -> Option<ManagedWorktreeInfo> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let number = |key: &str| value.get(key).and_then(Value::as_f64).map(|n| n.to_string());
    Some(ManagedWorktreeInfo {
        repository_path: text("repositoryPath")?,
        worktree_path: text("worktreePath")?,
        branch: text("branch")?,
        worktree_git_dir: text("worktreeGitDir"),
        ownership_token: text("ownershipToken"),
        worktree_device: number("worktreeDevice"),
        worktree_inode: number("worktreeInode"),
        created_from_head: text("createdFromHead").unwrap_or_default(),
    })
}

/// `resolveWorkspaceRecord` over the config stores: the workspace record subagents and the chat's
/// side-call prefix ledger both state (`subagentWorkspaceRevisionV2(workspace)`).
pub fn resolve_workspace_record_in(
    stores: &PortableConfigStores,
    workspace_id: &str,
    workspace_root: Option<&Path>,
) -> Option<WorkspaceRecord> {
    let local_doc = stores.local.load().ok();
    let settings_doc = stores.settings.load().ok();
    let ws = local_doc
        .as_ref()
        .and_then(|d| d.get("workspaces"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id)));
    let folder = workspace_root
        .map(|p| p.to_string_lossy().into_owned())
        .or_else(|| ws.and_then(|w| w.get("folderPath").and_then(Value::as_str)).map(str::to_owned))?;
    let canonical = std::fs::canonicalize(&folder).map(|p| p.to_string_lossy().into_owned()).unwrap_or(folder);
    let settings_inner = settings_doc.as_ref().and_then(|d| d.get("settings"));
    let global_mode = effective_approval_mode(settings_inner, true);
    let policy = workspace_approval_policy(ws, global_mode);
    let permission = if policy.chat_only {
        WorkspacePermission::Read
    } else if policy.mode == ApprovalMode::Never
        && policy.mac_grants.contains(&MacGrantClass::Files)
        && policy.mac_grants.contains(&MacGrantClass::Shell)
    {
        WorkspacePermission::Full
    } else {
        WorkspacePermission::Ask
    };
    let name = ws
        .and_then(|w| w.get("name").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .unwrap_or(workspace_id)
        .to_owned();
    let managed_worktree = ws
        .filter(|w| {
            w.get("folderPath")
                .and_then(Value::as_str)
                .is_some_and(|saved| same_folder(Path::new(saved), Path::new(&canonical)))
        })
        .and_then(|w| w.get("managedWorktree"))
        .and_then(managed_worktree_info);
    let updated_at = ws.and_then(|w| w.get("updatedAt").and_then(Value::as_f64)).map_or(1, |v| v as i64);
    Some(WorkspaceRecord {
        id: workspace_id.to_owned(),
        name,
        folder_path: Some(canonical),
        permission,
        managed_worktree,
        updated_at,
    })
}
