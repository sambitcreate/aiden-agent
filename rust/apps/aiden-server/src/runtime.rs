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
use aiden_agent_runtime::session::{MemorySession, recover_uncommitted_transaction};
use aiden_agent_runtime::{CompletionRequest, ModelRuntimePort, SessionPort};
use aiden_approvals::rules::{SCOPED_APPROVAL_OFFER, ToolApprovalRuleTarget, WorkspaceApprovalIdentity};
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::prompt::{
    AdmittedTool, ChatSystemPromptPermission, WorkspaceChatBasePromptInput, assemble_workspace_prompt_with_memory,
};
use aiden_chat_orchestration::{
    ApprovalAsk, ApprovalNeed, ApprovalPolicy, ModelCatalog, PromptSource, ResponseCostStatus, ResponseUsage,
    ResponseUsageStatus, SessionFactory, ToolCatalog, UsageRecorder,
};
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
use aiden_pi_ai::{
    API_ANTHROPIC_MESSAGES, API_OPENAI_COMPLETIONS, AbortHandle, AssistantMessage, AssistantMessageEvent, Context,
    Message, Model,
};
use aiden_provider_prefs::types::Provider;
pub use aiden_providers::generation_runtime::PI_AUTH_COMPATIBILITY_TOKEN;
use aiden_providers::runtime::{
    ModelRuntimeDependencies, RuntimeModels, RuntimeStreamOptions, conservative_limits, pi_transport_stream,
    resolve_model_runtime_with,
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

/// `buildModel(provider, modelId, CONSERVATIVE_RUNTIME_LIMITS)`.
pub fn build_model(provider: &Provider, model_id: &str) -> Model {
    if provider.is_builtin == Some(true)
        && let Some(model) = aiden_pi_ai::catalog::builtin_model(&provider.id, model_id)
    {
        return model;
    }
    let limits = aiden_providers::catalog::conservative_runtime_limits();
    Model {
        id: model_id.to_owned(),
        name: model_id.to_owned(),
        api: if provider.kind == "anthropic" { API_ANTHROPIC_MESSAGES } else { API_OPENAI_COMPLETIONS }.to_owned(),
        provider: provider.id.clone(),
        base_url: provider.base_url.clone(),
        reasoning: limits.reasoning,
        input: limits.input.iter().map(|s| (*s).to_owned()).collect(),
        context_window: limits.context_window,
        max_tokens: limits.max_tokens,
        ..Model::default()
    }
}

impl ModelCatalog for ProviderBook {
    fn resolve(&self, provider_id: &str, model: &str) -> Option<(Model, Deployment)> {
        let provider = self.get(provider_id)?;
        let deployment =
            if provider.deployment.as_deref() == Some("local") { Deployment::Local } else { Deployment::Hosted };
        Some((build_model(&provider, model), deployment))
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
            resolve_runtime_limits: Box::new(|_, _| Ok(conservative_limits())),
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
            let (stream, _abort) =
                self.start(&request.model, messages, request.reasoning.clone(), None, None).map_err(AgentError::new)?;
            let result = tokio::task::spawn_blocking(move || stream.result())
                .await
                .map_err(|e| AgentError::new(e.to_string()))?;
            result.ok_or_else(|| AgentError::new("The model returned no response."))
        })
    }
}

/// Chat id → (workspace id, folder) for chats whose workspace has a folder.
pub type Folders = Arc<Mutex<HashMap<String, (String, PathBuf)>>>;

/// The v0.1 coding tools for a chat's workspace folder.
pub struct WorkspaceTools {
    /// Chat folders.
    pub folders: Folders,
    /// The environment `run_command` children see.
    pub env: Vec<(String, String)>,
    /// Clock.
    pub clock: Arc<dyn Clock>,
}

impl ToolCatalog for WorkspaceTools {
    fn tools(&self, chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        let folder = self.folders.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).map(|(_, f)| f.clone());
        let Some(folder) = folder else { return Vec::new() };
        let options = aiden_tools::coding::CodingToolsOptions::new(self.env.clone(), self.clock.clone());
        aiden_tools::coding::build_coding_tools(folder, options)
            .into_iter()
            .map(|spec| Arc::new(SpecTool(spec)) as Arc<dyn AgentTool>)
            .collect()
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

    fn assemble(&self, chat_id: &str) -> (String, Option<Object>) {
        let folder = self.folders.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
        let tools: Vec<AdmittedTool> = self.tools.tools(chat_id).into_iter().map(AdmittedTool::new).collect();
        let tool_names: Vec<String> = tools.iter().map(|t| t.name().to_owned()).collect();
        let no_workspace = folder.as_ref().is_some_and(|(workspace, _)| self.workspaces.is_no_workspace(workspace));
        let base = WorkspaceChatBasePromptInput {
            folder_path: folder.as_ref().map(|(_, path)| path.to_string_lossy().into_owned()),
            branch: None,
            permission: Some(ChatSystemPromptPermission::Ask),
            skill_snapshot: None,
            tool_names: Vec::new(),
            no_workspace,
        };
        let scope = folder.as_ref().and_then(|(workspace, path)| self.memory_scope(workspace, path));
        let memory = match (&self.memory, &scope) {
            (Some(port), Some(scope)) => Some((Arc::clone(port), scope)),
            _ => None,
        };
        match assemble_workspace_prompt_with_memory(&base, tools, memory, Vec::new(), None, false) {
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

impl PromptSource for Prompt {
    fn system_prompt(&self, chat_id: &str, _model: &Model) -> String {
        self.assemble(chat_id).0
    }

    fn context_prompt_sections(&self, chat_id: &str, _model: &Model) -> Option<Object> {
        self.assemble(chat_id).1
    }

    fn assemble_prompt_with_memory(
        &self,
        chat_id: &str,
        _model: &Model,
        _memory: Option<&dyn MemoryFactsPort>,
    ) -> (String, Option<Object>) {
        // The server's own `memory` port is used: an `Arc` the memory extension can keep.
        self.assemble(chat_id)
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

/// Persistent `rust-runs/<id>.json` journals seeded from the chat's saved messages.
pub struct Sessions {
    open: Mutex<HashMap<String, Arc<MemorySession>>>,
    /// Chat id → the saved history a fresh journal starts from.
    pub seeds: Arc<Mutex<HashMap<String, Vec<AgentMessage>>>>,
    user_data: PathBuf,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
}

impl Sessions {
    /// Journals under `user_data/rust-runs/`, stamped with `clock` and `ids`.
    pub fn new(user_data: PathBuf, clock: Arc<dyn Clock>, ids: Arc<dyn IdSource>) -> Self {
        Self { open: Mutex::new(HashMap::new()), seeds: Arc::default(), user_data, clock, ids }
    }

    /// Whether `chat_id` already has a journal.
    pub fn is_open(&self, chat_id: &str) -> bool {
        self.open.lock().unwrap_or_else(PoisonError::into_inner).contains_key(chat_id)
    }
}

pub use aiden_chat_orchestration::history::seed_message;

impl SessionFactory for Sessions {
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = open.get(chat_id) {
            return Ok(session.clone());
        }
        let session = Arc::new(
            MemorySession::open_file(&self.user_data, chat_id, self.clock.clone(), self.ids.clone())
                .map_err(|e| e.to_string())?,
        );
        let seed = self.seeds.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id).unwrap_or_default();
        let handle = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
        let journal = session.clone();
        tokio::task::block_in_place(|| {
            handle.block_on(async move {
                recover_uncommitted_transaction(journal.as_ref()).await.map_err(|e| format!("{e:?}"))?;
                if !seed.is_empty() && journal.branch().await.map_err(|e| format!("{e:?}"))?.is_empty() {
                    for message in &seed {
                        journal.append_message(message).await.map_err(|e| format!("{e:?}"))?;
                    }
                }
                Ok::<(), String>(())
            })
        })?;
        open.insert(chat_id.to_owned(), session.clone());
        Ok(session)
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
    use aiden_agent_runtime::session::{EntryKind, PI_TRANSACTION_MARKER};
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
        assert!(dir.path().join("rust-runs/chat-durability.json").exists());
    }
}
