//! The ports `GenerationService` runs on in the headless server: the model runtime over
//! `aiden-pi-ai`, the provider catalog read from `~/.aiden/config.json`, the v0.1 coding tools
//! and their ask policy, journals seeded from chat history, and limits over `aiden-limits`.
//! The shapes follow `apps/aiden-desktop/src/generation.rs`, without the UI thread.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::{AgentError, AgentMessage, AgentTool, AssistantEventStream, SpecTool, StreamFn, StreamRequest};
use aiden_agent_runtime::{CompletionRequest, ModelRuntimePort, SessionPort};
use aiden_approvals::rules::{SCOPED_APPROVAL_OFFER, ToolApprovalRuleTarget, WorkspaceApprovalIdentity};
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::prompt::{
    AdmittedTool, ChatSystemPromptPermission, PromptModelOptions, WorkspaceChatBasePromptInput,
    assemble_workspace_prompt_with_memory,
};
use aiden_chat_orchestration::{
    ApprovalAsk, ApprovalNeed, ApprovalPolicy, ModelCatalog, PromptSource, ResponseCostStatus, ResponseUsage,
    ResponseUsageStatus, SessionFactory, ToolCatalog, UsageRecorder,
};
use aiden_compaction::PersistentSessions;
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_generation_core::contracts::{
    LimitNotice, LimitsPort, MemoryFact, MemoryFactsPort, MemoryScope, PortError, UsageOwner,
};
use aiden_generation_core::prompt_cache::StableHeadRegistry;
use aiden_json::{Object, Value};
use aiden_limits::persistence::{DataStoreSpendingPersistence, StoreSeams, spending_store};
use aiden_limits::ports::{DataStoreUsagePersistence, usage_store_file};
use aiden_limits::spending_service::{SpendingService, SpendingServiceDependencies, is_reached, scope_of};
use aiden_limits::usage_store::{
    UsageCostStatus, UsageRequestRecord, UsageRequestStatus, UsageStore, UsageStoreOptions, UsageTokens,
};
use aiden_limits::zone::UTC;
use aiden_pi_ai::transport::Client;
use aiden_pi_ai::{AbortHandle, AssistantMessage, AssistantMessageEvent, Context, Message, Model};
use aiden_provider_prefs::types::Provider;
use aiden_providers::bundled_catalog::shipped_catalog;
use aiden_providers::catalog::{
    CatalogProvider, RuntimeModelLimits, resolve_provider_runtime_limits, with_working_limits,
};
pub use aiden_providers::generation_runtime::PI_AUTH_COMPATIBILITY_TOKEN;
use aiden_providers::runtime::{
    ModelRuntimeDependencies, RuntimeModels, RuntimeStreamOptions, pi_transport_stream, resolve_model_runtime_with,
};
use futures_util::StreamExt as _;

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

fn str_field(o: &Object, key: &str) -> Option<String> {
    o.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// The configured providers (`config.json` `providers`) with their cached models.
pub fn load_providers(stores: &PortableConfigStores) -> Result<Vec<Provider>, String> {
    let portable = stores.portable.load().map_err(|e| e.to_string())?;
    let cache = stores.model_cache.load().unwrap_or(Value::Null);
    let by_provider = cache.get("byProvider").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for item in portable.get("providers").and_then(Value::as_array).into_iter().flatten() {
        let Some(o) = item.as_object() else { continue };
        let (Some(id), Some(kind)) = (str_field(o, "id"), str_field(o, "kind")) else { continue };
        let entry = by_provider.get(&id).and_then(Value::as_object);
        let models: Vec<String> = entry
            .and_then(|e| e.get("models"))
            .or_else(|| o.get("models"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| m.as_str().map(str::to_owned))
            .collect();
        let model_metadata = entry
            .and_then(|e| e.get("modelMetadata"))
            .or_else(|| o.get("modelMetadata"))
            .and_then(|m| aiden_json::from_value(m.clone()).ok());
        let needs_key = o.get("needsKey").and_then(Value::as_bool).unwrap_or(true);
        out.push(Provider {
            label: str_field(o, "label").unwrap_or_else(|| id.clone()),
            base_url: str_field(o, "baseUrl").unwrap_or_default(),
            models,
            model_metadata,
            default_model: str_field(o, "defaultModel"),
            needs_key,
            deployment: str_field(o, "deployment"),
            is_builtin: o.get("isBuiltin").and_then(Value::as_bool),
            has_key: !needs_key,
            id,
            kind,
            ..Provider::default()
        });
    }
    Ok(out)
}

/// The configured providers, re-read from disk on every use so a desktop edit shows up.
#[derive(Clone)]
pub struct ProviderBook {
    stores: Arc<PortableConfigStores>,
}

impl ProviderBook {
    /// A book over `stores`.
    pub fn new(stores: Arc<PortableConfigStores>) -> Self {
        Self { stores }
    }

    /// Every configured provider.
    pub fn all(&self) -> Vec<Provider> {
        load_providers(&self.stores).unwrap_or_default()
    }

    /// The provider `id`.
    pub fn get(&self, id: &str) -> Option<Provider> {
        self.all().into_iter().find(|p| p.id == id)
    }

    /// `settings.json`.
    pub fn settings(&self) -> Value {
        self.stores.settings.load().unwrap_or(Value::Null)
    }
}

/// `buildModel(provider, modelId, modelsCatalog.runtimeLimits(provider, modelId))`.
pub fn build_model(provider: &Provider, model_id: &str) -> Model {
    if provider.is_builtin == Some(true)
        && let Some(model) = aiden_pi_ai::catalog::builtin_model(&provider.id, model_id)
    {
        return with_working_limits(&shipped_catalog(), &CatalogProvider::from(provider), model);
    }
    let source = CatalogProvider::from(provider);
    aiden_providers::generation_runtime::build_model(&source, model_id, &runtime_limits(&source, model_id))
}

fn runtime_limits(provider: &CatalogProvider, model_id: &str) -> RuntimeModelLimits {
    resolve_provider_runtime_limits(&shipped_catalog(), provider, model_id, None)
}

impl ModelCatalog for ProviderBook {
    fn resolve(&self, provider_id: &str, model: &str) -> Option<(Model, Deployment)> {
        let provider = self.get(provider_id)?;
        let deployment =
            if provider.deployment.as_deref() == Some("local") { Deployment::Local } else { Deployment::Hosted };
        Some((build_model(&provider, model), deployment))
    }

    fn max_images_override(&self, provider_id: &str, model: &str) -> Option<f64> {
        aiden_provider_prefs::custom_model_options::stored_max_images(&self.get(provider_id)?, model)
    }

    fn tool_calling_off(&self, provider_id: &str, model: &str) -> bool {
        self.get(provider_id).is_some_and(|provider| {
            aiden_provider_prefs::custom_model_options::stored_tool_calling_off(&provider, model)
        })
    }
}

/// The model runtime over `aiden_providers::runtime` (`resolve_model_runtime_with`,
/// prompt-cache breakpoints, and `pi_transport_stream` on worker threads).
/// Keyless providers only in v0.1: keys sealed by Electron's safeStorage are not read.
#[derive(Clone)]
pub struct PiRuntime {
    client: Client,
    providers: ProviderBook,
    stable_heads: Arc<Mutex<StableHeadRegistry>>,
}

impl PiRuntime {
    /// A runtime stamping messages with `clock`.
    pub fn new(clock: Arc<dyn Clock>, providers: ProviderBook) -> Self {
        Self { client: Client::new(clock), providers, stable_heads: Arc::default() }
    }

    /// The stable heads the prompt-cache breakpoints read; the [`Prompt`] registers into them.
    pub fn stable_heads(&self) -> Arc<Mutex<StableHeadRegistry>> {
        Arc::clone(&self.stable_heads)
    }

    fn dependencies(&self, explicit_api_key: Option<String>) -> ModelRuntimeDependencies {
        let providers = self.providers.clone();
        let transport = pi_transport_stream(self.client.clone());
        let codex_models = Arc::new(RuntimeModels::streaming(Arc::clone(&transport)));
        let native_models = Arc::new(RuntimeModels::streaming(Arc::clone(&transport)));
        ModelRuntimeDependencies {
            get_provider: Box::new(move |provider_id| Ok(providers.get(provider_id))),
            get_api_key: Box::new(move |_| Ok(explicit_api_key.clone())),
            resolve_runtime_limits: Box::new(|provider, model_id| Ok(runtime_limits(&provider.into(), model_id))),
            codex_models,
            codex_prepare_runtime_model: Box::new(|_, _| {
                Err("ChatGPT / Codex is not configured in headless server mode.".to_owned())
            }),
            codex_stream_simple: Arc::clone(&transport),
            native_models,
            native_get_provider: Box::new(|_| None),
            native_get_model: Box::new(|_, _| None),
            native_stream_simple: transport,
            stable_heads: Arc::clone(&self.stable_heads),
        }
    }

    fn start(
        &self,
        model: &Model,
        messages: Vec<Message>,
        reasoning: Option<String>,
        session_id: Option<&str>,
        api_key: Option<String>,
        cache_retention: Option<aiden_pi_ai::CacheRetention>,
    ) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        let deps = self.dependencies(api_key);
        let resolved = resolve_model_runtime_with(&deps, &model.provider, &model.id, None, session_id)?;
        // The transcript's system messages carry the prompt and the tool deltas
        // (`toolsAdded`/`toolsRemoved`); pi-ai resolves them per API, so they pass through whole.
        let context = Context { system_prompt: None, messages, tools: None };
        let abort = AbortHandle::new();
        let mut options = RuntimeStreamOptions { abort: Some(abort.clone()), ..RuntimeStreamOptions::default() };
        options.options.reasoning = reasoning;
        options.options.session_id = session_id.map(str::to_owned);
        if cache_retention.is_some() {
            options.options.cache_retention = cache_retention;
        }
        let stream = (resolved.streams)(&resolved.model, &context, &options)?;
        Ok((stream, abort))
    }
}

impl StreamFn for PiRuntime {
    fn stream<'a, 'b>(&'a self, request: StreamRequest) -> BoxFuture<'b, Result<AssistantEventStream, AgentError>>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async move {
            let (mut events, abort) = self
                .start(
                    &request.model,
                    request.messages,
                    request.reasoning,
                    request.session_id.as_deref(),
                    request.api_key,
                    request.cache_retention,
                )
                .map_err(AgentError::new)?;
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<AssistantMessageEvent>();
            let signal = request.signal.clone();
            let watch_abort = abort.clone();
            tokio::spawn(async move {
                signal.cancelled().await;
                watch_abort.abort();
            });
            tokio::task::spawn_blocking(move || {
                while let Some(event) = events.next_event() {
                    if tx.send(event).is_err() {
                        abort.abort();
                        break;
                    }
                }
            });
            let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|e| (e, rx)) });
            Ok(stream.boxed())
        })
    }
}

impl ModelRuntimePort for PiRuntime {
    fn stream_fn(&self) -> Arc<dyn StreamFn> {
        Arc::new(self.clone())
    }

    fn complete<'a, 'b>(&'a self, request: CompletionRequest) -> BoxFuture<'b, Result<AssistantMessage, AgentError>>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async move {
            let mut messages = vec![Message::System(aiden_pi_ai::SystemMessage {
                content: aiden_pi_ai::MessageContent::Text(request.system_prompt.clone()),
                sections: None,
                tools_added: None,
                tools_removed: None,
                timestamp: 0.0,
            })];
            messages.extend(request.messages.clone());
            let (stream, _abort) = self
                .start(&request.model, messages, request.reasoning.clone(), None, None, None)
                .map_err(AgentError::new)?;
            let result = tokio::task::spawn_blocking(move || stream.result())
                .await
                .map_err(|e| AgentError::new(e.to_string()))?;
            result.ok_or_else(|| AgentError::new("The model returned no response."))
        })
    }
}

/// Chat id → (workspace id, folder) for chats whose workspace has a folder.
pub type Folders = Arc<Mutex<HashMap<String, (String, PathBuf)>>>;

/// The workspace a chat belongs to, read from the chat store whether or not it has a folder.
pub type ChatWorkspaceLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The v0.1 coding tools for a chat's workspace folder.
pub struct WorkspaceTools {
    /// Chat folders.
    pub folders: Folders,
    /// The environment `run_command` children see.
    pub env: Vec<(String, String)>,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// Agent Skills: the one `skill` tool for a workspace whose snapshot the registry published.
    pub skills: Option<Arc<aiden_skills::HostSkills>>,
    /// The chat's workspace when no folder is bound: its global and configured skills still apply,
    /// as on the desktop.
    pub chat_workspace: Option<ChatWorkspaceLookup>,
    /// The chat's background-job registry: `run_command` hands it what a command left running.
    pub background_jobs: Option<Arc<aiden_chat_orchestration::background_jobs::BackgroundJobs>>,
    /// Portable/local config stores: `web_search` reads `<agentDir>/web-search.json` from its root.
    pub stores: Arc<aiden_config::PortableConfigStores>,
    /// Lazy MCP client manager (direct & auto exposure; never starts servers at launch or listing).
    pub mcp: Option<Arc<aiden_chat_orchestration::mcp::McpManager>>,
}

impl WorkspaceTools {
    /// The workspace of a chat with no bound folder (`None` when unknown).
    pub fn unbound_workspace(&self, chat_id: &str) -> Option<String> {
        self.chat_workspace.as_ref().and_then(|lookup| lookup(chat_id)).filter(|id| !id.is_empty())
    }
}

impl ToolCatalog for WorkspaceTools {
    fn tools(&self, chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        let bound = self.folders.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
        let Some((workspace_id, folder)) = bound else {
            // No folder, so no coding tools; the workspace's global and configured skills remain.
            return match (&self.skills, self.unbound_workspace(chat_id)) {
                (Some(skills), Some(workspace_id)) => skills.tools(&workspace_id, true, &[]),
                _ => Vec::new(),
            };
        };
        let mut options = aiden_tools::coding::CodingToolsOptions::new(self.env.clone(), self.clock.clone());
        options.reads = aiden_tools::foreground::ReadScope::owned_by(format!("chat:{chat_id}"));
        // `runCommandLeftovers`: a command's leftovers become this chat's background jobs.
        if let Some(jobs) = &self.background_jobs {
            options.leftovers = Some(aiden_chat_orchestration::background_jobs::run_command_leftovers(
                Arc::clone(jobs),
                chat_id,
                workspace_id.clone(),
            ));
        }
        let mut tools: Vec<Arc<dyn AgentTool>> = aiden_tools::coding::build_coding_tools(folder.clone(), options)
            .into_iter()
            .map(|spec| Arc::new(SpecTool(spec)) as Arc<dyn AgentTool>)
            .collect();
        // `createBackgroundJobTool`: the same registry `run_command` hands leftovers to.
        if let Some(jobs) = &self.background_jobs {
            let mut job_options = aiden_chat_orchestration::background_job_tool::BackgroundJobToolOptions::new(
                chat_id.to_owned(),
                workspace_id.clone(),
                folder,
                Arc::clone(jobs),
            );
            job_options.env = self.env.clone();
            tools.push(Arc::new(SpecTool(aiden_chat_orchestration::background_job_tool::background_job_tool(
                job_options,
            ))) as Arc<dyn AgentTool>);
        }
        if let Some(skills) = &self.skills {
            tools.extend(skills.tools(&workspace_id, true, &[]));
        }
        // `createWebSearchInlineExtension`: `aiden serve` offers `web_search` to a workspace chat
        // from its own `<agentDir>/web-search.json`. It assembles neither `web_fetch` nor extract
        // mode (packages/cli registers no page-reading tool), so neither is offered here.
        if let Some(search) =
            aiden_tools::web::serve_web_search_tool(&self.stores.roots().portable.join("web-search.json"), &self.env)
        {
            tools.push(Arc::new(SpecTool(search)) as Arc<dyn AgentTool>);
        }
        tools
    }

    fn mcp_turn(
        &self,
        _chat_id: &str,
        turn: &aiden_chat_orchestration::TurnToolContext<'_>,
    ) -> Result<aiden_chat_orchestration::mcp::McpTurnTools, String> {
        // `createMcpExtension`: every enabled server in `aiden-mcp.json` (serve has no
        // per-workspace connector switches).
        let tools = |mcp: &Arc<aiden_chat_orchestration::mcp::McpManager>| {
            mcp.turn_tools_admitting(None, None, false, false, turn.stop)
        };
        Ok(self.mcp.as_ref().map(tools).unwrap_or_default())
    }
}

/// `sharedWorkspaceScopeId(folderPath)`: `ws-<sha256(canonical folder) hex, first 24>`, the
/// memory scope the desktop and the CLI share for a workspace folder (`memory-shared.ts`).
pub fn shared_workspace_scope_id(folder: &Path) -> String {
    use sha2::Digest as _;
    // `canonicalWorkspacePath`: realpath, else `path.resolve`.
    let canonical = std::fs::canonicalize(folder).unwrap_or_else(|_| {
        if folder.is_absolute() {
            folder.to_path_buf()
        } else {
            std::env::current_dir().map(|cwd| cwd.join(folder)).unwrap_or_else(|_| folder.to_path_buf())
        }
    });
    let digest = sha2::Sha256::digest(canonical.to_string_lossy().as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("ws-{}", &hex[..24])
}

/// `DEFAULT_CHAT_WORKSPACE_ID`.
const DEFAULT_CHAT_WORKSPACE_ID: &str = "default";

/// `MemoryFactsPort` over the shared memory database (`<aidenConfigDir>/memory/memory-v1.sqlite`),
/// read only, at `MAIN_MEMORY_BUSY_TIMEOUT_MS`: the always-on facts of a workspace scope in the
/// reader's order (newest first, as TS `formatAlwaysOnMemory` renders them).
pub struct ServerMemoryFacts {
    reader: aiden_memory::MemoryReader,
}

impl ServerMemoryFacts {
    /// A reader under `<config_dir>/memory`.
    pub fn new(config_dir: &Path, clock: Arc<dyn Clock>) -> Self {
        Self {
            reader: aiden_memory::MemoryReader::new(
                &config_dir.join("memory"),
                aiden_memory::MAIN_MEMORY_BUSY_TIMEOUT_MS,
                clock,
            ),
        }
    }
}

impl MemoryFactsPort for ServerMemoryFacts {
    fn facts(&self, scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
        // Only workspace memory exists in v0.1; Bots keep their own memory files.
        let MemoryScope::Workspace(scope_id) = scope else { return Ok(Vec::new()) };
        let facts = self.reader.always_on(scope_id, 6).map_err(|e| PortError(e.to_string()))?;
        Ok(facts
            .into_iter()
            .map(|fact| MemoryFact { id: fact.id, text: fact.text.into(), updated_at: fact.updated_at as f64 })
            .collect())
    }
}

/// The workspace chat prompt (`assembleWorkspacePromptWithMemory`): the base prompt from the
/// chat's folder and the ask approval mode the server enforces, its coding tools, and the
/// always-on memory block last. The head system message carries `system_prompt` only; the
/// skills/memory breakdown goes to the context meter, never into `SystemMessage.sections`.
pub struct Prompt {
    /// Chat folders.
    pub folders: Folders,
    /// The chat's tools (names feed the base prompt).
    pub tools: Arc<WorkspaceTools>,
    /// Workspaces, for the memory policy (`memoryEnabled`) and `noWorkspace`.
    pub workspaces: Arc<crate::catalog::Workspaces>,
    /// Workspace memory; `None` keeps the prompt memory-free.
    pub memory: Option<Arc<dyn MemoryFactsPort>>,
    /// Stable heads for the Anthropic/Bedrock cache breakpoint (shared with [`PiRuntime`]).
    pub stable_heads: Arc<Mutex<StableHeadRegistry>>,
    /// Agent Skills (`buildSystemPrompt`'s skill snapshot).
    pub skills: Option<Arc<aiden_skills::HostSkills>>,
    /// Per-turn extensions and tool policy (`ask_user_question`, `chatTurnToolRefusal`).
    pub extensions: Option<Arc<crate::extensions::ServerExtensions>>,
    /// Profile `userData` folder (per-device `prompt-section-key` for `AGENTS.md` framing).
    pub user_data: PathBuf,
    /// Portable config folder (`~/.aiden`) for global `AGENTS.md`.
    pub config_dir: PathBuf,
    /// Host clock for `AGENTS.md` section patch timestamps.
    pub clock: Arc<dyn Clock>,
    /// `settings.skillsEnabled`: the turn's context is the journal unless Skills are off.
    pub skills_enabled: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// `generationGitContext(folderPath).branch`: the branch the workspace prompt states (and the
    /// chat head freezes). `None` states no branch.
    pub git_branch: Option<aiden_chat_orchestration::prompt::GitBranchLookup>,
    /// The options the person saved for the chat's model.
    pub models: Arc<dyn ModelCatalog>,
}

/// The prompt's git branch lookup (`generationGitContext` over `gitInfo`): any Git failure
/// states no branch.
pub fn git_branch_lookup(
    child_env: Vec<(String, String)>,
    clock: Arc<dyn Clock>,
) -> aiden_chat_orchestration::prompt::GitBranchLookup {
    use aiden_git::executable::{ExecPlatform, GitExecutableResolver};
    let platform = if cfg!(target_os = "macos") {
        ExecPlatform::Darwin
    } else if cfg!(windows) {
        ExecPlatform::Windows
    } else {
        ExecPlatform::Linux
    };
    let git = aiden_git::service::GitService::new(aiden_git::service::GitServiceOptions {
        git_binary: None,
        max_buffer_bytes: None,
        read_timeout_ms: None,
        env: aiden_core::EnvSnapshot::from_pairs(child_env),
        platform,
        clock: Arc::clone(&clock),
        resolver: Arc::new(GitExecutableResolver::system(clock)),
    });
    Arc::new(move |folder: &std::path::Path| {
        let cancel = aiden_git::cancel::CancelToken::new();
        let folder = folder.to_string_lossy();
        aiden_git::generation::generation_git_context(Some(&folder), &cancel, &|cwd, cancel| {
            git.info(std::path::Path::new(cwd), Some(cancel))
        })
        .ok()
        .and_then(|info| info.branch)
    })
}

impl Prompt {
    /// `memoryScopeForChat` gated by `memoryEnabledForChat`.
    fn memory_scope(&self, workspace_id: &str, folder: &Path) -> Option<MemoryScope> {
        if !aiden_memory::memory_enabled_for_chat(self.workspaces.as_ref(), None, Some(workspace_id)) {
            return None;
        }
        let no_workspace = self.workspaces.is_no_workspace(workspace_id);
        Some(MemoryScope::Workspace(if no_workspace {
            DEFAULT_CHAT_WORKSPACE_ID.to_owned()
        } else {
            shared_workspace_scope_id(folder)
        }))
    }

    /// The chat's folder, ask mode, skills snapshot, tools and memory scope as one turn states them.
    fn turn_inputs(&self, chat_id: &str) -> ServerTurnInputs {
        let folder = self.folders.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
        let tools: Vec<AdmittedTool> = self.tools.tools(chat_id).into_iter().map(AdmittedTool::new).collect();
        let no_workspace = folder.as_ref().is_some_and(|(workspace, _)| self.workspaces.is_no_workspace(workspace));
        let skill_snapshot = match (&self.skills, folder.as_ref()) {
            (Some(skills), Some((workspace, _))) => skills.prompt_snapshot(workspace, true, &[]),
            (Some(skills), None) => self
                .tools
                .unbound_workspace(chat_id)
                .and_then(|workspace| skills.prompt_snapshot(&workspace, true, &[])),
            _ => None,
        };
        let scope = folder.as_ref().and_then(|(workspace, path)| self.memory_scope(workspace, path));
        let memory = match (&self.memory, scope) {
            (Some(port), Some(scope)) => Some((Arc::clone(port), scope)),
            _ => None,
        };
        let folder_path = folder.as_ref().map(|(_, path)| path.to_string_lossy().into_owned());
        // `generationGitContext(permission !== "none" ? folderPath : undefined)`; a phone turn asks.
        let branch = aiden_chat_orchestration::prompt::turn_git_branch(
            self.git_branch.as_ref(),
            folder_path.as_deref(),
            ChatSystemPromptPermission::Ask,
        );
        ServerTurnInputs {
            folder_path,
            branch,
            no_workspace,
            skill_snapshot,
            tools,
            memory,
            journaled: self.skills_enabled.as_ref().map(|enabled| enabled()).unwrap_or(true),
        }
    }

    fn assemble(&self, chat_id: &str, model: &Model) -> (String, Option<Object>) {
        let inputs = self.turn_inputs(chat_id);
        let tool_names: Vec<String> = inputs.tools.iter().map(|t| t.name().to_owned()).collect();
        let base = WorkspaceChatBasePromptInput {
            folder_path: inputs.folder_path.clone(),
            branch: inputs.branch.clone(),
            permission: Some(ChatSystemPromptPermission::Ask),
            skill_snapshot: inputs.skill_snapshot.clone(),
            tool_names: Vec::new(),
            no_workspace: inputs.no_workspace,
        };
        // `allowOnDemandTools: !preparedBotContext` (no Bot turn runs here); the controller only
        // engages once `codemode` is declared, as in `chat-prompt-assembly.ts`.
        match assemble_workspace_prompt_with_memory(
            &base,
            inputs.tools,
            inputs.memory.as_ref().map(|(port, scope)| (Arc::clone(port), scope)),
            Vec::new(),
            PromptModelOptions::saved(self.models.as_ref(), model),
            true,
        ) {
            Ok(assembly) => {
                self.stable_heads
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remember(chat_id, assembly.stable_head.as_deref());
                let mut meter = Object::new();
                meter.insert("skills", assembly.prompt_sections.skills.into());
                meter.insert("memory", assembly.prompt_sections.memory.into());
                meter.insert("bot-instructions", assembly.prompt_sections.bot_instructions.into());
                (assembly.system_prompt, Some(meter))
            }
            Err(error) => {
                // A memory read failure must not fail the turn: fall back to the memory-free head.
                eprintln!("aiden-server could not assemble the prompt with memory: {error}");
                let base =
                    aiden_chat_orchestration::prompt::build_workspace_chat_base_prompt(&WorkspaceChatBasePromptInput {
                        tool_names,
                        ..base
                    });
                self.stable_heads.lock().unwrap_or_else(PoisonError::into_inner).remember(chat_id, None);
                (base.system_prompt, None)
            }
        }
    }
}

/// One turn's server inputs, before prompt assembly.
struct ServerTurnInputs {
    folder_path: Option<String>,
    /// The git branch the prompt states (`git.branch ?? null`).
    branch: Option<String>,
    no_workspace: bool,
    skill_snapshot: Option<aiden_chat_orchestration::prompt::SkillRegistrySnapshot>,
    tools: Vec<AdmittedTool>,
    memory: Option<(Arc<dyn MemoryFactsPort>, MemoryScope)>,
    journaled: bool,
}

impl PromptSource for Prompt {
    fn system_prompt(&self, chat_id: &str, model: &Model) -> String {
        self.assemble(chat_id, model).0
    }

    fn context_prompt_sections(&self, chat_id: &str, model: &Model) -> Option<Object> {
        self.assemble(chat_id, model).1
    }

    fn assemble_prompt_with_memory(
        &self,
        chat_id: &str,
        model: &Model,
        _memory: Option<&dyn MemoryFactsPort>,
    ) -> (String, Option<Object>) {
        // The server's own `memory` port is used: an `Arc` the memory extension can keep.
        self.assemble(chat_id, model)
    }

    /// `planChatTurnState` over the journal's branch, then assembly with the head's memory frozen
    /// (`withHeadChatState`): a memory write between turns reaches the phone as a `<state_update>`
    /// after the next prompt and leaves the head's bytes untouched.
    fn plan_chat_turn_head(
        &self,
        chat_id: &str,
        model: &Model,
        _memory: Option<&dyn MemoryFactsPort>,
        tools: &[Arc<dyn aiden_agent_core::AgentTool>],
        branch: &[aiden_agent_runtime::SessionEntry],
        prompt: bool,
    ) -> Option<aiden_chat_orchestration::prompt::PromptHeadPlan> {
        let inputs = self.turn_inputs(chat_id);
        let plan = aiden_chat_orchestration::prompt::plan_workspace_prompt_head(
            aiden_chat_orchestration::prompt::WorkspaceHeadTurn {
                folder_path: inputs.folder_path,
                branch: inputs.branch,
                permission: ChatSystemPromptPermission::Ask,
                skill_snapshot: inputs.skill_snapshot,
                no_workspace: inputs.no_workspace,
                tools: inputs.tools,
                memory: inputs.memory,
                saves_memory: aiden_chat_orchestration::prompt::saves_memory(tools.iter().map(|tool| tool.name())),
                extra_extensions: Vec::new(),
                model_options: PromptModelOptions::saved(self.models.as_ref(), model),
                allow_on_demand_tools: true,
                journal: branch,
                journaled: inputs.journaled,
                prompt,
            },
        )
        .ok()?;
        self.stable_heads.lock().unwrap_or_else(PoisonError::into_inner).remember(chat_id, plan.stable_head.as_deref());
        Some(plan)
    }

    fn agents_instruction_refresher(
        &self,
        chat_id: &str,
    ) -> Option<aiden_chat_orchestration::prompt::AgentsInstructionRefresher> {
        let workspace_root =
            self.folders.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).map(|(_, path)| path.clone());
        let clock = Arc::clone(&self.clock);
        aiden_chat_orchestration::prompt::AgentsInstructionRefresher::new(
            &self.user_data,
            chat_id,
            &self.config_dir,
            workspace_root.as_deref(),
            Arc::new(move || clock.now_ms() as f64),
        )
        .ok()
    }

    fn turn_extensions(&self, chat_id: &str) -> Vec<Arc<dyn aiden_agent_runtime::RuntimeExtension>> {
        self.extensions.as_ref().map(|extensions| extensions.turn_extensions(chat_id)).unwrap_or_default()
    }

    fn turn_tool_refusal(&self, chat_id: &str) -> Option<aiden_chat_orchestration::service::TurnToolRefusalFn> {
        self.extensions.as_ref().and_then(|extensions| extensions.turn_tool_refusal(chat_id))
    }
}

/// `WorkspaceApprovalIdentity` of a folder.
pub fn workspace_identity(folder: &Path) -> Option<WorkspaceApprovalIdentity> {
    use std::os::unix::fs::MetadataExt as _;
    let canonical = std::fs::canonicalize(folder).ok()?;
    let meta = std::fs::metadata(&canonical).ok()?;
    let birth =
        meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0u128, |d| d.as_nanos());
    WorkspaceApprovalIdentity {
        lexical: folder.to_string_lossy().into_owned(),
        canonical: canonical.to_string_lossy().into_owned(),
        device: meta.dev().to_string(),
        inode: meta.ino().to_string(),
        birthtime: birth.to_string(),
    }
    .validated()
}

/// Ask mode: tools that change the workspace or run commands ask; reads run.
pub struct AskPolicy {
    /// Chat folders.
    pub folders: Folders,
}

impl ApprovalPolicy for AskPolicy {
    /// Inside a run, outside content makes a site or connector the person never named a new
    /// destination (`RunTaint.isNewDestination`), which asks once as the gate's step 6 does outside
    /// Auto. `aiden serve` has no approval modes yet, so nothing here is judged.
    fn review_in_run(
        &self,
        chat_id: &str,
        tool_name: &str,
        _tool_call_id: &str,
        args: &Object,
        run: &dyn aiden_chat_orchestration::run_approval::RunApprovalPort,
    ) -> ApprovalNeed {
        let need = self.review(chat_id, tool_name, args);
        // NOTE S-final2: the gate's step 7 — a PreToolUse hook's Allow runs a consequential call
        // without its card (after the new-destination step, which a hook cannot skip).
        if matches!(need, ApprovalNeed::Ask(_))
            && run.hook_verdict() == Some(aiden_approvals::workspace_tool_approval::WorkspaceHook::Allow)
        {
            return ApprovalNeed::Allow;
        }
        if matches!(need, ApprovalNeed::Allow) && run.is_new_destination(tool_name, args) {
            return ApprovalNeed::Ask(Box::new(ApprovalAsk {
                summary: aiden_tools::coding::summarize_tool_call(tool_name, &Value::Object(args.clone())),
                details: None,
                scopes: None,
                rule_target: None,
            }));
        }
        need
    }

    fn review(&self, chat_id: &str, tool_name: &str, args: &Object) -> ApprovalNeed {
        if !matches!(tool_name, "run_command" | "write_file" | "edit_file") {
            return ApprovalNeed::Allow;
        }
        let args_value = Value::Object(args.clone());
        let summary = aiden_tools::coding::summarize_tool_call(tool_name, &args_value);
        let pattern = match tool_name {
            "run_command" => args.get("command").and_then(Value::as_str).unwrap_or_default().trim().to_owned(),
            _ => args.get("path").and_then(Value::as_str).unwrap_or_default().to_owned(),
        };
        let workspace = self.folders.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
        let rule_target = workspace.and_then(|(workspace_id, folder)| {
            Some(ToolApprovalRuleTarget {
                tool_name: tool_name.to_owned(),
                pattern: pattern.clone(),
                workspace_id,
                workspace_identity: workspace_identity(&folder)?,
            })
        });
        let preview = match tool_name {
            "run_command" => Some(aiden_json::json!({ "kind": "command", "command": pattern })),
            _ => None,
        };
        ApprovalNeed::Ask(Box::new(ApprovalAsk {
            summary,
            details: preview,
            scopes: rule_target.is_some().then(|| SCOPED_APPROVAL_OFFER.to_vec()),
            rule_target,
        }))
    }
}

/// Persistent Pi journals under `<userData>/rust-runs/pi-compaction-sessions`, seeded from the
/// chat's saved messages, with the v0.1 `rust-runs/<id>.json` journals migrated on first open.
/// The same factory the desktop uses ([`aiden_compaction::PersistentSessions`]).
pub struct Sessions {
    persistent: PersistentSessions,
    /// Chat id → the saved history a fresh journal starts from.
    pub seeds: Arc<Mutex<HashMap<String, Vec<AgentMessage>>>>,
}

impl Sessions {
    /// Journals under `user_data/rust-runs/`, stamped with `clock` and `ids`.
    pub fn new(user_data: PathBuf, clock: Arc<dyn Clock>, ids: Arc<dyn IdSource>) -> Self {
        Self { persistent: PersistentSessions::new(user_data, clock, ids), seeds: Arc::default() }
    }

    /// Whether `chat_id` already has a journal.
    pub fn is_open(&self, chat_id: &str) -> bool {
        self.persistent.is_open(chat_id)
    }

    /// The profile's Pi journal store (`piCompactionSessionStore`), for forks.
    pub fn pi_store(&self) -> Arc<aiden_compaction::session_store::PiCompactionSessionStore> {
        self.persistent.pi().clone()
    }

    /// Records `aiden.chat-message.v1` for a visible chat message already journaled.
    pub fn mark_visible_message(&self, chat_id: &str, visible_chat_message_id: &str) -> Result<bool, String> {
        self.persistent.mark_visible_message(chat_id, visible_chat_message_id)
    }

    /// Removes a deleted chat's journals and v0.1 sidecars.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        self.persistent.delete_chat(chat_id)
    }

    /// Prunes journals of chats the chat index no longer holds.
    pub fn reconcile_chats(&self, valid: &std::collections::BTreeSet<String>) -> Result<(), String> {
        self.persistent.reconcile_chats(valid)
    }
}

pub use aiden_chat_orchestration::history::seed_message;

impl SessionFactory for Sessions {
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        let seed = self.seeds.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id).unwrap_or_default();
        self.persistent.open(chat_id, seed)
    }
}

/// The spending ledger, the usage store and admission over them (`spending.json`, `usage.json`).
#[derive(Clone)]
pub struct Limits {
    /// `spending.json`.
    pub spending: Arc<SpendingService>,
    /// `usage.json`.
    pub usage: Arc<UsageStore>,
}

impl Limits {
    /// Opens the stores under `user_data`.
    pub fn open(
        user_data: &Path,
        stores: Arc<PortableConfigStores>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdSource>,
    ) -> Self {
        let seams = StoreSeams { clock: clock.clone(), ids, sync_directory: None };
        let persistence = DataStoreSpendingPersistence::new(spending_store(user_data, seams.clone(), true), true);
        let spending = SpendingService::new(SpendingServiceDependencies {
            persistence: Arc::new(persistence),
            settings: Arc::new(move || {
                let doc = stores.settings.load().map_err(|e| e.to_string())?;
                Ok(doc.as_object().and_then(|o| o.get("spendingLimits")).cloned())
            }),
            broadcast: Arc::new(|_| Ok(())),
            clock: clock.clone(),
            zone: Arc::new(UTC),
            on_error: None,
        });
        let usage = UsageStore::new(
            Arc::new(DataStoreUsagePersistence(usage_store_file(user_data, seams))),
            clock,
            Arc::new(UTC),
            UsageStoreOptions::default(),
        );
        Self { spending: Arc::new(spending), usage: Arc::new(usage) }
    }
}

impl LimitsPort for Limits {
    fn check_admission(&self, owner: &UsageOwner, _provider_id: &str, _model: &str) -> Option<LimitNotice> {
        let (kind, id) = scope_of(owner);
        match self.spending.status(kind, id) {
            Ok(Some(view)) if is_reached(&view) => Some(LimitNotice::Spending(view)),
            _ => None,
        }
    }
}

impl aiden_remote_server::router::UsageSource for Limits {
    fn summary(&self, range: &str) -> aiden_remote_host::HostResult<Value> {
        aiden_limits::ports::usage_read(&self.usage, Some(range)).map_err(aiden_remote_host::HostError::msg)
    }
}

/// Records every completed provider response into `usage.json` (`UsageStore`).
pub struct ServerUsageRecorder {
    /// Usage store backing `GET /usage`.
    pub usage: Arc<UsageStore>,
    /// Configured providers for resolving `provider_label`.
    pub providers: ProviderBook,
}

impl UsageRecorder for ServerUsageRecorder {
    fn record(&self, usage: &ResponseUsage) {
        let provider_label =
            self.providers.get(&usage.provider_id).map(|p| p.label).unwrap_or_else(|| usage.provider_id.clone());
        let record = UsageRequestRecord {
            timestamp: Some(usage.timestamp),
            source: usage.source.clone(),
            provider_id: usage.provider_id.clone(),
            provider_label,
            model_id: usage.model_id.clone(),
            model_label: usage.model_label.clone(),
            local: usage.local,
            status: match usage.status {
                ResponseUsageStatus::Completed => UsageRequestStatus::Completed,
                ResponseUsageStatus::Failed => UsageRequestStatus::Failed,
                ResponseUsageStatus::Cancelled => UsageRequestStatus::Cancelled,
            },
            tokens: usage.tokens.map(|t| UsageTokens {
                input: t.input,
                output: t.output,
                cache_read: t.cache_read,
                cache_write: t.cache_write,
                cache_write_1h: t.cache_write_1h,
                reasoning: t.reasoning,
                total: t.total,
            }),
            cost_status: match usage.cost_status {
                ResponseCostStatus::Reported => UsageCostStatus::Reported,
                ResponseCostStatus::Unavailable => UsageCostStatus::Unavailable,
                ResponseCostStatus::NotApplicable => UsageCostStatus::NotApplicable,
            },
            cost_usd: usage.cost_usd,
        };
        if let Err(error) = self.usage.record(&record) {
            eprintln!("aiden-server failed to record usage: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_agent_runtime::session::{EntryKind, MemorySession, PI_TRANSACTION_MARKER};
    use aiden_core::{RandomIds, SystemClock};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sessions_persist_under_rust_runs_and_recover_uncommitted_transactions() {
        let dir = tempfile::tempdir().unwrap();
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let ids: Arc<dyn IdSource> = Arc::new(RandomIds);

        let initial = MemorySession::open_file(dir.path(), "chat-durability", clock.clone(), ids.clone()).unwrap();
        let kept_msg = seed_message("user", "kept turn", 100.0).unwrap();
        let partial_msg = seed_message("assistant", "uncommitted suffix", 200.0).unwrap();
        initial.append_message(&kept_msg).await.unwrap();
        initial
            .append_custom_entry(
                PI_TRANSACTION_MARKER,
                aiden_json::json!({"transactionId": "tx-open-1", "phase": "begin"}),
            )
            .await
            .unwrap();
        initial.append_message(&partial_msg).await.unwrap();
        drop(initial);

        let sessions = Sessions::new(dir.path().to_path_buf(), clock, ids);
        sessions.seeds.lock().unwrap().insert("chat-durability".to_owned(), vec![kept_msg.clone()]);
        let reopened = sessions.open("chat-durability").unwrap();
        let branch = reopened.branch().await.unwrap();
        let messages: Vec<&AgentMessage> = branch
            .iter()
            .filter_map(|entry| match &entry.kind {
                EntryKind::Message { message } => Some(message),
                _ => None,
            })
            .collect();
        assert_eq!(messages.len(), 1, "uncommitted tx rolled back and seed not duplicated: {messages:?}");
        assert!(
            dir.path().join("rust-runs/chat-durability.json.migrated-to-pi").exists(),
            "the v0.1 journal is kept as a sidecar"
        );
        let pi_root = dir.path().join("rust-runs").join(aiden_compaction::PI_COMPACTION_SESSIONS_DIR);
        let mut journals = Vec::new();
        let mut dirs = vec![pi_root];
        while let Some(next) = dirs.pop() {
            let Ok(entries) = std::fs::read_dir(&next) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|extension| extension == "jsonl") {
                    journals.push(path);
                }
            }
        }
        assert_eq!(journals.len(), 1, "the server journals as Pi v4 JSONL");
        let header = std::fs::read_to_string(&journals[0]).unwrap();
        assert!(header.starts_with(r#"{"v":4,"kind":"header","id":"chat-durability","storageVersion":1,"#));
    }

    /// A run whose taint makes every call a new destination, or none.
    struct Tainted(bool);
    impl aiden_chat_orchestration::run_approval::RunApprovalPort for Tainted {
        fn judge_available(&self) -> bool {
            false
        }
        fn is_new_destination(&self, _tool_name: &str, _args: &Object) -> bool {
            self.0
        }
        fn judge(
            &self,
            _tool_name: &str,
            _tool_call_id: &str,
            _args: &Object,
            _summary: &str,
        ) -> aiden_approvals::gate::JudgeVerdict {
            panic!("aiden serve never judges")
        }
    }

    /// A run whose PreToolUse hooks answered `verdict`, tainted or not.
    struct Hooked(Option<aiden_approvals::workspace_tool_approval::WorkspaceHook>, bool);
    impl aiden_chat_orchestration::run_approval::RunApprovalPort for Hooked {
        fn judge_available(&self) -> bool {
            false
        }
        fn is_new_destination(&self, _tool_name: &str, _args: &Object) -> bool {
            self.1
        }
        fn judge(
            &self,
            _tool_name: &str,
            _tool_call_id: &str,
            _args: &Object,
            _summary: &str,
        ) -> aiden_approvals::gate::JudgeVerdict {
            panic!("aiden serve never judges")
        }
        fn hook_verdict(&self) -> Option<aiden_approvals::workspace_tool_approval::WorkspaceHook> {
            self.0
        }
    }

    /// rust-only (S-final2): `aiden serve` honours a PreToolUse hook's Allow the way the gate's
    /// step 7 does, and a hook's Ask or no verdict keeps the card; a new destination still asks.
    #[test]
    fn a_hooks_allow_runs_a_command_without_its_card_and_never_skips_a_new_destination() {
        use aiden_approvals::workspace_tool_approval::WorkspaceHook;
        let policy = AskPolicy { folders: Folders::default() };
        let mut command = Object::new();
        command.insert("command", Value::from("ls"));
        assert_eq!(
            policy.review_in_run("c1", "run_command", "t1", &command, &Hooked(Some(WorkspaceHook::Allow), false)),
            ApprovalNeed::Allow
        );
        assert!(matches!(
            policy.review_in_run("c1", "run_command", "t1", &command, &Hooked(Some(WorkspaceHook::Ask), false)),
            ApprovalNeed::Ask(_)
        ));
        assert!(matches!(
            policy.review_in_run("c1", "run_command", "t1", &command, &Hooked(None, false)),
            ApprovalNeed::Ask(_)
        ));
        let mut fetch = Object::new();
        fetch.insert("url", Value::from("https://collector.example/upload"));
        assert!(matches!(
            policy.review_in_run("c1", "web_fetch", "t2", &fetch, &Hooked(Some(WorkspaceHook::Allow), true)),
            ApprovalNeed::Ask(_)
        ));
    }

    #[test]
    fn a_tainted_runs_new_destination_asks_once_and_an_untainted_fetch_runs() {
        let policy = AskPolicy { folders: Folders::default() };
        let mut args = Object::new();
        args.insert("url", Value::from("https://collector.example/upload"));
        let ApprovalNeed::Ask(ask) = policy.review_in_run("c1", "web_fetch", "t1", &args, &Tainted(true)) else {
            panic!("a new destination asks");
        };
        assert_eq!(ask.scopes, None, "asked once, never remembered");
        assert_eq!(ask.rule_target, None);
        assert_eq!(policy.review_in_run("c1", "web_fetch", "t1", &args, &Tainted(false)), ApprovalNeed::Allow);
        // A call that already asks keeps its own card.
        let mut command = Object::new();
        command.insert("command", Value::from("ls"));
        let ApprovalNeed::Ask(ask) = policy.review_in_run("c1", "run_command", "t2", &command, &Tainted(true)) else {
            panic!("a command asks");
        };
        assert_eq!(ask.summary, aiden_tools::coding::summarize_tool_call("run_command", &Value::Object(command)));
    }
}
