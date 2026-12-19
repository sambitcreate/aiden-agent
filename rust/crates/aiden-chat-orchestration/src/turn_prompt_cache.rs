//! A chat turn's prompt cache (`llm-client.ts`): the streams its requests pass through (miss
//! telemetry, the side-call prefix ledger, cache warming, hour-long retention), the warmer an
//! attended reply leaves behind, and whether its background compaction summary may start.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::{AgentError, CancelSignal, StreamFn};
use aiden_agent_runtime::cache_telemetry::{
    PromptCacheOutcome, PromptCacheOutcomeListener, PromptCacheResponse, PromptCacheTelemetryStream,
    chat_prompt_cache_telemetry, format_prompt_cache_miss_log,
};
use aiden_agent_runtime::cache_warming::{
    CacheWarmerOptions, CacheWarmingHost, CacheWarmingStream, PiCacheWarmer, ReadSettledChat, SettledChatState,
    TokioCacheWarmingClock, WarmForegroundChat, WarmRequest, WarmRuntime, WarmTransport, adopt_chat_cache_warmer,
    can_warm_foreground_chat, settle_reply_cache_warmer,
};
use aiden_agent_runtime::prompt_cache::chat_turn_prompt_cache;
use aiden_agent_runtime::side_call_prefix::{
    ApprovedMemoryFacts, SideCallContinuationRequestOptions, SideCallPrefixStream, chat_side_call_prefixes,
};
use aiden_agent_runtime::{ContinuationRequest, ModelRuntimePort};
use aiden_compaction::precompute::{
    PrecomputeAllowed, PrecomputeOptions, chat_compaction_precomputes, precompute_within_spending_limit,
};
use aiden_core::{Clock, IdSource};
use aiden_generation_core::contracts::{GenerationOwner, GenerationOwnerKind, ResponseSpend, SpendingPort, UsageOwner};
use aiden_json::{Object, Value};
use aiden_pi_ai::prompt_cache_lifetimes::ChatTurnCacheScope;
use aiden_pi_ai::{AssistantMessage, Model};
use async_trait::async_trait;

use crate::generation::{PromptCacheRefresh, PromptCacheRetentionRecord};
use crate::usage::{ResponseUsage, UsageRecorder};

/// What a host answers about its chats' prompt caches. Every default leaves warming and the hour
/// off, as the settings do.
pub trait ChatPromptCacheHost: Send + Sync {
    /// `cacheWarmingEnabled`, read at the turn's start and before every refresh.
    fn cache_warming_enabled(&self) -> bool {
        false
    }
    /// `longPromptCacheRetention`.
    fn long_prompt_cache_retention(&self) -> bool {
        false
    }
    /// The window that owns the turn is open and shows the chat.
    fn window_shows_chat(&self, _owner: &GenerationOwner, _chat_id: &str) -> bool {
        true
    }
    /// The chat as saved now; `None` when it was removed.
    fn settled_chat(&self, _chat_id: &str) -> Result<Option<SettledChatState>, String> {
        Ok(None)
    }
    /// The chat's miss, last cached request or countdown changed.
    fn prompt_cache_changed(&self, _chat_id: &str) {}
    /// One miss, as labels only.
    fn log_miss(&self, _line: &str) {}
}

/// A host with no window and no cache settings.
pub(crate) struct NoPromptCacheHost;

impl ChatPromptCacheHost for NoPromptCacheHost {}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `promptCacheRefreshes` and `promptCacheRetentions` (`context-pressure.ts`).
#[derive(Default)]
struct CountdownRecords {
    refreshes: HashMap<String, PromptCacheRefresh>,
    retentions: HashMap<String, PromptCacheRetentionRecord>,
}

static COUNTDOWNS: LazyLock<Mutex<CountdownRecords>> = LazyLock::new(Mutex::default);

/// The chat's last cache refresh and the retention its latest reply used, for the countdown
/// ([`crate::generation::prompt_cache_window`]).
pub fn prompt_cache_countdown_records(
    chat_id: &str,
) -> (Option<PromptCacheRefresh>, Option<PromptCacheRetentionRecord>) {
    let records = lock(&COUNTDOWNS);
    (records.refreshes.get(chat_id).cloned(), records.retentions.get(chat_id).cloned())
}

/// `forgetChatContextProfile(chatId)`: the chat was deleted. Its recorded request, background
/// summary, miss history, warmer and countdown go with it.
pub fn forget_chat_prompt_cache(chat_id: &str) {
    {
        let mut records = lock(&COUNTDOWNS);
        records.refreshes.remove(chat_id);
        records.retentions.remove(chat_id);
    }
    aiden_agent_runtime::cache_warming::release_chat_cache_warmer(chat_id, None);
    chat_prompt_cache_telemetry().forget(chat_id);
    aiden_compaction::precompute::forget_chat_prompt_cache_state(chat_id);
}

/// `chatPromptPrefixCompacted(chatId)`: a completed compaction rewrote the chat's prefix on
/// purpose, so the next request is a new baseline, not a miss.
pub fn chat_prompt_prefix_compacted(chat_id: &str) {
    chat_prompt_cache_telemetry().reset(chat_id);
    aiden_compaction::precompute::chat_prompt_prefix_compacted(chat_id);
}

/// Where a cache refresh's usage and spend go.
pub(crate) struct CacheAccounting {
    pub(crate) recorder: Arc<dyn UsageRecorder>,
    pub(crate) spending: Option<Arc<dyn SpendingPort>>,
    pub(crate) owner: UsageOwner,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) ids: Arc<dyn IdSource>,
}

impl CacheAccounting {
    fn within_limit(&self) -> bool {
        self.spending.as_ref().is_none_or(|spending| precompute_within_spending_limit(spending.as_ref(), &self.owner))
    }
}

/// One turn, as [`TurnPromptCache::begin`] reads it.
pub(crate) struct TurnPromptCacheInput<'a> {
    pub(crate) chat_id: &'a str,
    pub(crate) owner: &'a GenerationOwner,
    pub(crate) extra: &'a Object,
    pub(crate) model: &'a Model,
    pub(crate) local: bool,
    pub(crate) agent_harness: bool,
    /// btw, the advisor and compaction continue the chat's last request (`keepsSideCallPrefix`).
    pub(crate) keeps_side_call_prefix: bool,
    pub(crate) workspace_revision: Option<String>,
    pub(crate) approved_memory_facts: Option<ApprovedMemoryFacts>,
    pub(crate) host: Arc<dyn ChatPromptCacheHost>,
    pub(crate) runtime: Arc<dyn ModelRuntimePort>,
    pub(crate) accounting: CacheAccounting,
}

/// One turn's cache state. The turn's run holds it until it settles.
pub(crate) struct TurnPromptCache {
    chat_id: String,
    owner: GenerationOwner,
    host: Arc<dyn ChatPromptCacheHost>,
    /// Cancelled once the turn is cancelled or loses its window.
    stopped: CancelSignal,
    warmer: Option<PiCacheWarmer>,
    /// Where the settled warmer reads the saved chat.
    tasks: Option<tokio::runtime::Handle>,
    scope: WarmForegroundChat,
    accounting: Arc<CacheAccounting>,
    keeps_side_call_prefix: bool,
}

fn extra_text(extra: &Object, key: &str) -> Option<String> {
    extra.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned)
}

impl TurnPromptCache {
    /// The turn's cache and the stream its requests go through.
    pub(crate) fn begin(input: TurnPromptCacheInput<'_>) -> (Arc<Self>, Arc<dyn StreamFn>) {
        let TurnPromptCacheInput { chat_id, owner, extra, model, host, runtime, accounting, .. } = input;
        let (bot, usage_source, mode) =
            (extra_text(extra, "botId").is_some(), extra_text(extra, "usageSource"), extra_text(extra, "mode"));
        let scope = WarmForegroundChat {
            enabled: true,
            local: input.local,
            bot,
            window_owner: owner.kind == GenerationOwnerKind::Renderer,
            remote_owner: owner.kind == GenerationOwnerKind::Remote,
            usage_source: usage_source.clone(),
            interaction_surface: extra_text(extra, "interactionSurface"),
            mode: mode.clone(),
        };
        let accounting = Arc::new(accounting);
        let stopped = CancelSignal::new();
        let warms = !input.agent_harness && host.cache_warming_enabled() && can_warm_foreground_chat(&scope);
        let tasks = warms.then(tokio::runtime::Handle::try_current).and_then(Result::ok);
        let warmer = tasks.clone().map(|handle| {
            PiCacheWarmer::new(CacheWarmerOptions {
                signal: stopped.clone(),
                host: Arc::new(TurnWarmingHost {
                    chat_id: chat_id.to_owned(),
                    owner: owner.clone(),
                    model: model.clone(),
                    local: input.local,
                    stopped: stopped.clone(),
                    host: Arc::clone(&host),
                    runtime: Arc::clone(&runtime),
                    accounting: Arc::clone(&accounting),
                }),
                clock: Arc::new(TokioCacheWarmingClock::new(handle, Arc::clone(&accounting.clock))),
                approved_memory_facts: input.approved_memory_facts.clone(),
                document_id: Some(owner.id.clone()),
                idle_only: false,
            })
        });
        // This reply replaces whatever an earlier reply left warming.
        adopt_chat_cache_warmer(chat_id, warmer.as_ref());

        let outcomes: PromptCacheOutcomeListener = {
            let (host, chat_id) = (Arc::clone(&host), chat_id.to_owned());
            Arc::new(move |outcome| {
                if let PromptCacheOutcome::Miss(report) = outcome {
                    host.log_miss(&format_prompt_cache_miss_log(report));
                }
                host.prompt_cache_changed(&chat_id);
            })
        };
        let mut stream: Arc<dyn StreamFn> = Arc::new(PromptCacheTelemetryStream::new(
            runtime.stream_fn(),
            chat_prompt_cache_telemetry().clone(),
            chat_id,
            Some(outcomes),
        ));
        // The chat's requests go on the process-wide side-call prefix ledger. A side call reads
        // the store again: a request stating a memory fact the person has since removed or turned
        // off is not continued.
        if input.keeps_side_call_prefix {
            let ledgered = SideCallPrefixStream::new(stream, chat_side_call_prefixes().clone(), chat_id)
                .with_workspace_revision(input.workspace_revision);
            stream = Arc::new(match input.approved_memory_facts {
                Some(approved) => ledgered.with_approved_memory_facts(approved),
                None => ledgered,
            });
        }
        if let Some(warmer) = &warmer {
            stream = Arc::new(CacheWarmingStream::new(stream, warmer.clone()));
        }
        let turn = ChatTurnCacheScope {
            long_prompt_cache_retention: host.long_prompt_cache_retention(),
            agent_harness: input.agent_harness,
            bot,
            usage_source,
            mode,
            remote_owner: scope.remote_owner,
        };
        let (stream, retention) = chat_turn_prompt_cache(&turn, stream, model);
        lock(&COUNTDOWNS).retentions.insert(
            chat_id.to_owned(),
            PromptCacheRetentionRecord { provider: model.provider.clone(), model: model.id.clone(), retention },
        );
        let cache = Arc::new(Self {
            chat_id: chat_id.to_owned(),
            owner: owner.clone(),
            host,
            stopped,
            warmer,
            tasks,
            scope,
            accounting,
            keeps_side_call_prefix: input.keeps_side_call_prefix,
        });
        (cache, stream)
    }

    /// `compactionOptions.precompute`: a background summary may start while the turn's window
    /// attends a chat this app could keep warm, within the chat's spending limit. The turn's own
    /// cancellation and the spending meter are read when a summary is about to start.
    pub(crate) fn precompute(cache: &Arc<Mutex<Option<Arc<Self>>>>, chat_id: &str) -> PrecomputeOptions {
        let cache = Arc::clone(cache);
        let allowed: PrecomputeAllowed = Arc::new(move || {
            let cache = lock(&cache).clone();
            Box::pin(async move { cache.is_some_and(|cache| cache.may_precompute()) })
        });
        PrecomputeOptions {
            registry: chat_compaction_precomputes().clone(),
            chat_key: chat_id.to_owned(),
            allowed,
            fraction: PrecomputeOptions::DEFAULT_FRACTION,
        }
    }

    fn may_precompute(&self) -> bool {
        self.keeps_side_call_prefix
            && !self.stopped.is_cancelled()
            && self.host.window_shows_chat(&self.owner, &self.chat_id)
            && can_warm_foreground_chat(&self.scope)
            && self.accounting.within_limit()
    }

    /// `stopCacheWarming()`: the turn was cancelled, or its window detached from it.
    pub(crate) fn stop(&self) {
        self.stopped.cancel();
        if let Some(warmer) = &self.warmer {
            warmer.dispose();
        }
    }

    /// Whether an attended reply of this turn may leave a warmer behind.
    pub(crate) fn warms(&self) -> bool {
        self.warmer.is_some()
    }

    /// `settleReplyCacheWarmer(...)`: the reply was saved and shown, so its open window may keep
    /// the cache warm for a while. The host calls this from any thread.
    pub(crate) fn settle_saved(self: Arc<Self>) {
        let Some(runtime) = self.tasks.clone() else { return };
        runtime.spawn(async move {
            let (host, owner, chat_id) = (Arc::clone(&self.host), self.owner.clone(), self.chat_id.clone());
            let shown = {
                let (host, chat_id) = (Arc::clone(&host), chat_id.clone());
                Arc::new(move || host.window_shows_chat(&owner, &chat_id))
            };
            let read: ReadSettledChat = Arc::new(move || {
                let settled = host.settled_chat(&chat_id);
                Box::pin(async move { settled })
            });
            settle_reply_cache_warmer(self.warmer.as_ref(), shown, !self.stopped.is_cancelled(), read).await;
        });
    }
}

struct TurnWarmingHost {
    chat_id: String,
    owner: GenerationOwner,
    model: Model,
    local: bool,
    stopped: CancelSignal,
    host: Arc<dyn ChatPromptCacheHost>,
    runtime: Arc<dyn ModelRuntimePort>,
    accounting: Arc<CacheAccounting>,
}

#[async_trait]
impl CacheWarmingHost for TurnWarmingHost {
    async fn enabled(&self) -> Result<bool, String> {
        Ok(self.host.cache_warming_enabled())
    }

    fn is_current(&self) -> bool {
        !self.stopped.is_cancelled() && self.host.window_shows_chat(&self.owner, &self.chat_id)
    }

    async fn resolve_runtime(&self, _signal: &CancelSignal) -> Result<WarmRuntime, String> {
        // The runtime port reads credentials itself when it sends the request.
        Ok(WarmRuntime {
            model: self.model.clone(),
            api_key: None,
            headers: Vec::new(),
            transport: Arc::new(RuntimeWarmTransport(Arc::clone(&self.runtime))),
        })
    }

    async fn record_usage(&self, message: &AssistantMessage, model: &Model) -> Result<(), String> {
        record_cache_refresh(&self.chat_id, message, model, self.local, &self.accounting)
    }

    async fn within_spending_limit(&self) -> Result<bool, String> {
        Ok(self.accounting.within_limit())
    }

    fn on_cache_refreshed(&self, request_started_at: f64) {
        lock(&COUNTDOWNS).refreshes.insert(
            self.chat_id.clone(),
            PromptCacheRefresh {
                provider: self.model.provider.clone(),
                model: self.model.id.clone(),
                request_started_at,
            },
        );
        self.host.prompt_cache_changed(&self.chat_id);
    }
}

/// `recordUsage(message, freshRuntime)`: a refresh is spending and usage like any other request,
/// recorded under `cache-warm`.
fn record_cache_refresh(
    chat_id: &str,
    message: &AssistantMessage,
    model: &Model,
    local: bool,
    accounting: &CacheAccounting,
) -> Result<(), String> {
    chat_prompt_cache_telemetry().observe_warm(chat_id, &PromptCacheResponse::from(message));
    let now = accounting.clock.now_ms() as f64;
    let spent = accounting.spending.as_ref().map(|spending| {
        spending.record_response(&ResponseSpend {
            owner: accounting.owner.clone(),
            provider_id: message.provider.clone(),
            model: message.model.clone(),
            cost_usd: message.usage.cost.total,
            dispatch_id: accounting.ids.uuid(),
            at: now,
        })
    });
    accounting.recorder.record(&ResponseUsage::from_assistant(message, model, local, "cache-warm", now));
    spent.transpose().map(drop).map_err(|error| error.0)
}

/// Sends a refresh as the one-token continuation it is: the recorded request, its options, nothing
/// appended.
struct RuntimeWarmTransport(Arc<dyn ModelRuntimePort>);

#[async_trait]
impl WarmTransport for RuntimeWarmTransport {
    async fn send(&self, request: WarmRequest) -> Result<AssistantMessage, AgentError> {
        let timeout = std::time::Duration::from_millis(request.timeout_ms);
        let stop = request.signal.child();
        let sent = self.0.complete_continuation(ContinuationRequest {
            model: request.model,
            messages: request.messages,
            options: SideCallContinuationRequestOptions {
                stream: request.options,
                transport: request.transport,
                disable_continuation: request.disable_continuation,
                timeout_ms: Some(request.timeout_ms as f64),
                max_retries: Some(request.max_retries),
                max_retry_delay_ms: None,
            },
            signal: stop.clone(),
        });
        let result = tokio::time::timeout(timeout, sent).await;
        stop.cancel();
        result.unwrap_or_else(|_| Err(AgentError::new("The cache refresh timed out.")))
    }
}
