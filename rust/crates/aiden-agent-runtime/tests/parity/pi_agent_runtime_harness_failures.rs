//! port-of: main/services/pi-agent-runtime-harness.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AgentError, AgentEvent, AgentHooks, AgentListener, AgentMessage, AssistantEventStream, BeforeToolCallContext,
    BeforeToolCallResult, CancelSignal, CompletedTurn, StreamFn, StreamRequest, TurnUpdate,
};
use aiden_agent_runtime::effects::{EffectStore, OperationState};
use aiden_agent_runtime::harness::{BeforeDurableTurn, HarnessExtras, RunExtras, explicit_host_fault_error};
use aiden_agent_runtime::harness_context::mark_pi_runtime_private_failure;
use aiden_agent_runtime::session::{
    CompactionAppend, EntryKind, MemorySession, SessionContext, SessionEntry, SessionError, SessionPort,
};
use aiden_agent_runtime::{
    Durability, EffectBinding, FailureReason, FaultSource, HarnessFault, HostFaultKind, OutcomeKind, RunInput,
    RunOptions, RuntimeHarness,
};
use aiden_agent_testkit::{
    FakeTool, FauxModel, FauxStep, clock, ids, memory_session, message_text, text_reply, tool_reply,
};
use aiden_compaction::summary_runtime::{SummaryRequestMeta, SummaryRuntimePort};
use aiden_generation_core::private_failure::PiRuntimePrivateFailure;
use aiden_generation_core::runtime_events::{
    PiRuntimeAgentEvent, PiRuntimeEventPayload, PiRuntimeIdentity, PiRuntimeLane,
};
use aiden_json::{Value, json};
use aiden_pi_ai::{AssistantMessage, AssistantMessageEvent, Message, StopReason};
use aiden_shared::provider_failure::{ProviderFailureCategory, ProviderFailureDiagnosticFields};
use async_trait::async_trait;
use tokio::sync::Notify;

use crate::support::{Managed, Plain, managed, plain, prompt};

struct TempRoot(std::path::PathBuf);

impl TempRoot {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}{}", uuid_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn uuid_suffix() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    format!("{}-{n}", std::process::id())
}

fn steps(replies: Vec<AssistantMessage>) -> Vec<FauxStep> {
    replies.into_iter().map(FauxStep::Reply).collect()
}

fn append(text: &str) -> RunInput {
    RunInput::AppendAndRun { message: prompt(text), following: Vec::new() }
}

struct CustomStream<F>(F);

#[async_trait]
impl<F> StreamFn for CustomStream<F>
where
    F: Fn(StreamRequest) -> Result<AssistantEventStream, AgentError> + Send + Sync,
{
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        (self.0)(request)
    }
}

fn custom_managed_with_stream<F>(stream_fn: F, extras: HarnessExtras) -> (Arc<MemorySession>, RuntimeHarness)
where
    F: Fn(StreamRequest) -> Result<AssistantEventStream, AgentError> + Send + Sync + 'static,
{
    let model = aiden_pi_ai::faux::faux_model();
    let stream = Arc::new(CustomStream(stream_fn));
    let session = memory_session("custom-managed");
    let coordinator = aiden_compaction::Coordinator::new(aiden_compaction::CoordinatorOptions {
        session: session.clone(),
        runtime: Arc::new(FauxModel::with_model(model.clone(), Vec::new())),
        model: model.clone(),
        thinking_level: Some("off".to_owned()),
        settings: aiden_compaction::DEFAULT_COMPACTION_SETTINGS,
        provider_retry: aiden_compaction::ProviderRetry { enabled: true, max_retries: 1, base_delay_ms: 1.0 },
        clock: clock(),
        ids: ids(),
        on_event: None,
    })
    .unwrap();
    let harness = RuntimeHarness::with_extras(
        aiden_agent_runtime::HarnessOptions {
            model,
            thinking_level: "off".to_owned(),
            tools: Vec::new(),
            messages: Vec::new(),
            stream,
            host: Arc::new(aiden_agent_core::NoHooks),
            extensions: Vec::new(),
            spending_limit_reached: None,
            on_fault: None,
            durability: Some(Durability {
                session: session.clone(),
                compaction: Arc::new(coordinator),
                append_messages: Arc::new(aiden_agent_runtime::AppendEach),
                effects: None,
            }),
            accounting: None,
            tool_execution: aiden_agent_core::ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        extras,
    );
    (session, harness)
}

struct BlockingCompactionSession {
    inner: Arc<MemorySession>,
    started: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait]
impl SessionPort for BlockingCompactionSession {
    fn session_id(&self) -> String {
        self.inner.session_id()
    }
    async fn append_message(&self, message: &AgentMessage) -> Result<String, SessionError> {
        self.inner.append_message(message).await
    }
    async fn append_compaction(&self, compaction: CompactionAppend) -> Result<String, SessionError> {
        self.started.notify_waiters();
        self.started.notify_one();
        self.release.notified().await;
        self.inner.append_compaction(compaction).await
    }
    async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError> {
        self.inner.append_branch_summary(from_id, summary).await
    }
    async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError> {
        self.inner.append_custom_entry(custom_type, data).await
    }
    async fn build_context(&self) -> Result<SessionContext, SessionError> {
        self.inner.build_context().await
    }
    async fn branch(&self) -> Result<Vec<SessionEntry>, SessionError> {
        self.inner.branch().await
    }
    async fn entries(&self) -> Result<Vec<SessionEntry>, SessionError> {
        self.inner.entries().await
    }
    async fn leaf_id(&self) -> Result<Option<String>, SessionError> {
        self.inner.leaf_id().await
    }
    async fn move_to(&self, id: Option<&str>) -> Result<(), SessionError> {
        self.inner.move_to(id).await
    }
}

struct FailingSubscriber;

#[async_trait]
impl AgentListener for FailingSubscriber {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        if let AgentEvent::MessageEnd { message: AgentMessage::Assistant(_) } = event {
            return Err(AgentError::new("durable sink unavailable"));
        }
        Ok(())
    }
}

struct AbortAndFailSubscriber {
    harness: RuntimeHarness,
}

#[async_trait]
impl AgentListener for AbortAndFailSubscriber {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        if let AgentEvent::MessageEnd { message: AgentMessage::Assistant(_) } = event {
            self.harness.abort();
            return Err(AgentError::new("PRIVATE_LIFECYCLE_CANARY"));
        }
        Ok(())
    }
}

struct PolicyThrowBeforeTool;

#[async_trait]
impl AgentHooks for PolicyThrowBeforeTool {
    async fn before_tool_call(
        &self,
        _call: BeforeToolCallContext<'_>,
        _signal: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        Err(AgentError::new("PRIVATE_POLICY_CANARY"))
    }
}

struct PrepareTurnFailHooks {
    concurrent_stop: bool,
    harness: Mutex<Option<RuntimeHarness>>,
}

#[async_trait]
impl AgentHooks for PrepareTurnFailHooks {
    async fn prepare_next_turn(
        &self,
        _turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        if self.concurrent_stop {
            if let Some(h) = self.harness.lock().unwrap().clone() {
                h.abort();
            }
            return Err(explicit_host_fault_error(HostFaultKind::Policy, "PRIVATE_HOST_CANARY"));
        }
        Err(AgentError::new("PRIVATE_HOST_CANARY"))
    }
}

struct LeasePrep {
    session: Arc<MemorySession>,
    leaf_id: Arc<Mutex<Option<Option<String>>>>,
}

#[async_trait]
impl BeforeDurableTurn for LeasePrep {
    async fn prepare(&self, _signal: &CancelSignal) -> Result<(), AgentError> {
        let leaf = self.session.leaf_id().await.map_err(|e| AgentError::new(e.0))?;
        *self.leaf_id.lock().unwrap() = Some(leaf);
        Ok(())
    }
}

struct BlockingSummaryRuntime {
    started: Arc<Notify>,
}

#[async_trait]
impl SummaryRuntimePort for BlockingSummaryRuntime {
    async fn complete_summary(
        &self,
        request: aiden_agent_runtime::CompletionRequest,
        _meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        self.started.notify_waiters();
        self.started.notify_one();
        request.signal.cancelled().await;
        Ok(text_reply("cancelled summary"))
    }
}

struct StaticSummaryRuntime(AssistantMessage);

#[async_trait]
impl SummaryRuntimePort for StaticSummaryRuntime {
    async fn complete_summary(
        &self,
        _request: aiden_agent_runtime::CompletionRequest,
        _meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        Ok(self.0.clone())
    }
}

/// ts: a quit records the running reply as interrupted, while Stop records it as cancelled
#[tokio::test]
async fn a_quit_records_the_running_reply_as_interrupted_while_stop_records_it_as_cancelled() {
    let dir = TempRoot::new("aiden-quit-stop-");
    let store = Arc::new(EffectStore::open(dir.path(), clock()));
    store.initialize().unwrap();

    for (idx, (chat_id, use_shutdown, expected_state)) in
        [("quit-chat", true, OperationState::Interrupted), ("stop-chat", false, OperationState::AppCancelled)]
            .into_iter()
            .enumerate()
    {
        let tool = Arc::new(FakeTool::text("long_running", "stopped").until_cancelled());
        let at_tool = tool.started();
        let m = managed(
            vec![
                FauxStep::Reply(tool_reply(&[("c1", "long_running", json!({}))])),
                FauxStep::Reply(text_reply("must not run")),
            ],
            Managed {
                tools: vec![tool],
                effects: Some(EffectBinding { store: store.clone(), chat_id: chat_id.to_owned() }),
                ids: Some(Arc::new(aiden_core::SequentialIds::new((idx as u32 + 1) * 100, 1))),
                extras: HarnessExtras {
                    runtime_identity: Some(PiRuntimeIdentity {
                        run_id: format!("{chat_id}-run"),
                        session_id: format!("{chat_id}-session"),
                        lane: PiRuntimeLane::Foreground,
                        parent_run_id: None,
                    }),
                    ..HarnessExtras::default()
                },
                ..Managed::default()
            },
        );
        let running = tokio::spawn({
            let h = m.harness.clone();
            async move { h.run_managed(append("run"), RunOptions::default()).await }
        });
        at_tool.notified().await;
        if use_shutdown {
            m.harness.abort_for_shutdown();
        } else {
            m.harness.abort();
        }
        assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::AppCancelled);
        let ops = store.operations_by_chat(chat_id).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].state, expected_state);
    }
}

/// ts: critical lifecycle faults outrank a concurrent app cancellation
#[tokio::test]
async fn critical_lifecycle_faults_outrank_a_concurrent_app_cancellation() {
    let m = managed(steps(vec![text_reply("terminal")]), Managed::default());
    m.harness.subscribe(Arc::new(AbortAndFailSubscriber { harness: m.harness.clone() }));
    let outcome = m.harness.run_managed(append("race cancellation"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Lifecycle));
    assert!(!format!("{outcome:?}").contains("PRIVATE_LIFECYCLE_CANARY"));
}

/// ts: Stop mid-stream reports only a cancellation to the journal and the visible turn recovers intact
#[tokio::test]
async fn stop_mid_stream_reports_only_a_cancellation_to_the_journal_and_the_visible_turn_recovers_intact() {
    let journal_errors = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
    let at_stream = Arc::new(Notify::new());
    let (session, harness) = custom_managed_with_stream(
        {
            let at_stream = at_stream.clone();
            move |req| {
                let model = req.model.clone();
                let sig = req.signal.clone();
                let mut partial = text_reply("partial answer");
                partial.api = model.api;
                partial.provider = model.provider;
                partial.model = model.id;
                let partial_start = partial.clone();
                let mut partial_abort = partial;
                partial_abort.stop_reason = StopReason::Aborted;
                at_stream.notify_waiters();
                at_stream.notify_one();
                let stream = futures_util::stream::once(async move { AssistantMessageEvent::Start });
                let tail = futures_util::stream::once(async move {
                    sig.cancelled().await;
                    let _ = partial_start;
                    AssistantMessageEvent::Error { reason: StopReason::Aborted, error: partial_abort }
                });
                Ok(Box::pin(futures_util::StreamExt::chain(stream, tail)))
            }
        },
        HarnessExtras {
            on_journal_error: Some(Arc::new({
                let journal_errors = journal_errors.clone();
                move |msg, is_cancel| journal_errors.lock().unwrap().push((msg.to_owned(), is_cancel))
            })),
            ..HarnessExtras::default()
        },
    );

    session.append_message(&AgentMessage::user_text("earlier question", 1.0)).await.unwrap();
    session.append_message(&AgentMessage::Assistant(text_reply("earlier answer"))).await.unwrap();
    let before: Vec<_> = session
        .build_context()
        .await
        .unwrap()
        .messages
        .iter()
        .map(|m| (m.role().to_owned(), message_text(m)))
        .collect();

    let saved_leaf = Arc::new(Mutex::new(None::<Option<String>>));
    let running = tokio::spawn({
        let h = harness.clone();
        let s = session.clone();
        let leaf = saved_leaf.clone();
        async move {
            h.run_managed_with_extras(
                append("new question"),
                RunOptions::default(),
                RunExtras {
                    before_durable_turn: Some(Arc::new(LeasePrep { session: s, leaf_id: leaf })),
                    ..RunExtras::default()
                },
            )
            .await
        }
    });
    at_stream.notified().await;
    let settled = harness.cancel_and_settle().await;
    assert_eq!(settled.map(|o| o.kind), Some(OutcomeKind::AppCancelled));
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::AppCancelled);

    {
        let errs = journal_errors.lock().unwrap();
        assert!(!errs.is_empty());
        assert!(errs.iter().all(|(_, is_cancel)| *is_cancel));
    }

    if let Some(fut) = harness.pending_durability_settlement() {
        fut.await;
    }
    let rollback_target = saved_leaf.lock().unwrap().clone().expect("lease started");
    session.move_to(rollback_target.as_deref()).await.unwrap();
    let rolled_back: Vec<_> = session
        .build_context()
        .await
        .unwrap()
        .messages
        .iter()
        .map(|m| (m.role().to_owned(), message_text(m)))
        .collect();
    assert_eq!(rolled_back, before);

    session.append_message(&AgentMessage::user_text("new question", 3.0)).await.unwrap();
    session.append_message(&AgentMessage::Assistant(text_reply("partial answer"))).await.unwrap();
    let final_rows: Vec<_> = session
        .build_context()
        .await
        .unwrap()
        .messages
        .iter()
        .map(|m| (m.role().to_owned(), message_text(m)))
        .collect();
    assert_eq!(
        final_rows,
        vec![
            ("user".to_owned(), "earlier question".to_owned()),
            ("assistant".to_owned(), "earlier answer".to_owned()),
            ("user".to_owned(), "new question".to_owned()),
            ("assistant".to_owned(), "partial answer".to_owned()),
        ]
    );
}

/// ts: cancellation after a large tool result does not wait for forced compaction
#[tokio::test]
async fn cancellation_after_a_large_tool_result_does_not_wait_for_forced_compaction() {
    let summary_started = Arc::new(Notify::new());
    let model = aiden_agent_testkit::model_with_window(32_000.0);
    let session = memory_session("imm-compact");
    let faux = FauxModel::with_model(
        model.clone(),
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "large_result", json!({}))])),
            FauxStep::Reply(text_reply("must not run")),
        ],
    );
    let coordinator = Arc::new(
        aiden_compaction::Coordinator::new(aiden_compaction::CoordinatorOptions {
            session: session.clone(),
            runtime: Arc::new(faux.clone()),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: aiden_compaction::CompactionSettings {
                enabled: true,
                reserve_tokens: 4_000.0,
                keep_recent_tokens: 10_050.0,
            },
            provider_retry: aiden_compaction::ProviderRetry::default(),
            clock: clock(),
            ids: ids(),
            on_event: None,
        })
        .unwrap()
        .with_summary_runtime(Arc::new(BlockingSummaryRuntime { started: summary_started.clone() })),
    );
    let tool = Arc::new(FakeTool::text("large_result", &"x".repeat(40_000)));
    let harness = RuntimeHarness::new(aiden_agent_runtime::HarnessOptions {
        model,
        thinking_level: "off".to_owned(),
        tools: vec![tool],
        messages: Vec::new(),
        stream: Arc::new(faux.clone()),
        host: Arc::new(aiden_agent_core::NoHooks),
        extensions: Vec::new(),
        spending_limit_reached: None,
        on_fault: None,
        durability: Some(Durability {
            session: session.clone(),
            compaction: coordinator,
            append_messages: Arc::new(aiden_agent_runtime::AppendEach),
            effects: None,
        }),
        accounting: None,
        tool_execution: aiden_agent_core::ToolExecution::Parallel,
        clock: clock(),
        ids: ids(),
    });
    session.append_message(&AgentMessage::user_text("p".repeat(80_000), 1.0)).await.unwrap();
    session.append_message(&AgentMessage::Assistant(text_reply("prior reply"))).await.unwrap();
    let running = tokio::spawn({
        let h = harness.clone();
        async move { h.run_managed(append(&"q".repeat(400)), RunOptions::default()).await }
    });
    summary_started.notified().await;
    let settled = harness.cancel_and_settle().await;
    let outcome = running.await.unwrap().unwrap();
    assert_eq!(settled.map(|o| o.kind), Some(OutcomeKind::AppCancelled));
    assert_eq!(outcome.kind, OutcomeKind::AppCancelled);
    assert_eq!(faux.call_count(), 1);
    assert!(!session.branch().await.unwrap().iter().any(|e| matches!(e.kind, EntryKind::Compaction { .. })));
}

/// ts: cancellation exposes no detached forced between-tool checkpoint
#[tokio::test]
async fn cancellation_exposes_no_detached_forced_between_tool_checkpoint() {
    let checkpoint_started = Arc::new(Notify::new());
    let release_checkpoint = Arc::new(Notify::new());
    let model = aiden_agent_testkit::model_with_window(32_000.0);
    let raw_session = memory_session("detached-checkpoint");
    let wrapped_session = Arc::new(BlockingCompactionSession {
        inner: raw_session.clone(),
        started: checkpoint_started.clone(),
        release: release_checkpoint.clone(),
    });
    let summary = text_reply(
        "## Goal\nContinue safely.\n\n## Constraints & Preferences\n- none\n\n## Progress\n### Done\n- [x] preserved\n\n### In Progress\n- [ ] continue\n\n### Blocked\n- none\n\n## Key Decisions\n- preserve continuity\n\n## Next Steps\n1. Continue\n\n## Critical Context\n- retained\n\n## Original Request\nProduce the result.\n\n## Early Progress\n- preserved\n\n## Context for Suffix\n- continue",
    );
    let faux = FauxModel::with_model(
        model.clone(),
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "detached_large_result", json!({}))])),
            FauxStep::Reply(text_reply("must not run")),
        ],
    );
    let coordinator = Arc::new(
        aiden_compaction::Coordinator::new(aiden_compaction::CoordinatorOptions {
            session: wrapped_session.clone(),
            runtime: Arc::new(faux.clone()),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: aiden_compaction::CompactionSettings {
                enabled: true,
                reserve_tokens: 4_000.0,
                keep_recent_tokens: 10_050.0,
            },
            provider_retry: aiden_compaction::ProviderRetry::default(),
            clock: clock(),
            ids: ids(),
            on_event: None,
        })
        .unwrap()
        .with_summary_runtime(Arc::new(StaticSummaryRuntime(summary))),
    );
    let tool = Arc::new(FakeTool::text("detached_large_result", &"x".repeat(40_000)));
    raw_session.append_message(&AgentMessage::user_text("p".repeat(80_000), 1.0)).await.unwrap();
    raw_session.append_message(&AgentMessage::Assistant(text_reply("prior reply"))).await.unwrap();
    let harness = RuntimeHarness::new(aiden_agent_runtime::HarnessOptions {
        model,
        thinking_level: "off".to_owned(),
        tools: vec![tool],
        messages: Vec::new(),
        stream: Arc::new(faux.clone()),
        host: Arc::new(aiden_agent_core::NoHooks),
        extensions: Vec::new(),
        spending_limit_reached: None,
        on_fault: None,
        durability: Some(Durability {
            session: wrapped_session.clone(),
            compaction: coordinator,
            append_messages: Arc::new(aiden_agent_runtime::AppendEach),
            effects: None,
        }),
        accounting: None,
        tool_execution: aiden_agent_core::ToolExecution::Parallel,
        clock: clock(),
        ids: ids(),
    });
    let running = tokio::spawn({
        let h = harness.clone();
        async move { h.run_managed(append(&"q".repeat(400)), RunOptions::default()).await }
    });
    checkpoint_started.notified().await;
    let settled = harness.cancel_and_settle().await;
    assert_eq!(settled.map(|o| o.kind), Some(OutcomeKind::AppCancelled));
    let detached = harness.pending_durability_settlement();
    release_checkpoint.notify_waiters();
    release_checkpoint.notify_one();
    if let Some(d) = detached {
        d.await;
    }
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::AppCancelled);
    assert!(harness.pending_durability_settlement().is_none());
    assert_eq!(faux.call_count(), 1);
    assert!(!raw_session.branch().await.unwrap().iter().any(|e| matches!(e.kind, EntryKind::Compaction { .. })));
}

/// ts: critical lifecycle failures abort and surface one typed host failure
#[tokio::test]
async fn critical_lifecycle_failures_abort_and_surface_one_typed_host_failure() {
    let faults = Arc::new(Mutex::new(Vec::<HarnessFault>::new()));
    let model = FauxModel::replies(vec![text_reply("provider reply")]);
    let harness = plain(
        &model,
        Plain {
            on_fault: Some(Arc::new({
                let faults = faults.clone();
                move |fault| faults.lock().unwrap().push(fault.clone())
            })),
            ..Plain::default()
        },
    );
    harness.subscribe(Arc::new(FailingSubscriber));
    let err = harness.prompt("start").await.unwrap_err();
    // TS: `error instanceof PiAgentRuntimeHostError && error.faultKind === "lifecycle"`. The Rust
    // `prompt` returns an untyped `AgentError`; the typed kind is `last_host_fault()`.
    assert_eq!(harness.last_host_fault(), Some(HostFaultKind::Lifecycle));
    assert!(!err.0.contains("durable sink unavailable"));
    assert_eq!(faults.lock().unwrap().iter().filter(|f| f.source == FaultSource::LifecycleSubscriber).count(), 1);
    assert!(!harness.state().is_streaming);
    assert!(harness.agent().signal().is_none());
}

/// ts: managed before-tool policy faults stop before another provider request
#[tokio::test]
async fn managed_before_tool_policy_faults_stop_before_another_provider_request() {
    let tool = Arc::new(FakeTool::text("policy_guarded_tool", "unsafe"));
    let calls = tool.calls();
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "policy_guarded_tool", json!({}))])),
            FauxStep::Reply(text_reply("must not receive a second request")),
        ],
        Managed { tools: vec![tool], host: Some(Arc::new(PolicyThrowBeforeTool)), ..Managed::default() },
    );
    let outcome = m.harness.run_managed(append("test the policy boundary"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Policy));
    assert_eq!(calls.lock().unwrap().len(), 0);
    assert_eq!(m.model.call_count(), 1);
    assert!(!format!("{outcome:?}").contains("PRIVATE_POLICY_CANARY"));
}

/// ts: managed startup infrastructure failures stay out of the journal and use host taxonomy
#[tokio::test]
async fn managed_startup_infrastructure_failures_stay_out_of_the_journal_and_use_host_taxonomy() {
    let (session, harness) = custom_managed_with_stream(
        |req| {
            let model = req.model;
            let mut err = AssistantMessage::pending(&model, 1.0);
            err.stop_reason = StopReason::Error;
            err.error_message = Some("private isolated worker detail".to_owned());
            mark_pi_runtime_private_failure(&err, PiRuntimePrivateFailure::InferenceStartup);
            Ok(Box::pin(futures_util::stream::iter(vec![AssistantMessageEvent::Error {
                reason: StopReason::Error,
                error: err,
            }])))
        },
        HarnessExtras::default(),
    );
    let outcome = harness.run_managed(append("start"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Inference));
    assert!(!format!("{outcome:?}").contains("private isolated worker detail"));
    let roles: Vec<_> = session.build_context().await.unwrap().messages.iter().map(AgentMessage::role).collect();
    assert_eq!(roles, vec!["user"]);
}

/// ts: managed provider-hook infrastructure faults use policy taxonomy
#[tokio::test]
async fn managed_provider_hook_infrastructure_faults_use_policy_taxonomy() {
    let (session, harness) = custom_managed_with_stream(
        |req| {
            let model = req.model;
            let mut err = AssistantMessage::pending(&model, 1.0);
            err.stop_reason = StopReason::Error;
            err.error_message = Some("private provider hook detail".to_owned());
            mark_pi_runtime_private_failure(&err, PiRuntimePrivateFailure::Policy);
            Ok(Box::pin(futures_util::stream::iter(vec![AssistantMessageEvent::Error {
                reason: StopReason::Error,
                error: err,
            }])))
        },
        HarnessExtras::default(),
    );
    let outcome = harness.run_managed(append("start"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Policy));
    assert!(!format!("{outcome:?}").contains("private provider hook detail"));
    let roles: Vec<_> = session.build_context().await.unwrap().messages.iter().map(AgentMessage::role).collect();
    assert_eq!(roles, vec!["user"]);
}

/// ts: managed outcomes keep provider failure details behind the private journal
#[tokio::test]
async fn managed_outcomes_keep_provider_failure_details_behind_the_private_journal() {
    let m = managed(
        steps(vec![
            aiden_agent_testkit::error_reply("", "503 PRIVATE_PROVIDER_CANARY"),
            aiden_agent_testkit::error_reply("", "network error PRIVATE_PROVIDER_CANARY"),
        ]),
        Managed { retry_delay_ms: 1.0, ..Managed::default() },
    );
    let outcome = m.harness.run_managed(append("complete safely"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::ProviderFailed(FailureReason::RequestFailed));
    assert_eq!(outcome.attempts, 2);
    assert!(!outcome.final_message_was_abandoned);
    let pf = outcome.provider_failure.as_ref().expect("provider_failure");
    assert_eq!(pf.category, ProviderFailureCategory::Network);
    assert_eq!(pf.to_value(), json!({ "version": 1, "category": "network", "attempts": 2, "retryExhausted": true }));
    assert!(!format!("{outcome:?}").contains("PRIVATE_PROVIDER_CANARY"));
}

/// ts: managed startup keeps a prior failed assistant durable
#[tokio::test]
async fn managed_startup_keeps_a_prior_failed_assistant_durable() {
    let m = managed(steps(vec![text_reply("recovered")]), Managed::default());
    let model = m.model.model();
    let mut prior = aiden_agent_testkit::error_reply("old partial", "503 old failure");
    prior.api = model.api;
    prior.provider = model.provider;
    prior.model = model.id;
    prior.timestamp = 20.0;
    m.session.append_message(&AgentMessage::user_text("old request", 10.0)).await.unwrap();
    m.session.append_message(&AgentMessage::Assistant(prior)).await.unwrap();
    let outcome = m.harness.run_managed(append("new request"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    let has_err = m
        .session
        .build_context()
        .await
        .unwrap()
        .messages
        .iter()
        .any(|msg| matches!(msg, AgentMessage::Assistant(a) if a.stop_reason == StopReason::Error));
    assert!(has_err);
}

/// ts: managed run preserves a prior failed assistant for a later ordinary prompt
#[tokio::test]
async fn managed_run_preserves_a_prior_failed_assistant_for_a_later_ordinary_prompt() {
    let observed_roles = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let observed_debug = Arc::new(Mutex::new(String::new()));
    let m = managed(
        vec![FauxStep::Build(Box::new({
            let observed_roles = observed_roles.clone();
            let observed_debug = observed_debug.clone();
            move |msgs: &[Message]| {
                *observed_roles.lock().unwrap() = msgs
                    .iter()
                    .map(|m| match m {
                        Message::System(_) => "system",
                        Message::User(_) => "user",
                        Message::Assistant(_) => "assistant",
                        Message::ToolResult(_) => "toolResult",
                    })
                    .collect();
                *observed_debug.lock().unwrap() = format!("{msgs:?}");
                text_reply("recovered")
            }
        }))],
        Managed {
            messages: vec![AgentMessage::System(aiden_pi_ai::SystemMessage {
                content: aiden_pi_ai::MessageContent::Text("Managed test harness".to_owned()),
                sections: None,
                tools_added: None,
                tools_removed: None,
                timestamp: 0.0,
            })],
            ..Managed::default()
        },
    );
    let model = m.model.model();
    let mut prior = aiden_agent_testkit::error_reply("", "503 PRIVATE_PRIOR_FAILURE");
    prior.api = model.api;
    prior.provider = model.provider;
    prior.model = model.id;
    prior.timestamp = 20.0;
    m.session.append_message(&AgentMessage::user_text("old request", 10.0)).await.unwrap();
    m.session.append_message(&AgentMessage::Assistant(prior)).await.unwrap();
    let outcome = m.harness.run_managed(append("new request"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(*observed_roles.lock().unwrap(), vec!["system", "user", "assistant", "user"]);
    assert!(observed_debug.lock().unwrap().contains("PRIVATE_PRIOR_FAILURE"));
}

/// ts: canonical observers never label private synthetic host failures durable
#[tokio::test]
async fn canonical_observers_never_label_private_synthetic_host_failures_durable() {
    let durable_flags = Arc::new(Mutex::new(Vec::<bool>::new()));
    let (session, harness) = custom_managed_with_stream(
        |req| {
            let model = req.model;
            let mut err = AssistantMessage::pending(&model, 1.0);
            err.stop_reason = StopReason::Error;
            err.error_message = Some("closed host failure".to_owned());
            mark_pi_runtime_private_failure(&err, PiRuntimePrivateFailure::Inference);
            Ok(Box::pin(futures_util::stream::iter(vec![AssistantMessageEvent::Error {
                reason: StopReason::Error,
                error: err,
            }])))
        },
        HarnessExtras {
            runtime_identity: Some(PiRuntimeIdentity {
                run_id: "r1".to_owned(),
                session_id: "s1".to_owned(),
                lane: PiRuntimeLane::Foreground,
                parent_run_id: None,
            }),
            ..HarnessExtras::default()
        },
    );
    harness
        .observe_runtime(Arc::new({
            let durable_flags = durable_flags.clone();
            move |event, _state| {
                if let PiRuntimeEventPayload::AgentEvent { event, durable } = &event.payload
                    && let PiRuntimeAgentEvent::MessageEnd { message_role, .. } = event
                    && message_role == "assistant"
                {
                    durable_flags.lock().unwrap().push(*durable);
                }
                Box::pin(async { Ok(()) })
            }
        }))
        .unwrap();
    let outcome = harness.run_managed(append("run"), RunOptions::default()).await.unwrap();
    harness.settle_runtime_observers().await;
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Inference));
    assert_eq!(*durable_flags.lock().unwrap(), vec![false]);
    let roles: Vec<_> = session.build_context().await.unwrap().messages.iter().map(AgentMessage::role).collect();
    assert_eq!(roles, vec!["user"]);
}

/// ts: host preparation failures remain closed, including explicit host faults concurrent with Stop
#[tokio::test]
async fn host_preparation_failures_remain_closed_including_explicit_host_faults_concurrent_with_stop() {
    for concurrent_stop in [false, true] {
        let tool = Arc::new(FakeTool::text("prepare_next_turn", "ready"));
        let hook = Arc::new(PrepareTurnFailHooks { concurrent_stop, harness: Mutex::new(None) });
        let m = managed(
            vec![
                FauxStep::Reply(tool_reply(&[("c1", "prepare_next_turn", json!({}))])),
                FauxStep::Reply(text_reply("must not run")),
            ],
            Managed { tools: vec![tool], host: Some(hook.clone()), ..Managed::default() },
        );
        *hook.harness.lock().unwrap() = Some(m.harness.clone());
        let outcome = m.harness.run_managed(append("Inspect browser"), RunOptions::default()).await.unwrap();
        assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Policy));
        assert_eq!(m.model.call_count(), 1);
        let ctx_dbg = format!("{:?}", m.session.build_context().await.unwrap());
        assert!(!ctx_dbg.contains("PRIVATE_HOST_CANARY"));
    }
}

/// ts: provider diagnostics classify before outcome redaction without exporting the raw error
#[tokio::test]
async fn provider_diagnostics_classify_before_outcome_redaction_without_exporting_the_raw_error() {
    let diagnostics = Arc::new(Mutex::new(Vec::<ProviderFailureDiagnosticFields>::new()));
    let m = managed(
        steps(vec![aiden_agent_testkit::error_reply("", "model not found PRIVATE_MODEL_CANARY")]),
        Managed {
            extras: HarnessExtras {
                on_provider_diagnostic: Some(Arc::new({
                    let diagnostics = diagnostics.clone();
                    move |fields| diagnostics.lock().unwrap().push(fields.clone())
                })),
                ..HarnessExtras::default()
            },
            ..Managed::default()
        },
    );
    let outcome = m.harness.run_managed(append("PRIVATE_PROMPT_CANARY"), RunOptions::default()).await.unwrap();
    assert!(matches!(outcome.kind, OutcomeKind::ProviderFailed(_)));
    assert!(!format!("{outcome:?}").contains("PRIVATE_MODEL_CANARY"));
    let list = diagnostics.lock().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].provider_category, "model_unavailable");
    assert_eq!(list[0].failure_phase, "provider-request");
    let diag_json = aiden_json::to_string(&list[0].to_value());
    assert!(!diag_json.contains("PRIVATE_MODEL_CANARY"));
    assert!(!diag_json.contains("PRIVATE_PROMPT_CANARY"));
    assert!(!diag_json.contains("errorMessage"));
}
