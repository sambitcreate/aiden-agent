//! port-of: main/services/rpiv-btw/service.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::CancelSignal;
use aiden_extensions::btw_shared::{BtwEventPayload, BtwEventV1, BtwTerminalStatus};
use aiden_extensions::rpiv_btw::{
    BtwChatMessage, BtwChatSnapshot, BtwOperationRegistry, BtwOwner, BtwResolvedRuntime, BtwService,
    BtwServiceDependencies, BtwUsageRecord, InvalidationDisposer,
};
use aiden_pi_ai::{AssistantMessage, AssistantMessageEvent, Content, Model, ModelCost, StopReason, Usage};
use async_trait::async_trait;
use tokio::sync::mpsc;

fn test_model() -> Model {
    Model {
        id: "model-a".into(),
        name: "Model A".into(),
        provider: "provider-a".into(),
        api: "openai-completions".into(),
        base_url: "https://example.invalid/v1".into(),
        reasoning: false,
        input: vec!["text".into()],
        cost: ModelCost::default(),
        context_window: 32_000.0,
        max_tokens: 4_096.0,
        headers: None,
        compat: None,
        sampling_params: None,
        sampling_params_by_thinking_level: None,
        prompt_cache: None,
        input_limits: None,
        thinking_level_map: None,
    }
}

fn sample_response() -> AssistantMessage {
    let mut m = AssistantMessage::pending(&test_model(), 10.0);
    m.content = vec![Content::text("The side answer.")];
    m.usage =
        Usage { input: 10.0, output: 4.0, cache_read: 0.0, cache_write: 0.0, total_tokens: 14.0, ..Usage::default() };
    m.stop_reason = StopReason::Stop;
    m
}

type InvalidationSlot = Arc<Mutex<Option<Box<dyn FnOnce() + Send + Sync>>>>;

struct TestOwner {
    events: Arc<Mutex<Vec<BtwEventV1>>>,
    invalidation: InvalidationSlot,
    throw_on_register: bool,
    throw_on_dispose: bool,
}

impl BtwOwner for TestOwner {
    fn document_id(&self) -> &str {
        "document-a"
    }
    fn is_destroyed(&self) -> bool {
        false
    }
    fn send(&self, event: BtwEventV1) -> Result<(), String> {
        self.events.lock().unwrap().push(event);
        Ok(())
    }
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send + Sync>) -> Result<InvalidationDisposer, String> {
        if self.throw_on_register {
            return Err("owner unavailable".into());
        }
        *self.invalidation.lock().unwrap() = Some(listener);
        let slot = self.invalidation.clone();
        let throw_dispose = self.throw_on_dispose;
        Ok(Box::new(move || {
            *slot.lock().unwrap() = None;
            if throw_dispose {
                return Err("listener already gone".into());
            }
            Ok(())
        }))
    }
}

struct TestDeps {
    registry: Arc<BtwOperationRegistry>,
    usage: Arc<Mutex<Vec<BtwUsageRecord>>>,
    busy: bool,
    regular_surface: bool,
    stream_delay_ms: Option<u64>,
    fail_thread: Arc<AtomicBool>,
}

#[async_trait]
impl BtwServiceDependencies for TestDeps {
    async fn get_chat(&self, _chat_id: &str) -> Result<Option<BtwChatSnapshot>, String> {
        Ok(Some(BtwChatSnapshot {
            id: "chat-a".into(),
            provider_id: Some("provider-a".into()),
            model: Some("model-a".into()),
            is_regular_surface: self.regular_surface,
            messages: vec![
                BtwChatMessage {
                    role: "user".into(),
                    content: "Main question".into(),
                    stop_reason: None,
                    hook_blocked: false,
                    created_at: 1.0,
                    pi: None,
                },
                BtwChatMessage {
                    role: "assistant".into(),
                    content: "Main answer".into(),
                    stop_reason: Some(StopReason::Stop),
                    hook_blocked: false,
                    created_at: 2.0,
                    pi: None,
                },
            ],
        }))
    }
    async fn resolve_runtime(
        &self,
        _provider_id: &str,
        _model_id: &str,
        _signal: CancelSignal,
        _conversation_id: &str,
    ) -> Result<BtwResolvedRuntime, String> {
        let delay = self.stream_delay_ms;
        Ok(BtwResolvedRuntime {
            provider_id: "provider-a".into(),
            model: test_model(),
            stream_fn: Arc::new(move |_model, _ctx, _sig| {
                let (tx, rx) = mpsc::unbounded_channel();
                tokio::spawn(async move {
                    if let Some(ms) = delay {
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                    }
                    let resp = sample_response();
                    tx.send(AssistantMessageEvent::TextDelta { content_index: 0, delta: "The side answer.".into() })
                        .ok();
                    tx.send(AssistantMessageEvent::Done { reason: StopReason::Stop, message: resp }).ok();
                });
                rx
            }),
            api_key: None,
            headers: Vec::new(),
            request_fn: None,
        })
    }
    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        self.busy
    }
    async fn record_usage(&self, record: BtwUsageRecord) -> Result<(), String> {
        self.usage.lock().unwrap().push(record);
        Ok(())
    }
    fn registry(&self) -> &Arc<BtwOperationRegistry> {
        &self.registry
    }
    fn before_thread_access(&self, _chat_id: &str) -> Result<(), String> {
        if self.fail_thread.load(Ordering::Acquire) {
            return Err("thread unavailable".into());
        }
        Ok(())
    }
}

struct Fixture {
    service: BtwService,
    registry: Arc<BtwOperationRegistry>,
    events: Arc<Mutex<Vec<BtwEventV1>>>,
    usage: Arc<Mutex<Vec<BtwUsageRecord>>>,
    invalidation: InvalidationSlot,
    fail_thread: Arc<AtomicBool>,
}

impl Fixture {
    fn new(busy: bool, regular_surface: bool, stream_delay_ms: Option<u64>) -> Self {
        let registry = BtwOperationRegistry::new(2);
        let usage = Arc::new(Mutex::new(Vec::new()));
        let fail_thread = Arc::new(AtomicBool::new(false));
        let deps = Arc::new(TestDeps {
            registry: registry.clone(),
            usage: usage.clone(),
            busy,
            regular_surface,
            stream_delay_ms,
            fail_thread: fail_thread.clone(),
        });
        Self {
            service: BtwService::new(deps),
            registry,
            events: Arc::new(Mutex::new(Vec::new())),
            usage,
            invalidation: Arc::new(Mutex::new(None)),
            fail_thread,
        }
    }

    fn owner(&self, throw_on_register: bool, throw_on_dispose: bool) -> Arc<dyn BtwOwner> {
        Arc::new(TestOwner {
            events: self.events.clone(),
            invalidation: self.invalidation.clone(),
            throw_on_register,
            throw_on_dispose,
        })
    }

    fn invalidate(&self) {
        if let Some(cb) = self.invalidation.lock().unwrap().take() {
            cb();
        }
    }
}

async fn wait_for_terminal(events: &Arc<Mutex<Vec<BtwEventV1>>>, expected_count: usize) {
    for _ in 0..400 {
        let count =
            events.lock().unwrap().iter().filter(|e| matches!(e.payload, BtwEventPayload::Terminal { .. })).count();
        if count >= expected_count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("BTW test timed out waiting for terminal event");
}

/// ts: BTW streams an ephemeral answer and records content-free usage
#[tokio::test]
async fn btw_streams_an_ephemeral_answer_and_records_content_free_usage() {
    let app = Fixture::new(false, true, None);
    let receipt = app.service.start("chat-a", "What changed?", app.owner(false, false)).await.unwrap();
    assert!(receipt.request_id.starts_with("btw_"));
    wait_for_terminal(&app.events, 1).await;

    let events = app.events.lock().unwrap().clone();
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| match &e.payload {
            BtwEventPayload::Started { .. } => "started",
            BtwEventPayload::Delta { .. } => "delta",
            BtwEventPayload::Reset => "reset",
            BtwEventPayload::Terminal { .. } => "terminal",
            BtwEventPayload::Cleared => "cleared",
        })
        .collect();
    assert_eq!(kinds, vec!["started", "delta", "terminal"]);
    match &events[2].payload {
        BtwEventPayload::Terminal { answer, .. } => {
            assert_eq!(answer.as_deref(), Some("The side answer."));
        }
        other => panic!("expected terminal, got {other:?}"),
    }
    let usage = app.usage.lock().unwrap().clone();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].source, "btw");
}

/// ts: BTW refuses busy chats before provider dispatch
#[tokio::test]
async fn btw_refuses_busy_chats_before_provider_dispatch() {
    let app = Fixture::new(true, true, None);
    let err = app.service.start("chat-a", "Question", app.owner(false, false)).await.unwrap_err();
    assert!(err.contains("Finish the current response"));
    assert!(app.events.lock().unwrap().is_empty());
    assert!(app.usage.lock().unwrap().is_empty());
}

/// ts: renderer invalidation cancels only the ephemeral operation
#[tokio::test]
async fn renderer_invalidation_cancels_only_the_ephemeral_operation() {
    let app = Fixture::new(false, true, Some(40));
    app.service.start("chat-a", "Question", app.owner(false, false)).await.unwrap();
    app.invalidate();
    wait_for_terminal(&app.events, 1).await;

    let events = app.events.lock().unwrap().clone();
    let terminal = events.iter().find_map(|e| match &e.payload {
        BtwEventPayload::Terminal { status, .. } => Some(*status),
        _ => None,
    });
    assert_eq!(terminal, Some(BtwTerminalStatus::Cancelled));
}

/// Rust-only: `llmClient.abortAll()` shuts the side questions down at quit
/// (main/services/llm-client.ts:11970). None may start behind it while the app winds down.
#[tokio::test]
async fn quitting_ends_the_side_question_and_starts_no_other() {
    let app = Fixture::new(false, true, Some(10_000));
    app.service.start("chat-a", "Question", app.owner(false, false)).await.unwrap();
    app.service.shutdown();
    for _ in 0..400 {
        if !app.registry.has("chat-a") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(!app.registry.has("chat-a"), "the side question ended with the quit");
    let refused = app.service.start("chat-a", "Asked again", app.owner(false, false)).await;
    assert_eq!(refused.unwrap_err(), "Aiden is quitting.");
    assert!(!app.registry.has("chat-a"));
}

/// ts: startup that fails twice still frees the slot and reports the first failure
#[tokio::test]
async fn startup_that_fails_twice_still_frees_the_slot_and_reports_the_first_failure() {
    let app = Fixture::new(false, true, None);
    app.fail_thread.store(true, Ordering::Release);
    let err = app.service.start("chat-a", "Question", app.owner(false, true)).await.unwrap_err();
    assert!(err.contains("thread unavailable"));

    app.fail_thread.store(false, Ordering::Release);
    app.service.start("chat-a", "Asked again", app.owner(false, false)).await.unwrap();
    wait_for_terminal(&app.events, 1).await;
}

/// ts: an owner hook that throws cannot keep the side question's slot
#[tokio::test]
async fn an_owner_hook_that_throws_cannot_keep_the_side_questions_slot() {
    let app = Fixture::new(false, true, None);
    let err = app.service.start("chat-a", "Question", app.owner(true, false)).await.unwrap_err();
    assert!(err.contains("owner unavailable"));

    app.service.start("chat-a", "Question", app.owner(false, true)).await.unwrap();
    wait_for_terminal(&app.events, 1).await;
    // Wait briefly for the spawned task's post-terminal cleanup to release the slot.
    for _ in 0..100 {
        if !app.registry.has("chat-a") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }

    app.service.start("chat-a", "Asked again", app.owner(false, false)).await.unwrap();
    wait_for_terminal(&app.events, 2).await;
}

/// ts: detached deletion ignores late provider events after the abort grace
#[tokio::test]
async fn detached_deletion_ignores_late_provider_events_after_the_abort_grace() {
    let app = Fixture::new(false, true, Some(40));
    app.service.start("chat-a", "Question", app.owner(false, false)).await.unwrap();
    for _ in 0..250 {
        if app.events.lock().unwrap().iter().any(|e| matches!(e.payload, BtwEventPayload::Started { .. })) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }

    assert!(!app.registry.cancel_and_settle("chat-a", 5).await);
    tokio::time::sleep(Duration::from_millis(60)).await;
    let kinds: Vec<&str> = app
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|e| match &e.payload {
            BtwEventPayload::Started { .. } => "started",
            BtwEventPayload::Delta { .. } => "delta",
            BtwEventPayload::Reset => "reset",
            BtwEventPayload::Terminal { .. } => "terminal",
            BtwEventPayload::Cleared => "cleared",
        })
        .collect();
    assert_eq!(kinds, vec!["started"]);
}

/// ts: BTW refuses feature-owned chats before provider dispatch
#[tokio::test]
async fn btw_refuses_feature_owned_chats_before_provider_dispatch() {
    let app = Fixture::new(false, false, None);
    let err = app.service.start("chat-a", "Question", app.owner(false, false)).await.unwrap_err();
    assert!(err.contains("only in ordinary chats in Aiden Agent"));
    assert!(app.events.lock().unwrap().is_empty());
    assert!(app.usage.lock().unwrap().is_empty());
}
