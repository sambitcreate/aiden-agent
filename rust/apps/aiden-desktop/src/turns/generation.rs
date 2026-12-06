//! The generation bridge: the ports `GenerationService` runs on (the model runtime over
//! `aiden-pi-ai`, the provider catalog, the v0.1 tools and approval policy, in-memory journals
//! seeded from chat history (D11: no Pi journals), the sink) and the event channel that carries
//! service events to the UI thread, which a Rune waker drains in `poll`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::Duration;

use aiden_agent_core::{AgentError, AgentMessage, AssistantEventStream, StreamFn, StreamRequest};
use aiden_agent_runtime::session::{MemorySession, recover_uncommitted_transaction};
use aiden_agent_runtime::{CompletionRequest, ModelRuntimePort, SessionPort};
use aiden_approvals::approval_mode::{effective_approval_mode, workspace_approval_policy};
use aiden_approvals::rules::WorkspaceApprovalIdentity;
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::prompt::{
    AdmittedTool, ChatSystemPromptPermission, WorkspaceChatBasePromptInput, assemble_workspace_prompt_with_memory,
    build_workspace_chat_base_prompt,
};
use aiden_chat_orchestration::{
    ApprovalNeed, ApprovalPolicy, GenerationSink, ModelCatalog, PromptSource, SessionFactory, ToolCatalog,
};
use aiden_chats::store::ChatStore;
use aiden_compaction::CompactionSessionStore;
use aiden_config::PortableConfigStores;
use aiden_core::Clock;
use aiden_generation_core::channels::{CHAT_DELTA, CHAT_REASONING_DELTA};
use aiden_generation_core::coalescer::{
    CoalescerOptions, DeltaRecipient, DeltaSendError, DeltaTimers, GenerationDeltaCoalescer, TimerHandle,
};
use aiden_generation_core::contracts::{
    GenerationEvent, GenerationEventBody, GenerationOwner, MemoryFact, MemoryFactsPort, MemoryScope, PortError,
};
use aiden_generation_core::prompt_cache::StableHeadRegistry;
use aiden_json::{Object, Value};
use aiden_memory::{MAIN_MEMORY_BUSY_TIMEOUT_MS, MemoryPolicyReader, MemoryReader, memory_enabled_for_chat};
use aiden_pi_ai::transport::Client;
use aiden_pi_ai::{
    AbortHandle, AssistantMessage, AssistantMessageEvent, Content, Context, Message, MessageContent, Model,
};
use aiden_provider_prefs::custom_model_options::{
    ImageLimitMessage, assert_custom_model_image_limit, parse_custom_model_options,
};
use aiden_provider_prefs::types::Provider;
use aiden_providers::catalog::{CatalogProvider, ModelCatalog as DevCatalog, resolve_provider_runtime_limits};
pub use aiden_providers::generation_runtime::PI_AUTH_COMPATIBILITY_TOKEN;
use aiden_providers::generation_runtime::{
    AgentRuntimeTransport, Completion, GenerationCleanupEntry, build_agent_runtime_options,
    build_model as build_runtime_model, resolve_runtime_api_key, resolve_runtime_headers, settle_generation_cleanup,
};
use aiden_providers::runtime::{
    ModelRuntimeDependencies, RuntimeModels, RuntimeStreamOptions, StreamSimple, pi_transport_stream,
    resolve_model_runtime_with,
};
use futures_util::StreamExt as _;

use crate::app::{UiEvent, UiSender};
use crate::turns::Event;

struct UiRecipient {
    ui: UiSender,
    owner: GenerationOwner,
}

impl DeltaRecipient for UiRecipient {
    fn is_destroyed(&self) -> bool {
        false
    }

    fn send(&self, channel: &str, payload: &Value) -> Result<(), DeltaSendError> {
        let Some(record) = payload.as_object() else { return Ok(()) };
        let Some(stream_id) = record.get("streamId").and_then(Value::as_str).map(str::to_owned) else {
            return Ok(());
        };
        let Some(delta) = record.get("delta").and_then(Value::as_js_string).cloned() else {
            return Ok(());
        };
        let body = if channel == CHAT_REASONING_DELTA {
            GenerationEventBody::ReasoningDelta { delta }
        } else {
            GenerationEventBody::Delta { delta, reset: false }
        };
        let event = GenerationEvent { owner: self.owner.clone(), stream_id, body };
        if self.ui.try_send(UiEvent::Turns(Event::Generation(Box::new(event)))) { Ok(()) } else { Err(DeltaSendError) }
    }
}

#[derive(Default)]
struct TimerQueue {
    next_id: u64,
    pending: BTreeMap<u64, (Duration, String)>,
    coalescer: Option<Weak<Mutex<GenerationDeltaCoalescer>>>,
    stopped: bool,
    worker_started: bool,
    worker_done: Arc<AtomicBool>,
}

struct WorkerCompletion(Arc<AtomicBool>);

impl Completion for WorkerCompletion {
    fn is_complete(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

struct WorkerDoneGuard {
    done: Arc<AtomicBool>,
    state: Arc<(Mutex<TimerQueue>, Condvar)>,
}

impl Drop for WorkerDoneGuard {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        let (_, cv) = &*self.state;
        cv.notify_all();
    }
}

struct CoalescerTimers {
    state: Arc<(Mutex<TimerQueue>, Condvar)>,
    clock: Arc<dyn Clock>,
}

impl CoalescerTimers {
    fn new(state: Arc<(Mutex<TimerQueue>, Condvar)>, clock: Arc<dyn Clock>) -> Self {
        Self { state, clock }
    }

    fn ensure_worker(&self, guard: &mut TimerQueue) {
        if guard.worker_started {
            return;
        }
        guard.worker_started = true;
        guard.worker_done.store(false, Ordering::SeqCst);
        let done = Arc::clone(&guard.worker_done);
        let state = Arc::clone(&self.state);
        let clock = Arc::clone(&self.clock);
        std::thread::spawn(move || {
            let _done_guard = WorkerDoneGuard { done, state: Arc::clone(&state) };
            let (lock, cv) = &*state;
            loop {
                let mut due = Vec::new();
                let coalescer = {
                    let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    loop {
                        if guard.stopped {
                            return;
                        }
                        let now = clock.monotonic();
                        let next_due = guard.pending.values().map(|(at, _)| *at).min();
                        match next_due {
                            Some(at) if at <= now => {
                                let ids: Vec<u64> =
                                    guard.pending.iter().filter(|(_, (t, _))| *t <= now).map(|(id, _)| *id).collect();
                                for id in ids {
                                    if let Some((_, stream_id)) = guard.pending.remove(&id) {
                                        due.push(stream_id);
                                    }
                                }
                                break guard.coalescer.as_ref().and_then(Weak::upgrade);
                            }
                            Some(at) => {
                                let wait =
                                    at.saturating_sub(now).clamp(Duration::from_millis(1), Duration::from_millis(25));
                                let (next_guard, _) =
                                    cv.wait_timeout(guard, wait).unwrap_or_else(PoisonError::into_inner);
                                guard = next_guard;
                            }
                            None => {
                                guard = cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
                            }
                        }
                    }
                };
                let Some(coalescer) = coalescer else {
                    return;
                };
                for stream_id in due {
                    coalescer.lock().unwrap_or_else(PoisonError::into_inner).timer_fired(&stream_id);
                }
            }
        });
    }
}

impl DeltaTimers for CoalescerTimers {
    fn set_timer(&mut self, stream_id: &str, ms: f64) -> TimerHandle {
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.ensure_worker(&mut guard);
        guard.next_id += 1;
        let id = guard.next_id;
        let delay = Duration::from_secs_f64((ms.max(1.0)) / 1000.0);
        guard.pending.insert(id, (self.clock.monotonic() + delay, stream_id.to_owned()));
        cv.notify_all();
        TimerHandle(id)
    }

    fn clear_timer(&mut self, handle: TimerHandle) {
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        guard.pending.remove(&handle.0);
        cv.notify_all();
    }
}

/// [`GenerationSink`] that batches `chat:delta` and `chat:reasoning-delta` through
/// [`GenerationDeltaCoalescer`] before sending to the UI thread, flushing before any non-delta event.
pub struct CoalescingSink {
    ui: UiSender,
    recipient: Arc<dyn DeltaRecipient>,
    coalescer: Arc<Mutex<GenerationDeltaCoalescer>>,
    timers: Arc<(Mutex<TimerQueue>, Condvar)>,
    clock: Arc<dyn Clock>,
}

impl Drop for CoalescingSink {
    fn drop(&mut self) {
        let _ = self.shutdown(50.0);
    }
}

impl CoalescingSink {
    /// A coalescing sink with the default 16 ms / 16 KiB window.
    pub fn new(ui: UiSender, owner: GenerationOwner, clock: Arc<dyn Clock>) -> Self {
        Self::with_options(ui, owner, clock, CoalescerOptions::default())
    }

    /// A coalescing sink with explicit [`CoalescerOptions`].
    pub fn with_options(
        ui: UiSender,
        owner: GenerationOwner,
        clock: Arc<dyn Clock>,
        options: CoalescerOptions,
    ) -> Self {
        let timers = Arc::new((Mutex::new(TimerQueue::default()), Condvar::new()));
        let coalescer = Arc::new(Mutex::new(GenerationDeltaCoalescer::new(
            options,
            Box::new(CoalescerTimers::new(Arc::clone(&timers), Arc::clone(&clock))),
        )));
        timers.0.lock().unwrap_or_else(PoisonError::into_inner).coalescer = Some(Arc::downgrade(&coalescer));
        let recipient: Arc<dyn DeltaRecipient> = Arc::new(UiRecipient { ui: ui.clone(), owner });
        Self { ui, recipient, coalescer, timers, clock }
    }

    /// Stops pending timers synchronously and bounds timer-worker teardown through
    /// [`settle_generation_cleanup`].
    pub fn shutdown(&self, grace_ms: f64) -> bool {
        let timers = Arc::clone(&self.timers);
        let coalescer = Arc::clone(&self.coalescer);
        let mut entry = GenerationCleanupEntry {
            reset: Box::new(move || {
                let (lock, cv) = &*timers;
                let stream_ids: Vec<String> = {
                    let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    guard.stopped = true;
                    let ids = guard.pending.values().map(|(_, id)| id.clone()).collect();
                    guard.pending.clear();
                    ids
                };
                cv.notify_all();
                let mut guard = coalescer.lock().unwrap_or_else(PoisonError::into_inner);
                for stream_id in stream_ids {
                    guard.discard(&stream_id);
                }
            }),
            close: Some(Box::new({
                let timers = Arc::clone(&self.timers);
                move || {
                    let (lock, _) = &*timers;
                    let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    if guard.worker_started && !guard.worker_done.load(Ordering::SeqCst) {
                        Some(Arc::new(WorkerCompletion(Arc::clone(&guard.worker_done))) as Arc<dyn Completion>)
                    } else {
                        None
                    }
                }
            })),
            completion: None,
        };
        let sleep_timers = Arc::clone(&self.timers);
        let mut wait_step = move |duration: Duration| {
            let (lock, cv) = &*sleep_timers;
            let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
            if !guard.worker_done.load(Ordering::SeqCst) {
                drop(cv.wait_timeout(guard, duration));
            }
        };
        settle_generation_cleanup(
            std::slice::from_mut(&mut entry),
            grace_ms,
            self.clock.as_ref(),
            &mut wait_step,
            |_| {},
        )
    }

    /// Whether `stream_id` currently holds un-flushed deltas in the coalescer.
    pub fn has_pending(&self, stream_id: &str) -> bool {
        self.coalescer.lock().unwrap_or_else(PoisonError::into_inner).has_pending(stream_id)
    }
}

impl GenerationSink for CoalescingSink {
    fn emit(&self, event: GenerationEvent) {
        let (channel, delta) = match &event.body {
            GenerationEventBody::Delta { delta, reset: false } => (Some(CHAT_DELTA), Some(delta)),
            GenerationEventBody::ReasoningDelta { delta } => (Some(CHAT_REASONING_DELTA), Some(delta)),
            _ => (None, None),
        };
        let mut coalescer = self.coalescer.lock().unwrap_or_else(PoisonError::into_inner);
        if let (Some(channel), Some(delta)) = (channel, delta) {
            let payload = aiden_json::json!({ "streamId": event.stream_id, "delta": delta });
            if coalescer.push(&event.stream_id, channel, &payload, &self.recipient) {
                return;
            }
        }
        coalescer.flush(&event.stream_id);
        drop(coalescer);
        self.ui.send(UiEvent::Turns(Event::Generation(Box::new(event))));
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

/// `buildModel(provider, modelId, CONSERVATIVE_RUNTIME_LIMITS)` via
/// [`aiden_providers::generation_runtime::build_model`].
pub fn build_model(provider: &Provider, model_id: &str) -> Model {
    if provider.is_builtin == Some(true)
        && let Some(model) = aiden_pi_ai::catalog::builtin_model(&provider.id, model_id)
    {
        return model;
    }
    let catalog = CatalogProvider {
        id: provider.id.clone(),
        kind: Some(provider.kind.clone()),
        base_url: provider.base_url.clone(),
        model_metadata: provider.model_metadata.clone(),
        deployment: provider.deployment.clone(),
    };
    let limits = resolve_provider_runtime_limits(&DevCatalog::default(), &catalog, model_id, None);
    build_runtime_model(&catalog, model_id, &limits)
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

/// The model runtime over `aiden_providers::runtime` (`resolve_model_runtime_with`,
/// prompt-cache breakpoints via `StableHeadRegistry`, and `pi_transport_stream` on worker threads).
#[derive(Clone)]
pub struct PiRuntime {
    client: Client,
    providers: ProviderBook,
    keys: KeySource,
    redirect: Option<OriginRedirect>,
    stable_heads: Arc<Mutex<StableHeadRegistry>>,
}

impl PiRuntime {
    /// A runtime stamping messages with `clock`.
    pub fn new(
        clock: Arc<dyn Clock>,
        providers: ProviderBook,
        keys: KeySource,
        redirect: Option<OriginRedirect>,
    ) -> Self {
        Self { client: Client::new(clock), providers, keys, redirect, stable_heads: Arc::default() }
    }

    /// Shares the caller's [`StableHeadRegistry`] so Anthropic/Bedrock prompt-cache breakpoints
    /// align with [`Prompt`] assembly.
    pub fn with_stable_heads(mut self, stable_heads: Arc<Mutex<StableHeadRegistry>>) -> Self {
        self.stable_heads = stable_heads;
        self
    }

    fn dependencies(&self, explicit_api_key: Option<String>) -> ModelRuntimeDependencies {
        let providers = self.providers.clone();
        let keys = self.keys.clone();
        let redirect = self.redirect.clone();
        let transport = pi_transport_stream(self.client.clone());
        let codex_models = Arc::new(RuntimeModels::streaming(Arc::clone(&transport)));
        let native_providers = self.providers.clone();
        let native_keys = self.keys.clone();
        let native_explicit = explicit_api_key.clone();
        let native_api = Arc::clone(&transport);
        let native_stream: Arc<StreamSimple> =
            Arc::new(move |model: &Model, context: &Context, options: &RuntimeStreamOptions| {
                let mut opts = options.clone();
                if opts.options.api_key.is_none()
                    && let Some(provider) = native_providers.get(&model.provider)
                {
                    let raw_key = if provider.needs_key {
                        native_explicit.clone().or_else(|| (native_keys)(&model.provider))
                    } else {
                        None
                    };
                    opts.options.api_key = resolve_runtime_api_key(provider.needs_key, raw_key.as_deref());
                    if let Some(headers) = resolve_runtime_headers(&provider.kind, provider.needs_key) {
                        for (name, val) in headers {
                            opts.options.headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(&name));
                            opts.options.headers.push((name, val.as_str().map(str::to_owned)));
                        }
                    }
                }
                native_api(model, context, &opts)
            });
        let native_models = Arc::new(RuntimeModels::streaming(Arc::clone(&native_stream)));
        let native_get_providers = self.providers.clone();
        let native_redirect = self.redirect.clone();
        ModelRuntimeDependencies {
            get_provider: Box::new(move |provider_id| {
                let Some(mut provider) = providers.get(provider_id) else { return Ok(None) };
                if let Some(redirect) = &redirect {
                    provider.base_url = redirect.apply(&provider.base_url);
                }
                Ok(Some(provider))
            }),
            get_api_key: Box::new(move |provider| Ok(explicit_api_key.clone().or_else(|| (keys)(&provider.id)))),
            resolve_runtime_limits: Box::new(|provider, model_id| {
                let catalog = CatalogProvider {
                    id: provider.id.clone(),
                    kind: Some(provider.kind.clone()),
                    base_url: provider.base_url.clone(),
                    model_metadata: provider.model_metadata.clone(),
                    deployment: provider.deployment.clone(),
                };
                Ok(resolve_provider_runtime_limits(&DevCatalog::default(), &catalog, model_id, None))
            }),
            codex_models,
            codex_prepare_runtime_model: Box::new(|_, _| Err("ChatGPT / Codex runtime is not signed in.".to_owned())),
            codex_stream_simple: Arc::clone(&transport),
            native_models,
            native_get_provider: Box::new(move |provider_id| {
                native_get_providers
                    .get(provider_id)
                    .filter(|p| p.is_builtin == Some(true) && aiden_pi_ai::catalog::provider(provider_id).is_some())
            }),
            native_get_model: Box::new(move |provider_id, model_id| {
                let mut model = aiden_pi_ai::catalog::builtin_model(provider_id, model_id)?;
                if let Some(redirect) = &native_redirect {
                    model.base_url = redirect.apply(&model.base_url);
                }
                Some(model)
            }),
            native_stream_simple: native_stream,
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
        self.start_with_options(model, messages, reasoning, session_id, api_key, CompleteOptions::default())
    }

    fn start_with_options(
        &self,
        model: &Model,
        messages: Vec<Message>,
        reasoning: Option<String>,
        session_id: Option<&str>,
        api_key: Option<String>,
        extra: CompleteOptions,
    ) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        let deps = self.dependencies(api_key);
        let resolved = resolve_model_runtime_with(&deps, &model.provider, &model.id, None, session_id)?;
        if resolved.provider.is_builtin != Some(true)
            && let Some(overrides) = resolved
                .provider
                .model_metadata
                .as_ref()
                .and_then(|meta| meta.get(&resolved.model.id))
                .and_then(|entry| entry.overrides.as_ref())
        {
            let custom_options = parse_custom_model_options(Some(overrides)).map_err(|e| e.to_string())?;
            let image_messages: Vec<ImageLimitMessage> = messages
                .iter()
                .filter_map(|message| match message {
                    Message::User(user) => {
                        let kinds = match &user.content {
                            MessageContent::Text(_) => Vec::new(),
                            MessageContent::Blocks(blocks) => blocks
                                .iter()
                                .filter_map(|block| match block {
                                    Content::Image(_) => Some("image".to_owned()),
                                    _ => None,
                                })
                                .collect(),
                        };
                        Some(ImageLimitMessage { role: "user".to_owned(), attachment_kinds: kinds })
                    }
                    _ => None,
                })
                .collect();
            assert_custom_model_image_limit(custom_options.as_ref(), &image_messages).map_err(|e| e.to_string())?;
        }
        // The transcript's system messages carry the prompt and the tool deltas
        // (`toolsAdded`/`toolsRemoved`); pi-ai resolves them per API, so they pass through whole.
        let context = Context { system_prompt: None, messages, tools: None };
        let abort = AbortHandle::new();
        let mut base_options = RuntimeStreamOptions { abort: Some(abort.clone()), ..RuntimeStreamOptions::default() };
        base_options.options.reasoning = reasoning;
        base_options.options.session_id = session_id.map(str::to_owned);
        if extra.cache_retention.is_some() {
            base_options.options.cache_retention = extra.cache_retention;
        }
        base_options.options.max_tokens = extra.max_tokens.filter(|cap| *cap > 0.0);

        let stream_result: Mutex<Option<Result<aiden_pi_ai::EventStream, String>>> = Mutex::new(None);
        let resolved_streams = Arc::clone(&resolved.streams);
        let runtime_options = build_agent_runtime_options(
            session_id.unwrap_or_default(),
            AgentRuntimeTransport {
                api_key: resolved.api_key.clone(),
                headers: resolved.headers.clone(),
                stream_simple: Box::new(|req_model, _ctx, merged| {
                    let mut opts = base_options.clone();
                    if let Some(key) = merged.get("apiKey").and_then(Value::as_str) {
                        opts.options.api_key = Some(key.to_owned());
                    }
                    if let Some(headers) = merged.get("headers").and_then(Value::as_object) {
                        for (name, val) in headers {
                            opts.options.headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
                            opts.options.headers.push((name.clone(), val.as_str().map(str::to_owned)));
                        }
                    }
                    let result = (resolved_streams)(req_model, &context, &opts);
                    *stream_result.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
                }),
            },
        );
        let mut call_opts = Object::new();
        if !runtime_options.session_id.is_empty() {
            call_opts.insert("sessionId", Value::from(runtime_options.session_id.as_str()));
        }
        (runtime_options.stream_fn)(&resolved.model, &Value::Null, Some(&call_opts));
        drop(runtime_options);
        let stream = stream_result
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .ok_or_else(|| "Model runtime did not invoke stream_simple.".to_owned())??;
        Ok((stream, abort))
    }
}

/// A standalone completion's own stream options (`completeSimple`'s `cacheRetention`, `maxTokens`).
#[derive(Default)]
struct CompleteOptions {
    cache_retention: Option<aiden_pi_ai::CacheRetention>,
    max_tokens: Option<f64>,
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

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
        self.complete_with_identity(request, None, None)
    }

    fn complete_with_identity<'a, 'b>(
        &'a self,
        request: CompletionRequest,
        session_id: Option<String>,
        cache_retention: Option<aiden_pi_ai::CacheRetention>,
    ) -> BoxFuture<'b, Result<AssistantMessage, AgentError>>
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
            let (stream, abort) = self
                .start_with_options(
                    &request.model,
                    messages,
                    request.reasoning.clone(),
                    session_id.as_deref(),
                    None,
                    CompleteOptions { cache_retention, max_tokens: Some(request.max_tokens) },
                )
                .map_err(AgentError::new)?;
            let signal = request.signal.clone();
            tokio::spawn(async move {
                signal.cancelled().await;
                abort.abort();
            });
            let result = tokio::task::spawn_blocking(move || stream.result())
                .await
                .map_err(|e| AgentError::new(e.to_string()))?;
            result.ok_or_else(|| AgentError::new("The model returned no response."))
        })
    }
}

const DEFAULT_CHAT_WORKSPACE_ID: &str = "default";

/// `sharedWorkspaceScopeId(folderPath)`: `"ws-" + sha256(canonicalFolder)[..24]`.
pub fn shared_workspace_scope_id(folder: &Path) -> String {
    let canonical = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let hex = aiden_fs::sha256::sha256_hex(canonical.to_string_lossy().as_bytes());
    format!("ws-{}", &hex[..24])
}

/// [`MemoryFactsPort`] backed by `<configDir>/memory/memory-v1.sqlite` (`MAIN_MEMORY_BUSY_TIMEOUT_MS`).
pub struct DesktopMemoryFacts {
    reader: MemoryReader,
}

impl DesktopMemoryFacts {
    /// Opens a read-only handle over `<config_dir>/memory`.
    pub fn new(config_dir: &Path, clock: Arc<dyn Clock>) -> Self {
        Self { reader: MemoryReader::new(&config_dir.join("memory"), MAIN_MEMORY_BUSY_TIMEOUT_MS, clock) }
    }
}

impl MemoryFactsPort for DesktopMemoryFacts {
    fn facts(&self, scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
        // `always_on` already returns active, unexpired facts newest-first; keep that order.
        let MemoryScope::Workspace(scope_id) = scope else { return Ok(Vec::new()) };
        let facts = self.reader.always_on(scope_id, 6).map_err(|e| PortError(e.to_string()))?;
        Ok(facts
            .into_iter()
            .map(|fact| MemoryFact { id: fact.id, text: fact.text.into(), updated_at: fact.updated_at as f64 })
            .collect())
    }
}

struct ConfigMemoryPolicy<'a> {
    settings_doc: Option<&'a Value>,
    local_doc: Option<&'a Value>,
}

impl MemoryPolicyReader for ConfigMemoryPolicy<'_> {
    fn settings(&self) -> Value {
        self.settings_doc.and_then(|d| d.get("settings")).cloned().unwrap_or(Value::Null)
    }

    fn workspace(&self, id: &str) -> Option<Value> {
        workspace_record(self.local_doc, id).cloned()
    }
}

fn workspace_record<'a>(local_doc: Option<&'a Value>, workspace_id: &str) -> Option<&'a Value> {
    local_doc?.get("workspaces")?.as_array()?.iter().find(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id))
}

/// Workspace- and memory-aware desktop [`PromptSource`] (`assembleWorkspacePromptWithMemory`).
pub struct Prompt {
    pub stores: Arc<PortableConfigStores>,
    pub chats: Arc<ChatStore>,
    pub tools: Arc<dyn ToolCatalog>,
    pub workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    pub memory: Arc<dyn MemoryFactsPort>,
    pub stable_heads: Arc<Mutex<StableHeadRegistry>>,
}

impl Prompt {
    fn assemble_with_optional_memory(
        &self,
        chat_id: &str,
        memory_override: Option<&dyn MemoryFactsPort>,
    ) -> (String, Option<Object>) {
        let meta = self.chats.get_meta(chat_id).ok().flatten();
        let meta_ws_id = meta.as_ref().and_then(|m| m.get("workspaceId")).and_then(Value::as_str).map(str::to_owned);
        let bot_id = meta.as_ref().and_then(|m| m.get("botId")).and_then(Value::as_str).map(str::to_owned);
        let bound_ws = self.workspaces.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
        let workspace_id = bound_ws
            .as_ref()
            .map(|(id, _)| id.clone())
            .or(meta_ws_id)
            .unwrap_or_else(|| DEFAULT_CHAT_WORKSPACE_ID.to_owned());
        let settings_doc = self.stores.settings.load().ok();
        let local_doc = self.stores.local.load().ok();
        let ws = workspace_record(local_doc.as_ref(), &workspace_id);
        let no_workspace = ws.and_then(|w| w.get("noWorkspace").and_then(Value::as_bool)).unwrap_or(false);
        let folder = bound_ws.map(|(_, folder)| folder).or_else(|| {
            ws.and_then(|w| w.get("folderPath").and_then(Value::as_str)).filter(|s| !s.is_empty()).map(PathBuf::from)
        });

        let settings_inner = settings_doc.as_ref().and_then(|d| d.get("settings"));
        let global_mode = effective_approval_mode(settings_inner, true);
        let policy = workspace_approval_policy(ws, global_mode);
        // `legacyAccessOf(generationApprovalPolicy(...))` (llm-client.ts): Never ask with both
        // Mac grants is full access, whether the policy came from `approvalMode` or a legacy
        // `permission: "full"` workspace.
        let full = policy.mode == aiden_approvals::approval_mode::ApprovalMode::Never
            && policy.mac_grants.contains(&aiden_approvals::approval_mode::MacGrantClass::Shell)
            && policy.mac_grants.contains(&aiden_approvals::approval_mode::MacGrantClass::Files);
        let permission = Some(if folder.is_none() || policy.chat_only {
            ChatSystemPromptPermission::None
        } else if full {
            ChatSystemPromptPermission::Full
        } else {
            ChatSystemPromptPermission::Ask
        });

        let tools: Vec<AdmittedTool> = self.tools.tools(chat_id).into_iter().map(AdmittedTool::new).collect();
        let tool_names: Vec<String> = tools.iter().map(|t| t.name().to_owned()).collect();
        let base_input = WorkspaceChatBasePromptInput {
            folder_path: folder.as_ref().map(|p| p.to_string_lossy().into_owned()),
            branch: None,
            permission,
            skill_snapshot: None,
            tool_names: Vec::new(),
            no_workspace,
        };

        let policy_reader = ConfigMemoryPolicy { settings_doc: settings_doc.as_ref(), local_doc: local_doc.as_ref() };
        let memory_allowed = memory_enabled_for_chat(&policy_reader, bot_id.as_deref(), Some(&workspace_id));
        let scope = if memory_allowed && bot_id.is_none() {
            Some(MemoryScope::Workspace(if no_workspace {
                DEFAULT_CHAT_WORKSPACE_ID.to_owned()
            } else if let Some(path) = folder.as_ref() {
                shared_workspace_scope_id(path)
            } else {
                workspace_id
            }))
        } else {
            None
        };

        let memory_port: Option<Arc<dyn MemoryFactsPort>> = match (&scope, memory_override) {
            (Some(_), Some(override_port)) => {
                // `assemble_prompt_with_memory` tests pass `&dyn MemoryFactsPort`; wrap its slice
                // through `assemble_workspace_prompt_with_memory` cleanly without losing the borrow.
                struct BorrowedFacts(Result<Vec<MemoryFact>, PortError>);
                impl MemoryFactsPort for BorrowedFacts {
                    fn facts(&self, _scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
                        self.0.clone()
                    }
                }
                let result = scope.as_ref().map(|s| override_port.facts(s)).unwrap_or_else(|| Ok(Vec::new()));
                Some(Arc::new(BorrowedFacts(result)))
            }
            (Some(_), None) => Some(Arc::clone(&self.memory)),
            (None, _) => None,
        };
        let memory = match (&memory_port, &scope) {
            (Some(port), Some(scope)) => Some((Arc::clone(port), scope)),
            _ => None,
        };

        match assemble_workspace_prompt_with_memory(&base_input, tools, memory, Vec::new(), None, false) {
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
            Err(_) => {
                let base = build_workspace_chat_base_prompt(&WorkspaceChatBasePromptInput { tool_names, ..base_input });
                self.stable_heads.lock().unwrap_or_else(PoisonError::into_inner).remember(chat_id, None);
                (base.system_prompt, None)
            }
        }
    }
}

impl PromptSource for Prompt {
    fn system_prompt(&self, chat_id: &str, _model: &Model) -> String {
        self.assemble_with_optional_memory(chat_id, None).0
    }

    fn context_prompt_sections(&self, chat_id: &str, _model: &Model) -> Option<Object> {
        self.assemble_with_optional_memory(chat_id, None).1
    }

    fn assemble_prompt_with_memory(
        &self,
        chat_id: &str,
        _model: &Model,
        memory: Option<&dyn MemoryFactsPort>,
    ) -> (String, Option<Object>) {
        self.assemble_with_optional_memory(chat_id, memory)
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

/// Evaluates every workspace and web tool call through the 9-step `workspace_tool_approval` gate.
pub struct AskPolicy {
    /// Persistent settings and workspace policies.
    pub stores: Arc<PortableConfigStores>,
    /// Chat id → (workspace id, folder).
    pub workspaces: Arc<Mutex<HashMap<String, (String, std::path::PathBuf)>>>,
}

impl ApprovalPolicy for AskPolicy {
    fn review(&self, chat_id: &str, tool_name: &str, args: &Object) -> ApprovalNeed {
        crate::turns::tools::review_workspace_tool_call(&self.stores, &self.workspaces, chat_id, tool_name, args)
    }
}

/// Persistent or in-memory journals under `<userData>/rust-runs/<chat_id>.json` (D11),
/// recovering uncommitted transactions on open.
pub struct Sessions {
    open: Mutex<HashMap<String, Arc<MemorySession>>>,
    /// Chat id → the saved history a fresh journal starts from.
    pub seeds: Arc<Mutex<HashMap<String, Vec<AgentMessage>>>>,
    store: Option<CompactionSessionStore>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn aiden_core::IdSource>,
}

impl Sessions {
    /// In-memory journals stamped with `clock` and `ids`.
    pub fn new(clock: Arc<dyn Clock>, ids: Arc<dyn aiden_core::IdSource>) -> Self {
        Self { open: Mutex::new(HashMap::new()), seeds: Arc::default(), store: None, clock, ids }
    }

    /// Persistent `rust-runs/` journals under `user_data`.
    pub fn persistent(
        user_data: impl Into<PathBuf>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn aiden_core::IdSource>,
    ) -> Self {
        let store = CompactionSessionStore::new(user_data, clock.clone(), ids.clone());
        Self { open: Mutex::new(HashMap::new()), seeds: Arc::default(), store: Some(store), clock, ids }
    }

    /// Removes `chat_id`'s open handle, seeds, and on-disk `rust-runs/` files + sidecars.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id);
        self.seeds.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id);
        if let Some(store) = &self.store {
            store.delete_chat(chat_id).map_err(|e| e.0)?;
        }
        Ok(())
    }

    /// Prunes orphan `rust-runs/<chat_id>.json` journals absent from `valid`.
    pub fn reconcile_chats(&self, valid: &BTreeSet<String>) -> Result<(), String> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner).retain(|id, _| valid.contains(id));
        self.seeds.lock().unwrap_or_else(PoisonError::into_inner).retain(|id, _| valid.contains(id));
        let Some(store) = &self.store else { return Ok(()) };
        let entries = match std::fs::read_dir(store.runs_dir()) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.to_string()),
        };
        let mut stale_ids = BTreeSet::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name == aiden_agent_runtime::effects::EFFECTS_FILE {
                continue;
            }
            if let Some(stem) = name.strip_suffix(".json")
                && !valid.contains(stem)
            {
                stale_ids.insert(stem.to_owned());
            }
        }
        for chat_id in stale_ids {
            store.delete_chat(&chat_id).map_err(|e| e.0)?;
        }
        Ok(())
    }
}

pub use aiden_chat_orchestration::history::seed_message;

impl SessionFactory for Sessions {
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = open.get(chat_id) {
            return Ok(session.clone());
        }
        let session = match &self.store {
            Some(store) => Arc::new(store.open_chat(chat_id).map_err(|e| e.0)?),
            None => Arc::new(MemorySession::new(chat_id, self.clock.clone(), self.ids.clone())),
        };
        let seed = self.seeds.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id).unwrap_or_default();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let journal = session.clone();
            tokio::task::block_in_place(|| {
                handle.block_on(async move {
                    recover_uncommitted_transaction(journal.as_ref()).await.map_err(|e| e.0)?;
                    if !seed.is_empty() {
                        let empty = journal.build_context().await.map(|c| c.messages.is_empty()).unwrap_or(true);
                        if empty {
                            for message in &seed {
                                journal.append_message(message).await.map_err(|e| format!("{e:?}"))?;
                            }
                        }
                    }
                    Ok::<(), String>(())
                })
            })?;
        } else if !seed.is_empty() {
            return Err("No tokio runtime available to seed journal.".to_owned());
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

#[cfg(test)]
mod tests {
    use aiden_generation_core::coalescer::CoalescerOptions;
    use aiden_generation_core::contracts::{GenerationEnd, GenerationOwner, GenerationOwnerKind};
    use aiden_json::JsString;

    use super::*;
    use crate::app::WakeSlot;

    #[test]
    fn coalescing_sink_batches_deltas_and_flushes_in_order_before_done() {
        let (ui, rx) = UiSender::channel(WakeSlot::default());
        let owner = GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "doc-1".to_owned() };
        let sink = CoalescingSink::with_options(
            ui,
            owner.clone(),
            Arc::new(aiden_core::SystemClock::new()),
            CoalescerOptions { window_ms: 500.0, max_buffered_chars: 16_384 },
        );
        let emit = |body: GenerationEventBody| {
            sink.emit(GenerationEvent { owner: owner.clone(), stream_id: "s-1".to_owned(), body });
        };

        emit(GenerationEventBody::Delta { delta: JsString::from("Hello "), reset: false });
        emit(GenerationEventBody::Delta { delta: JsString::from("world"), reset: false });
        emit(GenerationEventBody::ReasoningDelta { delta: JsString::from("Plan ") });
        emit(GenerationEventBody::ReasoningDelta { delta: JsString::from("next") });
        assert!(sink.has_pending("s-1"));
        assert!(rx.try_recv().is_err(), "deltas should remain batched inside the coalesce window");

        emit(GenerationEventBody::Done(GenerationEnd::default()));
        assert!(!sink.has_pending("s-1"));

        let events: Vec<GenerationEventBody> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|e| match e {
                UiEvent::Turns(Event::Generation(g)) => g.body,
                _ => panic!("unexpected UiEvent variant"),
            })
            .collect();
        assert_eq!(
            events,
            vec![
                GenerationEventBody::Delta { delta: JsString::from("Hello world"), reset: false },
                GenerationEventBody::ReasoningDelta { delta: JsString::from("Plan next") },
                GenerationEventBody::Done(GenerationEnd::default()),
            ]
        );
    }

    #[test]
    fn shared_workspace_scope_id_matches_sha256_prefix_contract() {
        let dir = tempfile::tempdir().unwrap();
        let scope = shared_workspace_scope_id(dir.path());
        assert!(scope.starts_with("ws-"));
        assert_eq!(scope.len(), 3 + 24);
        assert!(scope[3..].chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }

    #[test]
    fn prompt_registers_stable_head_and_keeps_memory_newest_first() {
        struct FixedFacts;
        impl MemoryFactsPort for FixedFacts {
            fn facts(&self, _scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
                Ok(vec![
                    MemoryFact { id: "m-new".into(), text: "Use rustfmt first.".into(), updated_at: 200.0 },
                    MemoryFact { id: "m-old".into(), text: "Older preference.".into(), updated_at: 100.0 },
                ])
            }
        }
        struct EmptyTools;
        impl ToolCatalog for EmptyTools {
            fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn aiden_agent_core::AgentTool>> {
                Vec::new()
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let user_data = temp.path().join("userData");
        let config_dir = temp.path().join("aiden");
        let home = temp.path().join("home");
        let workspace = temp.path().join("ws");
        std::fs::create_dir_all(&user_data).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        let stores = Arc::new(PortableConfigStores::new(
            aiden_config::ConfigRoots { portable: config_dir, user_data: user_data.clone(), home },
            aiden_config::StoreHooks::default(),
        ));
        let chats_dir = user_data.join("chats");
        std::fs::create_dir_all(&chats_dir).unwrap();
        let chats = Arc::new(ChatStore::new(chats_dir, aiden_chats::ChatStoreOptions::default()));
        chats
            .create(aiden_chats::NewChat {
                id: Some("c1".into()),
                workspace_id: Some("w1".into()),
                ..Default::default()
            })
            .unwrap();
        let workspaces = Arc::new(Mutex::new(HashMap::from([("c1".into(), ("w1".into(), workspace))])));
        let stable_heads = Arc::new(Mutex::new(StableHeadRegistry::new()));
        let prompt = Prompt {
            stores,
            chats,
            tools: Arc::new(EmptyTools),
            workspaces,
            memory: Arc::new(FixedFacts),
            stable_heads: stable_heads.clone(),
        };
        let model = Model::default();
        let (system_prompt, meter) = prompt.assemble_prompt_with_memory("c1", &model, None);
        let new_pos = system_prompt.find("Use rustfmt first.").expect("newest fact included");
        let old_pos = system_prompt.find("Older preference.").expect("older fact included");
        assert!(new_pos < old_pos, "always-on facts stay newest-first");
        assert!(meter.as_ref().and_then(|m| m.get("memory")).and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
        assert!(stable_heads.lock().unwrap().head_for(Some("c1")).is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn sessions_persistent_recovers_reopens_and_reconciles_rust_runs() {
        let temp = tempfile::tempdir().unwrap();
        let clock = Arc::new(aiden_core::FakeClock::new(1_767_225_600_000));
        let ids = Arc::new(aiden_core::SequentialIds::new(1, 1));
        let sessions = Sessions::persistent(temp.path(), clock.clone(), ids.clone());
        lock_seed(&sessions, "keep-1", vec![AgentMessage::user_text("hello", 10.0)]);
        let s1 = sessions.open("keep-1").unwrap();
        assert_eq!(s1.build_context().await.unwrap().messages.len(), 1);
        drop(sessions);

        let sessions2 = Sessions::persistent(temp.path(), clock.clone(), ids.clone());
        lock_seed(&sessions2, "keep-1", vec![AgentMessage::user_text("duplicate", 20.0)]);
        let s2 = sessions2.open("keep-1").unwrap();
        assert_eq!(s2.build_context().await.unwrap().messages.len(), 1, "existing journal is not re-seeded");

        lock_seed(&sessions2, "orphan-2", vec![AgentMessage::user_text("orphan", 30.0)]);
        let _orphan = sessions2.open("orphan-2").unwrap();
        std::fs::write(temp.path().join("rust-runs").join("pi-runtime-effects.json"), "{}").unwrap();
        let valid = BTreeSet::from(["keep-1".to_owned()]);
        sessions2.reconcile_chats(&valid).unwrap();
        assert!(temp.path().join("rust-runs").join("keep-1.json").exists());
        assert!(!temp.path().join("rust-runs").join("orphan-2.json").exists());
        assert!(temp.path().join("rust-runs").join("pi-runtime-effects.json").exists());

        sessions2.delete_chat("keep-1").unwrap();
        assert!(!temp.path().join("rust-runs").join("keep-1.json").exists());
    }

    fn lock_seed(sessions: &Sessions, chat_id: &str, seed: Vec<AgentMessage>) {
        sessions.seeds.lock().unwrap().insert(chat_id.to_owned(), seed);
    }

    #[test]
    fn coalescing_sink_shutdown_settles_worker_and_clears_pending() {
        let (ui, _rx) = UiSender::channel(WakeSlot::default());
        let owner = GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "doc-shutdown".to_owned() };
        let sink = CoalescingSink::with_options(
            ui,
            owner.clone(),
            Arc::new(aiden_core::SystemClock::new()),
            CoalescerOptions { window_ms: 500.0, max_buffered_chars: 16_384 },
        );
        sink.emit(GenerationEvent {
            owner,
            stream_id: "s-shutdown".to_owned(),
            body: GenerationEventBody::Delta { delta: JsString::from("pending"), reset: false },
        });
        assert!(sink.has_pending("s-shutdown"));
        assert!(sink.shutdown(500.0), "shutdown settles timer worker within grace window");
        assert!(!sink.has_pending("s-shutdown"));
    }

    #[test]
    fn build_model_delegates_to_generation_runtime_for_anthropic_and_custom_options() {
        let anthropic = Provider {
            id: "custom:anth".to_owned(),
            kind: "anthropic".to_owned(),
            label: "Anthropic Proxy".to_owned(),
            base_url: "https://proxy.example/v1/".to_owned(),
            models: vec!["claude-proxy".to_owned()],
            needs_key: true,
            ..Provider::default()
        };
        let model = build_model(&anthropic, "claude-proxy");
        assert_eq!(model.api, "anthropic-messages");
        assert_eq!(model.base_url, "https://proxy.example");

        let custom_openai = Provider {
            id: "custom:think".to_owned(),
            kind: "openai".to_owned(),
            label: "Thinking Box".to_owned(),
            base_url: "http://127.0.0.1:8080/v1".to_owned(),
            models: vec!["qwen-think".to_owned()],
            model_metadata: Some(BTreeMap::from([(
                "qwen-think".to_owned(),
                aiden_provider_prefs::types::ProviderModelMetadata {
                    overrides: Some(aiden_json::json!({ "reasoning": true, "effortControl": "openai" })),
                    ..aiden_provider_prefs::types::ProviderModelMetadata::new("provider")
                },
            )])),
            needs_key: false,
            ..Provider::default()
        };
        let thinking_model = build_model(&custom_openai, "qwen-think");
        assert!(thinking_model.reasoning);
        assert!(thinking_model.thinking_level_map.is_some());
    }

    #[test]
    fn pi_runtime_enforces_custom_model_max_images_option() {
        let provider = Provider {
            id: "custom:vision".to_owned(),
            kind: "openai".to_owned(),
            label: "Vision Box".to_owned(),
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            models: vec!["vision-1".to_owned()],
            model_metadata: Some(BTreeMap::from([(
                "vision-1".to_owned(),
                aiden_provider_prefs::types::ProviderModelMetadata {
                    overrides: Some(aiden_json::json!({ "maxImages": 1 })),
                    ..aiden_provider_prefs::types::ProviderModelMetadata::new("provider")
                },
            )])),
            needs_key: false,
            ..Provider::default()
        };
        let book = ProviderBook::default();
        book.set(vec![provider.clone()]);
        let runtime = PiRuntime::new(Arc::new(aiden_core::SystemClock::new()), book, Arc::new(|_| None), None);
        let model = build_model(&provider, "vision-1");
        let two_images = vec![Message::User(aiden_pi_ai::UserMessage {
            content: MessageContent::Blocks(vec![
                Content::Image(aiden_pi_ai::ImageContent { data: "a".into(), mime_type: "image/png".into() }),
                Content::Image(aiden_pi_ai::ImageContent { data: "b".into(), mime_type: "image/png".into() }),
            ]),
            timestamp: 1.0,
        })];
        let err = runtime.start(&model, two_images, None, Some("chat-1"), None).unwrap_err();
        assert_eq!(err, "This model supports at most 1 images per message. Remove images or choose another model.");
    }

    #[test]
    fn no_workspace_prompt_binds_private_folder_and_respects_chat_only() {
        struct RecordingFacts(Arc<Mutex<Vec<MemoryScope>>>);
        impl MemoryFactsPort for RecordingFacts {
            fn facts(&self, scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
                self.0.lock().unwrap().push(scope.clone());
                Ok(Vec::new())
            }
        }
        struct EmptyTools;
        impl ToolCatalog for EmptyTools {
            fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn aiden_agent_core::AgentTool>> {
                Vec::new()
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let user_data = temp.path().join("userData");
        let config_dir = temp.path().join("aiden");
        let home = temp.path().join("home");
        let private_ask = user_data.join("chat-folders").join("calm-fern-hike");
        let private_none = user_data.join("chat-folders").join("warm-moon-sail");
        std::fs::create_dir_all(&private_ask).unwrap();
        std::fs::create_dir_all(&private_none).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let stores = Arc::new(PortableConfigStores::new(
            aiden_config::ConfigRoots { portable: config_dir, user_data: user_data.clone(), home },
            aiden_config::StoreHooks::default(),
        ));
        assert_eq!(stores.ensure_migrated(), aiden_config::stores::Migration::Complete);
        stores.ensure_default_workspace().unwrap();
        stores
            .save_workspace(
                &aiden_json::json!({
                    "id": "nows-ask",
                    "name": "No workspace",
                    "folderPath": private_ask.to_string_lossy().as_ref(),
                    "permission": "ask",
                    "noWorkspace": true,
                    "createdAt": 1.0,
                    "updatedAt": 1.0,
                }),
                None,
            )
            .unwrap();
        stores
            .save_workspace(
                &aiden_json::json!({
                    "id": "nows-none",
                    "name": "No workspace",
                    "folderPath": private_none.to_string_lossy().as_ref(),
                    "permission": "none",
                    "noWorkspace": true,
                    "createdAt": 2.0,
                    "updatedAt": 2.0,
                }),
                None,
            )
            .unwrap();
        let chats_dir = user_data.join("chats");
        std::fs::create_dir_all(&chats_dir).unwrap();
        let chats = Arc::new(ChatStore::new(chats_dir, aiden_chats::ChatStoreOptions::default()));
        chats
            .create(aiden_chats::NewChat {
                id: Some("c-ask".into()),
                workspace_id: Some("nows-ask".into()),
                ..Default::default()
            })
            .unwrap();
        chats
            .create(aiden_chats::NewChat {
                id: Some("c-none".into()),
                workspace_id: Some("nows-none".into()),
                ..Default::default()
            })
            .unwrap();
        let seen_scopes = Arc::new(Mutex::new(Vec::new()));
        let prompt = Prompt {
            stores,
            chats,
            tools: Arc::new(EmptyTools),
            workspaces: Arc::new(Mutex::new(HashMap::new())),
            memory: Arc::new(RecordingFacts(seen_scopes.clone())),
            stable_heads: Arc::new(Mutex::new(StableHeadRegistry::new())),
        };
        let model = Model::default();

        let (ask_prompt, _) = prompt.assemble_prompt_with_memory("c-ask", &model, None);
        assert!(
            ask_prompt.contains(&format!("You are working inside the folder: {}.", private_ask.display())),
            "noWorkspace ask prompt binds private folder: {ask_prompt}"
        );
        assert!(
            ask_prompt.contains("This chat has no project: the folder is a private one Aiden made for this chat alone"),
            "noWorkspace ask prompt includes private-folder guidance: {ask_prompt}"
        );
        assert_eq!(
            seen_scopes.lock().unwrap().as_slice(),
            &[MemoryScope::Workspace(DEFAULT_CHAT_WORKSPACE_ID.to_owned())],
            "noWorkspace memory stays scoped to default, not the private folder hash"
        );

        let (none_prompt, _) = prompt.assemble_prompt_with_memory("c-none", &model, None);
        assert!(
            !none_prompt.contains(&private_none.to_string_lossy().to_string()),
            "Chat only noWorkspace prompt omits private folder: {none_prompt}"
        );
        assert!(
            none_prompt.contains("Call the available tools when they help answer the user's request."),
            "Chat only noWorkspace prompt uses chat-only guidance: {none_prompt}"
        );
    }
}
