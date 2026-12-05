//! The generation bridge: the ports `GenerationService` runs on (the model runtime over
//! `aiden-pi-ai`, the provider catalog, the v0.1 tools and approval policy, in-memory journals
//! seeded from chat history (D11: no Pi journals), the sink) and the event channel that carries
//! service events to the UI thread, which a Rune waker drains in `poll`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::{AgentError, AgentMessage, AgentTool, AssistantEventStream, SpecTool, StreamFn, StreamRequest};
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_runtime::{CompletionRequest, ModelRuntimePort, SessionPort};
use aiden_approvals::rules::{SCOPED_APPROVAL_OFFER, ToolApprovalRuleTarget, WorkspaceApprovalIdentity};
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::{
    ApprovalAsk, ApprovalNeed, ApprovalPolicy, GenerationSink, ModelCatalog, PromptSource, SessionFactory, ToolCatalog,
};
use aiden_core::Clock;
use aiden_generation_core::contracts::{AgentCommandError, GenerationEvent, StartReceipt};
use aiden_json::{Object, Value};
use aiden_pi_ai::transport::{Client, stream_simple};
use aiden_pi_ai::{
    API_ANTHROPIC_MESSAGES, API_OPENAI_COMPLETIONS, AbortHandle, AssistantMessage, AssistantMessageEvent, Context,
    Message, Model, SimpleStreamOptions,
};
use aiden_provider_prefs::types::Provider;
use futures_util::StreamExt as _;

use crate::providers::{ProviderReply, ProvidersRequestId};

/// `PI_AUTH_COMPATIBILITY_TOKEN`: what Pi receives for a keyless provider (the endpoint never
/// sees it; the Authorization header is suppressed).
pub const PI_AUTH_COMPATIBILITY_TOKEN: &str = "aiden-local-no-auth";

/// Wakes the UI thread; set once the event loop exists (`AppSpec::setup`).
#[derive(Clone, Default)]
pub struct WakeSlot(Arc<Mutex<Option<rune::Waker>>>);

impl WakeSlot {
    /// Installs the event loop's waker.
    pub fn set(&self, waker: rune::Waker) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }

    /// Wakes the event loop, if there is one.
    pub fn wake(&self) {
        let waker = self.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(wake) = waker {
            wake();
        }
    }
}

/// What background work hands the UI thread.
#[derive(Debug)]
pub enum UiEvent {
    /// A generation event.
    Generation(Box<GenerationEvent>),
    /// A `StartTurn` reply.
    Started { chat_id: String, result: Result<StartReceipt, AgentCommandError> },
    /// An `Approve` reply.
    Approved { approval_id: String, settled: bool },
    /// A Providers request finished.
    Providers { id: ProvidersRequestId, reply: Box<ProviderReply> },
}

/// The sending half: queues an event and wakes the UI thread.
#[derive(Clone)]
pub struct UiSender {
    tx: Sender<UiEvent>,
    wake: WakeSlot,
}

impl UiSender {
    /// A channel and its sender.
    pub fn channel(wake: WakeSlot) -> (Self, Receiver<UiEvent>) {
        let (tx, rx) = channel();
        (Self { tx, wake }, rx)
    }

    /// Queues `event` (dropped once the app is gone) and wakes the loop.
    pub fn send(&self, event: UiEvent) {
        if self.tx.send(event).is_ok() {
            self.wake.wake();
        }
    }
}

impl GenerationSink for UiSender {
    fn emit(&self, event: GenerationEvent) {
        self.send(UiEvent::Generation(Box::new(event)));
    }
}

/// The configured providers, shared with the service threads.
#[derive(Clone, Default)]
pub struct ProviderBook(Arc<Mutex<Vec<Provider>>>);

impl ProviderBook {
    /// Replaces the list.
    pub fn set(&self, providers: Vec<Provider>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = providers;
    }

    /// The provider `id`.
    pub fn get(&self, id: &str) -> Option<Provider> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|p| p.id == id).cloned()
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

/// Where a needs-key provider's key comes from (the secrets store in the app; a map in tests).
pub type KeySource = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The model runtime over `aiden-pi-ai`'s `streamSimple` (ureq on worker threads).
#[derive(Clone)]
pub struct PiRuntime {
    client: Client,
    providers: ProviderBook,
    keys: KeySource,
    redirect: Option<OriginRedirect>,
}

impl PiRuntime {
    /// A runtime stamping messages with `clock`.
    pub fn new(
        clock: Arc<dyn Clock>,
        providers: ProviderBook,
        keys: KeySource,
        redirect: Option<OriginRedirect>,
    ) -> Self {
        Self { client: Client::new(clock), providers, keys, redirect }
    }

    fn options(&self, model: &Model) -> SimpleStreamOptions {
        let provider = self.providers.get(&model.provider);
        let keyless = provider.as_ref().is_none_or(|p| !p.needs_key);
        let mut options = SimpleStreamOptions::default();
        if keyless {
            options.api_key = Some(PI_AUTH_COMPATIBILITY_TOKEN.to_owned());
            options.headers = if model.api == API_ANTHROPIC_MESSAGES {
                vec![("Authorization".to_owned(), None), ("x-api-key".to_owned(), None)]
            } else {
                vec![("Authorization".to_owned(), None)]
            };
        } else {
            options.api_key = (self.keys)(&model.provider);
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
        let mut model = model.clone();
        if let Some(redirect) = &self.redirect {
            model.base_url = redirect.apply(&model.base_url);
        }
        let stream = stream_simple(&self.client, &model, &context, &options, abort.clone())?;
        Ok((stream, abort))
    }
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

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
            std::thread::spawn(move || {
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

/// The v0.1 tools for a chat's workspace folder (coding tools; web and MCP come later).
pub struct WorkspaceTools {
    /// Chat id → workspace folder.
    pub folders: Arc<Mutex<HashMap<String, std::path::PathBuf>>>,
    /// The environment `run_command` children see (from the launch `EnvSnapshot`).
    pub env: Vec<(String, String)>,
    pub clock: Arc<dyn Clock>,
}

impl ToolCatalog for WorkspaceTools {
    fn tools(&self, chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        let folder = self.folders.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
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

/// `WorkspaceApprovalIdentity` of a folder: its resolved and real paths, device, inode and
/// birth time.
pub fn workspace_identity(folder: &std::path::Path) -> Option<WorkspaceApprovalIdentity> {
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
    /// Chat id → (workspace id, folder).
    pub workspaces: Arc<Mutex<HashMap<String, (String, std::path::PathBuf)>>>,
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
        let workspace = self.workspaces.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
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

/// In-memory journals seeded from the chat's saved messages (D11).
pub struct Sessions {
    open: Mutex<HashMap<String, Arc<MemorySession>>>,
    /// Chat id → the saved history a fresh journal starts from.
    pub seeds: Arc<Mutex<HashMap<String, Vec<AgentMessage>>>>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn aiden_core::IdSource>,
}

impl Sessions {
    /// Journals stamped with `clock` and `ids`.
    pub fn new(clock: Arc<dyn Clock>, ids: Arc<dyn aiden_core::IdSource>) -> Self {
        Self { open: Mutex::new(HashMap::new()), seeds: Arc::default(), clock, ids }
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

/// Sends requests for one loopback origin to another (the e2e fixture's
/// `AIDEN_E2E_LMSTUDIO_REDIRECT_ORIGIN`): the profile keeps the original URL while the requests
/// reach the test's fake provider. Only tests set one; the app never does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginRedirect {
    /// `http://127.0.0.1:1234`.
    pub from: String,
    /// The fake provider's origin.
    pub to: String,
}

impl OriginRedirect {
    /// `url` with `from` replaced by `to` when it starts with `from`.
    pub fn apply(&self, url: &str) -> String {
        match url.strip_prefix(&self.from) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{}{rest}", self.to),
            _ => url.to_owned(),
        }
    }
}

/// [`HttpFetch`](aiden_providers::http::HttpFetch) through an [`OriginRedirect`].
pub struct RedirectFetch<F> {
    /// The transport.
    pub inner: F,
    /// The redirect, if any.
    pub redirect: Option<OriginRedirect>,
}

impl<F: aiden_providers::http::HttpFetch> aiden_providers::http::HttpFetch for RedirectFetch<F> {
    fn fetch(
        &self,
        request: &aiden_providers::http::FetchRequest,
    ) -> Result<aiden_providers::http::FetchResponse, aiden_providers::http::FetchError> {
        match &self.redirect {
            Some(redirect) => {
                let mut request = request.clone();
                request.url = redirect.apply(&request.url);
                self.inner.fetch(&request)
            }
            None => self.inner.fetch(request),
        }
    }
}
