//! port-of: main/services/pi-cache-warming.test.ts
//!
//! The warmer is the real [`PiCacheWarmer`] on a hand-driven clock; only the provider transport and
//! the host's settings are scripted. The two cases that need the usage store or the generation
//! service are in `apps/aiden-desktop/tests/parity/pi_cache_warming.rs`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_agent_core::{Agent, AgentError, AgentHooks, AgentOptions, CancelSignal, NoHooks, QueueMode, ToolExecution};
use aiden_agent_runtime::cache_warming::{
    CacheWarmerOptions, CacheWarmingClock, CacheWarmingHost, CacheWarmingStream, IDLE_WARM_LIMIT, IdleWarming,
    PiCacheWarmer, SettledChatState, WarmForegroundChat, WarmRequest, WarmRuntime, WarmTimerId, WarmTransport,
    adopt_chat_cache_warmer, cache_warming_economics, can_warm_foreground_chat, release_chat_cache_warmer,
    settle_reply_cache_warmer, stop_all_pi_cache_warmers, warm_model_identity,
};
use aiden_agent_runtime::side_call_prefix::{ApprovedMemoryFacts, SideCallRequestOptions};
use aiden_agent_testkit::{FakeTool, FauxModel, FauxStep, text_reply, tool_reply};
use aiden_json::json;
use aiden_pi_ai::prompt_cache_lifetimes::PromptCacheConfig;
use aiden_pi_ai::transcript::normalize_context;
use aiden_pi_ai::{
    AssistantMessage, CacheRetention, Context, Message, MessageContent, Model, ModelCost, ModelCostTier,
    SimpleStreamOptions, StopReason, Usage, UsageCost, UserMessage,
};
use async_trait::async_trait;
use futures_util::future::BoxFuture;
use tokio::sync::Notify;

/// `stopAllPiCacheWarmers()` ends every warmer in the process, so the cases that call it run apart
/// from the others.
static PROCESS_WARMERS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap()
}

type Timer = (f64, BoxFuture<'static, ()>);

/// A hand-driven clock.
#[derive(Default)]
struct HandClock {
    time: Mutex<f64>,
    timers: Mutex<BTreeMap<WarmTimerId, Timer>>,
    next: AtomicUsize,
}

impl CacheWarmingClock for HandClock {
    fn now(&self) -> f64 {
        *lock(&self.time)
    }
    fn set_timeout(&self, task: BoxFuture<'static, ()>, delay_ms: f64) -> WarmTimerId {
        let id = self.next.fetch_add(1, Ordering::SeqCst) as u64;
        let at = self.now() + delay_ms;
        lock(&self.timers).insert(id, (at, task));
        id
    }
    fn clear_timeout(&self, timer: WarmTimerId) {
        lock(&self.timers).remove(&timer);
    }
    fn spawn(&self, task: BoxFuture<'static, ()>) {
        tokio::spawn(task);
    }
}

/// Let every ready task run to its next wait.
async fn drain() {
    for _ in 0..48 {
        tokio::task::yield_now().await;
    }
}

impl HandClock {
    fn timers(&self) -> usize {
        lock(&self.timers).len()
    }

    async fn advance(&self, ms: f64) {
        // A cancellation made just before is seen first, as a synchronous abort listener would.
        drain().await;
        *lock(&self.time) += ms;
        let now = self.now();
        let due: Vec<_> = {
            let mut timers = lock(&self.timers);
            let ids: Vec<_> = timers.iter().filter(|(_, (at, _))| *at <= now).map(|(id, _)| *id).collect();
            ids.into_iter().filter_map(|id| timers.remove(&id)).collect()
        };
        for (_, task) in due {
            tokio::spawn(task);
        }
        drain().await;
    }
}

fn model() -> Model {
    Model {
        id: "priced".to_owned(),
        provider: "fixture".to_owned(),
        api: "openai-completions".to_owned(),
        base_url: "https://fixture.invalid".to_owned(),
        name: "Priced fixture".to_owned(),
        input: vec!["text".to_owned()],
        context_window: 200_000.0,
        max_tokens: 8_192.0,
        cost: ModelCost { input: 10.0, output: 30.0, cache_read: 1.0, cache_write: 12.5, ..ModelCost::default() },
        prompt_cache: Some(PromptCacheConfig { short: Some(300.0), long: None }),
        ..Model::default()
    }
}

/// A Claude model on Anthropic's API with no declared tier: the documented five-minute (or hour)
/// lifetime applies.
fn claude() -> Model {
    Model {
        id: "claude-fixture-5".to_owned(),
        provider: "anthropic".to_owned(),
        api: "anthropic-messages".to_owned(),
        name: "Claude fixture".to_owned(),
        prompt_cache: None,
        ..model()
    }
}

fn thin(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Model {
    Model { cost: ModelCost { input, output, cache_read, cache_write, ..ModelCost::default() }, ..model() }
}

fn usage_message() -> AssistantMessage {
    AssistantMessage {
        usage: Usage {
            input: 100_000.0,
            output: 10.0,
            total_tokens: 100_010.0,
            cost: UsageCost { input: 1.0, output: 0.0003, total: 1.0003, ..UsageCost::default() },
            ..Usage::default()
        },
        ..text_reply("ordinary response")
    }
}

type Gate = Box<dyn Fn() -> Result<bool, String> + Send + Sync>;

/// The scripted provider and the host's settings.
struct Host {
    enabled: AtomicBool,
    current: AtomicBool,
    warm_cost: Mutex<f64>,
    resolutions: AtomicUsize,
    runtime_model: Mutex<Model>,
    key: Mutex<String>,
    /// A held response waits here; the reason it completes with.
    held: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<StopReason>>>,
    resolution_barrier: Mutex<Option<Arc<Notify>>>,
    within_limit: Option<Gate>,
    requests: Arc<Mutex<Vec<WarmRequest>>>,
    recorded: Mutex<Vec<AssistantMessage>>,
    refreshed_at: Mutex<Vec<f64>>,
    identities: AtomicUsize,
    weak: std::sync::Weak<Host>,
}

struct Provider(Arc<Host>);

#[async_trait]
impl WarmTransport for Provider {
    async fn send(&self, request: WarmRequest) -> Result<AssistantMessage, AgentError> {
        lock(&self.0.requests).push(request);
        let held = lock(&self.0.held).take();
        let stop_reason = match held {
            Some(mut held) => held.recv().await.ok_or_else(|| AgentError::new("closed"))?,
            None => StopReason::Stop,
        };
        let total = *lock(&self.0.warm_cost);
        Ok(AssistantMessage {
            stop_reason,
            usage: Usage {
                output: 1.0,
                cache_read: 100_000.0,
                total_tokens: 100_001.0,
                cost: UsageCost { output: 0.00003, cache_read: total - 0.00003, total, ..UsageCost::default() },
                ..Usage::default()
            },
            ..usage_message()
        })
    }
}

#[async_trait]
impl CacheWarmingHost for Host {
    async fn enabled(&self) -> Result<bool, String> {
        Ok(self.enabled.load(Ordering::SeqCst))
    }
    fn is_current(&self) -> bool {
        self.current.load(Ordering::SeqCst)
    }
    async fn resolve_runtime(&self, _signal: &CancelSignal) -> Result<WarmRuntime, String> {
        self.resolutions.fetch_add(1, Ordering::SeqCst);
        let barrier = lock(&self.resolution_barrier).clone();
        if let Some(barrier) = barrier {
            barrier.notified().await;
        }
        let key = lock(&self.key).clone();
        Ok(WarmRuntime {
            model: lock(&self.runtime_model).clone(),
            headers: vec![("Authorization".to_owned(), Some(format!("Bearer {key}")))],
            api_key: Some(key),
            transport: Arc::new(Provider(self.weak.upgrade().ok_or("gone")?)),
        })
    }
    async fn record_usage(&self, message: &AssistantMessage, _model: &Model) -> Result<(), String> {
        lock(&self.recorded).push(message.clone());
        Ok(())
    }
    async fn within_spending_limit(&self) -> Result<bool, String> {
        self.within_limit.as_ref().map_or(Ok(true), |gate| gate())
    }
    fn on_cache_refreshed(&self, request_started_at: f64) {
        lock(&self.refreshed_at).push(request_started_at);
    }
    fn model_identity(&self, model: &Model) -> String {
        self.identities.fetch_add(1, Ordering::SeqCst);
        warm_model_identity(model)
    }
}

#[derive(Default)]
struct Settings {
    document_id: Option<&'static str>,
    within_limit: Option<Gate>,
    idle_only: bool,
    approved_memory_facts: Option<ApprovedMemoryFacts>,
}

struct Fixture {
    clock: Arc<HandClock>,
    signal: CancelSignal,
    host: Arc<Host>,
    warmer: PiCacheWarmer,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.warmer.dispose();
    }
}

fn fixture_with(settings: Settings) -> Fixture {
    let clock = Arc::new(HandClock::default());
    let signal = CancelSignal::new();
    let host = Arc::new_cyclic(|weak| Host {
        enabled: AtomicBool::new(true),
        current: AtomicBool::new(true),
        warm_cost: Mutex::new(0.10003),
        resolutions: AtomicUsize::new(0),
        runtime_model: Mutex::new(model()),
        key: Mutex::new("fresh-key".to_owned()),
        held: Mutex::default(),
        resolution_barrier: Mutex::default(),
        within_limit: settings.within_limit,
        requests: Arc::default(),
        recorded: Mutex::default(),
        refreshed_at: Mutex::default(),
        identities: AtomicUsize::new(0),
        weak: weak.clone(),
    });
    let warmer = PiCacheWarmer::new(CacheWarmerOptions {
        signal: signal.clone(),
        host: host.clone(),
        clock: clock.clone(),
        approved_memory_facts: settings.approved_memory_facts,
        document_id: settings.document_id.map(str::to_owned),
        idle_only: settings.idle_only,
    });
    Fixture { clock, signal, host, warmer }
}

fn fixture() -> Fixture {
    fixture_with(Settings::default())
}

fn prompt(text: &str, system: Option<&str>) -> Vec<Message> {
    normalize_context(&Context {
        system_prompt: system.map(str::to_owned),
        messages: vec![Message::User(UserMessage { content: MessageContent::Text(text.to_owned()), timestamp: 1.0 })],
        tools: None,
    })
}

fn stream(options: SimpleStreamOptions) -> SideCallRequestOptions {
    SideCallRequestOptions::from(options)
}

fn retention(retention: CacheRetention) -> SideCallRequestOptions {
    stream(SimpleStreamOptions { cache_retention: Some(retention), ..SimpleStreamOptions::default() })
}

impl Fixture {
    /// A completed foreground request.
    fn start(&self) {
        self.start_with(&SideCallRequestOptions::default(), &model(), None);
    }

    fn start_with(&self, options: &SideCallRequestOptions, model: &Model, system: Option<&str>) {
        let messages = prompt("in-memory prompt", system);
        let finished = self.warmer.request_started(model, &messages, options, &CancelSignal::new());
        finished(&usage_message());
    }

    async fn advance(&self, ms: f64) {
        self.clock.advance(ms).await;
    }

    fn requests(&self) -> usize {
        lock(&self.host.requests).len()
    }

    fn request(&self, index: usize) -> WarmRequest {
        lock(&self.host.requests)[index].clone()
    }

    fn context(&self, index: usize) -> String {
        aiden_json::to_string(&aiden_json::to_value(&self.request(index).messages).unwrap())
    }

    fn resolutions(&self) -> usize {
        self.host.resolutions.load(Ordering::SeqCst)
    }

    fn recorded(&self) -> usize {
        lock(&self.host.recorded).len()
    }

    /// Hold the next response until a reason is sent.
    fn hold(&self) -> tokio::sync::mpsc::UnboundedSender<StopReason> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        *lock(&self.host.held) = Some(rx);
        tx
    }

    /// Hold credential resolution until notified.
    fn hold_credentials(&self) -> Arc<Notify> {
        let barrier = Arc::new(Notify::new());
        *lock(&self.host.resolution_barrier) = Some(Arc::clone(&barrier));
        barrier
    }

    fn set_model(&self, model: Model) {
        *lock(&self.host.runtime_model) = model;
    }

    fn settle(&self) -> bool {
        self.warmer.settle(IdleWarming { is_current: Arc::new(|| true), still_current: None })
    }
}

/// ts: warming waits for real usage, snapshots the prefix and resolves fresh credentials at dispatch
#[tokio::test]
async fn warming_waits_for_real_usage_and_resolves_fresh_credentials() {
    let _shared = PROCESS_WARMERS.read().await;
    let h = fixture();
    let options = stream(SimpleStreamOptions {
        api_key: Some("old-key".to_owned()),
        session_id: Some("owned-chat".to_owned()),
        ..SimpleStreamOptions::default()
    });
    let mut messages = prompt("in-memory prompt", None);
    let finished = h.warmer.request_started(&model(), &messages, &options, &CancelSignal::new());
    assert_eq!(h.clock.timers(), 0, "nothing is timed before provider usage");
    finished(&usage_message());
    messages.extend(prompt("later mutation", None));
    *lock(&h.host.key) = "rotated-key".to_owned();
    h.advance(269_999.0).await;
    assert_eq!(h.requests(), 0);
    h.advance(1.0).await;
    assert_eq!(h.resolutions(), 1);
    let sent = h.request(0);
    assert_eq!(sent.options.api_key.as_deref(), Some("rotated-key"));
    assert_eq!(sent.options.headers, [("Authorization".to_owned(), Some("Bearer rotated-key".to_owned()))]);
    assert_eq!(sent.options.max_tokens, Some(1.0));
    assert_eq!(sent.max_retries, 0);
    assert_eq!(sent.options.session_id.as_deref(), Some("owned-chat"));
    assert!(sent.disable_continuation);
    assert!(h.context(0).contains("in-memory prompt"));
    assert!(!h.context(0).contains("later mutation"));
    assert_eq!(h.recorded(), 1);
}

/// ts: off, unknown economics, unsafe replay and late wakeups never dispatch
#[tokio::test]
async fn off_unknown_economics_unsafe_replay_and_late_wakeups_never_dispatch() {
    let _shared = PROCESS_WARMERS.read().await;
    let plain = SideCallRequestOptions::default;
    let thinking = stream(SimpleStreamOptions { reasoning: Some("high".to_owned()), ..SimpleStreamOptions::default() });
    let payload = SideCallRequestOptions { on_payload: true, ..plain() };
    let headers = stream(SimpleStreamOptions {
        headers: vec![("Authorization".to_owned(), Some("original-auth".to_owned()))],
        ..SimpleStreamOptions::default()
    });
    for (scenario, options, selected) in [
        ("off", plain(), model()),
        ("unpriced", plain(), thin(0.0, 0.0, 0.0, 0.0)),
        ("low-savings", plain(), thin(0.1, 0.1, 0.05, 0.0)),
        ("no-ttl", plain(), Model { prompt_cache: None, ..model() }),
        ("late", plain(), model()),
        ("thinking", thinking, Model { api: "anthropic-messages".to_owned(), ..model() }),
        ("payload", payload, model()),
        ("headers", headers, model()),
    ] {
        let h = fixture();
        h.host.enabled.store(scenario != "off", Ordering::SeqCst);
        h.set_model(selected.clone());
        h.start_with(&options, &selected, None);
        h.advance(if scenario == "late" { 300_000.0 } else { 270_000.0 }).await;
        assert_eq!(h.requests(), 0, "{scenario}");
        assert_eq!(h.clock.timers(), 0, "{scenario}");
    }
}

/// ts: foreground requests serialize the model only once warming is economical
#[tokio::test]
async fn foreground_requests_hash_the_model_only_once_warming_is_economical() {
    let _shared = PROCESS_WARMERS.read().await;
    let h = fixture();
    let hashed = || h.host.identities.load(Ordering::SeqCst);
    h.start_with(&SideCallRequestOptions::default(), &thin(0.1, 0.1, 0.05, 0.0), None);
    assert_eq!(hashed(), 0);
    assert_eq!(h.clock.timers(), 0);
    let options = SideCallRequestOptions::default();
    let pending = h.warmer.request_started(&model(), &prompt("prefix", None), &options, &CancelSignal::new());
    assert_eq!(hashed(), 0, "nothing is hashed before provider usage is known");
    pending(&usage_message());
    assert_eq!(hashed(), 1);
    h.advance(270_000.0).await;
    assert_eq!(h.requests(), 1);
    assert!(h.context(0).contains("prefix"));
}

/// ts: new requests replace timers; generation cancellation and settings off abort in-flight warming
#[tokio::test]
async fn new_requests_replace_timers_and_settings_off_aborts_in_flight_warming() {
    let _alone = PROCESS_WARMERS.write().await;
    let h = fixture();
    h.start();
    h.advance(100_000.0).await;
    h.start();
    h.advance(170_000.0).await;
    assert_eq!(h.requests(), 0);
    let _held = h.hold();
    h.advance(100_000.0).await;
    assert_eq!(h.requests(), 1);
    assert!(!h.request(0).signal.is_cancelled());
    stop_all_pi_cache_warmers();
    assert!(h.request(0).signal.is_cancelled());
    h.start();
    h.advance(300_000.0).await;
    assert_eq!(h.requests(), 1);
    let cancelled = fixture();
    cancelled.start();
    cancelled.signal.cancel();
    cancelled.advance(270_000.0).await;
    assert_eq!(cancelled.requests(), 0);
}

/// ts: request abort, endpoint change and fixed one-hour horizon stop warming
#[tokio::test]
async fn request_abort_endpoint_change_and_the_hour_horizon_stop_warming() {
    let _shared = PROCESS_WARMERS.read().await;
    let aborted = fixture();
    let request = CancelSignal::new();
    let options = SideCallRequestOptions::default();
    aborted.warmer.request_started(&model(), &prompt("p", None), &options, &request)(&usage_message());
    request.cancel();
    aborted.advance(270_000.0).await;
    assert_eq!(aborted.requests(), 0);
    let changed = fixture();
    changed.start();
    changed.set_model(Model { base_url: "https://changed.invalid".to_owned(), ..model() });
    changed.advance(270_000.0).await;
    assert_eq!(changed.requests(), 0);
    let capped = fixture();
    let inexpensive = thin(10.0, 30.0, 0.01, 12.5);
    *lock(&capped.host.warm_cost) = 0.00103;
    capped.set_model(inexpensive.clone());
    capped.start_with(&options, &inexpensive, None);
    for _ in 0..14 {
        capped.advance(270_000.0).await;
    }
    assert_eq!(capped.requests(), 13);
    assert_eq!(capped.clock.timers(), 0);
}

/// ts: pricing uses the matching long-context tier and charges the warm read plus one output token
#[test]
fn pricing_uses_the_matching_long_context_tier() {
    let basic = cache_warming_economics(&model().cost, 100_000.0).unwrap();
    assert!((basic.warm_cost - 0.10003).abs() < 1e-10);
    assert!((basic.expected_savings - 1.04997).abs() < 1e-10);
    let tier =
        ModelCostTier { input_tokens_above: 50_000.0, input: 20.0, output: 60.0, cache_read: 2.0, cache_write: 25.0 };
    let tiered = ModelCost { tiers: Some(vec![tier]), ..model().cost };
    let estimate = cache_warming_economics(&tiered, 100_000.0).unwrap();
    assert!((estimate.warm_cost - 0.20006).abs() < 1e-10);
    assert!(estimate.expected_savings > 2.0);
}

/// ts: the real Agent observes normalized tools and warms during a tool wait without executing extra tools
#[tokio::test]
async fn the_real_agent_warms_during_a_tool_wait_without_extra_tool_calls() {
    let _shared = PROCESS_WARMERS.read().await;
    let h = fixture();
    let finish_tool = Arc::new(Notify::new());
    let tool = FakeTool::text("wait_fixture", "finished").gated(Arc::clone(&finish_tool));
    let (started, calls) = (tool.started(), tool.calls());
    let priced = |message: AssistantMessage| AssistantMessage { usage: usage_message().usage, ..message };
    let provider = FauxModel::with_model(
        model(),
        vec![
            FauxStep::Reply(priced(tool_reply(&[("wait-1", "wait_fixture", json!({}))]))),
            FauxStep::Reply(priced(text_reply("done"))),
        ],
    );
    let agent = Agent::new(AgentOptions {
        model: model(),
        thinking_level: "off".to_owned(),
        tools: vec![Arc::new(tool)],
        messages: vec![aiden_agent_core::AgentMessage::System(aiden_pi_ai::SystemMessage {
            content: MessageContent::Text("Unique system instructions".to_owned()),
            sections: None,
            tools_added: Some(vec![aiden_pi_ai::Tool {
                description: "Await an owned operation".to_owned(),
                ..aiden_agent_core::tool_declaration(&FakeTool::text("wait_fixture", ""))
            }]),
            tools_removed: None,
            timestamp: 0.0,
        })],
        hooks: Arc::new(NoHooks) as Arc<dyn AgentHooks>,
        stream: Arc::new(CacheWarmingStream::new(Arc::new(provider.clone()), h.warmer.clone())),
        clock: aiden_agent_testkit::clock(),
        tool_execution: ToolExecution::Parallel,
        steering_mode: QueueMode::OneAtATime,
        follow_up_mode: QueueMode::OneAtATime,
        session_id: None,
    });
    let runner = agent.clone();
    let running = tokio::spawn(async move { runner.prompt_text("Run the waiting tool").await });
    started.notified().await;
    h.advance(270_000.0).await;
    assert_eq!(h.requests(), 1);
    assert!(h.context(0).contains("Unique system instructions"));
    assert!(h.context(0).contains("Await an owned operation"));
    assert_eq!(lock(&calls).len(), 1);
    finish_tool.notify_one();
    running.await.unwrap().unwrap();
    // The turn ended, so its warmer does too.
    h.warmer.dispose();
    h.advance(270_000.0).await;
    assert_eq!(h.requests(), 1);
    assert_eq!(provider.call_count(), 2);
    assert_eq!(lock(&calls).len(), 1);
}

/// ts: settings changes and cancellation are checked again after asynchronous credential resolution
#[tokio::test]
async fn settings_and_cancellation_are_checked_again_after_credentials() {
    let _shared = PROCESS_WARMERS.read().await;
    for action in ["disable", "cancel", "replace"] {
        let h = fixture();
        let credentials = h.hold_credentials();
        h.start();
        h.advance(270_000.0).await;
        assert_eq!(h.resolutions(), 1);
        match action {
            "disable" => h.host.enabled.store(false, Ordering::SeqCst),
            "cancel" => h.signal.cancel(),
            _ => h.start(),
        }
        credentials.notify_one();
        h.advance(0.0).await;
        assert_eq!(h.requests(), 0, "{action}");
    }
}

/// ts: provider usage arriving after cancellation is recorded once without restarting warming
#[tokio::test]
async fn provider_usage_after_cancellation_is_recorded_once() {
    let _shared = PROCESS_WARMERS.read().await;
    for reason in [StopReason::Stop, StopReason::Aborted] {
        let h = fixture();
        let held = h.hold();
        h.start();
        h.advance(270_000.0).await;
        assert_eq!(h.requests(), 1);
        h.signal.cancel();
        assert!(h.request(0).signal.is_cancelled());
        held.send(reason).unwrap();
        h.advance(0.0).await;
        assert_eq!(h.recorded(), 1, "{reason:?}");
        assert_eq!(h.clock.timers(), 0, "{reason:?}");
        h.advance(300_000.0).await;
        assert_eq!(h.requests(), 1, "{reason:?}");
        assert_eq!(h.recorded(), 1, "{reason:?}");
    }
}

/// ts: ordinary desktop chat policy admits warming but remote and background accounting does not grant authority
#[tokio::test]
async fn desktop_chat_policy_admits_warming_and_background_accounting_does_not() {
    let _shared = PROCESS_WARMERS.read().await;
    let desktop = WarmForegroundChat {
        enabled: true,
        window_owner: true,
        usage_source: Some("chat".to_owned()),
        ..WarmForegroundChat::default()
    };
    let h = fixture();
    if can_warm_foreground_chat(&desktop) {
        h.start();
    }
    h.advance(270_000.0).await;
    assert_eq!(h.requests(), 1, "a desktop chat's source must reach the warmer");
    let source = |source: &str| WarmForegroundChat { usage_source: Some(source.to_owned()), ..desktop.clone() };
    for excluded in [
        WarmForegroundChat { remote_owner: true, ..desktop.clone() },
        WarmForegroundChat { enabled: false, ..desktop.clone() },
        WarmForegroundChat { local: true, ..desktop.clone() },
        WarmForegroundChat { bot: true, ..desktop.clone() },
        WarmForegroundChat { window_owner: false, ..desktop.clone() },
        source("scheduled"),
        source("subagent"),
        source("telegram"),
        WarmForegroundChat { interaction_surface: Some("telegram".to_owned()), ..desktop.clone() },
        WarmForegroundChat { mode: Some("assistant-automation".to_owned()), ..desktop.clone() },
    ] {
        assert!(!can_warm_foreground_chat(&excluded), "{excluded:?}");
    }
}

/// ts: repeated refreshes share the savings from one future cache hit
#[tokio::test]
async fn repeated_refreshes_share_the_savings_from_one_future_hit() {
    let _shared = PROCESS_WARMERS.read().await;
    let h = fixture();
    h.start();
    for _ in 0..14 {
        h.advance(270_000.0).await;
    }
    assert_eq!(h.requests(), 10);
    let left = (1.25 - 0.10) - h.requests() as f64 * 0.10003;
    assert!(left >= 0.05);
    assert!(left - 0.10003 < 0.05, "one more refresh loses the minimum remaining savings");
    assert_eq!(h.clock.timers(), 0);
    // A new real provider request establishes a new prefix and savings opportunity.
    h.start();
    h.advance(270_000.0).await;
    assert_eq!(h.requests(), 11);
}

/// ts: higher provider-reported charges consume the remaining refresh budget
#[tokio::test]
async fn higher_reported_charges_consume_the_refresh_budget() {
    let _shared = PROCESS_WARMERS.read().await;
    let h = fixture();
    *lock(&h.host.warm_cost) = 1.05;
    h.start();
    h.advance(270_000.0).await;
    h.advance(270_000.0).await;
    assert_eq!(h.requests(), 1);
    assert_eq!(h.recorded(), 1);
    assert_eq!(h.clock.timers(), 0);
}

/// ts: lost foreground ownership fences refreshes before and after asynchronous auth resolution
#[tokio::test]
async fn lost_foreground_ownership_fences_refreshes() {
    let _shared = PROCESS_WARMERS.read().await;
    let detached = fixture();
    detached.start();
    detached.host.current.store(false, Ordering::SeqCst);
    detached.advance(270_000.0).await;
    assert_eq!(detached.resolutions(), 0);
    assert_eq!(detached.requests(), 0);
    let pending = fixture();
    let credentials = pending.hold_credentials();
    pending.start();
    pending.advance(270_000.0).await;
    assert_eq!(pending.resolutions(), 1);
    pending.host.current.store(false, Ordering::SeqCst);
    credentials.notify_one();
    pending.advance(0.0).await;
    assert_eq!(pending.requests(), 0);
    assert_eq!(pending.clock.timers(), 0);
}

/// ts: warming uses the documented lifetime for the request's retention, refreshing ahead of expiry
#[tokio::test]
async fn warming_uses_the_documented_lifetime_for_the_requests_retention() {
    let _shared = PROCESS_WARMERS.read().await;
    let short = fixture();
    short.set_model(claude());
    short.start_with(&SideCallRequestOptions::default(), &claude(), None);
    short.advance(269_999.0).await;
    assert_eq!(short.requests(), 0);
    short.advance(1.0).await;
    assert_eq!(short.requests(), 1, "a five-minute cache is refreshed ten percent early");
    assert_eq!(short.request(0).options.cache_retention, Some(CacheRetention::Short));

    let long = fixture();
    long.set_model(claude());
    long.start_with(&retention(CacheRetention::Long), &claude(), None);
    long.advance(270_000.0).await;
    assert_eq!(long.requests(), 0, "an hour-long cache does not need the five-minute refresh");
    long.advance(3_240_000.0 - 270_000.0).await;
    assert_eq!(long.requests(), 1);
    assert_eq!(
        long.request(0).options.cache_retention,
        Some(CacheRetention::Long),
        "the refresh keeps the hour-long entry it refreshes"
    );
    long.advance(3_240_000.0).await;
    assert_eq!(long.requests(), 1, "a second refresh would pass the one-hour horizon");

    for (label, selected, options) in [
        ("no documented lifetime", Model { prompt_cache: None, ..model() }, SideCallRequestOptions::default()),
        ("long retention without a long lifetime", model(), retention(CacheRetention::Long)),
        ("caching off", claude(), retention(CacheRetention::None)),
    ] {
        let h = fixture();
        h.set_model(selected.clone());
        h.start_with(&options, &selected, None);
        for _ in 0..5 {
            h.advance(900_000.0).await;
        }
        assert_eq!(h.requests(), 0, "{label}");
        assert_eq!(h.clock.timers(), 0, "{label}");
    }
}

/// ts: a settled chat its window still shows is warmed at Pi's idle odds a bounded number of times
#[tokio::test]
async fn a_settled_chat_is_warmed_at_idle_odds_a_bounded_number_of_times() {
    let _shared = PROCESS_WARMERS.read().await;
    let h = fixture();
    h.start();
    assert!(h.settle());
    for _ in 0..IDLE_WARM_LIMIT + 3 {
        h.advance(270_000.0).await;
    }
    assert_eq!(h.requests(), IDLE_WARM_LIMIT as usize);
    assert_eq!(h.clock.timers(), 0);
    assert!(h.warmer.is_disposed(), "the warmer ends with its idle run");
    // A five-minute cache whose miss costs little more than a read is not kept.
    let cheap = fixture();
    let thin = thin(10.0, 30.0, 1.0, 5.0);
    cheap.set_model(thin.clone());
    cheap.start_with(&SideCallRequestOptions::default(), &thin, None);
    assert!(!cheap.settle());
    assert!(cheap.warmer.is_disposed());
    cheap.advance(270_000.0).await;
    assert_eq!(cheap.requests(), 0);
}

/// ts: an idle-only warmer sends nothing while the reply streams, then keeps the settled chat warm within the idle limits
#[tokio::test]
async fn an_idle_only_warmer_sends_nothing_while_the_reply_streams() {
    let _shared = PROCESS_WARMERS.read().await;
    let h = fixture_with(Settings { idle_only: true, ..Settings::default() });
    h.start();
    h.advance(120_000.0).await;
    assert_eq!(h.clock.timers(), 0);
    assert_eq!(h.requests(), 0);
    assert!(h.settle());
    // The first refresh is due from the last request, not from settling.
    h.advance(150_000.0).await;
    assert_eq!(h.requests(), 1);
    assert_eq!(h.request(0).options.max_tokens, Some(1.0));
    for _ in 0..IDLE_WARM_LIMIT + 3 {
        h.advance(270_000.0).await;
    }
    assert_eq!(h.requests(), IDLE_WARM_LIMIT as usize);
    assert!(h.warmer.is_disposed());
    // A reply that outlived its cache's refresh window has nothing left to keep.
    let late = fixture_with(Settings { idle_only: true, ..Settings::default() });
    late.start();
    late.advance(600_000.0).await;
    assert!(!late.settle());
    assert!(late.warmer.is_disposed());
    assert_eq!(late.requests(), 0);
}

/// ts: idle warming stops when the window leaves the chat or the chat changed, before credentials are read
#[tokio::test]
async fn idle_warming_stops_when_the_window_leaves_or_the_chat_changed() {
    let _alone = PROCESS_WARMERS.write().await;
    let shown = Arc::new(AtomicBool::new(true));
    let left = fixture();
    left.start();
    let window = Arc::clone(&shown);
    let idle = IdleWarming { is_current: Arc::new(move || window.load(Ordering::SeqCst)), still_current: None };
    assert!(left.warmer.settle(idle));
    shown.store(false, Ordering::SeqCst);
    left.advance(270_000.0).await;
    assert_eq!(left.resolutions(), 0);
    assert_eq!(left.requests(), 0);
    assert!(left.warmer.is_disposed());

    let changed = fixture();
    changed.start();
    let checks = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&checks);
    assert!(changed.warmer.settle(IdleWarming {
        is_current: Arc::new(|| true),
        still_current: Some(Arc::new(move || {
            let check = counted.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move { Ok(check < 2) })
        })),
    }));
    changed.advance(270_000.0).await;
    assert_eq!(changed.requests(), 1);
    changed.advance(270_000.0).await;
    assert_eq!(checks.load(Ordering::SeqCst), 2);
    assert_eq!(changed.resolutions(), 1, "a changed chat never resolves credentials for the stale prefix");
    assert_eq!(changed.requests(), 1);

    let off = fixture();
    off.start();
    assert!(off.settle());
    stop_all_pi_cache_warmers();
    off.advance(270_000.0).await;
    assert_eq!(off.requests(), 0, "turning warming off ends idle warmers too");
}

/// ts: no refresh is sent once the chat's spending limit refuses, while streaming or idle
#[tokio::test]
async fn no_refresh_is_sent_once_the_spending_limit_refuses() {
    let _shared = PROCESS_WARMERS.read().await;
    for phase in ["streaming", "idle"] {
        let spent = Arc::new(Mutex::new(0.0));
        let meter = Arc::clone(&spent);
        let h = fixture_with(Settings {
            within_limit: Some(Box::new(move || Ok(*lock(&meter) < 0.25))),
            ..Settings::default()
        });
        h.start();
        if phase == "idle" {
            assert!(h.settle());
        }
        *lock(&spent) = 0.2; // the reply itself
        h.advance(270_000.0).await;
        assert_eq!(h.requests(), 1, "{phase}: within the limit the first refresh is sent");
        *lock(&spent) += 0.1; // that refresh's charge takes the chat past its limit
        for _ in 0..6 {
            h.advance(270_000.0).await;
        }
        assert_eq!(h.requests(), 1, "{phase}: nothing is sent after the limit refuses");
        assert_eq!(h.resolutions(), 1, "{phase}: credentials are not read for a refused refresh");
        assert_eq!(h.recorded(), 1);
        assert!(h.warmer.is_disposed(), "{phase}: the warmer ends for good");
        assert_eq!(h.clock.timers(), 0);
        // A new request on a refused warmer never arms another refresh.
        *lock(&spent) = 0.0;
        h.start();
        h.advance(270_000.0).await;
        assert_eq!(h.requests(), 1, "{phase}: a refused warmer stays ended");
    }
    // A gate that fails to answer refuses too.
    let failing = fixture_with(Settings {
        within_limit: Some(Box::new(|| Err("store unavailable".to_owned()))),
        ..Settings::default()
    });
    failing.start();
    failing.advance(270_000.0).await;
    assert_eq!(failing.requests(), 0);
    assert_eq!(failing.resolutions(), 0);
}

/// ts: settling keeps nothing when the reply left no economical prefix or the cache outlives the idle horizon
#[tokio::test]
async fn settling_keeps_nothing_without_an_economical_prefix() {
    let _shared = PROCESS_WARMERS.read().await;
    let none = fixture();
    assert!(!none.settle());
    assert!(none.warmer.is_disposed());
    let hidden = fixture();
    hidden.start();
    assert!(!hidden.warmer.settle(IdleWarming { is_current: Arc::new(|| false), still_current: None }));
    // An hour-long cache outlives the 30-minute idle horizon, so there is nothing to refresh.
    let long = fixture();
    long.set_model(claude());
    long.start_with(&retention(CacheRetention::Long), &claude(), None);
    assert!(!long.settle());
    long.advance(3_240_000.0).await;
    assert_eq!(long.requests(), 0);
}

/// ts: each chat keeps one warmer, which a new reply replaces and only the window that showed it releases
#[tokio::test]
async fn each_chat_keeps_one_warmer_which_a_new_reply_replaces() {
    let _shared = PROCESS_WARMERS.read().await;
    let window_a = || fixture_with(Settings { document_id: Some("window-a"), ..Settings::default() });
    let first = window_a();
    first.start();
    first.settle();
    adopt_chat_cache_warmer("chat-1", Some(&first.warmer));
    let second = window_a();
    adopt_chat_cache_warmer("chat-1", Some(&second.warmer));
    assert!(first.warmer.is_disposed(), "a new reply ends the earlier idle warmer");
    first.advance(270_000.0).await;
    assert_eq!(first.requests(), 0);

    second.start();
    second.settle();
    assert!(!release_chat_cache_warmer("chat-1", Some("window-b")));
    assert!(!second.warmer.is_disposed());
    assert!(release_chat_cache_warmer("chat-1", Some("window-a")));
    assert!(second.warmer.is_disposed());
    assert!(!release_chat_cache_warmer("chat-1", Some("window-a")));

    let replaced = fixture();
    replaced.start();
    replaced.settle();
    adopt_chat_cache_warmer("chat-2", Some(&replaced.warmer));
    adopt_chat_cache_warmer("chat-2", None);
    assert!(replaced.warmer.is_disposed(), "a reply that does not warm ends it too");
}

/// ts: a saved reply in an open window keeps warming until the chat is written again; other endings stop at once
#[tokio::test]
async fn a_saved_reply_keeps_warming_until_the_chat_is_written_again() {
    let _shared = PROCESS_WARMERS.read().await;
    let state = |revision: &str| SettledChatState {
        summary_revision: Some(revision.to_owned()),
        provider_id: Some("fixture".to_owned()),
        model: Some("priced".to_owned()),
    };
    type Saved = Result<Option<SettledChatState>, String>;
    let reader = |saved: Arc<Mutex<Saved>>| -> aiden_agent_runtime::cache_warming::ReadSettledChat {
        Arc::new(move || {
            let saved = lock(&saved).clone();
            Box::pin(async move { saved })
        })
    };
    let chat: Arc<Mutex<Saved>> = Arc::new(Mutex::new(Ok(Some(state("r1")))));
    let kept = fixture();
    kept.start();
    settle_reply_cache_warmer(Some(&kept.warmer), Arc::new(|| true), true, reader(Arc::clone(&chat))).await;
    kept.advance(270_000.0).await;
    assert_eq!(kept.requests(), 1);
    *lock(&chat) = Ok(Some(state("r2")));
    kept.advance(270_000.0).await;
    assert_eq!(kept.requests(), 1, "a new message, model switch or compaction rewrites the chat");
    assert!(kept.warmer.is_disposed());

    for (label, delivered, open, saved) in [
        ("stopped or failed reply", false, true, Ok(Some(state("r2")))),
        ("closed window", true, false, Ok(Some(state("r2")))),
        ("removed chat", true, true, Ok(None)),
        ("unreadable chat", true, true, Err("index locked".to_owned())),
    ] {
        let h = fixture();
        h.start();
        let chat = reader(Arc::new(Mutex::new(saved)));
        settle_reply_cache_warmer(Some(&h.warmer), Arc::new(move || open), delivered, chat).await;
        assert!(h.warmer.is_disposed(), "{label}");
        h.advance(270_000.0).await;
        assert_eq!(h.requests(), 0, "{label}");
    }
}

/// ts: a request stating a memory fact the person removed is never replayed, streaming or idle
#[tokio::test]
async fn a_request_stating_a_removed_memory_fact_is_never_replayed() {
    let _shared = PROCESS_WARMERS.read().await;
    let told = "- [memory:fact-1] Keeps bees on the roof";
    let system = format!("Base instructions.\n\n<volatile_memory scope=\"workspace:w\">\n{told}\n</volatile_memory>");
    let options = SideCallRequestOptions::default();
    for phase in ["streaming", "idle"] {
        let approved = Arc::new(Mutex::new(vec![told.to_owned()]));
        let store = Arc::clone(&approved);
        let reader: ApprovedMemoryFacts = Arc::new(move || {
            let facts = lock(&store).clone();
            Box::pin(async move { Ok(facts) })
        });
        let h = fixture_with(Settings { approved_memory_facts: Some(reader), ..Settings::default() });
        h.start_with(&options, &model(), Some(&system));
        if phase == "idle" {
            assert!(h.settle());
        }
        h.advance(270_000.0).await;
        assert_eq!(h.requests(), 1, "{phase}: an approved fact is warmed");
        assert!(h.context(0).contains("bees on the roof"));
        // Forgetting the fact (or turning memory off) writes nothing to the chat.
        lock(&approved).clear();
        for _ in 0..4 {
            h.advance(270_000.0).await;
        }
        assert_eq!(h.requests(), 1, "{phase}: the forgotten fact is not sent again");
        assert_eq!(h.resolutions(), 1, "{phase}: credentials are not read for it");
        assert!(h.warmer.is_disposed(), "{phase}: the warmer ends for good");
        assert_eq!(h.clock.timers(), 0);
    }
    // Facts that cannot be confirmed are not sent: no reader, or one that fails.
    let locked: ApprovedMemoryFacts = Arc::new(|| Box::pin(async { Err("store locked".to_owned()) }));
    for (label, reader) in [("no reader", None), ("unreadable store", Some(locked))] {
        let h = fixture_with(Settings { approved_memory_facts: reader, ..Settings::default() });
        h.start_with(&options, &model(), Some(&system));
        h.advance(270_000.0).await;
        assert_eq!(h.requests(), 0, "{label}");
        assert_eq!(h.resolutions(), 0, "{label}");
        assert!(h.warmer.is_disposed(), "{label}");
    }
    // A request that states no fact needs no reader.
    let plain = fixture();
    plain.start_with(&options, &model(), Some("Base instructions."));
    plain.advance(270_000.0).await;
    assert_eq!(plain.requests(), 1);
}
