//! `pi-cache-warming.ts`: the attended-chat adaptation of Pi's cache warmer. Pi's lifetimes,
//! refresh margin, replay rule and safety horizons, with Aiden's attendance gate.
//!
//! A [`PiCacheWarmer`] owns no agent, transcript writer, tool executor or persisted request. It
//! keeps a copy of the chat's last foreground request only while a refresh of it would pay, and
//! resolves credentials only when it sends one.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use aiden_agent_core::{AgentError, AssistantEventStream, CancelSignal, StreamFn, StreamRequest};
use aiden_core::Clock;
use aiden_pi_ai::{
    AssistantMessage, AssistantMessageEvent, CacheRetention, Message, Model, ModelCost, SimpleStreamOptions, StopReason,
};
use async_trait::async_trait;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use sha2::{Digest, Sha256};

use crate::side_call_prefix::{
    ApprovedMemoryFacts, SideCallReplayOptions, SideCallRequestOptions, memory_fact_lines_in,
    memory_facts_still_approved, model_prompt_cache_ttl_ms, replayable,
};

/// Streaming warming never continues past this long after the real request (`CACHE_WARMING_MAX_AGE_MS`).
pub const CACHE_WARMING_MAX_AGE_MS: f64 = 60.0 * 60_000.0;
/// Idle warming's shorter horizon (`CACHE_WARMING_MAX_IDLE_AGE_MS`).
pub const CACHE_WARMING_MAX_IDLE_AGE_MS: f64 = 30.0 * 60_000.0;
/// A refresh is sent only when it is expected to save at least this many dollars.
pub const CACHE_WARMING_MINIMUM_EXPECTED_SAVINGS: f64 = 0.05;
/// Chance that a real request arrives before the entry expires while the chat sits idle.
pub const CACHE_WARMING_IDLE_CONTINUATION_PROBABILITY: f64 = 0.15;
/// Refreshes a settled chat may send before it stops on its own, on top of the idle horizon.
pub const IDLE_WARM_LIMIT: u32 = 3;

/// `getCacheWarmingDelayMs(ttlMs)`: refresh at 90% of the TTL with at least ten seconds of margin.
pub fn cache_warming_delay_ms(ttl_ms: f64) -> Option<f64> {
    (ttl_ms.is_finite() && ttl_ms > 10_000.0).then(|| (ttl_ms * 0.9).min(ttl_ms - 10_000.0).floor().max(1.0))
}

/// Who asks for a chat's cache to be warmed ([`can_warm_foreground_chat`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WarmForegroundChat {
    /// The person's "Keep active chats' caches warm" setting.
    pub enabled: bool,
    /// The model runs on this computer.
    pub local: bool,
    /// The turn speaks as a Bot.
    pub bot: bool,
    /// A live window owns the turn (`owner.id > 0 && !owner.isDestroyed()`).
    pub window_owner: bool,
    /// A paired device owns the turn (`owner.kind === "remote"`).
    pub remote_owner: bool,
    /// The request source the turn's usage is recorded under; `None` is a plain chat.
    pub usage_source: Option<String>,
    /// The turn came in through another non-foreground interaction surface.
    pub interaction_surface: Option<String>,
    /// The chat mode.
    pub mode: Option<String>,
}

/// `canWarmForegroundChat(options)`: accounting provenance is separate from the attended window's
/// authority.
pub fn can_warm_foreground_chat(chat: &WarmForegroundChat) -> bool {
    chat.enabled
        && !chat.local
        && !chat.bot
        && chat.window_owner
        && !chat.remote_owner
        && chat.usage_source.as_deref().is_none_or(|source| source == "chat")
        && chat.interaction_surface.is_none()
        && chat.mode.as_deref() != Some("assistant-automation")
}

/// What one refresh costs and saves ([`cache_warming_economics`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CacheWarmingEconomics {
    /// The refresh's own cost.
    pub warm_cost: f64,
    /// What the avoided miss saves after paying for the refresh.
    pub expected_savings: f64,
}

/// `cacheWarmingEconomics(model, promptTokens)`.
pub fn cache_warming_economics(cost: &ModelCost, prompt_tokens: f64) -> Option<CacheWarmingEconomics> {
    if !prompt_tokens.is_finite() || prompt_tokens <= 0.0 {
        return None;
    }
    let mut rates = (cost.input, cost.output, cost.cache_read, cost.cache_write);
    let mut threshold = -1.0;
    for tier in cost.tiers.iter().flatten() {
        if prompt_tokens > tier.input_tokens_above && tier.input_tokens_above > threshold {
            rates = (tier.input, tier.output, tier.cache_read, tier.cache_write);
            threshold = tier.input_tokens_above;
        }
    }
    let (input, output, cache_read, cache_write) = rates;
    if [input, output, cache_read, cache_write].iter().any(|rate| !rate.is_finite() || *rate < 0.0) {
        return None;
    }
    let hit = prompt_tokens * cache_read / 1_000_000.0;
    let miss = prompt_tokens * (if cache_write > 0.0 { cache_write } else { input }) / 1_000_000.0;
    if miss == 0.0 && hit == 0.0 {
        return None;
    }
    let warm_cost = hit + output / 1_000_000.0;
    Some(CacheWarmingEconomics { warm_cost, expected_savings: (miss - hit).max(0.0) - warm_cost })
}

/// Pi's idle decision: one refresh pays off only if the person is likely to reply before expiry.
fn idle_refresh_pays(cost: &ModelCost, prompt_tokens: f64) -> bool {
    cache_warming_economics(cost, prompt_tokens).is_some_and(|economics| {
        let miss_cost = economics.expected_savings + economics.warm_cost;
        CACHE_WARMING_IDLE_CONTINUATION_PROBABILITY * miss_cost - economics.warm_cost
            >= CACHE_WARMING_MINIMUM_EXPECTED_SAVINGS
    })
}

/// `isCacheWarmingReplayable(model, options)`: Anthropic's budget-based thinking derives its budget
/// from `max_tokens`, which the one-token replay changes.
fn warming_replayable(model: &Model, reasoning: Option<&str>) -> bool {
    reasoning.is_none_or(str::is_empty)
        || model.api != "anthropic-messages"
        || model.compat_bool("forceAdaptiveThinking") == Some(true)
}

/// `modelIdentity(model)`: a hash of the endpoint and configuration, so no header is kept.
pub fn warm_model_identity(model: &Model) -> String {
    let mut hasher = Sha256::new();
    hasher.update(aiden_json::to_value(model).map(|v| aiden_json::to_string(&v)).unwrap_or_default().as_bytes());
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A running timer ([`CacheWarmingClock::set_timeout`]).
pub type WarmTimerId = u64;

/// `CacheWarmingClock`, plus where the warmer's own tasks run.
pub trait CacheWarmingClock: Send + Sync {
    /// Epoch ms.
    fn now(&self) -> f64;
    /// Run `task` after `delay_ms`.
    fn set_timeout(&self, task: BoxFuture<'static, ()>, delay_ms: f64) -> WarmTimerId;
    /// Drop a timer that has not fired. A fired timer's task is not interrupted.
    fn clear_timeout(&self, timer: WarmTimerId);
    /// Run `task` now.
    fn spawn(&self, task: BoxFuture<'static, ()>);
}

/// The real clock: timers and tasks on a tokio runtime.
pub struct TokioCacheWarmingClock {
    handle: tokio::runtime::Handle,
    clock: Arc<dyn Clock>,
    next: AtomicU64,
    timers: Arc<Mutex<HashMap<WarmTimerId, CancelSignal>>>,
}

impl TokioCacheWarmingClock {
    /// Timers on `handle`, reading `clock`.
    pub fn new(handle: tokio::runtime::Handle, clock: Arc<dyn Clock>) -> Self {
        Self { handle, clock, next: AtomicU64::new(1), timers: Arc::default() }
    }
}

impl CacheWarmingClock for TokioCacheWarmingClock {
    fn now(&self) -> f64 {
        self.clock.now_ms() as f64
    }

    fn set_timeout(&self, task: BoxFuture<'static, ()>, delay_ms: f64) -> WarmTimerId {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let cleared = CancelSignal::new();
        lock(&self.timers).insert(id, cleared.clone());
        let timers = Arc::clone(&self.timers);
        self.handle.spawn(async move {
            tokio::select! {
                () = cleared.cancelled() => return,
                () = tokio::time::sleep(Duration::from_millis(delay_ms.max(0.0) as u64)) => {}
            }
            // A cleared timer never runs, even when both were ready.
            if lock(&timers).remove(&id).is_some() {
                task.await;
            }
        });
        id
    }

    fn clear_timeout(&self, timer: WarmTimerId) {
        if let Some(cleared) = lock(&self.timers).remove(&timer) {
            cleared.cancel();
        }
    }

    fn spawn(&self, task: BoxFuture<'static, ()>) {
        self.handle.spawn(task);
    }
}

/// One cache refresh, sent with fresh credentials and one output token.
#[derive(Debug, Clone)]
pub struct WarmRequest {
    /// The fresh runtime's model.
    pub model: Model,
    /// The frozen request.
    pub messages: Vec<Message>,
    /// The replayed options with the fresh `api_key` and `headers`, and `max_tokens: 1`.
    pub options: SimpleStreamOptions,
    /// `transport`.
    pub transport: Option<String>,
    /// `maxRetries`.
    pub max_retries: u32,
    /// `timeoutMs`.
    pub timeout_ms: u64,
    /// A replay must not use or replace the conversation's server-side continuation state.
    pub disable_continuation: bool,
    /// Aborts the refresh.
    pub signal: CancelSignal,
}

/// Sends one [`WarmRequest`] and folds it to its final reply (`streamSimple(...).result()`).
#[async_trait]
pub trait WarmTransport: Send + Sync {
    /// Send `request`.
    async fn send(&self, request: WarmRequest) -> Result<AssistantMessage, AgentError>;
}

/// Sends a refresh through a chat's own model stream.
pub struct StreamWarmTransport(pub Arc<dyn StreamFn>);

#[async_trait]
impl WarmTransport for StreamWarmTransport {
    async fn send(&self, request: WarmRequest) -> Result<AssistantMessage, AgentError> {
        let WarmRequest { model, messages, options, transport: _, disable_continuation, signal, timeout_ms, .. } =
            request;
        let stop = signal.child();
        let sent = async {
            let mut events = self
                .0
                .stream(StreamRequest {
                    model,
                    messages,
                    reasoning: options.reasoning,
                    api_key: options.api_key,
                    session_id: options.session_id,
                    cache_retention: options.cache_retention,
                    disable_continuation,
                    tool_choice: options.tool_choice,
                    signal: stop.clone(),
                })
                .await?;
            while let Some(event) = events.next().await {
                match event {
                    AssistantMessageEvent::Done { message, .. } => return Ok(message),
                    AssistantMessageEvent::Error { error, .. } => return Ok(error),
                    _ => {}
                }
            }
            Err(AgentError::new("The model returned no response."))
        };
        let result = tokio::time::timeout(Duration::from_millis(timeout_ms), sent).await;
        stop.cancel();
        result.unwrap_or_else(|_| Err(AgentError::new("The cache refresh timed out.")))
    }
}

/// The model runtime a refresh is sent with (`ResolvedModelRuntime`).
#[derive(Clone)]
pub struct WarmRuntime {
    /// The model as resolved now.
    pub model: Model,
    /// Fresh credentials.
    pub api_key: Option<String>,
    /// Fresh headers.
    pub headers: Vec<(String, Option<String>)>,
    /// Sends the request.
    pub transport: Arc<dyn WarmTransport>,
}

/// `PiCacheWarmerDependencies`' callbacks.
#[async_trait]
pub trait CacheWarmingHost: Send + Sync {
    /// The setting, read before and after credentials are resolved.
    async fn enabled(&self) -> Result<bool, String>;
    /// Current attended generation ownership, independent of accounting provenance.
    fn is_current(&self) -> bool;
    /// Resolve credentials only when dispatching; they are never kept in a timer.
    async fn resolve_runtime(&self, signal: &CancelSignal) -> Result<WarmRuntime, String>;
    /// Account a refresh's provider usage.
    async fn record_usage(&self, message: &AssistantMessage, model: &Model) -> Result<(), String>;
    /// The chat is still within its spending limit, after the usage already counted has settled.
    async fn within_spending_limit(&self) -> Result<bool, String> {
        Ok(true)
    }
    /// A refresh read or wrote the cache, restarting its lifetime from dispatch.
    fn on_cache_refreshed(&self, _request_started_at: f64) {}
    /// `modelIdentity(model)`.
    fn model_identity(&self, model: &Model) -> String {
        warm_model_identity(model)
    }
}

/// [`PiCacheWarmer::new`] settings.
#[derive(Clone)]
pub struct CacheWarmerOptions {
    /// The generation's signal.
    pub signal: CancelSignal,
    /// The host.
    pub host: Arc<dyn CacheWarmingHost>,
    /// The clock.
    pub clock: Arc<dyn CacheWarmingClock>,
    /// The memory fact lines the chat may be told now. Without this reader a request that states
    /// any fact is never warmed.
    pub approved_memory_facts: Option<ApprovedMemoryFacts>,
    /// The window that owns the chat, so only that window can release it.
    pub document_id: Option<String>,
    /// Refresh only once the reply settled, never while it streams.
    pub idle_only: bool,
}

/// `settle`'s `stillCurrent`.
pub type IdleStillCurrent = Arc<dyn Fn() -> BoxFuture<'static, Result<bool, String>> + Send + Sync>;

/// `PiCacheWarmerIdleOptions`.
#[derive(Clone)]
pub struct IdleWarming {
    /// The window still shows the chat; checked before every refresh.
    pub is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The chat has not changed since its reply settled; checked before credentials are read.
    pub still_current: Option<IdleStillCurrent>,
}

struct WarmRun {
    id: u64,
    /// Set only once warming is economical.
    identity: Option<String>,
    model: Model,
    messages: Vec<Message>,
    /// The memory fact lines the frozen request states.
    memory_facts: Vec<String>,
    options: SideCallReplayOptions,
    started_at: f64,
    ttl_ms: f64,
    delay_ms: f64,
    deadline_at: f64,
    prompt_tokens: f64,
    spent_usd: f64,
    controller: CancelSignal,
    request_signal: CancelSignal,
    timer: Option<WarmTimerId>,
    /// Set once the reply settled and the open chat keeps the cache warm.
    idle: Option<(IdleWarming, u32)>,
}

#[derive(Default)]
struct WarmerState {
    run: Option<WarmRun>,
    next_run: u64,
    disposed: bool,
    listeners: Vec<(u64, Box<dyn FnOnce() + Send>)>,
    next_listener: u64,
}

struct WarmerInner {
    id: u64,
    options: CacheWarmerOptions,
    ended: CancelSignal,
    state: Mutex<WarmerState>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

static ACTIVE_WARMERS: LazyLock<Mutex<Vec<PiCacheWarmer>>> = LazyLock::new(Mutex::default);
/// The one warmer each open chat keeps after its reply settled.
static CHAT_WARMERS: LazyLock<Mutex<HashMap<String, PiCacheWarmer>>> = LazyLock::new(Mutex::default);

/// `stopAllPiCacheWarmers()`: warming was turned off, or the app is quitting.
pub fn stop_all_pi_cache_warmers() {
    let warmers = lock(&ACTIVE_WARMERS).clone();
    for warmer in warmers {
        warmer.dispose();
    }
}

/// `adoptChatCacheWarmer(chatId, warmer)`: make `warmer` the chat's warmer, ending the one an
/// earlier reply left warming. A new reply that does not warm passes `None`.
pub fn adopt_chat_cache_warmer(chat_id: &str, warmer: Option<&PiCacheWarmer>) {
    let previous = lock(&CHAT_WARMERS).remove(chat_id);
    if let Some(previous) = previous.filter(|previous| warmer.is_none_or(|warmer| !previous.same(warmer))) {
        previous.dispose();
    }
    let Some(warmer) = warmer.filter(|warmer| !warmer.is_disposed()) else { return };
    lock(&CHAT_WARMERS).insert(chat_id.to_owned(), warmer.clone());
    let (chat, id) = (chat_id.to_owned(), warmer.0.id);
    warmer.on_dispose(Box::new(move || {
        let mut chats = lock(&CHAT_WARMERS);
        if chats.get(&chat).is_some_and(|current| current.0.id == id) {
            chats.remove(&chat);
        }
    }));
}

/// `releaseChatCacheWarmer(chatId, documentId)`: the window that showed this chat moved away or
/// closed it, or the chat was removed. With a `document_id`, only that window's warmer stops.
pub fn release_chat_cache_warmer(chat_id: &str, document_id: Option<&str>) -> bool {
    let Some(warmer) = lock(&CHAT_WARMERS).get(chat_id).cloned() else { return false };
    if let (Some(asked), Some(owner)) = (document_id, warmer.0.options.document_id.as_deref())
        && asked != owner
    {
        return false;
    }
    warmer.dispose();
    true
}

/// `SettledChatState`: what a settled chat must still match for its prefix to be the one warmed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettledChatState {
    /// `summaryRevision`: every chat write moves it.
    pub summary_revision: Option<String>,
    /// The chat's provider.
    pub provider_id: Option<String>,
    /// The chat's model.
    pub model: Option<String>,
}

/// Reads the chat as saved now; `None` when it was removed.
pub type ReadSettledChat = Arc<dyn Fn() -> BoxFuture<'static, Result<Option<SettledChatState>, String>> + Send + Sync>;

/// `settleReplyCacheWarmer(warmer, reply)`: a reply that was saved and shown while its window still
/// has the chat may keep that chat's prompt cache warm for a while; any other ending stops the
/// warmer.
pub async fn settle_reply_cache_warmer(
    warmer: Option<&PiCacheWarmer>,
    owner_open: Arc<dyn Fn() -> bool + Send + Sync>,
    delivered: bool,
    chat: ReadSettledChat,
) {
    let Some(warmer) = warmer else { return };
    if !delivered || !owner_open() {
        warmer.dispose();
        return;
    }
    let Ok(Some(settled)) = chat().await else {
        warmer.dispose();
        return;
    };
    warmer.settle(IdleWarming {
        is_current: owner_open,
        still_current: Some(Arc::new(move || {
            let (now, settled) = (chat(), settled.clone());
            Box::pin(async move { Ok(now.await?.is_some_and(|now| now == settled)) })
        })),
    });
}

/// Observes one request's reply ([`PiCacheWarmer::request_started`]).
pub type WarmRequestFinished = Box<dyn FnOnce(&AssistantMessage) + Send>;

/// `PiCacheWarmer`. Cloning shares the warmer.
#[derive(Clone)]
pub struct PiCacheWarmer(Arc<WarmerInner>);

impl PiCacheWarmer {
    /// A warmer for one generation.
    pub fn new(options: CacheWarmerOptions) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let warmer = Self(Arc::new(WarmerInner {
            id: NEXT.fetch_add(1, Ordering::SeqCst),
            ended: CancelSignal::new(),
            state: Mutex::default(),
            options,
        }));
        lock(&ACTIVE_WARMERS).push(warmer.clone());
        if warmer.0.options.signal.is_cancelled() {
            warmer.dispose();
            return warmer;
        }
        let (signal, ended, weak) =
            (warmer.0.options.signal.clone(), warmer.0.ended.clone(), Arc::downgrade(&warmer.0));
        warmer.0.options.clock.spawn(Box::pin(async move {
            tokio::select! {
                () = signal.cancelled() => {}
                () = ended.cancelled() => return,
            }
            if let Some(inner) = weak.upgrade() {
                Self(inner).dispose();
            }
        }));
        warmer
    }

    fn same(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }

    fn state(&self) -> MutexGuard<'_, WarmerState> {
        lock(&self.0.state)
    }

    /// `requestStarted(model, context, options)`: called only at a real foreground request, before
    /// its transport starts. No timer is armed until provider-reported usage establishes real
    /// economics.
    pub fn request_started(
        &self,
        model: &Model,
        messages: &[Message],
        options: &SideCallRequestOptions,
        signal: &CancelSignal,
    ) -> WarmRequestFinished {
        self.stop();
        let retention = options.stream.cache_retention.unwrap_or(CacheRetention::Short);
        let ttl_ms = model_prompt_cache_ttl_ms(model, Some(retention));
        let Some(delay_ms) = cache_warming_delay_ms(ttl_ms) else { return Box::new(|_| {}) };
        if self.is_disposed()
            || !self.0.options.host.is_current()
            || options.aborted
            || signal.is_cancelled()
            || !replayable(model, Some(options))
            || !warming_replayable(model, options.stream.reasoning.as_deref())
        {
            return Box::new(|_| {});
        }
        let controller = self.0.options.signal.child();
        let id = {
            let mut state = self.state();
            state.next_run += 1;
            let id = state.next_run;
            state.run = Some(WarmRun {
                id,
                identity: None,
                model: model.clone(),
                messages: messages.to_vec(),
                memory_facts: Vec::new(),
                options: SideCallReplayOptions {
                    session_id: options.stream.session_id.clone(),
                    reasoning: options.stream.reasoning.clone(),
                    thinking_budgets: options.stream.thinking_budgets.clone(),
                    cache_retention: Some(retention),
                    temperature: options.stream.temperature,
                    transport: options.transport.clone(),
                    tool_choice: options.stream.tool_choice.clone(),
                },
                started_at: self.0.options.clock.now(),
                ttl_ms,
                delay_ms,
                deadline_at: 0.0,
                prompt_tokens: 0.0,
                spent_usd: 0.0,
                controller: controller.clone(),
                request_signal: signal.clone(),
                timer: None,
                idle: None,
            });
            id
        };
        // The request's own abort ends its run, as its abort listener does.
        let (request_signal, weak) = (signal.clone(), Arc::downgrade(&self.0));
        self.0.options.clock.spawn(Box::pin(async move {
            tokio::select! {
                () = request_signal.cancelled() => {}
                () = controller.cancelled() => return,
            }
            if let Some(inner) = weak.upgrade() {
                Self(inner).stop_run(id);
            }
        }));
        let weak = Arc::downgrade(&self.0);
        Box::new(move |message| {
            if let Some(inner) = weak.upgrade() {
                Self(inner).response(id, message);
            }
        })
    }

    fn response(&self, id: u64, message: &AssistantMessage) {
        if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
            return;
        }
        let started_at = {
            let mut state = self.state();
            let Some(run) = state.run.as_mut().filter(|run| run.id == id) else { return };
            run.prompt_tokens = message.usage.input + message.usage.cache_read + message.usage.cache_write;
            let pays = cache_warming_economics(&run.model.cost, run.prompt_tokens)
                .is_some_and(|economics| economics.expected_savings >= CACHE_WARMING_MINIMUM_EXPECTED_SAVINGS);
            if !pays {
                drop(state);
                self.stop();
                return;
            }
            run.memory_facts = memory_fact_lines_in(&run.messages);
            run.identity = Some(self.0.options.host.model_identity(&run.model));
            let started_at = run.started_at;
            if self.0.options.idle_only {
                set_deadline(run, started_at);
                return;
            }
            started_at
        };
        self.schedule(id, started_at);
    }

    /// `stop()`: drop the current run. The next request may start another.
    pub fn stop(&self) {
        let run = self.state().run.take();
        self.end_run(run);
    }

    fn stop_run(&self, id: u64) {
        let run = {
            let mut state = self.state();
            if state.run.as_ref().is_some_and(|run| run.id == id) { state.run.take() } else { None }
        };
        self.end_run(run);
    }

    fn end_run(&self, run: Option<WarmRun>) {
        let Some(run) = run else { return };
        if let Some(timer) = run.timer {
            self.0.options.clock.clear_timeout(timer);
        }
        run.controller.cancel();
    }

    /// `onDispose(listener)`: runs once when the warmer ends (at once if it already has); returns
    /// the listener's id for [`PiCacheWarmer::remove_dispose_listener`].
    pub fn on_dispose(&self, listener: Box<dyn FnOnce() + Send>) -> Option<u64> {
        let mut state = self.state();
        if state.disposed {
            drop(state);
            listener();
            return None;
        }
        state.next_listener += 1;
        let id = state.next_listener;
        state.listeners.push((id, listener));
        Some(id)
    }

    /// Remove a dispose listener.
    pub fn remove_dispose_listener(&self, id: u64) {
        self.state().listeners.retain(|(listener, _)| *listener != id);
    }

    /// `isDisposed`.
    pub fn is_disposed(&self) -> bool {
        self.state().disposed
    }

    /// `settle(idle)`: the reply ended while its window still shows the chat. Keeps the last request
    /// warm under Pi's idle rules and at most [`IDLE_WARM_LIMIT`] refreshes. Returns false,
    /// disposing the warmer, when there is nothing worth keeping warm.
    pub fn settle(&self, idle: IdleWarming) -> bool {
        let shown = (idle.is_current)();
        let arm = {
            let mut state = self.state();
            let run = if state.disposed { None } else { state.run.as_mut() };
            run.filter(|run| run.identity.is_some() && shown && idle_refresh_pays(&run.model.cost, run.prompt_tokens))
                .and_then(|run| {
                    run.idle = Some((idle, 0));
                    let next_at = run.deadline_at - ((run.ttl_ms - run.delay_ms) / 2.0).floor();
                    within_horizon(run, next_at).then_some((
                        run.id,
                        run.started_at,
                        self.0.options.idle_only && run.timer.is_none(),
                    ))
                })
        };
        let Some((id, started_at, arm_now)) = arm else {
            self.dispose();
            return false;
        };
        // An idle-only warmer arms its first refresh now, from the last request.
        if arm_now {
            self.schedule(id, started_at);
        }
        !self.is_disposed()
    }

    /// `dispose()`: end the warmer for good.
    pub fn dispose(&self) {
        let (run, listeners) = {
            let mut state = self.state();
            if state.disposed {
                return;
            }
            state.disposed = true;
            (state.run.take(), std::mem::take(&mut state.listeners))
        };
        self.end_run(run);
        self.0.ended.cancel();
        lock(&ACTIVE_WARMERS).retain(|warmer| !warmer.same(self));
        for (_, listener) in listeners {
            listener();
        }
    }

    /// Read the run `id` when it is still the current one.
    fn with_run<T>(&self, id: u64, read: impl FnOnce(&mut WarmRun) -> T) -> Option<T> {
        self.state().run.as_mut().filter(|run| run.id == id).map(read)
    }

    /// The window (idle) or the generation (streaming) still has the chat. Asked without the lock.
    fn attended(&self, id: u64) -> bool {
        match self.with_run(id, |run| run.idle.as_ref().map(|(idle, _)| Arc::clone(&idle.is_current))) {
            None => false,
            Some(Some(is_current)) => is_current(),
            Some(None) => self.0.options.host.is_current(),
        }
    }

    fn schedule(&self, id: u64, cache_written_at: f64) {
        let Some(next_at) = self.with_run(id, |run| set_deadline(run, cache_written_at)) else { return };
        let now = self.0.options.clock.now();
        let due = self.attended(id)
            && self.with_run(id, |run| pays(run) && within_horizon(run, next_at) && now <= run.deadline_at)
                == Some(true);
        if !due {
            self.stop_idle(id);
            return;
        }
        let weak = Arc::downgrade(&self.0);
        let timer = self.0.options.clock.set_timeout(Box::pin(refresh_later(weak, id)), (next_at - now).max(0.0));
        if self.with_run(id, |run| run.timer = Some(timer)).is_none() {
            self.0.options.clock.clear_timeout(timer);
        }
    }

    /// A settled chat's warmer has nothing left to do once its run stops.
    fn stop_idle(&self, id: u64) {
        match self.with_run(id, |run| run.idle.is_some()) {
            Some(true) => self.dispose(),
            Some(false) => self.stop_run(id),
            None => {}
        }
    }

    fn current(&self, id: u64) -> bool {
        let now = self.0.options.clock.now();
        self.attended(id)
            && self.with_run(id, |run| {
                let horizon = if run.idle.is_some() { CACHE_WARMING_MAX_IDLE_AGE_MS } else { CACHE_WARMING_MAX_AGE_MS };
                !run.controller.is_cancelled()
                    && !run.request_signal.is_cancelled()
                    && now <= run.deadline_at
                    && now <= run.started_at + horizon
            }) == Some(true)
            && !self.0.options.signal.is_cancelled()
    }

    async fn refresh(&self, id: u64) {
        match self.try_refresh(id).await {
            Ok(Refresh::Sent(dispatched_at)) => self.schedule(id, dispatched_at),
            Ok(Refresh::EndForGood) => self.dispose(),
            // Warming cannot fail the foreground turn and does not retry a failed refresh.
            Ok(Refresh::Stop) | Err(_) => self.stop_idle(id),
        }
    }

    async fn try_refresh(&self, id: u64) -> Result<Refresh, String> {
        let host = &self.0.options.host;
        let Some((still_current, facts, controller)) = self.with_run(id, |run| {
            run.timer = None;
            let still_current = run.idle.as_ref().and_then(|(idle, _)| idle.still_current.clone());
            (still_current, run.memory_facts.clone(), run.controller.clone())
        }) else {
            return Ok(Refresh::Stop);
        };
        // Settings are read before resolving credentials (no keychain read when off) and again
        // after, since either await can race a toggle or a cancellation.
        if !self.current(id) || !host.enabled().await? {
            return Ok(Refresh::Stop);
        }
        // A settled chat that changed since no longer sends this prefix.
        if let Some(still_current) = still_current
            && !still_current().await?
        {
            return Ok(Refresh::Stop);
        }
        if !self.current(id) {
            return Ok(Refresh::Stop);
        }
        // A memory fact the request states that is no longer approved must not be sent again; nor,
        // when the facts cannot be read, may any. A removed fact never comes back.
        if !memory_facts_still_approved(&facts, self.0.options.approved_memory_facts.as_ref()).await {
            return Ok(Refresh::EndForGood);
        }
        if !self.current(id) {
            return Ok(Refresh::Stop);
        }
        // A refresh is spending like any other request: past the limit none is sent, and none
        // follows once the limit refuses.
        if !host.within_spending_limit().await? {
            return Ok(Refresh::EndForGood);
        }
        if !self.current(id) {
            return Ok(Refresh::Stop);
        }
        let runtime = host.resolve_runtime(&controller).await?;
        if !self.current(id) || !host.enabled().await? || !self.current(id) {
            return Ok(Refresh::Stop);
        }
        let identity = host.model_identity(&runtime.model);
        let request = self.with_run(id, |run| {
            let economics = cache_warming_economics(&run.model.cost, run.prompt_tokens)?;
            if run.identity.as_ref() != Some(&identity) || !pays(run) {
                return None;
            }
            // One replayed prefix can avoid only one future miss. Reserve this request's estimated
            // cost before dispatch; every later streaming refresh shares that budget.
            run.spent_usd += economics.warm_cost;
            if let Some((_, warms)) = &mut run.idle {
                *warms += 1;
            }
            Some((economics.warm_cost, run.messages.clone(), run.options.clone()))
        });
        let Some((warm_cost, messages, options)) = request.flatten() else { return Ok(Refresh::Stop) };
        let dispatched_at = self.0.options.clock.now();
        let message = runtime
            .transport
            .send(WarmRequest {
                model: runtime.model.clone(),
                messages,
                transport: options.transport,
                options: SimpleStreamOptions {
                    api_key: runtime.api_key.clone(),
                    headers: runtime.headers.clone(),
                    session_id: options.session_id,
                    reasoning: options.reasoning,
                    thinking_budgets: options.thinking_budgets,
                    cache_retention: options.cache_retention,
                    temperature: options.temperature,
                    tool_choice: options.tool_choice,
                    max_tokens: Some(1.0),
                    ..SimpleStreamOptions::default()
                },
                max_retries: 0,
                timeout_ms: 30_000,
                disable_continuation: true,
                signal: controller,
            })
            .await
            .map_err(|error| error.to_string())?;
        // Account provider usage even when cancellation races a completed response.
        host.record_usage(&message, &runtime.model).await?;
        let reported = message.usage.cost.total;
        if reported.is_finite() && reported > warm_cost {
            self.with_run(id, |run| run.spent_usd += reported - warm_cost);
        }
        if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
            return Ok(Refresh::Stop);
        }
        if message.usage.cache_read + message.usage.cache_write > 0.0 {
            host.on_cache_refreshed(dispatched_at);
        }
        Ok(Refresh::Sent(dispatched_at))
    }
}

enum Refresh {
    Sent(f64),
    Stop,
    EndForGood,
}

async fn refresh_later(warmer: Weak<WarmerInner>, id: u64) {
    if let Some(inner) = warmer.upgrade() {
        PiCacheWarmer(inner).refresh(id).await;
    }
}

/// The refresh due after a cache write at `cache_written_at`, and the latest moment it may still go.
fn set_deadline(run: &mut WarmRun, cache_written_at: f64) -> f64 {
    let next_at = cache_written_at + run.delay_ms;
    run.deadline_at = next_at + ((run.ttl_ms - run.delay_ms) / 2.0).floor();
    next_at
}

/// Pi's horizons: an hour from the real request while streaming, 30 minutes once idle.
fn within_horizon(run: &WarmRun, refresh_at: f64) -> bool {
    match &run.idle {
        Some((_, warms)) => *warms < IDLE_WARM_LIMIT && refresh_at <= run.started_at + CACHE_WARMING_MAX_IDLE_AGE_MS,
        None => refresh_at <= run.started_at + CACHE_WARMING_MAX_AGE_MS,
    }
}

/// While streaming, one replayed prefix avoids one miss, so refreshes share its savings; idle
/// refreshes pay one at a time.
fn pays(run: &WarmRun) -> bool {
    if run.idle.is_some() {
        return idle_refresh_pays(&run.model.cost, run.prompt_tokens);
    }
    cache_warming_economics(&run.model.cost, run.prompt_tokens)
        .is_some_and(|economics| economics.expected_savings - run.spent_usd >= CACHE_WARMING_MINIMUM_EXPECTED_SAVINGS)
}

/// `withPiCacheWarming(streamFn, warmer)`: observes the exact normalized request after the host's
/// provider hooks have run.
pub struct CacheWarmingStream {
    inner: Arc<dyn StreamFn>,
    warmer: PiCacheWarmer,
}

impl CacheWarmingStream {
    /// Wrap `inner`.
    pub fn new(inner: Arc<dyn StreamFn>, warmer: PiCacheWarmer) -> Self {
        Self { inner, warmer }
    }
}

/// Stops the warmer when a stream ends or is dropped without a reply.
struct FinishGuard {
    warmer: PiCacheWarmer,
    finished: Option<WarmRequestFinished>,
}

impl Drop for FinishGuard {
    fn drop(&mut self) {
        if self.finished.take().is_some() {
            self.warmer.stop();
        }
    }
}

#[async_trait]
impl StreamFn for CacheWarmingStream {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let options = SideCallRequestOptions {
            stream: SimpleStreamOptions {
                session_id: request.session_id.clone(),
                reasoning: request.reasoning.clone(),
                cache_retention: request.cache_retention,
                tool_choice: request.tool_choice.clone(),
                ..SimpleStreamOptions::default()
            },
            ..SideCallRequestOptions::default()
        };
        let finished = self.warmer.request_started(&request.model, &request.messages, &options, &request.signal);
        let mut guard = FinishGuard { warmer: self.warmer.clone(), finished: Some(finished) };
        let stream = self.inner.stream(request).await?;
        Ok(Box::pin(stream.map(move |event| {
            let message = match &event {
                AssistantMessageEvent::Done { message, .. } => Some(message),
                AssistantMessageEvent::Error { error, .. } => Some(error),
                _ => None,
            };
            if let Some(message) = message
                && let Some(finished) = guard.finished.take()
            {
                finished(message);
            }
            event
        })))
    }
}
