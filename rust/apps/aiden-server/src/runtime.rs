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
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_runtime::{CompletionRequest, ModelRuntimePort, SessionPort};
use aiden_approvals::rules::{SCOPED_APPROVAL_OFFER, ToolApprovalRuleTarget, WorkspaceApprovalIdentity};
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::{
    ApprovalAsk, ApprovalNeed, ApprovalPolicy, ModelCatalog, PromptSource, SessionFactory, ToolCatalog,
};
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_generation_core::contracts::{LimitNotice, LimitsPort, UsageOwner};
use aiden_json::{Object, Value};
use aiden_limits::persistence::{DataStoreSpendingPersistence, StoreSeams, spending_store};
use aiden_limits::ports::{DataStoreUsagePersistence, usage_store_file};
use aiden_limits::spending_service::{SpendingService, SpendingServiceDependencies, is_reached, scope_of};
use aiden_limits::usage_store::{UsageStore, UsageStoreOptions};
use aiden_limits::zone::UTC;
use aiden_pi_ai::transport::{Client, stream_simple};
use aiden_pi_ai::{
    API_ANTHROPIC_MESSAGES, API_OPENAI_COMPLETIONS, AbortHandle, AssistantMessage, AssistantMessageEvent, Context,
    Message, Model, SimpleStreamOptions,
};
use aiden_provider_prefs::types::Provider;
use futures_util::StreamExt as _;

/// `PI_AUTH_COMPATIBILITY_TOKEN`: what Pi receives for a keyless provider.
pub const PI_AUTH_COMPATIBILITY_TOKEN: &str = "aiden-local-no-auth";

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

/// The model runtime over `aiden-pi-ai`'s `streamSimple` (blocking HTTP on worker threads).
/// Keyless providers only in v0.1: keys sealed by Electron's safeStorage are not read.
#[derive(Clone)]
pub struct PiRuntime {
    client: Client,
    providers: ProviderBook,
}

impl PiRuntime {
    /// A runtime stamping messages with `clock`.
    pub fn new(clock: Arc<dyn Clock>, providers: ProviderBook) -> Self {
        Self { client: Client::new(clock), providers }
    }

    fn options(&self, model: &Model) -> SimpleStreamOptions {
        let mut options = SimpleStreamOptions::default();
        let keyless = self.providers.get(&model.provider).is_none_or(|p| !p.needs_key);
        if keyless {
            options.api_key = Some(PI_AUTH_COMPATIBILITY_TOKEN.to_owned());
            options.headers = if model.api == API_ANTHROPIC_MESSAGES {
                vec![("Authorization".to_owned(), None), ("x-api-key".to_owned(), None)]
            } else {
                vec![("Authorization".to_owned(), None)]
            };
        }
        options
    }

    fn start(
        &self,
        model: &Model,
        messages: Vec<Message>,
        reasoning: Option<String>,
    ) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        // The transcript's system messages carry the prompt and the tool deltas
        // (`toolsAdded`/`toolsRemoved`); pi-ai resolves them per API, so they pass through whole.
        let context = Context { system_prompt: None, messages, tools: None };
        let mut options = self.options(model);
        options.reasoning = reasoning;
        let abort = AbortHandle::new();
        let stream = stream_simple(&self.client, model, &context, &options, abort.clone())?;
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
            let (mut events, abort) =
                self.start(&request.model, request.messages, request.reasoning).map_err(AgentError::new)?;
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
                self.start(&request.model, messages, request.reasoning.clone()).map_err(AgentError::new)?;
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

/// The v0.1 system prompt.
pub struct Prompt;

impl PromptSource for Prompt {
    fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
        "You are Aiden, a helpful assistant on the person's computer.".to_owned()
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

/// In-memory journals seeded from the chat's saved messages.
pub struct Sessions {
    open: Mutex<HashMap<String, Arc<MemorySession>>>,
    /// Chat id → the saved history a fresh journal starts from.
    pub seeds: Arc<Mutex<HashMap<String, Vec<AgentMessage>>>>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
}

impl Sessions {
    /// Journals stamped with `clock` and `ids`.
    pub fn new(clock: Arc<dyn Clock>, ids: Arc<dyn IdSource>) -> Self {
        Self { open: Mutex::new(HashMap::new()), seeds: Arc::default(), clock, ids }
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
        let session = Arc::new(MemorySession::new(chat_id, self.clock.clone(), self.ids.clone()));
        let seed = self.seeds.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id).unwrap_or_default();
        if !seed.is_empty() {
            let handle = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
            let journal = session.clone();
            tokio::task::block_in_place(|| {
                handle.block_on(async move {
                    for message in &seed {
                        journal.append_message(message).await.map_err(|e| format!("{e:?}"))?;
                    }
                    Ok::<(), String>(())
                })
            })?;
        }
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
