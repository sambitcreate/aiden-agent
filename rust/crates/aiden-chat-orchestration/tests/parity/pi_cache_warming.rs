//! port-of: main/services/pi-cache-warming.test.ts
//!
//! The cases that need the generation host: real turns wait on a tool while the service's own
//! warmer refreshes the cache through the model runtime. The warmer's other cases are in
//! `aiden-agent-runtime`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::{AgentError, AgentTool, StreamFn};
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_runtime::{CompletionRequest, ContinuationRequest, ModelRuntimePort, SessionPort};
use aiden_agent_testkit::{FakeLimits, FakeTool, FauxModel, FauxStep, TEST_EPOCH_MS, ids, memory_session, tool_reply};
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::turn_prompt_cache::{ChatPromptCacheHost, prompt_cache_countdown_records};
use aiden_chat_orchestration::{
    ApprovalNeed, ApprovalPolicy, CommandSender, GenerationService, GenerationSink, ModelCatalog, PromptSource,
    ResponseUsage, ResponseUsageStatus, ServiceDeps, SessionFactory, ToolCatalog, UsageRecorder,
};
use aiden_compaction::ProviderRetry;
use aiden_core::Clock;
use aiden_generation_core::contracts::{
    AgentCommand, CancelOrigin, GenerationEvent, GenerationEventBody, GenerationOwner, GenerationOwnerKind,
    StartTurnParams,
};
use aiden_json::{JsString, Object, json};
use aiden_pi_ai::faux::faux_model;
use aiden_pi_ai::prompt_cache_lifetimes::PromptCacheConfig;
use aiden_pi_ai::{AssistantMessage, Model, ModelCost, StopReason, Usage, UsageCost};
use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};

/// Reads tokio's paused time, so the warmer's timers and its clock move together.
struct TokioClock(tokio::time::Instant);

impl Clock for TokioClock {
    fn now_ms(&self) -> i64 {
        TEST_EPOCH_MS + i64::try_from(self.monotonic().as_millis()).unwrap()
    }
    fn monotonic(&self) -> Duration {
        self.0.elapsed()
    }
}

/// A hosted model whose five-minute cache pays to keep.
fn priced() -> Model {
    Model {
        context_window: 200_000.0,
        cost: ModelCost { input: 10.0, output: 30.0, cache_read: 1.0, cache_write: 12.5, ..ModelCost::default() },
        prompt_cache: Some(PromptCacheConfig { short: Some(300.0), long: None }),
        ..faux_model()
    }
}

struct Models;
impl ModelCatalog for Models {
    fn resolve(&self, _provider_id: &str, _model: &str) -> Option<(Model, Deployment)> {
        Some((priced(), Deployment::Hosted))
    }
}

struct Tools;
impl ToolCatalog for Tools {
    fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        vec![Arc::new(FakeTool::text("run_command", "stopped").until_cancelled())]
    }
}

struct Prompt;
impl PromptSource for Prompt {
    fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
        "You are Aiden.".to_owned()
    }
}

struct AllowAll;
impl ApprovalPolicy for AllowAll {
    fn review(&self, _chat_id: &str, _tool_name: &str, _args: &Object) -> ApprovalNeed {
        ApprovalNeed::Allow
    }
}

#[derive(Default)]
struct Sessions(Mutex<HashMap<String, Arc<MemorySession>>>);
impl SessionFactory for Sessions {
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        let session =
            self.0.lock().unwrap().entry(chat_id.to_owned()).or_insert_with(|| memory_session(chat_id)).clone();
        Ok(session)
    }
}

struct Sink(mpsc::UnboundedSender<GenerationEvent>);
impl GenerationSink for Sink {
    fn emit(&self, event: GenerationEvent) {
        self.0.send(event).ok();
    }
}

struct WarmingOn;
impl ChatPromptCacheHost for WarmingOn {
    fn cache_warming_enabled(&self) -> bool {
        true
    }
}

#[derive(Default)]
struct Recorded(Mutex<Vec<ResponseUsage>>);
impl UsageRecorder for Recorded {
    fn record(&self, usage: &ResponseUsage) {
        self.0.lock().unwrap().push(usage.clone());
    }
}

/// One refresh at the provider, held until the test answers it.
struct Refresh {
    request: ContinuationRequest,
    answer: oneshot::Sender<StopReason>,
}

/// Chat requests call a tool that waits; refreshes are held.
struct Provider {
    chat: FauxModel,
    refreshes: Mutex<VecDeque<Refresh>>,
}

#[async_trait]
impl ModelRuntimePort for Provider {
    fn stream_fn(&self) -> Arc<dyn StreamFn> {
        self.chat.stream_fn()
    }
    async fn complete(&self, request: CompletionRequest) -> Result<AssistantMessage, AgentError> {
        self.chat.complete(request).await
    }
    async fn complete_continuation(&self, request: ContinuationRequest) -> Result<AssistantMessage, AgentError> {
        let (answer, answered) = oneshot::channel();
        let model = request.model.clone();
        self.refreshes.lock().unwrap().push_back(Refresh { request, answer });
        let mut message = AssistantMessage::pending(&model, TEST_EPOCH_MS as f64);
        message.stop_reason = answered.await.map_err(|_| AgentError::new("closed"))?;
        message.usage = Usage {
            output: 1.0,
            cache_read: 100_000.0,
            total_tokens: 100_001.0,
            cost: UsageCost { output: 0.000_03, cache_read: 0.1, total: 0.100_03, ..UsageCost::default() },
            ..Usage::default()
        };
        Ok(message)
    }
}

/// A reply that filled the cache and now waits on its tool.
fn waiting_reply() -> FauxStep {
    let mut message = tool_reply(&[("c1", "run_command", json!({}))]);
    message.usage = Usage {
        input: 100_000.0,
        output: 10.0,
        total_tokens: 100_010.0,
        cost: UsageCost { input: 1.0, output: 0.000_3, total: 1.000_3, ..UsageCost::default() },
        ..Usage::default()
    };
    FauxStep::Reply(message)
}

struct Rig {
    provider: Arc<Provider>,
    commands: CommandSender,
    events: mpsc::UnboundedReceiver<GenerationEvent>,
    recorded: Arc<Recorded>,
}

fn rig(turns: usize) -> Rig {
    let clock: Arc<dyn Clock> = Arc::new(TokioClock(tokio::time::Instant::now()));
    let provider = Arc::new(Provider {
        chat: FauxModel::with_model(priced(), (0..turns).map(|_| waiting_reply()).collect())
            .with_clock(Arc::clone(&clock)),
        refreshes: Mutex::default(),
    });
    let (tx, events) = mpsc::unbounded_channel();
    let recorded = Arc::new(Recorded::default());
    let service = GenerationService::new(ServiceDeps {
        runtime: provider.clone(),
        models: Arc::new(Models),
        tools: Arc::new(Tools),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AllowAll),
        rules: None,
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock,
        ids: ids(),
    })
    .with_usage_recorder(recorded.clone())
    .with_prompt_cache(Arc::new(WarmingOn));
    Rig { provider, commands: service.start(), events, recorded }
}

fn document(id: &str) -> GenerationOwner {
    GenerationOwner { kind: GenerationOwnerKind::Renderer, id: id.to_owned() }
}

impl Rig {
    async fn start(&self, stream_id: &str, chat_id: &str, owner: &str) {
        let (tx, rx) = oneshot::channel();
        let params = StartTurnParams {
            chat_id: chat_id.to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("run it"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        };
        assert!(self.commands.send(AgentCommand::StartTurn {
            stream_id: stream_id.to_owned(),
            owner: document(owner),
            params: Box::new(params),
            reply: Box::new(move |result| drop(tx.send(result))),
        }));
        rx.await.unwrap().unwrap();
        settle().await;
    }

    async fn stop(&self, stream_id: &str, owner: &str) {
        assert!(self.commands.send(AgentCommand::Cancel {
            stream_id: stream_id.to_owned(),
            owner: document(owner),
            origin: CancelOrigin::UserStop,
        }));
        settle().await;
    }

    fn refresh(&self) -> Option<Refresh> {
        self.provider.refreshes.lock().unwrap().pop_front()
    }

    fn warm_usage(&self) -> Vec<ResponseUsage> {
        self.recorded.0.lock().unwrap().iter().filter(|usage| usage.source == "cache-warm").cloned().collect()
    }

    /// The streams that ended so far.
    fn ended(&mut self) -> Vec<String> {
        let mut ended = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            if matches!(event.body, GenerationEventBody::Done(_) | GenerationEventBody::Error { .. }) {
                ended.push(event.stream_id.clone());
            }
        }
        ended
    }
}

/// Lets every ready task run without reaching the next refresh.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(5)).await;
}

async fn until_refresh_is_due() {
    tokio::time::sleep(Duration::from_secs(270)).await;
    settle().await;
}

/// ts: host Stop immediately aborts owned warming while an active Agent is still draining
#[tokio::test(start_paused = true)]
async fn host_stop_aborts_only_the_owners_refresh() {
    let mut rig = rig(2);
    rig.start("owned", "warming-stop-owned", "document-owned").await;
    rig.start("other", "warming-stop-other", "document-other").await;
    until_refresh_is_due().await;
    let owned = rig.refresh().expect("the waiting turn refreshes its cache");
    let other = rig.refresh().expect("so does the other chat's");

    rig.stop("owned", "document-other").await;
    assert!(!owned.request.signal.is_cancelled(), "another window cannot stop it");
    assert!(rig.ended().is_empty());

    rig.stop("owned", "document-owned").await;
    assert!(owned.request.signal.is_cancelled());
    assert!(!other.request.signal.is_cancelled());
    rig.stop("owned", "document-owned").await;
    assert_eq!(rig.ended(), ["owned"], "stopping twice ends the turn once");

    // The provider still billed the refresh it was asked to drop.
    owned.answer.send(StopReason::Length).unwrap();
    settle().await;
    let billed = rig.warm_usage();
    assert_eq!(billed.len(), 1);
    assert_eq!(billed[0].status, ResponseUsageStatus::Completed);
    assert_eq!(billed[0].cost_usd, Some(0.100_03));
    until_refresh_is_due().await;
    assert!(rig.refresh().is_none(), "nothing refreshes after Stop");
}

/// ts: one-token warming completion, provider errors and aborts retain distinct billed outcomes
#[tokio::test(start_paused = true)]
async fn each_refresh_outcome_is_billed_as_itself() {
    for (chat_id, reason, status) in [
        ("warming-length", StopReason::Length, ResponseUsageStatus::Completed),
        ("warming-error", StopReason::Error, ResponseUsageStatus::Failed),
        ("warming-aborted", StopReason::Aborted, ResponseUsageStatus::Cancelled),
    ] {
        let rig = rig(1);
        rig.start("s1", chat_id, "document").await;
        until_refresh_is_due().await;
        let refresh = rig.refresh().expect("a refresh");
        assert_eq!(refresh.request.options.stream.max_tokens, Some(1.0));
        let completed = reason == StopReason::Length;
        refresh.answer.send(reason).unwrap();
        settle().await;

        let billed = rig.warm_usage();
        assert_eq!(billed.len(), 1, "{chat_id}");
        assert_eq!(billed[0].status, status, "{chat_id}");
        assert_eq!(billed[0].cost_usd, Some(0.100_03));
        let tokens = billed[0].tokens.as_ref().unwrap();
        assert_eq!((tokens.cache_read, tokens.output), (100_000.0, 1.0));

        // Only a completed refresh restarts the cache lifetime shown to the person, from its dispatch.
        let refreshed = prompt_cache_countdown_records(chat_id).0.map(|refresh| refresh.request_started_at);
        if completed {
            let since_start = refreshed.unwrap() - TEST_EPOCH_MS as f64;
            assert!((270_000.0..270_010.0).contains(&since_start), "{since_start}");
        } else {
            assert_eq!(refreshed, None, "{chat_id}");
        }
        until_refresh_is_due().await;
        assert_eq!(rig.refresh().is_some(), completed, "{chat_id}: only a completed refresh plans another");
    }
}
