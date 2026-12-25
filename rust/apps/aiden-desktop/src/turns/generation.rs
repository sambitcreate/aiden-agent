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
use aiden_compaction::PersistentSessions;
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
use aiden_memory::{MemoryPolicyReader, MemoryStore, memory_enabled_for_chat};
use aiden_pi_ai::transport::Client;
use aiden_pi_ai::{
    AbortHandle, AssistantMessage, AssistantMessageEvent, Content, Context, Message, MessageContent, Model,
};
use aiden_provider_prefs::custom_model_options::{
    ImageLimitMessage, assert_custom_model_image_limit, parse_custom_model_options, stored_max_images,
};
use aiden_provider_prefs::types::Provider;
use aiden_providers::catalog::{CatalogProvider, ModelCatalog as DevCatalog, resolve_provider_runtime_limits};
pub use aiden_providers::generation_runtime::PI_AUTH_COMPATIBILITY_TOKEN;
use aiden_providers::generation_runtime::{
    AgentRuntimeTransport, Completion, GenerationCleanupEntry, build_agent_runtime_options,
    build_model as build_runtime_model, resolve_runtime_api_key, resolve_runtime_headers, settle_generation_cleanup,
};
use aiden_providers::runtime::{
    AuthResult, ModelRuntimeDependencies, RuntimeModels, RuntimeStreamOptions, StreamSimple, apply_auth,
    pi_transport_stream, resolve_model_runtime_with,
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

const CODEX_UNAVAILABLE: &str = "ChatGPT / Codex is unavailable.";

/// The configured providers, shared with the service threads.
#[derive(Clone, Default)]
pub struct ProviderBook(
    Arc<Mutex<Vec<Provider>>>,
    Arc<std::sync::OnceLock<Arc<aiden_acp::provider::AcpHarnessProvider>>>,
    Arc<std::sync::OnceLock<aiden_providers::pi_catalog_refresh::PiModelsRegistry>>,
    Arc<std::sync::OnceLock<Arc<crate::providers::codex::DesktopCodex>>>,
    Arc<std::sync::OnceLock<crate::providers::account_auth::AccountAuth>>,
);

impl ProviderBook {
    /// Registers Google Antigravity's harness provider, whose live catalog (restored or
    /// discovered, with each model's `thinkingLevelMap`) the registry resolves models from.
    pub fn attach_antigravity(&self, provider: Arc<aiden_acp::provider::AcpHarnessProvider>) {
        drop(self.1.set(provider));
    }

    /// Registers Pi's model registry: the pinned catalogs under their pi.dev overlay, and the
    /// providers whose catalog is only known after a refresh.
    pub fn attach_registry(&self, registry: aiden_providers::pi_catalog_refresh::PiModelsRegistry) {
        drop(self.2.set(registry));
    }

    /// Registers the ChatGPT / Codex service, which signs each Codex request itself.
    pub fn attach_codex(&self, codex: Arc<crate::providers::codex::DesktopCodex>) {
        drop(self.3.set(codex));
    }

    /// Registers the built-in providers' stored account sign-ins.
    pub fn attach_account_auth(&self, accounts: crate::providers::account_auth::AccountAuth) {
        drop(self.4.set(accounts));
    }

    /// `models.getAuth(providerId)` for a provider used through an account sign-in; `None` for one
    /// used with an API key.
    fn account_auth(&self, provider_id: &str, abort: Option<&AbortHandle>) -> Result<Option<AuthResult>, String> {
        let Some(accounts) = self.4.get() else { return Ok(None) };
        accounts.resolve(provider_id, &|| abort.is_some_and(AbortHandle::is_aborted))
    }

    /// The ChatGPT / Codex service, when attached.
    pub fn codex(&self) -> Option<Arc<crate::providers::codex::DesktopCodex>> {
        self.3.get().cloned()
    }

    /// `models.getModel(providerId, modelId)`: a built-in's current model record.
    pub fn native_model(&self, provider_id: &str, model_id: &str) -> Option<Model> {
        self.2
            .get()
            .and_then(|registry| registry.get_model(provider_id, model_id))
            .or_else(|| aiden_pi_ai::catalog::pinned_model(provider_id, model_id))
    }

    /// Replaces the list.
    pub fn set(&self, providers: Vec<Provider>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = providers;
    }

    /// Every configured provider (`GET /models` on a paired phone).
    pub fn all(&self) -> Vec<Provider> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The provider `id`.
    pub fn get(&self, id: &str) -> Option<Provider> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|p| p.id == id).cloned()
    }
}

/// `buildModel(provider, modelId, CONSERVATIVE_RUNTIME_LIMITS)` via
/// [`aiden_providers::generation_runtime::build_model`].
pub fn build_model(provider: &Provider, model_id: &str) -> Model {
    if provider.id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID
        || aiden_acp::shared::is_acp_harness_api(&provider.kind)
    {
        if let Some(found) =
            aiden_acp::antigravity::fallback_antigravity_models().into_iter().find(|m| m.id == model_id)
        {
            return found;
        }
        return Model {
            id: model_id.to_owned(),
            name: model_id.to_owned(),
            api: aiden_acp::antigravity::ANTIGRAVITY_API.to_owned(),
            provider: provider.id.clone(),
            base_url: String::new(),
            reasoning: true,
            input: vec!["text".to_owned(), "image".to_owned()],
            cost: aiden_pi_ai::ModelCost::default(),
            context_window: 1_000_000.0,
            max_tokens: 65_536.0,
            headers: None,
            compat: None,
            thinking_level_map: None,
            sampling_params: None,
            sampling_params_by_thinking_level: None,
            prompt_cache: None,
        };
    }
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
        // `models.find(provider, id)`: a harness model comes from `provider.getModels()`, so the
        // agent's native id per reasoning level (`thinkingLevelMap`) survives into the turn.
        if provider_id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID
            && let Some(live) = self.1.get().and_then(|p| p.get_models().into_iter().find(|m| m.id == model))
        {
            return Some((live, deployment));
        }
        if provider.is_builtin == Some(true)
            && let Some(native) = self.native_model(provider_id, model)
        {
            return Some((native, deployment));
        }
        Some((build_model(&provider, model), deployment))
    }

    fn max_images_override(&self, provider_id: &str, model: &str) -> Option<f64> {
        stored_max_images(&self.get(provider_id)?, model)
    }
}

/// Where a needs-key provider's key comes from (the secrets store in the app; a map in tests).
pub type KeySource = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Optional bridge connecting [`PiRuntime`] to the desktop [`Limits`](crate::turns::limits::Limits)
/// gate and UI event channel for waiting out provider 429 usage limits.
#[derive(Clone)]
pub struct UsageLimitWaitBridge {
    pub limits: crate::turns::limits::Limits,
    pub ui: UiSender,
    pub clock: Arc<dyn Clock>,
}

/// Tracks every live provider stream opened by [`PiRuntime`] via weak abort handles so
/// application quit can abort any remaining stalled HTTP/SSE stream without leaking memory.
#[derive(Default)]
pub struct StreamShutdownRegistry {
    shutting_down: std::sync::atomic::AtomicBool,
    handles: Mutex<Vec<aiden_pi_ai::WeakAbortHandle>>,
}

impl StreamShutdownRegistry {
    /// Registers `abort` with this registry. If shutdown has already begun, aborts `abort`
    /// immediately so no new stalled stream can outlive teardown.
    pub fn register(&self, abort: &AbortHandle) {
        if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
            abort.abort();
            return;
        }
        let mut handles = self.handles.lock().unwrap_or_else(PoisonError::into_inner);
        handles.retain(aiden_pi_ai::WeakAbortHandle::is_alive);
        handles.push(abort.downgrade());
        if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
            abort.abort();
        }
    }

    /// Creates a fresh [`AbortHandle`] already registered with this shutdown registry.
    pub fn new_abort(&self) -> AbortHandle {
        let abort = AbortHandle::new();
        self.register(&abort);
        abort
    }

    /// Marks shutdown and aborts every still-live provider stream.
    pub fn abort_all(&self) {
        self.shutting_down.store(true, std::sync::atomic::Ordering::SeqCst);
        let handles = {
            let mut guard = self.handles.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        for handle in handles {
            handle.abort();
        }
    }

    /// Whether shutdown has been signaled on this registry.
    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Drains `stream` until its terminal message while polling `signal` every 25 ms so a stalled
/// `spawn_blocking` task exits promptly on cancellation or runtime teardown.
fn drain_stream_result_cancellable(
    mut stream: aiden_pi_ai::EventStream,
    abort: &AbortHandle,
    signal: &aiden_agent_core::CancelSignal,
) -> Option<AssistantMessage> {
    let poll = std::time::Duration::from_millis(25);
    loop {
        if signal.is_cancelled() {
            abort.abort();
        }
        match stream.next_event_timeout(poll) {
            Ok(Some(AssistantMessageEvent::Done { message, .. })) => return Some(message),
            Ok(Some(AssistantMessageEvent::Error { error, .. })) => return Some(error),
            Ok(Some(_)) => {}
            Ok(None) => return None,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// The model runtime over `aiden_providers::runtime` (`resolve_model_runtime_with`,
/// prompt-cache breakpoints via `StableHeadRegistry`, and `pi_transport_stream` on worker threads).
#[derive(Clone)]
pub struct PiRuntime {
    client: Client,
    providers: ProviderBook,
    keys: KeySource,
    redirect: Option<OriginRedirect>,
    stable_heads: Arc<Mutex<StableHeadRegistry>>,
    usage_limits: Option<Arc<UsageLimitWaitBridge>>,
    acp: Option<Arc<crate::turns::acp::DesktopAcpBridge>>,
    stream_shutdown: Arc<StreamShutdownRegistry>,
}

impl aiden_providers::local_classifier::LocalClassifierSource for PiRuntime {
    fn provider(&self, id: &str) -> Result<Option<Provider>, String> {
        Ok(self.providers.get(id).map(|mut provider| {
            self.route(&mut provider);
            provider
        }))
    }

    fn resolve_runtime(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> Result<aiden_providers::runtime::ResolvedModelRuntime, String> {
        resolve_model_runtime_with(&self.dependencies(None), provider_id, model_id, None, None)
    }
}

impl PiRuntime {
    /// A runtime stamping messages with `clock`.
    pub fn new(
        clock: Arc<dyn Clock>,
        providers: ProviderBook,
        keys: KeySource,
        redirect: Option<OriginRedirect>,
    ) -> Self {
        Self {
            client: Client::new(clock),
            providers,
            keys,
            redirect,
            stable_heads: Arc::default(),
            usage_limits: None,
            acp: None,
            stream_shutdown: Arc::default(),
        }
    }

    /// Shared app-level shutdown registry that aborts any still-open provider HTTP/SSE streams on
    /// quit.
    pub fn stream_shutdown(&self) -> Arc<StreamShutdownRegistry> {
        Arc::clone(&self.stream_shutdown)
    }

    /// Aborts every live provider stream opened through this runtime and refuses new ones.
    pub fn abort_all_streams(&self) {
        self.stream_shutdown.abort_all();
    }

    /// Attaches the desktop ACP harness bridge so models using `antigravity-acp` route through
    /// `aiden-acp` (`AcpHarnessProvider` / `AcpHarnessRuntime` / `AcpGenerationHost`).
    pub fn with_acp(mut self, acp: crate::turns::acp::DesktopAcpBridge) -> Self {
        self.acp = Some(Arc::new(acp));
        self
    }

    /// Shares the caller's [`StableHeadRegistry`] so Anthropic/Bedrock prompt-cache breakpoints
    /// align with [`Prompt`] assembly.
    pub fn with_stable_heads(mut self, stable_heads: Arc<Mutex<StableHeadRegistry>>) -> Self {
        self.stable_heads = stable_heads;
        self
    }

    /// Attaches the desktop usage-limit wait bridge so 429s wait on [`UsageLimitGate`] instead of failing.
    pub fn with_usage_limits(mut self, bridge: UsageLimitWaitBridge) -> Self {
        self.usage_limits = Some(Arc::new(bridge));
        self
    }

    /// Runs a standalone, tool-free completion and returns its concatenated text response (used by
    /// the keep-going goal reviewer).
    pub fn complete_tool_free(&self, model: &Model, messages: Vec<Message>) -> Result<String, String> {
        let (stream, _abort) = self.start(model, messages, None, None, None)?;
        let Some(msg) = stream.result() else {
            return Err("The model returned no response.".to_owned());
        };
        let mut out = String::new();
        for block in &msg.content {
            if let Content::Text(t) = block {
                out.push_str(&t.text);
            }
        }
        Ok(out)
    }

    /// `resolveModelRuntime(providerId, modelId)` identity (the provider record and request model,
    /// without the stream): subagent background launches, retries and detaches carry it.
    pub fn model_runtime_identity(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> Result<(aiden_provider_prefs::types::Provider, aiden_pi_ai::Model), String> {
        let resolved = resolve_model_runtime_with(&self.dependencies(None), provider_id, model_id, None, None)?;
        Ok((resolved.provider, resolved.model))
    }

    /// `resolveModelRuntime(providerId, model)` for a generated chat title
    /// (`chat-title-service-main.ts`): the provider, key, headers and transport the chat's turns
    /// resolve through, called once per title request.
    pub fn title_runtime(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> Result<aiden_chat_orchestration::title::TitleModelRuntime, String> {
        use aiden_chat_orchestration::title::{TitleModelRuntime, TitleStreamFn, title_headers};
        let resolved = resolve_model_runtime_with(&self.dependencies(None), provider_id, model_id, None, None)?;
        let streams = Arc::clone(&resolved.streams);
        Ok(TitleModelRuntime {
            local: aiden_provider_prefs::helpers::is_local_provider_deployment(
                resolved.provider.deployment.as_deref(),
                Some(resolved.provider.base_url.as_str()),
            ),
            provider_id: resolved.provider.id.clone(),
            provider_label: resolved.provider.label.clone(),
            headers: title_headers(resolved.headers.as_ref()),
            api_key: resolved.api_key,
            model: resolved.model,
            streams: Arc::new(TitleStreamFn(Arc::new(move |model, context, options| {
                streams(model, context, &RuntimeStreamOptions::from(options.clone()))
            }))),
        })
    }

    /// `listStoredProviders()` for a turn's local classifiers, at the endpoints requests go to.
    pub fn classifier_providers(&self) -> Vec<Provider> {
        let mut providers = self.providers.all();
        for provider in &mut providers {
            self.route(provider);
        }
        providers
    }

    fn route(&self, provider: &mut Provider) {
        if let Some(redirect) = &self.redirect {
            provider.base_url = redirect.apply(&provider.base_url);
        }
    }

    fn dependencies(&self, explicit_api_key: Option<String>) -> ModelRuntimeDependencies {
        let providers = self.providers.clone();
        let keys = self.keys.clone();
        let redirect = self.redirect.clone();
        let raw_transport = pi_transport_stream(self.client.clone());
        let shutdown_for_transport = Arc::clone(&self.stream_shutdown);
        let transport: Arc<StreamSimple> =
            Arc::new(move |model: &Model, context: &Context, options: &RuntimeStreamOptions| {
                let mut opts = options.clone();
                let abort = opts.abort.get_or_insert_with(AbortHandle::new).clone();
                shutdown_for_transport.register(&abort);
                let stream = raw_transport(model, context, &opts)?;
                shutdown_for_transport.register(&stream.abort_handle());
                Ok(stream)
            });
        let codex = self.providers.3.get().cloned();
        let shutdown_for_codex = Arc::clone(&self.stream_shutdown);
        let codex_stream: Arc<StreamSimple> = match &codex {
            Some(codex) => {
                let service = codex.service.clone();
                Arc::new(move |model: &Model, context: &Context, options: &RuntimeStreamOptions| {
                    let mut opts = options.clone();
                    let abort = opts.abort.get_or_insert_with(AbortHandle::new).clone();
                    shutdown_for_codex.register(&abort);
                    let options =
                        aiden_providers::codex_provider::CodexStreamOptions { request: opts, ..Default::default() };
                    let stream = service.stream_simple(model, context, &options);
                    shutdown_for_codex.register(&stream.abort_handle());
                    Ok(stream)
                })
            }
            None => Arc::new(|_: &Model, _: &Context, _: &RuntimeStreamOptions| Err(CODEX_UNAVAILABLE.to_owned())),
        };
        let codex_models = Arc::new(RuntimeModels::streaming(Arc::clone(&codex_stream)));
        let codex_redirect = self.redirect.clone();
        let native_providers = self.providers.clone();
        let native_keys = self.keys.clone();
        let native_explicit = explicit_api_key.clone();
        let native_api = Arc::clone(&transport);
        let native_auth_redirect = self.redirect.clone();
        let native_stream: Arc<StreamSimple> =
            Arc::new(move |model: &Model, context: &Context, options: &RuntimeStreamOptions| {
                let mut opts = options.clone();
                if opts.options.api_key.is_none()
                    && let Some(provider) = native_providers.get(&model.provider)
                {
                    if native_explicit.is_none()
                        && provider.is_builtin == Some(true)
                        && let Some(mut auth) = native_providers.account_auth(&provider.id, opts.abort.as_ref())?
                    {
                        if let Some(redirect) = &native_auth_redirect {
                            auth.base_url = auth.base_url.map(|url| redirect.apply(&url));
                        }
                        let (model, opts) = apply_auth(model, &opts, &auth);
                        return native_api(&model, context, &opts);
                    }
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
        let native_catalog = self.providers.clone();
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
            codex_prepare_runtime_model: Box::new(move |model_id, signal| {
                let codex = codex.as_ref().ok_or_else(|| CODEX_UNAVAILABLE.to_owned())?;
                let mut model = codex.prepare_runtime_model(model_id, signal.as_ref())?;
                if let Some(redirect) = &codex_redirect {
                    model.base_url = redirect.apply(&model.base_url);
                }
                Ok(model)
            }),
            codex_stream_simple: codex_stream,
            native_models,
            native_get_provider: Box::new(move |provider_id| {
                native_get_providers
                    .get(provider_id)
                    .filter(|p| p.is_builtin == Some(true) && crate::providers::services::is_builtin(provider_id))
            }),
            native_get_model: Box::new(move |provider_id, model_id| {
                let mut model = native_catalog.native_model(provider_id, model_id)?;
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
                    Message::User(aiden_pi_ai::UserMessage { content: MessageContent::Blocks(blocks), .. }) => {
                        let images = blocks.iter().filter(|block| matches!(block, Content::Image(_)));
                        let attachment_kinds = images.map(|_| "image".to_owned()).collect();
                        Some(ImageLimitMessage { role: "user".to_owned(), attachment_kinds })
                    }
                    _ => None,
                })
                .collect();
            assert_custom_model_image_limit(custom_options.as_ref(), &image_messages, None)
                .map_err(|e| e.to_string())?;
        }
        // The transcript's system messages carry the prompt and the tool deltas
        // (`toolsAdded`/`toolsRemoved`); pi-ai resolves them per API, so they pass through whole.
        let context = Context { system_prompt: None, messages, tools: None };
        let abort = self.stream_shutdown.new_abort();
        let mut base_options = RuntimeStreamOptions { abort: Some(abort.clone()), ..RuntimeStreamOptions::default() };
        base_options.options.reasoning = reasoning;
        base_options.options.session_id = session_id.map(str::to_owned);
        if extra.cache_retention.is_some() {
            base_options.options.cache_retention = extra.cache_retention;
        }
        base_options.options.max_tokens = extra.max_tokens.filter(|cap| *cap > 0.0);
        base_options.options.temperature = extra.temperature;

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

    /// Every configured provider (`listConfiguredProviders`), for subagent model discovery.
    pub fn providers(&self) -> Vec<Provider> {
        self.providers.all()
    }

    /// Applies the loopback origin redirect (when configured in tests) to `url`.
    pub fn redirect_url(&self, url: &str) -> String {
        match &self.redirect {
            Some(redirect) => redirect.apply(url),
            None => url.to_owned(),
        }
    }

    /// Streams a request whose model, API key, headers, and reasoning were already prepared by
    /// `CodexProviderService::prepare_isolated_stream` (`subagent-inference-process.ts`).
    pub fn stream_isolated_prepared(
        &self,
        model: &Model,
        context: &Context,
        api_key: Option<String>,
        headers: Vec<(String, Option<String>)>,
        reasoning: Option<String>,
        on_response: Option<Arc<aiden_providers::codex_provider::CodexResponseHook>>,
    ) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        let abort = self.stream_shutdown.new_abort();
        let options = aiden_pi_ai::SimpleStreamOptions {
            api_key,
            headers,
            reasoning,
            ..aiden_pi_ai::SimpleStreamOptions::default()
        };
        let mut client = self.client.clone();
        if let Some(hook) = on_response {
            let observed_model = model.clone();
            client = client.with_response_observer(Arc::new(move |status, _headers| hook(status, &observed_model)));
        }
        let stream = aiden_pi_ai::transport::stream_simple(&client, model, context, &options, abort.clone())?;
        Ok((stream, abort))
    }

    /// Starts a child subagent model stream with explicit system prompt, messages, and tools.
    pub fn stream_child(
        &self,
        provider_id: &str,
        model_id: &str,
        system_prompt: String,
        messages: Vec<Message>,
        tools: Vec<aiden_pi_ai::Tool>,
    ) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        self.stream_child_with_thinking(provider_id, model_id, None, system_prompt, messages, tools)
    }

    /// The chat's usage-limit and spending bridge, when the app attached one: a helper's
    /// compaction summaries are counted to and refused by its chat's cap through it (TS
    /// `createPiCompactionModels(childRuntime, recordUsage, beforeSendRefusal)`).
    pub fn usage_limit_bridge(&self) -> Option<Arc<UsageLimitWaitBridge>> {
        self.usage_limits.clone()
    }

    /// The configured providers this runtime resolves models from.
    pub fn provider_book(&self) -> ProviderBook {
        self.providers.clone()
    }

    /// The resolved pi `Model` of a helper call as JSON (the inference start frame's `model`).
    pub fn child_model_value(&self, provider_id: &str, model_id: &str) -> Result<serde_json::Value, String> {
        let deps = self.dependencies(None);
        let resolved = resolve_model_runtime_with(&deps, provider_id, model_id, None, None)?;
        serde_json::to_value(&resolved.model).map_err(|err| err.to_string())
    }

    /// [`Self::stream_child`] at the child's thinking level (pi `Agent`: `reasoning` is the level
    /// unless it is `off`).
    pub fn stream_child_with_thinking(
        &self,
        provider_id: &str,
        model_id: &str,
        thinking_level: Option<&str>,
        system_prompt: String,
        messages: Vec<Message>,
        tools: Vec<aiden_pi_ai::Tool>,
    ) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        let options = aiden_pi_ai::SimpleStreamOptions {
            reasoning: thinking_level.filter(|level| *level != "off").map(str::to_owned),
            ..aiden_pi_ai::SimpleStreamOptions::default()
        };
        self.stream_side_call(provider_id, model_id, options, system_prompt, messages, tools)
    }

    /// One model call outside any chat's turn, sent with exactly `options`. A call that runs once
    /// takes them from `one_off_call_options`, so it writes no prompt cache.
    pub fn stream_side_call(
        &self,
        provider_id: &str,
        model_id: &str,
        options: aiden_pi_ai::SimpleStreamOptions,
        system_prompt: String,
        messages: Vec<Message>,
        tools: Vec<aiden_pi_ai::Tool>,
    ) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        let deps = self.dependencies(None);
        let resolved = resolve_model_runtime_with(&deps, provider_id, model_id, None, None)?;
        let context =
            Context { system_prompt: Some(system_prompt), messages, tools: (!tools.is_empty()).then_some(tools) };
        let abort = self.stream_shutdown.new_abort();
        let base_options =
            RuntimeStreamOptions { options, abort: Some(abort.clone()), ..RuntimeStreamOptions::default() };
        let stream_result: Mutex<Option<Result<aiden_pi_ai::EventStream, String>>> = Mutex::new(None);
        let resolved_streams = Arc::clone(&resolved.streams);
        let runtime_options = build_agent_runtime_options(
            "",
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
        let call_opts = Object::new();
        (runtime_options.stream_fn)(&resolved.model, &Value::Null, Some(&call_opts));
        drop(runtime_options);
        let stream = stream_result
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .ok_or_else(|| "Model runtime did not invoke stream_simple.".to_owned())??;
        Ok((stream, abort))
    }
}

impl PiRuntime {
    /// TS `SubagentRuntimeRegistry.childStreamOptions` for a chat's helper: its requests wait out
    /// provider usage limits as the parent chat's would (the wait is the chat's), the chat's
    /// spending limit is checked again before every send (also after Retry now), and each
    /// response's cost counts toward the chat (`createSpendingMeter({ owner: chat })`).
    #[allow(clippy::too_many_arguments, reason = "mirrors stream_child_with_thinking plus the owning chat")]
    pub fn stream_child_for_chat(
        &self,
        chat_id: &str,
        provider_id: &str,
        model_id: &str,
        thinking_level: Option<&str>,
        system_prompt: String,
        messages: Vec<Message>,
        tools: Vec<aiden_pi_ai::Tool>,
    ) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        let Some(bridge) = self.usage_limits.clone().filter(|_| !chat_id.is_empty()) else {
            return self.stream_child_with_thinking(
                provider_id,
                model_id,
                thinking_level,
                system_prompt,
                messages,
                tools,
            );
        };
        let resolved = resolve_model_runtime_with(&self.dependencies(None), provider_id, model_id, None, None)?;
        let model = resolved.model.clone();
        let local = aiden_provider_prefs::helpers::is_local_provider_deployment(
            resolved.provider.deployment.as_deref(),
            Some(resolved.provider.base_url.as_str()),
        );
        let meter = aiden_limits::meter::SpendingMeter::new(aiden_limits::meter::SpendingMeterOptions {
            spending: bridge.limits.spending.clone(),
            owner: aiden_limits::spending_core::SpendingOwner::chat(chat_id),
            counts: Box::new(move || Ok(!local)),
            refuse: false,
        });
        let (tx, rx) = std::sync::mpsc::channel::<AssistantMessageEvent>();
        let abort = self.stream_shutdown.new_abort();
        let gate_abort = aiden_limits::usage_limit_gate::AbortSignal::new();
        let active_abort: Arc<Mutex<Option<AbortHandle>>> = Arc::new(Mutex::new(None));
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            // pi's `AbortSignal` is a flag: watch it while the request (or its wait) is open.
            let abort = abort.clone();
            let gate_abort = gate_abort.clone();
            let active_abort = Arc::clone(&active_abort);
            let finished = Arc::clone(&finished);
            tokio::spawn(async move {
                while !abort.is_aborted() && !finished.load(std::sync::atomic::Ordering::Acquire) {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                if abort.is_aborted() {
                    gate_abort.abort();
                    if let Some(handle) = active_abort.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                        handle.abort();
                    }
                }
            });
        }
        let runtime = self.clone();
        let chat_id = chat_id.to_owned();
        let provider_id = provider_id.to_owned();
        let model_id = model_id.to_owned();
        let thinking_level = thinking_level.map(str::to_owned);
        std::thread::spawn(move || {
            run_usage_limited_attempts(
                runtime,
                bridge,
                model,
                chat_id,
                gate_abort,
                active_abort,
                |event| {
                    if let AssistantMessageEvent::Done { message, .. }
                    | AssistantMessageEvent::Error { error: message, .. } = &event
                    {
                        meter.count(Some(message.usage.cost.total));
                    }
                    tx.send(event).is_ok()
                },
                |attempt_runtime| {
                    attempt_runtime.stream_child_with_thinking(
                        &provider_id,
                        &model_id,
                        thinking_level.as_deref(),
                        system_prompt.clone(),
                        messages.clone(),
                        tools.clone(),
                    )
                },
            );
            finished.store(true, std::sync::atomic::Ordering::Release);
        });
        Ok((aiden_pi_ai::EventStream::new(rx, abort.clone()), abort))
    }
}

/// A standalone completion's own stream options (`completeSimple`'s `cacheRetention`, `maxTokens`).
#[derive(Default)]
struct CompleteOptions {
    cache_retention: Option<aiden_pi_ai::CacheRetention>,
    max_tokens: Option<f64>,
    /// `SimpleStreamOptions.temperature`; `None` sends the provider's default.
    temperature: Option<f64>,
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

impl StreamFn for PiRuntime {
    fn stream<'a, 'b>(&'a self, request: StreamRequest) -> BoxFuture<'b, Result<AssistantEventStream, AgentError>>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async move {
            if aiden_acp::shared::is_acp_harness_api(&request.model.api) {
                let Some(acp) = &self.acp else {
                    return Err(AgentError::new("Google Antigravity runtime is not configured."));
                };
                return acp.stream(request);
            }
            let Some(bridge) = self.usage_limits.clone() else {
                // The request's `cacheRetention` (a side call's "short", a one-off's "none")
                // reaches pi-ai's options; `None` keeps the provider default.
                let retention =
                    CompleteOptions { cache_retention: request.cache_retention, ..CompleteOptions::default() };
                let (mut events, abort) = self
                    .start_with_options(
                        &request.model,
                        request.messages,
                        request.reasoning,
                        request.session_id.as_deref(),
                        request.api_key,
                        retention,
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
                return Ok(stream.boxed());
            };

            let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<AssistantMessageEvent>();
            let runtime = self.clone();
            let gate_abort = aiden_limits::usage_limit_gate::AbortSignal::new();
            let active_abort: Arc<Mutex<Option<aiden_pi_ai::AbortHandle>>> = Arc::new(Mutex::new(None));
            let signal_for_cancel = request.signal.clone();
            let gate_abort_for_cancel = gate_abort.clone();
            let active_abort_for_cancel = Arc::clone(&active_abort);
            tokio::spawn(async move {
                signal_for_cancel.cancelled().await;
                gate_abort_for_cancel.abort();
                if let Some(handle) = active_abort_for_cancel.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                    handle.abort();
                }
            });

            std::thread::spawn(move || {
                let chat_id = request.session_id.clone().unwrap_or_default();
                let model = request.model.clone();
                run_usage_limited_attempts(
                    runtime,
                    bridge,
                    model,
                    chat_id,
                    gate_abort,
                    active_abort,
                    |event| tx.send(event).is_ok(),
                    |attempt_runtime| {
                        attempt_runtime.start_with_options(
                            &request.model,
                            request.messages.clone(),
                            request.reasoning.clone(),
                            request.session_id.as_deref(),
                            request.api_key.clone(),
                            CompleteOptions { cache_retention: request.cache_retention, ..CompleteOptions::default() },
                        )
                    },
                );
            });

            let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|e| (e, rx)) });
            Ok(stream.boxed())
        })
    }
}

/// TS `withUsageLimitWait(streamFn, limits)` with the chat's `beforeSendRefusal`: one request
/// that waits out a provider usage limit on the shared gate (owner = the chat), rechecks the
/// chat's spending limit before every send (including after Retry now), and forwards the
/// answer's events through `send` (false once the reader is gone). `attempt` sends one request.
#[allow(clippy::too_many_arguments, reason = "the TS closure's captured state, passed whole")]
fn run_usage_limited_attempts(
    runtime: PiRuntime,
    bridge: Arc<UsageLimitWaitBridge>,
    model: Model,
    chat_id: String,
    gate_abort: aiden_limits::usage_limit_gate::AbortSignal,
    active_abort: Arc<Mutex<Option<aiden_pi_ai::AbortHandle>>>,
    send: impl Fn(AssistantMessageEvent) -> bool,
    attempt: impl Fn(&PiRuntime) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String>,
) {
    use aiden_generation_core::contracts::{UsageLimitWaitView, UsageOwner};
    use aiden_limits::usage_limit_stream::{
        ResponseRecorder, UsageLimitStreamOptions, stream_waiting_out_usage_limits, terminal_message,
    };

    let owner = UsageOwner::Chat(chat_id.clone());
    let provider_label = bridge.limits.provider_label_for(&model.provider);
    // `usage-limits:changed` -> the live row's "Waiting for …". A request without a chat shows none.
    let show: Arc<dyn Fn(Event) + Send + Sync> = {
        let (ui, has_chat) = (bridge.ui.clone(), !chat_id.is_empty());
        Arc::new(move |event| {
            if has_chat {
                ui.send(UiEvent::Turns(event));
            }
        })
    };
    let cleared = || Event::UsageLimitCleared { chat_id: chat_id.clone() };
    let now: Arc<dyn Fn() -> f64 + Send + Sync> = {
        let clock = Arc::clone(&bridge.clock);
        Arc::new(move || clock.now_ms() as f64)
    };
    let limits = UsageLimitStreamOptions {
        gate: bridge.limits.gate.clone(),
        owner: owner.clone(),
        provider_label: provider_label.clone(),
        max_wait_ms: {
            let limits = bridge.limits.clone();
            Arc::new(move || limits.max_wait_ms())
        },
        before_send_refusal: (!chat_id.is_empty()).then(|| {
            let (limits, show, chat_id) = (bridge.limits.clone(), Arc::clone(&show), chat_id.clone());
            let check: Arc<dyn Fn() -> Option<String> + Send + Sync> = Arc::new(move || {
                let spending = limits.check_spending_refusal(&owner)?;
                show(Event::UsageLimitSpendingRefused { chat_id: chat_id.clone(), spending: spending.clone() });
                Some(crate::turns::spending_refusal(&spending))
            });
            check
        }),
        now: Arc::clone(&now),
        random: Arc::new(|| {
            let digits: String =
                aiden_core::IdSource::uuid(&aiden_core::RandomIds).chars().filter(|c| *c != '-').take(12).collect();
            u64::from_str_radix(&digits, 16).map_or(0.5, |bits| bits as f64 / (1u64 << 48) as f64)
        }),
        zone: Arc::new(crate::turns::limits::IanaLocalZone::system()),
        on_held: {
            let (show, chat_id) = (Arc::clone(&show), chat_id.clone());
            Some(Arc::new(move |wait: aiden_limits::usage_limit_gate::UsageLimitWait| {
                show(Event::UsageLimitWaiting {
                    chat_id: chat_id.clone(),
                    wait: UsageLimitWaitView {
                        owner: wait.owner,
                        provider_label: wait.provider_label,
                        model_id: wait.model_id,
                        next_try_at: wait.next_try_at,
                        reset_at: wait.reset_at,
                        trying: wait.trying,
                    },
                });
            }))
        },
        on_wait: None,
        on_give_up: None,
        mark_failure: Some(aiden_compaction::mark_usage_limit_failure),
    };

    let mut call = |recorder: &ResponseRecorder| {
        let recorder = recorder.clone();
        let mut attempt_runtime = runtime.clone();
        attempt_runtime.client = attempt_runtime
            .client
            .with_response_observer(Arc::new(move |status, headers| recorder.record(status, &headers)));
        let (events, abort) = attempt(&attempt_runtime)?;
        *active_abort.lock().unwrap_or_else(PoisonError::into_inner) = Some(abort.clone());
        if gate_abort.aborted() {
            abort.abort();
        }
        Ok(events)
    };
    let mut opened = false;
    let mut forward = |event: AssistantMessageEvent| {
        if !std::mem::replace(&mut opened, true) {
            show(cleared());
        }
        let sent = send(event);
        if !sent && let Some(abort) = active_abort.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            abort.abort();
        }
        sent
    };
    let outcome = stream_waiting_out_usage_limits(&model, Some(&gate_abort), &mut call, &limits, &mut forward);
    if let Err(error) = outcome {
        let error = terminal_message(&model, aiden_pi_ai::StopReason::Error, &error, now());
        forward(AssistantMessageEvent::Error { reason: aiden_pi_ai::StopReason::Error, error });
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
                    CompleteOptions {
                        cache_retention,
                        max_tokens: Some(request.max_tokens),
                        temperature: request.temperature,
                    },
                )
                .map_err(AgentError::new)?;
            let signal_for_task = request.signal.clone();
            let abort_for_task = abort.clone();
            let signal = request.signal.clone();
            tokio::spawn(async move {
                signal.cancelled().await;
                abort_for_task.abort();
            });
            let result =
                tokio::task::spawn_blocking(move || drain_stream_result_cancellable(stream, &abort, &signal_for_task))
                    .await
                    .map_err(|e| AgentError::new(e.to_string()))?;
            result.ok_or_else(|| AgentError::new("The model returned no response."))
        })
    }

    /// A side call sent as the continuation of a recorded request: its whole message list
    /// (the parent's system head and tool declarations included) goes out as is, at the
    /// continuation's retention and output cap.
    fn complete_continuation<'a, 'b>(
        &'a self,
        request: aiden_agent_runtime::ContinuationRequest,
    ) -> BoxFuture<'b, Result<AssistantMessage, AgentError>>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async move {
            let options = request.options.stream;
            let (stream, abort) = self
                .start_with_options(
                    &request.model,
                    request.messages,
                    options.reasoning,
                    options.session_id.as_deref(),
                    options.api_key,
                    CompleteOptions {
                        cache_retention: options.cache_retention,
                        max_tokens: options.max_tokens,
                        temperature: options.temperature,
                    },
                )
                .map_err(AgentError::new)?;
            let signal_for_task = request.signal.clone();
            let abort_for_task = abort.clone();
            let signal = request.signal.clone();
            tokio::spawn(async move {
                signal.cancelled().await;
                abort_for_task.abort();
            });
            let result =
                tokio::task::spawn_blocking(move || drain_stream_result_cancellable(stream, &abort, &signal_for_task))
                    .await
                    .map_err(|e| AgentError::new(e.to_string()))?;
            result.ok_or_else(|| AgentError::new("The model returned no response."))
        })
    }
}

const DEFAULT_CHAT_WORKSPACE_ID: &str = "default";

/// `sharedWorkspaceScopeId(folderPath)`: `"ws-" + sha256(canonicalFolder)[..24]`.
pub fn shared_workspace_scope_id(folder: &Path) -> String {
    aiden_memory::shared_workspace_scope_id(folder)
}

/// [`MemoryFactsPort`] backed by `<configDir>/memory/memory-v1.sqlite` (`MAIN_MEMORY_BUSY_TIMEOUT_MS`).
pub struct DesktopMemoryFacts {
    store: Arc<MemoryStore>,
}

impl DesktopMemoryFacts {
    /// Reads the shared store at `<config_dir>/memory` with the desktop's 100 ms lock cap.
    pub fn new(store: Arc<MemoryStore>) -> Self {
        Self { store }
    }
}

impl MemoryFactsPort for DesktopMemoryFacts {
    fn facts(&self, scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
        let MemoryScope::Workspace(scope_id) = scope else { return Ok(Vec::new()) };
        // `always_on` already returns active, unexpired facts newest-first; keep that order.
        let facts = self
            .store
            .always_on(&aiden_memory::MemoryScope::workspace(scope_id.clone()), 6)
            .map_err(|e| PortError(e.to_string()))?;
        Ok(facts
            .into_iter()
            .map(|fact| MemoryFact { id: fact.id, text: fact.text.into(), updated_at: fact.updated_at as f64 })
            .collect())
    }
}

pub(crate) struct ConfigMemoryPolicy<'a> {
    pub(crate) settings_doc: Option<&'a Value>,
    pub(crate) local_doc: Option<&'a Value>,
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
#[derive(Clone)]
pub struct Prompt {
    pub stores: Arc<PortableConfigStores>,
    pub chats: Arc<ChatStore>,
    pub tools: Arc<dyn ToolCatalog>,
    pub workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    pub memory: Arc<dyn MemoryFactsPort>,
    pub stable_heads: Arc<Mutex<StableHeadRegistry>>,
    /// Agent Skills (`buildSystemPrompt`'s skill snapshot).
    pub skills: Option<Arc<aiden_skills::HostSkills>>,
    /// Per-turn runtime extensions (`ask_user_question`, `rpiv-todo`, `advisor`, `display_image`, `AGENTS.md`).
    pub extensions: Option<Arc<crate::turns::extensions::DesktopExtensions>>,
    /// `generationGitContext(folderPath).branch`: the branch the workspace prompt states (and the
    /// chat head freezes). `None` states no branch.
    pub git_branch: Option<aiden_chat_orchestration::prompt::GitBranchLookup>,
    /// Started-chat links (`startedChatApprovalCeiling`): the prompt states the access the chat's
    /// ceiling leaves it (a chat-only ceiling is No Access).
    pub child_links: Option<Arc<aiden_chat_orchestration::child_chats::links::ChatLinkStore>>,
}

/// The prompt's git branch lookup over `git` (`generationGitContext`): any Git failure states
/// no branch.
/// `generationGitContext` over the app's one `gitInfo` service (`Services.git`), so the prompt
/// reads the same one-second display cache Electron's module service keeps.
pub fn git_branch_lookup(
    git: Arc<aiden_git::service::GitService>,
) -> aiden_chat_orchestration::prompt::GitBranchLookup {
    Arc::new(move |folder: &Path| {
        let cancel = aiden_git::cancel::CancelToken::new();
        let folder = folder.to_string_lossy();
        aiden_git::generation::generation_git_context(Some(&folder), &cancel, &|cwd, cancel| {
            git.info(Path::new(cwd), Some(cancel))
        })
        .ok()
        .and_then(|info| info.branch)
    })
}

impl Prompt {
    /// `memoryEnabledForChat(configStore, chat)` and the chat's memory scope, read now: the store
    /// and scope the chat's always-on memory block reads, or `None` while memory is off for it.
    fn memory_for_chat(&self, chat_id: &str) -> Option<(Arc<dyn MemoryFactsPort>, MemoryScope)> {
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
        let policy_reader = ConfigMemoryPolicy { settings_doc: settings_doc.as_ref(), local_doc: local_doc.as_ref() };
        if !memory_enabled_for_chat(&policy_reader, bot_id.as_deref(), Some(&workspace_id)) || bot_id.is_some() {
            return None;
        }
        let scope = aiden_memory::memory_scope_for_chat(Some(&workspace_id), None, folder.as_deref(), no_workspace)
            .ok()
            .map(|scope| MemoryScope::Workspace(scope.id))?;
        Some((Arc::clone(&self.memory), scope))
    }

    /// The chat's workspace folder, approval mode, Agent Skills snapshot, tools and memory scope,
    /// as one turn states them (`llm-client.ts` `currentChatState` inputs).
    fn turn_inputs(&self, chat_id: &str, memory_override: Option<&dyn MemoryFactsPort>) -> PromptTurnInputs {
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
        // `generationApprovalPolicy({ ceiling })`: a started chat never gets more than its lead allowed.
        let ceiling = self.child_links.as_deref().and_then(|links| {
            crate::child_chats::started_chat_approval_ceiling(links, &self.chats, &self.stores, chat_id)
        });
        let policy = aiden_approvals::run_approval::with_approval_ceiling(
            workspace_approval_policy(ws, global_mode),
            ceiling.as_ref(),
        );
        // `legacyAccessOf(generationApprovalPolicy(...))` (llm-client.ts): Never ask with both
        // Mac grants is full access, whether the policy came from `approvalMode` or a legacy
        // `permission: "full"` workspace.
        let full = policy.mode == aiden_approvals::approval_mode::ApprovalMode::Never
            && policy.mac_grants.contains(&aiden_approvals::approval_mode::MacGrantClass::Shell)
            && policy.mac_grants.contains(&aiden_approvals::approval_mode::MacGrantClass::Files);
        let permission = if folder.is_none() || policy.chat_only {
            ChatSystemPromptPermission::None
        } else if full {
            ChatSystemPromptPermission::Full
        } else {
            ChatSystemPromptPermission::Ask
        };

        let tools: Vec<AdmittedTool> = self.tools.tools(chat_id).into_iter().map(AdmittedTool::new).collect();
        let allow_workspace_skills = permission != ChatSystemPromptPermission::None;
        let skill_snapshot =
            self.skills.as_ref().and_then(|skills| skills.prompt_snapshot(&workspace_id, allow_workspace_skills));

        let policy_reader = ConfigMemoryPolicy { settings_doc: settings_doc.as_ref(), local_doc: local_doc.as_ref() };
        let memory_allowed = memory_enabled_for_chat(&policy_reader, bot_id.as_deref(), Some(&workspace_id));
        let scope = if memory_allowed && bot_id.is_none() {
            aiden_memory::memory_scope_for_chat(Some(&workspace_id), None, folder.as_deref(), no_workspace)
                .ok()
                .map(|scope| MemoryScope::Workspace(scope.id))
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
        let memory = match (memory_port, scope) {
            (Some(port), Some(scope)) => Some((port, scope)),
            _ => None,
        };
        // The prompt's memory extension declares `recall_memory` itself (`createMemoryExtension`),
        // and the chat's live tools already offer the memory tools: the assembly refuses a tool
        // declared twice, so the base list leaves that one tool to the extension (as TS's base
        // `tools` never carries extension tools).
        let mut tools: Vec<AdmittedTool> = tools;
        if memory.is_some() {
            tools.retain(|tool| tool.name() != aiden_chat_orchestration::prompt::RECALL_MEMORY_TOOL_NAME);
        }
        let skills_enabled = aiden_skills::skills_enabled_from_settings(settings_doc.as_ref());
        let folder_path = folder.map(|path| path.to_string_lossy().into_owned());
        // `generationGitContext(permission !== "none" ? folderPath : undefined)`.
        let branch = aiden_chat_orchestration::prompt::turn_git_branch(
            self.git_branch.as_ref(),
            folder_path.as_deref(),
            permission,
        );
        PromptTurnInputs {
            folder_path,
            branch,
            no_workspace,
            permission,
            skill_snapshot,
            tools,
            memory,
            journaled: skills_enabled,
        }
    }

    fn assemble_with_optional_memory(
        &self,
        chat_id: &str,
        memory_override: Option<&dyn MemoryFactsPort>,
    ) -> (String, Option<Object>) {
        let inputs = self.turn_inputs(chat_id, memory_override);
        let tool_names: Vec<String> = inputs.tools.iter().map(|t| t.name().to_owned()).collect();
        let base_input = WorkspaceChatBasePromptInput {
            folder_path: inputs.folder_path.clone(),
            branch: inputs.branch.clone(),
            permission: Some(inputs.permission),
            skill_snapshot: inputs.skill_snapshot.clone(),
            tool_names: Vec::new(),
            no_workspace: inputs.no_workspace,
        };
        let has_computer_use = tool_names.iter().any(|n| n == aiden_computer_use::contract::COMPUTER_USE_TOOL_NAME);
        let append_cu_guidance = |mut prompt: String| {
            if has_computer_use && !prompt.contains(aiden_computer_use::contract::COMPUTER_USE_AGENT_GUIDANCE) {
                prompt.push_str("\n\n");
                prompt.push_str(aiden_computer_use::contract::COMPUTER_USE_AGENT_GUIDANCE);
            }
            prompt
        };
        // `allowOnDemandTools: !preparedBotContext` (no Bot turn runs here); the controller only
        // engages once `codemode` is declared, as in `chat-prompt-assembly.ts`.
        match assemble_workspace_prompt_with_memory(
            &base_input,
            inputs.tools,
            inputs.memory.as_ref().map(|(port, scope)| (Arc::clone(port), scope)),
            Vec::new(),
            None,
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
                (append_cu_guidance(assembly.system_prompt), Some(meter))
            }
            Err(_) => {
                let base = build_workspace_chat_base_prompt(&WorkspaceChatBasePromptInput { tool_names, ..base_input });
                self.stable_heads.lock().unwrap_or_else(PoisonError::into_inner).remember(chat_id, None);
                (append_cu_guidance(base.system_prompt), None)
            }
        }
    }
}

/// One turn's workspace inputs, before prompt assembly.
struct PromptTurnInputs {
    folder_path: Option<String>,
    /// The git branch the prompt states (`git.branch ?? null`).
    branch: Option<String>,
    no_workspace: bool,
    permission: ChatSystemPromptPermission,
    skill_snapshot: Option<aiden_chat_orchestration::prompt::SkillRegistrySnapshot>,
    tools: Vec<AdmittedTool>,
    memory: Option<(Arc<dyn MemoryFactsPort>, MemoryScope)>,
    journaled: bool,
}

impl Prompt {
    /// The Assistant persona, or the workspace prompt of an approved project automation, under the
    /// contract of the surface the reply goes to (`llm-client.ts`'s `baseSystemPrompt`).
    fn assistant_base_prompt(
        &self,
        turn: &aiden_chat_orchestration::service::AssistantModeTurn<'_>,
        inputs: &PromptTurnInputs,
    ) -> Option<String> {
        use aiden_chat_orchestration::prompt::{
            AssistantPromptInput, build_assistant_system_prompt, build_system_prompt,
            with_unattended_assistant_contract,
        };
        if turn.mode == "assistant-automation" {
            let folder = inputs.folder_path.as_deref();
            let base = build_system_prompt(
                folder,
                inputs.branch.as_deref(),
                inputs.permission,
                false,
                false,
                None,
                None,
                false,
            );
            return Some(with_unattended_assistant_contract(&base));
        }
        if !matches!(turn.mode, "assistant" | "assistant-unattended") {
            return None;
        }
        // Only the attended Assistant picks servers for an automation, so only it is told them.
        let mcp_inventory = (turn.mode == "assistant")
            .then(|| self.stores.portable.load().ok())
            .flatten()
            .map(|doc| {
                aiden_mcp::assistant::assistant_mcp_server_inventory(
                    &aiden_chat_orchestration::mcp::load_mcp_servers_from_value(&doc),
                )
            })
            .unwrap_or_default();
        Some(build_assistant_system_prompt(&AssistantPromptInput {
            settings_pages: aiden_settings_core::section::assistant_settings_pages(
                &crate::hosts::settings::settings_capabilities(),
            ),
            available_tools: turn.tools.iter().map(|tool| tool.name().to_owned()).collect(),
            mcp_tool_names: turn
                .tools
                .iter()
                .filter(|tool| tool.mcp_identity().is_some())
                .map(|tool| tool.name().to_owned())
                .collect(),
            mcp_inventory,
            unattended: turn.mode == "assistant-unattended",
        }))
    }
}

impl PromptSource for Prompt {
    fn assistant_mode_prompt(
        &self,
        chat_id: &str,
        turn: &aiden_chat_orchestration::service::AssistantModeTurn<'_>,
    ) -> Option<(String, Option<Object>)> {
        use aiden_chat_orchestration::prompt::{
            ChatPromptAssemblyInput, assemble_chat_prompt, create_memory_extension,
        };
        let inputs = self.turn_inputs(chat_id, None);
        let base_prompt = self.assistant_base_prompt(turn, &inputs)?;
        // Memory that cannot be read is left out; the turn still runs under the Assistant's prompt.
        let extensions = inputs
            .memory
            .as_ref()
            .and_then(|(port, scope)| create_memory_extension(Arc::clone(port), scope).ok())
            .into_iter()
            .collect();
        let assembly = assemble_chat_prompt(&ChatPromptAssemblyInput {
            base_prompt: base_prompt.clone(),
            base_skills: None,
            bot: None,
            tools: inputs.tools,
            base_skill_resources: Vec::new(),
            extensions,
            extension_revision: 0,
            model_options: None,
            allow_on_demand_tools: true,
        })
        .ok();
        let stable_head = assembly.as_ref().and_then(|assembly| assembly.stable_head.as_deref());
        self.stable_heads.lock().unwrap_or_else(PoisonError::into_inner).remember(chat_id, stable_head);
        let Some(assembly) = assembly else { return Some((base_prompt, None)) };
        let mut meter = Object::new();
        meter.insert("memory", assembly.prompt_sections.memory.into());
        Some((assembly.system_prompt, Some(meter)))
    }

    fn system_prompt(&self, chat_id: &str, _model: &Model) -> String {
        self.assemble_with_optional_memory(chat_id, None).0
    }

    /// `subagentWorkspaceRevisionV2(workspace)` for the chat's bound workspace (the same record
    /// the subagent supervisor states as `workspaceRevision`).
    fn side_call_workspace_revision(&self, chat_id: &str) -> Option<String> {
        let bound = self.workspaces.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
        let workspace_id = bound.as_ref().map(|(id, _)| id.clone()).or_else(|| {
            let meta = self.chats.get_meta(chat_id).ok().flatten();
            meta.as_ref().and_then(|m| m.get("workspaceId")).and_then(Value::as_str).map(str::to_owned)
        })?;
        let record = crate::subagent_tools::resolve_workspace_record_in(
            &self.stores,
            &workspace_id,
            bound.as_ref().map(|(_, root)| root.as_path()),
        )?;
        Some(aiden_subagent_tools::file_mutation::workspace_write::subagent_workspace_revision_v2(&record))
    }

    /// `approvedChatMemoryFacts`: `memoryEnabledForChat(...) ? approvedMemoryFactLines([memory]) :
    /// []`, both read at each call, so a fact the person removed or a memory switch turned off is
    /// seen by the next side call.
    fn approved_memory_facts(
        &self,
        chat_id: &str,
    ) -> Option<aiden_agent_runtime::side_call_prefix::ApprovedMemoryFacts> {
        let prompt = self.clone();
        let chat_id = chat_id.to_owned();
        Some(Arc::new(move || {
            let prompt = prompt.clone();
            let chat_id = chat_id.clone();
            Box::pin(async move {
                let Some((store, scope)) = prompt.memory_for_chat(&chat_id) else {
                    return Ok(Vec::new());
                };
                let facts = store.facts(&scope).map_err(|error| error.to_string())?;
                Ok(facts
                    .iter()
                    .map(|fact| aiden_chat_orchestration::prompt::format_memory_fact_line(&fact.id, fact.text.as_str()))
                    .collect())
            })
        }))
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

    /// `planChatTurnState` over the journal's branch, then assembly with the head's memory and
    /// canvas frozen (`withHeadChatState`): a memory write mid-chat joins the next request as a
    /// `<state_update>` and leaves the head's bytes untouched.
    fn plan_chat_turn_head(
        &self,
        chat_id: &str,
        _model: &Model,
        memory: Option<&dyn MemoryFactsPort>,
        branch: &[aiden_agent_runtime::SessionEntry],
        prompt: bool,
    ) -> Option<aiden_chat_orchestration::prompt::PromptHeadPlan> {
        let inputs = self.turn_inputs(chat_id, memory);
        let plan = aiden_chat_orchestration::prompt::plan_workspace_prompt_head(
            aiden_chat_orchestration::prompt::WorkspaceHeadTurn {
                folder_path: inputs.folder_path,
                branch: inputs.branch,
                permission: inputs.permission,
                skill_snapshot: inputs.skill_snapshot,
                no_workspace: inputs.no_workspace,
                tools: inputs.tools,
                memory: inputs.memory,
                extra_extensions: Vec::new(),
                model_options: None,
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
        self.extensions.as_ref().and_then(|ext| ext.agents_instruction_refresher(chat_id))
    }

    fn turn_extensions_for(
        &self,
        chat_id: &str,
        turn: &aiden_chat_orchestration::service::TurnExtensionContext<'_>,
    ) -> Vec<Arc<dyn aiden_agent_runtime::RuntimeExtension>> {
        self.extensions.as_ref().map(|ext| ext.turn_extensions(chat_id, turn)).unwrap_or_default()
    }

    fn turn_tool_refusal(&self, chat_id: &str) -> Option<aiden_chat_orchestration::service::TurnToolRefusalFn> {
        self.extensions.as_ref().and_then(|ext| ext.turn_tool_refusal(chat_id))
    }

    fn on_tool_call_stream(&self, chat_id: &str, event: aiden_chat_orchestration::service::ToolCallStreamEvent) {
        if let Some(ext) = self.extensions.as_ref() {
            ext.on_tool_call_stream(chat_id, event);
        }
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

impl AskPolicy {
    /// `startedChatApprovalCeiling(chatId, startedBy)`, read on every reviewed call.
    fn started_chat_ceiling(&self, chat_id: &str) -> Option<aiden_approvals::run_approval::ApprovalCeiling> {
        crate::child_chats::started_chat_approval_ceiling(
            self.child_links.as_deref()?,
            self.chats.as_deref()?,
            &self.stores,
            chat_id,
        )
    }

    /// A `computer_use` call after its access gate ([`ApprovalPolicy::tool_access_gate`]) let it
    /// through: `workspaceToolApproval` has nothing more to ask (a hook's ask still adds its own
    /// card in the service).
    fn computer_use_access(&self, _chat_id: &str, tool_name: &str) -> Option<ApprovalNeed> {
        self.computer_use.as_ref()?;
        (tool_name == aiden_computer_use::contract::COMPUTER_USE_TOOL_NAME).then_some(ApprovalNeed::Allow)
    }
}

/// Evaluates every workspace and web tool call through the 9-step `workspace_tool_approval` gate.
pub struct AskPolicy {
    /// Persistent settings and workspace policies.
    pub stores: Arc<PortableConfigStores>,
    /// Chat store (for persisted per-chat Computer Use grants).
    pub chats: Option<Arc<ChatStore>>,
    /// Started-chat links (`startedChatApprovalCeiling`): a chat another chat started runs
    /// under its stored ceiling narrowed by its lead's policy now.
    pub child_links: Option<Arc<aiden_chat_orchestration::child_chats::links::ChatLinkStore>>,
    /// Live run taints (`leadRunTaint`): each chat's run registers here as it starts.
    pub run_taints: Option<Arc<crate::child_chats::LiveRunTaints>>,
    /// Computer Use readiness and per-stream access state (`access-gate.ts`).
    pub computer_use: Option<Arc<crate::computer_use::DesktopComputerUse>>,
    /// Chat id → (workspace id, folder).
    pub workspaces: Arc<Mutex<HashMap<String, (String, std::path::PathBuf)>>>,
    /// The home folder (`homedir()` in `commandReadingForCall`), read once at launch.
    pub home: std::path::PathBuf,
    /// Names the images a `generate_image` call sends on its card.
    pub extensions: Option<Arc<crate::turns::extensions::DesktopExtensions>>,
}

impl ApprovalPolicy for AskPolicy {
    fn started_chat_run_trust(
        &self,
        chat_id: &str,
    ) -> aiden_chat_orchestration::child_chats::service::StartedChatRunTrust {
        match self.child_links.as_deref() {
            Some(links) => crate::child_chats::started_chat_run_trust(links, chat_id),
            None => aiden_chat_orchestration::child_chats::service::StartedChatRunTrust {
                tainted: false,
                judge_trusted: true,
            },
        }
    }

    fn register_live_run_taint(&self, chat_id: &str, tainted: Arc<dyn Fn() -> bool + Send + Sync>) {
        if let Some(taints) = &self.run_taints {
            taints.register(chat_id, tainted);
        }
    }

    fn interrupted_child_chat_starts(&self, lead_chat_id: &str, call_keys: &[String]) -> Option<String> {
        aiden_chat_orchestration::child_chats::service::interrupted_starts_note(
            self.child_links.as_deref()?,
            lead_chat_id,
            call_keys,
        )
    }

    fn review(&self, chat_id: &str, tool_name: &str, args: &Object) -> ApprovalNeed {
        if let Some(need) = self.computer_use_access(chat_id, tool_name) {
            return need;
        }
        let ceiling = self.started_chat_ceiling(chat_id);
        crate::turns::tools::review_workspace_tool_call_in_run_with_ceiling(
            &self.stores,
            self.chats.as_deref(),
            &self.workspaces,
            chat_id,
            tool_name,
            "",
            args,
            &aiden_chat_orchestration::run_approval::NoRunApproval,
            ceiling.as_ref(),
        )
    }

    fn review_in_run(
        &self,
        chat_id: &str,
        tool_name: &str,
        tool_call_id: &str,
        args: &Object,
        run: &dyn aiden_chat_orchestration::run_approval::RunApprovalPort,
    ) -> ApprovalNeed {
        if let Some(need) = self.computer_use_access(chat_id, tool_name) {
            return need;
        }
        let ceiling = self.started_chat_ceiling(chat_id);
        let need = crate::turns::tools::review_workspace_tool_call_in_run_with_ceiling(
            &self.stores,
            self.chats.as_deref(),
            &self.workspaces,
            chat_id,
            tool_name,
            tool_call_id,
            args,
            run,
            ceiling.as_ref(),
        );
        match &self.extensions {
            Some(extensions) if tool_name == "generate_image" => {
                extensions.disclose_image_references(chat_id, args, need)
            }
            _ => need,
        }
    }

    /// `parseApprovalModel((await configStore.getSettings()).approvalModel)`.
    fn approval_model(&self) -> Option<(String, String)> {
        let settings = self.stores.settings.load().ok()?;
        aiden_approvals::approval_mode::parse_approval_model(settings.get("settings")?.get("approvalModel")?)
    }

    /// `commandReadingForCall(...)` with the chat's workspace and the home directory.
    fn command_reading(
        &self,
        chat_id: &str,
        tool_name: &str,
        args: &Object,
    ) -> Option<aiden_shared::command_reading::CommandReading> {
        crate::turns::tools::command_reading_for_call(&self.workspaces, Some(&self.home), chat_id, tool_name, args)
    }

    /// `workspaceAutoWouldJudge(workspaceGateInput)` at the card that was shown.
    fn auto_would_judge(
        &self,
        chat_id: &str,
        tool_name: &str,
        args: &Object,
        run: &dyn aiden_chat_orchestration::run_approval::RunApprovalPort,
    ) -> bool {
        let ceiling = self.started_chat_ceiling(chat_id);
        crate::turns::tools::auto_would_judge_in_run_with_ceiling(
            &self.stores,
            &self.workspaces,
            chat_id,
            tool_name,
            args,
            run,
            ceiling.as_ref(),
        )
    }

    /// `authorizeComputerUseAccess(context.toolCall.id, signal, runApproval?.mode)`: the stream's
    /// once-per-chat Computer Use access gate, with the run's approval mode read now.
    fn tool_access_gate(
        &self,
        chat_id: &str,
        tool_name: &str,
    ) -> Option<Arc<dyn aiden_chat_orchestration::service::ToolAccessGate>> {
        let computer_use = self.computer_use.as_ref()?;
        (tool_name == aiden_computer_use::contract::COMPUTER_USE_TOOL_NAME).then(|| {
            computer_use.access_gate(Some(crate::turns::tools::computer_use_run_mode(
                &self.stores,
                &self.workspaces,
                chat_id,
            )))
        })
    }
}

/// The per-chat model-context journals. Persistent sessions delegate to
/// [`aiden_compaction::PersistentSessions`]: Pi 0.87.1 JSONL journals kept by the ported
/// `piCompactionSessionStore` (newest valid journal, corrupt-duplicate quarantine, private
/// modes, ownership index and deletion), with the v3 → v4 migration on open. Plan D11
/// (do no harm): the store stays rooted in the Rust-owned
/// `<userData>/rust-runs/pi-compaction-sessions/`, never Electron's `pi-compaction-sessions/`.
/// Rust turns now write the `aiden.chat-message.v1` markers (the input's marker inside its
/// journal append, the persisted assistant's through [`Sessions::mark_visible_message`]), so a
/// later move to the shared root will not make Electron re-append history.
/// A v0.1 `rust-runs/<chat_id>.json` journal is migrated into the chat's empty Pi journal on
/// first open and kept as `<chat_id>.json.migrated-to-pi` until the chat is deleted.
/// Uncommitted transactions roll back on open.
pub struct Sessions {
    /// The profile's Pi journals (and the v0.1 journals they migrate from); `None` keeps the
    /// v0.1 in-memory journals (tests and hosts without a userData folder).
    persistent: Option<PersistentSessions>,
    /// Chat id → the saved history a fresh journal starts from.
    pub seeds: Arc<Mutex<HashMap<String, Vec<AgentMessage>>>>,
    /// Chat id → visible chat messages for skill-free projection when `skillsEnabled === false`.
    pub visible_history: Arc<Mutex<HashMap<String, Vec<aiden_protocol::ChatMessage>>>>,
    /// Profile stores, read on open to check `settings.skillsEnabled`.
    stores: Option<Arc<PortableConfigStores>>,
    /// The chat store, read on a Skills-off open for the fork's saved summary.
    chats: Option<Arc<ChatStore>>,
    open: Mutex<HashMap<String, Arc<dyn SessionPort>>>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn aiden_core::IdSource>,
}

pub use aiden_compaction::{PI_COMPACTION_SESSIONS_DIR, RUST_RUNS_MIGRATED_SUFFIX};

/// Drive a journal future from synchronous host code (inside or outside the tokio runtime).
fn block_on_journal<F: Future>(future: F) -> Result<F::Output, String> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => Ok(tokio::task::block_in_place(|| handle.block_on(future))),
        Err(_) => {
            let runtime =
                tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            Ok(runtime.block_on(future))
        }
    }
}

impl Sessions {
    /// In-memory journals stamped with `clock` and `ids`.
    pub fn new(clock: Arc<dyn Clock>, ids: Arc<dyn aiden_core::IdSource>) -> Self {
        Self {
            persistent: None,
            seeds: Arc::default(),
            visible_history: Arc::default(),
            stores: None,
            chats: None,
            open: Mutex::new(HashMap::new()),
            clock,
            ids,
        }
    }

    /// Persistent Pi journals under `user_data/rust-runs/pi-compaction-sessions` (and the v0.1
    /// `rust-runs/` journals they migrate from), the same factory `aiden serve` uses.
    pub fn persistent(
        user_data: impl Into<PathBuf>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn aiden_core::IdSource>,
    ) -> Self {
        Self {
            persistent: Some(PersistentSessions::new(user_data, clock.clone(), ids.clone())),
            seeds: Arc::default(),
            visible_history: Arc::default(),
            stores: None,
            chats: None,
            open: Mutex::new(HashMap::new()),
            clock,
            ids,
        }
    }

    /// Reads `settings.skillsEnabled` from `stores` on session open so disabled-Skills turns run
    /// on `projectVisibleHistoryWithoutSkills` instead of exposing earlier expanded skill inputs.
    pub fn with_skill_projection(mut self, stores: Arc<PortableConfigStores>) -> Self {
        self.stores = Some(stores);
        self
    }

    /// A Skills-off turn's projection places the fork's ready summary after the last copied
    /// message (`projectVisibleHistoryWithoutSkills(…, forkSummary)`).
    pub fn with_fork_summaries(mut self, chats: Arc<ChatStore>) -> Self {
        self.chats = Some(chats);
        self
    }

    /// Records the chat's prior visible messages for the next [`SessionFactory::open`] (TS
    /// `priorVisibleMessages`): with Skills off, the turn runs on these instead of the journal, so
    /// every path that opens a session for a turn or a compaction must record them first.
    pub fn record_visible_history(&self, chat_id: &str, history: &[Value]) {
        let visible: Vec<aiden_protocol::ChatMessage> =
            history.iter().filter_map(|value| aiden_json::from_value_ref(value).ok()).collect();
        self.visible_history.lock().unwrap_or_else(PoisonError::into_inner).insert(chat_id.to_owned(), visible);
    }

    /// Whether `chat_id` already has a journal or an in-memory session (a phone turn seeds only a
    /// fresh one, like `aiden serve`'s `Sessions::is_open`).
    pub fn is_open(&self, chat_id: &str) -> bool {
        match &self.persistent {
            Some(persistent) => persistent.is_open(chat_id),
            None => self.open.lock().unwrap_or_else(PoisonError::into_inner).contains_key(chat_id),
        }
    }

    /// Removes `chat_id`'s open handle, seeds, its Pi journals (with backups, quarantined copies
    /// and index entry) and its v0.1 `rust-runs/` files + sidecars.
    /// The profile's Pi journal store (`piCompactionSessionStore`), when persistent.
    pub fn pi_store(&self) -> Option<Arc<aiden_compaction::session_store::PiCompactionSessionStore>> {
        self.persistent.as_ref().map(|persistent| persistent.pi().clone())
    }

    pub fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id);
        self.seeds.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id);
        if let Some(persistent) = &self.persistent {
            persistent.delete_chat(chat_id)?;
        }
        Ok(())
    }

    /// Prunes Pi journals and orphan `rust-runs/<chat_id>.json` journals absent from `valid`.
    pub fn reconcile_chats(&self, valid: &BTreeSet<String>) -> Result<(), String> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner).retain(|id, _| valid.contains(id));
        self.seeds.lock().unwrap_or_else(PoisonError::into_inner).retain(|id, _| valid.contains(id));
        match &self.persistent {
            Some(persistent) => persistent.reconcile_chats(valid),
            None => Ok(()),
        }
    }

    /// Records `aiden.chat-message.v1` for a visible chat message already journaled (the
    /// persisted assistant), so `syncChatMessagesToPiSession` never re-appends history.
    pub fn mark_visible_message(&self, chat_id: &str, visible_chat_message_id: &str) -> Result<bool, String> {
        match &self.persistent {
            Some(persistent) => persistent.mark_visible_message(chat_id, visible_chat_message_id),
            None => Ok(false),
        }
    }

    /// `recordWorkspaceAttached(chatId, info)`: tells a chat with a journal where its files are now.
    pub fn record_workspace_attached(&self, chat_id: &str, boundary: &Value) -> Result<bool, String> {
        match (&self.persistent, aiden_compaction::workspace_attached::WorkspaceAttachedBoundary::parse(boundary)) {
            (Some(persistent), Some(boundary)) => persistent.record_workspace_attached(chat_id, &boundary),
            _ => Ok(false),
        }
    }

    /// The open journal's active branch as entry JSON (`rpiv-todo` replays its state from it).
    pub fn branch_values(&self, chat_id: &str) -> Result<Vec<Value>, String> {
        match &self.persistent {
            Some(persistent) => persistent.branch_values(chat_id),
            None => Err("This host keeps in-memory journals only.".into()),
        }
    }

    /// The open journal's context messages (tests and diagnostics).
    pub fn context_messages(&self, chat_id: &str) -> Result<Vec<AgentMessage>, String> {
        match &self.persistent {
            Some(persistent) => persistent.context_messages(chat_id),
            None => Err("This host keeps in-memory journals only.".into()),
        }
    }
}

pub use aiden_chat_orchestration::history::seed_message;

impl Sessions {
    /// The chat's journal itself, whatever Settings say about Skills.
    ///
    /// # Errors
    /// The journal could not be opened.
    pub fn open_journal(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        let seed = self.seeds.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id).unwrap_or_default();
        if let Some(persistent) = &self.persistent {
            persistent.open(chat_id, seed)
        } else {
            let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(existing) = open.get(chat_id) {
                Ok(existing.clone())
            } else {
                let session = Arc::new(MemorySession::new(chat_id, self.clock.clone(), self.ids.clone()));
                if !seed.is_empty() {
                    block_on_journal(async {
                        recover_uncommitted_transaction(session.as_ref()).await.map_err(|error| error.0)?;
                        for message in &seed {
                            session.append_message(message).await.map_err(|error| error.0)?;
                        }
                        Ok::<(), String>(())
                    })??;
                }
                let port: Arc<dyn SessionPort> = session;
                open.insert(chat_id.to_owned(), port.clone());
                Ok(port)
            }
        }
    }
}

impl SessionFactory for Sessions {
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        let visible =
            self.visible_history.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id).unwrap_or_default();
        let session = self.open_journal(chat_id)?;
        let skills_enabled = self
            .stores
            .as_ref()
            .map(|stores| aiden_skills::skills_enabled_from_settings(stores.settings.load().ok().as_ref()))
            .unwrap_or(true);
        if !skills_enabled {
            let model = aiden_generation_core::messages::PiModelRef {
                api: String::new(),
                provider: String::new(),
                id: String::new(),
            };
            let fork_summary = self
                .chats
                .as_ref()
                .and_then(|chats| aiden_chat_orchestration::generation::pi_turn::saved_fork_summary(chats, chat_id));
            let projected = block_on_journal(
                aiden_compaction::visible_projection::project_visible_history_without_skills_with_fork_summary(
                    session,
                    &visible,
                    &model,
                    fork_summary.as_ref(),
                ),
            )?
            .map_err(|e| e.0)?;
            return Ok(Arc::new(projected));
        }
        Ok(session)
    }
}

/// Sends requests for one loopback origin to another (the e2e fixture's
/// `AIDEN_E2E_LMSTUDIO_REDIRECT_ORIGIN`): the profile keeps the original URL while the requests
/// reach the test's fake provider. Only tests set one; the app never does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginRedirect {
    /// `http://127.0.0.1:1234`. [`EVERY_PROVIDER`](Self::EVERY_PROVIDER) is each `https` address.
    pub from: String,
    /// The fake provider's origin.
    pub to: String,
}

impl OriginRedirect {
    /// The `from` of a redirect that sends each `https://host/path` to `/host/path`.
    pub const EVERY_PROVIDER: &str = "https://";

    /// `url` with `from` replaced by `to` when it starts with `from`.
    pub fn apply(&self, url: &str) -> String {
        match url.strip_prefix(&self.from) {
            Some(rest) if self.from == Self::EVERY_PROVIDER => format!("{}/{rest}", self.to),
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
    use aiden_agent_runtime::session::{CompactionAppend, EntryKind};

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

    struct FixedFacts;
    impl MemoryFactsPort for FixedFacts {
        fn facts(&self, _scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
            Ok(vec![
                MemoryFact { id: "m-new".into(), text: "Use rustfmt first.".into(), updated_at: 200.0 },
                MemoryFact { id: "m-old".into(), text: "Older preference.".into(), updated_at: 100.0 },
            ])
        }
    }

    /// A desktop prompt over a temp profile with one workspace chat, whose tool catalog is `tools`.
    fn prompt_fixture(
        tools: Vec<Arc<dyn aiden_agent_core::AgentTool>>,
    ) -> (Prompt, Arc<Mutex<StableHeadRegistry>>, tempfile::TempDir) {
        struct Catalog(Vec<Arc<dyn aiden_agent_core::AgentTool>>);
        impl ToolCatalog for Catalog {
            fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn aiden_agent_core::AgentTool>> {
                self.0.clone()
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
            tools: Arc::new(Catalog(tools)),
            workspaces,
            memory: Arc::new(FixedFacts),
            stable_heads: stable_heads.clone(),
            skills: None,
            extensions: None,
            git_branch: None,
            child_links: None,
        };
        (prompt, stable_heads, temp)
    }

    #[test]
    fn prompt_registers_stable_head_and_keeps_memory_newest_first() {
        let (prompt, stable_heads, _temp) = prompt_fixture(Vec::new());
        let model = Model::default();
        let (system_prompt, meter) = prompt.assemble_prompt_with_memory("c1", &model, None);
        let new_pos = system_prompt.find("Use rustfmt first.").expect("newest fact included");
        let old_pos = system_prompt.find("Older preference.").expect("older fact included");
        assert!(new_pos < old_pos, "always-on facts stay newest-first");
        assert!(meter.as_ref().and_then(|m| m.get("memory")).and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
        assert!(stable_heads.lock().unwrap().head_for(Some("c1")).is_some());
    }

    /// The chat's live tools already offer `recall_memory` (`memory_tools`), and the prompt's memory
    /// extension declares it too; the assembly must not read that as a duplicate (which would fall
    /// back to the memory-free base prompt) or send the always-on block twice.
    #[test]
    fn prompt_keeps_the_memory_block_when_the_chat_already_offers_the_memory_tools() {
        let tool = Arc::new(aiden_agent_testkit::FakeTool::text("recall_memory", "none"));
        let (prompt, stable_heads, _temp) = prompt_fixture(vec![tool as Arc<dyn aiden_agent_core::AgentTool>]);
        let model = Model::default();
        let (system_prompt, meter) = prompt.assemble_prompt_with_memory("c1", &model, None);
        assert!(system_prompt.contains("Use rustfmt first."), "the always-on block reaches system: {system_prompt}");
        assert_eq!(system_prompt.matches("Use rustfmt first.").count(), 1, "stated once: {system_prompt}");
        assert!(meter.as_ref().and_then(|m| m.get("memory")).and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
        assert!(stable_heads.lock().unwrap().head_for(Some("c1")).is_some());
    }

    /// Pi journals (`*.jsonl`, not backups or quarantined copies) under the store root owned by
    /// `chat_id` (header id).
    fn pi_journals(user_data: &Path, chat_id: &str) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut dirs = vec![user_data.join("rust-runs").join(PI_COMPACTION_SESSIONS_DIR)];
        while let Some(dir) = dirs.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "jsonl") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    let header = aiden_json::parse(text.lines().next().unwrap()).unwrap();
                    if header.get("id").and_then(Value::as_str) == Some(chat_id) {
                        out.push(path);
                    }
                }
            }
        }
        out
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn sessions_persistent_recovers_reopens_and_reconciles_pi_journals() {
        let temp = tempfile::tempdir().unwrap();
        let clock = Arc::new(aiden_core::FakeClock::new(1_767_225_600_000));
        let ids = Arc::new(aiden_core::SequentialIds::new(1, 1));
        let sessions = Sessions::persistent(temp.path(), clock.clone(), ids.clone());
        lock_seed(&sessions, "keep-1", vec![AgentMessage::user_text("hello", 10.0)]);
        let s1 = sessions.open("keep-1").unwrap();
        assert_eq!(s1.build_context().await.unwrap().messages.len(), 1);
        let journal = pi_journals(temp.path(), "keep-1");
        assert_eq!(journal.len(), 1, "the chat's session is a Pi JSONL journal");
        let text = std::fs::read_to_string(&journal[0]).unwrap();
        assert!(text.starts_with(r#"{"v":4,"kind":"header","id":"keep-1","storageVersion":1,"#));
        assert!(text.contains(r#""namespace":"aiden","key":"session-metadata","value":{"kind":"aiden-chat-compaction-v1","chatId":"keep-1"}"#));
        assert!(text.contains(r#""content":"hello""#) || text.contains(r#""text":"hello""#));
        assert!(!temp.path().join("rust-runs").join("keep-1.json").exists(), "no v0.1 journal is written");
        assert!(!temp.path().join(PI_COMPACTION_SESSIONS_DIR).exists(), "Electron's Pi journals stay untouched (D11)");
        drop(sessions);

        let sessions2 = Sessions::persistent(temp.path(), clock.clone(), ids.clone());
        lock_seed(&sessions2, "keep-1", vec![AgentMessage::user_text("duplicate", 20.0)]);
        let s2 = sessions2.open("keep-1").unwrap();
        assert_eq!(s2.build_context().await.unwrap().messages.len(), 1, "existing journal is not re-seeded");

        lock_seed(&sessions2, "orphan-2", vec![AgentMessage::user_text("orphan", 30.0)]);
        let _orphan = sessions2.open("orphan-2").unwrap();
        assert_eq!(pi_journals(temp.path(), "orphan-2").len(), 1);
        std::fs::create_dir_all(temp.path().join("rust-runs")).unwrap();
        std::fs::write(temp.path().join("rust-runs").join("workflow-evidence.json"), "{}").unwrap();
        let valid = BTreeSet::from(["keep-1".to_owned()]);
        sessions2.reconcile_chats(&valid).unwrap();
        assert_eq!(pi_journals(temp.path(), "keep-1").len(), 1);
        assert!(pi_journals(temp.path(), "orphan-2").is_empty());
        assert!(temp.path().join("rust-runs").join("workflow-evidence.json").exists());

        sessions2.delete_chat("keep-1").unwrap();
        assert!(pi_journals(temp.path(), "keep-1").is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn sessions_migrate_a_v0_1_rust_runs_journal_into_the_pi_journal_once() {
        let temp = tempfile::tempdir().unwrap();
        let clock = Arc::new(aiden_core::FakeClock::new(1_767_225_600_000));
        let ids = Arc::new(aiden_core::SequentialIds::new(1, 1));
        let legacy = MemorySession::open_file(temp.path(), "old-1", clock.clone(), ids.clone()).unwrap();
        legacy.append_message(&AgentMessage::user_text("first question", 1.0)).await.unwrap();
        legacy.append_message(&AgentMessage::user_text("second question", 2.0)).await.unwrap();
        legacy
            .append_compaction(CompactionAppend {
                id: "compaction-1".into(),
                summary: "earlier work".into(),
                retained_tail: vec![AgentMessage::user_text("second question", 2.0)],
                tokens_before: 900.0,
                details: None,
                usage: None,
            })
            .await
            .unwrap();
        legacy.append_message(&AgentMessage::user_text("after compaction", 3.0)).await.unwrap();
        let expected = legacy.build_context().await.unwrap().messages;
        drop(legacy);
        let legacy_path = temp.path().join("rust-runs").join("old-1.json");
        assert!(legacy_path.exists());

        let sessions = Sessions::persistent(temp.path(), clock.clone(), ids.clone());
        // A seed never replaces migrated history.
        lock_seed(&sessions, "old-1", vec![AgentMessage::user_text("seed", 9.0)]);
        let migrated = sessions.open("old-1").unwrap();
        assert_eq!(migrated.build_context().await.unwrap().messages, expected);
        let branch = migrated.branch().await.unwrap();
        assert!(branch.iter().any(|e| e.id == "compaction-1" && matches!(e.kind, EntryKind::Compaction { .. })));
        assert!(!legacy_path.exists());
        let kept = PathBuf::from(format!("{}{RUST_RUNS_MIGRATED_SUFFIX}", legacy_path.display()));
        assert!(kept.exists(), "the v0.1 bytes are kept");
        drop(sessions);

        // A later launch reads the Pi journal and does not migrate again.
        let sessions = Sessions::persistent(temp.path(), clock.clone(), ids.clone());
        let reopened = sessions.open("old-1").unwrap();
        assert_eq!(reopened.build_context().await.unwrap().messages, expected);
        assert_eq!(reopened.branch().await.unwrap().len(), branch.len());
        assert_eq!(pi_journals(temp.path(), "old-1").len(), 1);

        sessions.delete_chat("old-1").unwrap();
        assert!(!kept.exists());
        assert!(pi_journals(temp.path(), "old-1").is_empty());
    }

    /// The marker entry bytes `pi-compaction-session-store.ts` writes for one visible chat
    /// message (`appendPiMessages`/`syncChatMessagesToPiSession`: Pi's `commitWrite` entry object).
    fn ts_marker_entry_bytes(
        id: &str,
        parent_id: &str,
        visible_chat_message_id: &str,
        seq: f64,
        timestamp: f64,
    ) -> String {
        let seq = if seq.fract() == 0.0 { format!("{}", seq as i64) } else { seq.to_string() };
        let timestamp = if timestamp.fract() == 0.0 { format!("{}", timestamp as i64) } else { timestamp.to_string() };
        format!(
            r#"{{"kind":"entry","id":"{id}","parentId":"{parent_id}","type":"custom","customType":"aiden.chat-message.v1","data":{{"chatMessageId":"{visible_chat_message_id}"}},"seq":{seq},"timestamp":{timestamp}}}"#
        )
    }

    /// rust-only: the desktop turn's `aiden.chat-message.v1` markers are the exact
    /// `pi-compaction-session-store.ts` bytes (the `appendInput` and persisted-assistant paths).
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn persistent_turns_write_the_ts_chat_message_marker_bytes() {
        use aiden_agent_runtime::{AppendEach, AppendMessages as _};
        let temp = tempfile::tempdir().unwrap();
        let clock = Arc::new(aiden_core::FakeClock::new(1_767_225_600_000));
        let ids = Arc::new(aiden_core::SequentialIds::new(1, 1));
        let sessions = Sessions::persistent(temp.path(), clock.clone(), ids.clone());
        let session = sessions.open("marker-chat").unwrap();

        // `appendInput`: the visible user message, its following host message and the marker share
        // one transaction, exactly as `syncChatMessagesToPiSession` appends them.
        let follow: AgentMessage = aiden_json::from_value(aiden_json::json!({
            "role": "custom", "customType": "aiden.hook-context.v1",
            "content": "[Aiden hook] OPS-12", "display": false, "timestamp": 10,
        }))
        .unwrap();
        AppendEach
            .append_with_visible_id(
                session.as_ref(),
                &[AgentMessage::user_text("hello", 10.0), follow],
                Some("visible-user"),
            )
            .await
            .unwrap();
        let assistant = AgentMessage::Assistant(
            aiden_json::from_value(aiden_json::json!({
                "role": "assistant",
                "content": [{ "type": "text", "text": "hi" }],
                "api": "faux", "provider": "faux", "model": "faux-1",
                "usage": { "input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 2,
                    "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 } },
                "stopReason": "stop", "timestamp": 20,
            }))
            .unwrap(),
        );
        session.append_message(&assistant).await.unwrap();
        assert!(sessions.mark_visible_message("marker-chat", "visible-assistant").unwrap());
        assert!(!sessions.mark_visible_message("marker-chat", "visible-assistant").unwrap(), "once");

        let journal = pi_journals(temp.path(), "marker-chat");
        assert_eq!(journal.len(), 1);
        let text = std::fs::read_to_string(&journal[0]).unwrap();
        let marker_lines: Vec<&str> = text.lines().filter(|line| line.contains("aiden.chat-message.v1")).collect();
        assert_eq!(marker_lines.len(), 2, "one marker per visible message");
        for (line, visible) in marker_lines.iter().zip(["visible-user", "visible-assistant"]) {
            let transaction: Vec<Value> = aiden_json::parse(line).unwrap().as_array().unwrap().to_vec();
            let entry = &transaction[0];
            assert_eq!(entry.get("kind").and_then(Value::as_str), Some("entry"));
            assert_eq!(entry.get("type").and_then(Value::as_str), Some("custom"));
            assert_eq!(entry.get("customType").and_then(Value::as_str), Some("aiden.chat-message.v1"));
            assert_eq!(
                entry.get("data").and_then(|data| data.get("chatMessageId")).and_then(Value::as_str),
                Some(visible)
            );
            let expected = ts_marker_entry_bytes(
                entry.get("id").and_then(Value::as_str).unwrap(),
                entry.get("parentId").and_then(Value::as_str).unwrap(),
                visible,
                entry.get("seq").and_then(Value::as_f64).unwrap(),
                entry.get("timestamp").and_then(Value::as_f64).unwrap(),
            );
            let expected_line = format!("[{expected},");
            assert!(
                line.starts_with(&expected_line),
                "the marker entry is the exact TS commitWrite bytes (before its tip write):\n{line}"
            );
        }
        let entries = session.branch().await.unwrap();
        assert_eq!(
            entries
                .iter()
                .filter(|entry| matches!(&entry.kind, EntryKind::Custom { custom_type, .. } if custom_type == "aiden.chat-message.v1"))
                .count(),
            2
        );
        assert_eq!(session.build_context().await.unwrap().messages.len(), 3, "markers stay out of context");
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
            skills: None,
            extensions: None,
            git_branch: None,
            child_links: None,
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

    /// TS `projectVisibleHistoryWithoutSkills(piSession, priorVisibleMessages, ...)`: with Skills
    /// off, the journal's expanded skill prompt is hidden but the chat's prior visible messages
    /// still reach the model, on every path that recorded them before opening the session.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn skills_off_sessions_run_on_the_recorded_visible_history_without_skill_prompts() {
        let temp = tempfile::tempdir().unwrap();
        let clock = Arc::new(aiden_core::FakeClock::new(1_767_225_600_000));
        let ids = Arc::new(aiden_core::SequentialIds::new(1, 1));
        let stores = Arc::new(PortableConfigStores::new(
            aiden_config::ConfigRoots {
                portable: temp.path().join("aiden"),
                user_data: temp.path().join("userData"),
                home: temp.path().join("home"),
            },
            aiden_config::StoreHooks::default(),
        ));
        for dir in ["aiden", "userData", "home"] {
            std::fs::create_dir_all(temp.path().join(dir)).unwrap();
        }
        assert_eq!(stores.ensure_migrated(), aiden_config::Migration::Complete);
        let sessions =
            Sessions::persistent(temp.path().join("userData"), clock, ids).with_skill_projection(Arc::clone(&stores));
        // The first turn ran with Skills on: the journal holds the expanded skill prompt.
        lock_seed(
            &sessions,
            "skill-chat",
            vec![AgentMessage::user_text("PRIVATE_SKILL_MARKER: review\n\nReview the code.", 10.0)],
        );
        drop(sessions.open("skill-chat").unwrap());

        let mut patch = Object::new();
        patch.insert("skillsEnabled", Value::Bool(false));
        stores.patch_settings(patch).unwrap();
        sessions.record_visible_history(
            "skill-chat",
            &[
                aiden_json::json!({ "id": "u-1", "role": "user", "content": "Review the code.", "createdAt": 10 }),
                aiden_json::json!({ "id": "a-1", "role": "assistant", "content": "Looks fine.", "createdAt": 11 }),
            ],
        );
        let projected = sessions.open("skill-chat").unwrap();
        let context =
            aiden_json::to_string(&aiden_json::to_value(&projected.build_context().await.unwrap().messages).unwrap());
        assert!(context.contains("Review the code.") && context.contains("Looks fine."), "{context}");
        assert!(!context.contains("PRIVATE_SKILL_MARKER"), "{context}");
    }
}
