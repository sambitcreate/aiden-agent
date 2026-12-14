//! port-of: main/services/pi-agent-runtime-harness.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AgentError, AgentHooks, AgentMessage, AssistantEventStream, CancelSignal, StreamFn, StreamRequest,
};
use aiden_agent_runtime::harness::{CompactionTriggerEvent, CompactionTriggerKind, HarnessExtras};
use aiden_agent_runtime::harness_context::{GenerationContextOptions, GenerationContextTransform};
use aiden_agent_runtime::ports::{CompactionCheck, CompactionPort};
use aiden_agent_runtime::session::{
    CompactionAppend, EntryKind, MemorySession, SessionContext, SessionEntry, SessionError, SessionPort,
};
use aiden_agent_runtime::{
    Accounting, Durability, FailureReason, HostFaultKind, OutcomeKind, QueueKind, QueueReceipt, RunInput, RunOptions,
    RuntimeHarness,
};
use aiden_agent_testkit::{
    FakeTool, FakeUsage, FauxModel, FauxStep, clock, ids, memory_session, message_text, model_with_window, reply,
    text_reply, tool_reply, user,
};
use aiden_compaction::summary_runtime::{SummaryRequestMeta, SummaryRuntimePort};
use aiden_compaction::{Coordinator, CoordinatorOptions, DEFAULT_COMPACTION_SETTINGS, HostFailure, ProviderRetry};
use aiden_generation_core::context::{GenerationEmergencyProjection, NextContextUsageProjection};
use aiden_generation_core::contracts::{PortError, ResponseSpend, SpendingPort, SpendingStatusView, UsageOwner};
use aiden_json::{Value, json};
use aiden_pi_ai::{AssistantMessage, AssistantMessageEvent, Message, MessageContent, StopReason, SystemMessage};
use async_trait::async_trait;
use tokio::sync::Notify;

use crate::support::{Managed, managed, prompt};

fn append(text: &str) -> RunInput {
    RunInput::AppendAndRun { message: prompt(text), following: Vec::new() }
}

fn model_reply(model: &aiden_pi_ai::Model, text: &str) -> AssistantMessage {
    let mut m = text_reply(text);
    m.api = model.api.clone();
    m.provider = model.provider.clone();
    m.model = model.id.clone();
    m
}

struct StaticSummaryRuntime(AssistantMessage, Arc<AtomicUsize>);

#[async_trait]
impl SummaryRuntimePort for StaticSummaryRuntime {
    async fn complete_summary(
        &self,
        _request: aiden_agent_runtime::CompletionRequest,
        _meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(self.0.clone())
    }
}

struct CountingFailingSummaryRuntime(Arc<AtomicUsize>);

#[async_trait]
impl SummaryRuntimePort for CountingFailingSummaryRuntime {
    async fn complete_summary(
        &self,
        _request: aiden_agent_runtime::CompletionRequest,
        _meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(AgentError::new("summary model failed"))
    }
}

struct OversizedHistoryHooks;

#[async_trait]
impl AgentHooks for OversizedHistoryHooks {
    async fn transform_context(
        &self,
        messages: Vec<AgentMessage>,
        _signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        let mut out = vec![
            AgentMessage::user_text(format!("old-{}", "u".repeat(60_000)), 1.0),
            AgentMessage::Assistant({
                let mut a = text_reply(&format!("old-{}", "a".repeat(60_000)));
                a.timestamp = 2.0;
                a
            }),
        ];
        out.extend(messages);
        Ok(out)
    }
}

struct SpyCompaction {
    inner: Arc<Coordinator>,
    continuation_checks: Arc<AtomicUsize>,
    terminal_checks: Arc<AtomicUsize>,
    projections: Arc<Mutex<Vec<(f64, usize, bool)>>>,
}

#[async_trait]
impl CompactionPort for SpyCompaction {
    fn begin_prompt(&self) {
        self.inner.begin_prompt();
    }
    async fn prepare_for_prompt(&self, live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        self.inner.prepare_for_prompt(live).await
    }
    async fn check(&self, assistant: &AssistantMessage, live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        self.terminal_checks.fetch_add(1, Ordering::SeqCst);
        self.inner.check(assistant, live).await
    }
    async fn check_context_pressure(&self, live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        self.continuation_checks.fetch_add(1, Ordering::SeqCst);
        self.inner.check_context_pressure(live).await
    }
    async fn check_projected_pressure(
        &self,
        live: &[AgentMessage],
        context_tokens: Option<f64>,
        compressible_history_messages: Option<usize>,
        should_compact: Option<bool>,
    ) -> Result<CompactionCheck, AgentError> {
        self.continuation_checks.fetch_add(1, Ordering::SeqCst);
        if let (Some(ct), Some(ch), Some(sc)) = (context_tokens, compressible_history_messages, should_compact) {
            self.projections.lock().unwrap().push((ct, ch, sc));
        }
        self.inner.check_projected_pressure(live, context_tokens, compressible_history_messages, should_compact).await
    }
    async fn compact_emergency(&self, local_only: bool) -> Result<CompactionCheck, AgentError> {
        self.inner.compact_emergency(local_only).await
    }
    fn abort(&self) {
        self.inner.abort();
    }
}

struct FailCompactionWriteSession {
    inner: Arc<MemorySession>,
    failed_writes: Arc<AtomicUsize>,
    fail: bool,
}

#[async_trait]
impl SessionPort for FailCompactionWriteSession {
    fn session_id(&self) -> String {
        self.inner.session_id()
    }
    async fn append_message(&self, message: &AgentMessage) -> Result<String, SessionError> {
        self.inner.append_message(message).await
    }
    async fn append_compaction(&self, compaction: CompactionAppend) -> Result<String, SessionError> {
        if self.fail {
            self.failed_writes.fetch_add(1, Ordering::SeqCst);
            return Err(SessionError("Checkpoint storage unavailable".to_owned()));
        }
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

struct PricedStream<F>(F);

#[async_trait]
impl<F> StreamFn for PricedStream<F>
where
    F: Fn(StreamRequest) -> Result<AssistantEventStream, AgentError> + Send + Sync,
{
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        (self.0)(request)
    }
}

#[derive(Default)]
struct CappedSpending {
    spent: Mutex<f64>,
    cap: f64,
}

impl SpendingPort for CappedSpending {
    fn record_response(&self, spend: &ResponseSpend) -> Result<(), PortError> {
        *self.spent.lock().unwrap() += spend.cost_usd;
        Ok(())
    }
    fn allow_more(&self, _owner: &UsageOwner, _extra_usd: f64) -> Result<SpendingStatusView, PortError> {
        Err(PortError("unused".to_owned()))
    }
    fn has_dispatch_receipt(&self, _dispatch_id: &str) -> bool {
        false
    }
}

/// ts: a priced ${stopReason} reply that reaches the chat cap sends no recovery request
#[tokio::test]
async fn a_priced_stop_reason_reply_that_reaches_the_chat_cap_sends_no_recovery_request() {
    for stop_reason in [StopReason::Error, StopReason::Length] {
        let spending = Arc::new(CappedSpending { spent: Mutex::new(0.0), cap: 1.0 });
        let requests = Arc::new(AtomicUsize::new(0));
        let model = aiden_pi_ai::faux::faux_model();
        let session = memory_session("priced-cap");
        let coordinator = Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: Arc::new(FauxModel::with_model(model.clone(), Vec::new())),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: ProviderRetry { enabled: true, max_retries: 1, base_delay_ms: 1.0 },
            clock: clock(),
            ids: ids(),
            on_event: None,
        })
        .unwrap();
        let stream = Arc::new(PricedStream({
            let requests = requests.clone();
            move |req: StreamRequest| {
                let n = requests.fetch_add(1, Ordering::SeqCst) + 1;
                let mut message = reply("Part of the answer", if n == 1 { stop_reason } else { StopReason::Stop });
                if stop_reason == StopReason::Error {
                    message.error_message = Some("terminated".to_owned());
                }
                message.provider = req.model.provider;
                message.model = req.model.id;
                message.api = req.model.api;
                message.usage.cost.total = 1.0;
                let evt = if message.stop_reason == StopReason::Error {
                    AssistantMessageEvent::Error { reason: StopReason::Error, error: message }
                } else {
                    AssistantMessageEvent::Done {
                        reason: if n == 1 { StopReason::Length } else { StopReason::Stop },
                        message,
                    }
                };
                let stream: AssistantEventStream = Box::pin(futures_util::stream::iter(vec![evt]));
                Ok(stream)
            }
        }));
        let harness = RuntimeHarness::new(aiden_agent_runtime::HarnessOptions {
            model,
            thinking_level: "off".to_owned(),
            tools: Vec::new(),
            messages: Vec::new(),
            stream,
            host: Arc::new(aiden_agent_core::NoHooks),
            extensions: Vec::new(),
            spending_limit_reached: Some(Arc::new({
                let spending = spending.clone();
                move || *spending.spent.lock().unwrap() >= spending.cap
            })),
            on_fault: None,
            durability: Some(Durability {
                session: session.clone(),
                compaction: Arc::new(coordinator),
                append_messages: Arc::new(aiden_agent_runtime::AppendEach),
                effects: None,
            }),
            accounting: Some(Accounting {
                usage: Arc::new(FakeUsage::default()),
                spending: spending.clone(),
                owner: UsageOwner::Chat("limited-chat".to_owned()),
            }),
            tool_execution: aiden_agent_core::ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        });
        let outcome = harness
            .run_managed(
                append("Write the answer"),
                RunOptions { max_cut_off_continuations: 2, ..RunOptions::default() },
            )
            .await
            .unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(*spending.spent.lock().unwrap(), 1.0);
        if stop_reason == StopReason::Length {
            assert_eq!(outcome.kind, OutcomeKind::Completed);
        } else {
            assert_eq!(outcome.kind, OutcomeKind::ProviderFailed(FailureReason::RequestFailed));
        }
        let history = session.build_context().await.unwrap().messages;
        let users: Vec<_> = history.iter().filter(|m| matches!(m, AgentMessage::User(_))).map(message_text).collect();
        assert_eq!(users, vec!["Write the answer"]);
        if stop_reason == StopReason::Length {
            assert_eq!(message_text(history.last().unwrap()), "Part of the answer");
        }
    }
}

/// ts: an irreducible active tool result uses bounded projection without a no-op checkpoint
#[tokio::test]
async fn an_irreducible_active_tool_result_uses_bounded_projection_without_a_no_op_checkpoint() {
    let tool = Arc::new(FakeTool::text("large_unforced_result", &"x".repeat(600_000)));
    let model = model_with_window(8_192.0);
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "large_unforced_result", json!({}))])),
            FauxStep::Reply(text_reply("completed without a forced checkpoint")),
        ],
        Managed {
            model: Some(model.clone()),
            tools: vec![tool.clone()],
            extras: HarnessExtras {
                context_transform: Some(GenerationContextTransform::new(GenerationContextOptions::for_model(
                    &model,
                    "Managed prompt",
                    vec![tool],
                ))),
                ..HarnessExtras::default()
            },
            ..Managed::default()
        },
    );
    let outcome = m.harness.run_managed(append("produce the large result"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert!(matches!(
        m.harness.last_emergency_projection(),
        GenerationEmergencyProjection::ActivePayloadReduced { .. }
    ));
    assert_eq!(m.model.call_count(), 2);
    assert!(!m.session.branch().await.unwrap().iter().any(|e| matches!(e.kind, EntryKind::Compaction { .. })));
}

/// ts: emergency checkpoint with durable history (${engine}, ${overCap ? "at cap" : "under cap"}${writeFails ? ", write fails" : ""})
#[tokio::test]
async fn emergency_checkpoint_with_durable_history_matrix() {
    // TS runs this matrix for engine "vcc" (under cap; at cap; at cap with a failing checkpoint
    // write) and "llm" (under cap; at cap). The VCC local compaction engine (pi-vcc) is a later
    // milestone (see the pi-compaction-core exclusions), and only `Coordinator::compact_emergency`
    // decides how an emergency checkpoint is written, so the vcc rows wait for that engine rather
    // than being faked in a test double. The "llm" rows below run the production coordinator.
    for (engine, over_cap, write_fails) in [("llm", false, false), ("llm", true, false)] {
        let model = model_with_window(4_096.0);
        let raw_session = memory_session("emerg-hist");
        let failed_writes = Arc::new(AtomicUsize::new(0));
        let wrapped = Arc::new(FailCompactionWriteSession {
            inner: raw_session.clone(),
            failed_writes: failed_writes.clone(),
            fail: write_fails,
        });
        let summaries = Arc::new(AtomicUsize::new(0));
        let summary = model_reply(
            &model,
            "## Goal\nFinish the task.\n## Progress\nReviewed earlier steps.\n## Next Steps\nRespond.",
        );
        let faux = FauxModel::with_model(
            model.clone(),
            vec![FauxStep::Reply(text_reply("Final answer from the bounded context"))],
        );
        let coordinator = Arc::new(
            Coordinator::new(CoordinatorOptions {
                session: wrapped.clone(),
                runtime: Arc::new(faux.clone()),
                model: model.clone(),
                thinking_level: Some("off".to_owned()),
                settings: DEFAULT_COMPACTION_SETTINGS,
                provider_retry: ProviderRetry::default(),
                clock: clock(),
                ids: ids(),
                on_event: None,
            })
            .unwrap()
            .with_summary_runtime(Arc::new(StaticSummaryRuntime(summary, summaries.clone()))),
        );
        let spy = Arc::new(SpyCompaction {
            inner: coordinator,
            continuation_checks: Arc::default(),
            terminal_checks: Arc::default(),
            projections: Arc::default(),
        });
        for i in 0..10 {
            raw_session
                .append_message(&AgentMessage::user_text(format!("Explain step {i}"), (10 + i * 2) as f64))
                .await
                .unwrap();
            let mut reply_msg = model_reply(&model, &format!("Step {i}. {}", "Earlier detail. ".repeat(48)));
            reply_msg.timestamp = (11 + i * 2) as f64;
            raw_session.append_message(&AgentMessage::Assistant(reply_msg)).await.unwrap();
        }
        let harness = RuntimeHarness::with_extras(
            aiden_agent_runtime::HarnessOptions {
                model: model.clone(),
                thinking_level: "off".to_owned(),
                tools: Vec::new(),
                messages: Vec::new(),
                stream: Arc::new(faux.clone()),
                host: Arc::new(OversizedHistoryHooks),
                extensions: Vec::new(),
                spending_limit_reached: Some(Arc::new(move || over_cap)),
                on_fault: None,
                durability: Some(Durability {
                    session: wrapped.clone(),
                    compaction: spy,
                    append_messages: Arc::new(aiden_agent_runtime::AppendEach),
                    effects: None,
                }),
                accounting: None,
                tool_execution: aiden_agent_core::ToolExecution::Parallel,
                clock: clock(),
                ids: ids(),
            },
            HarnessExtras {
                context_transform: Some(GenerationContextTransform::new(GenerationContextOptions::for_model(
                    &model,
                    "Managed prompt",
                    Vec::new(),
                ))),
                ..HarnessExtras::default()
            },
        );
        let outcome = harness.run_managed(append("Finish the task"), RunOptions::default()).await.unwrap();
        assert!(matches!(harness.last_emergency_projection(), GenerationEmergencyProjection::HistoryRemoved { .. }));
        assert_eq!(faux.call_count(), 1);
        let checkpoints = raw_session
            .branch()
            .await
            .unwrap()
            .into_iter()
            .filter(|e| matches!(e.kind, EntryKind::Compaction { .. }))
            .count();
        assert_eq!(failed_writes.load(Ordering::SeqCst), usize::from(write_fails));
        if write_fails || (engine == "llm" && over_cap) {
            assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Compaction));
            assert_eq!(checkpoints, 0);
            assert_eq!(summaries.load(Ordering::SeqCst), 0);
        } else {
            assert_eq!(outcome.kind, OutcomeKind::Completed);
            assert_eq!(
                outcome.final_message.as_ref().map(|m| message_text(&AgentMessage::Assistant(m.clone()))).as_deref(),
                Some("Final answer from the bounded context")
            );
            assert_eq!(checkpoints, 1);
            assert_eq!(engine, "llm");
            assert!(summaries.load(Ordering::SeqCst) > 0);
        }
    }
}

/// ts: hidden history removal fails closed without a durable checkpoint (${overCap ? "spending stop" : "normal finish"})
#[tokio::test]
async fn hidden_history_removal_fails_closed_without_a_durable_checkpoint() {
    for over_cap in [false, true] {
        let model = model_with_window(4_096.0);
        let m = managed(
            vec![FauxStep::Reply(text_reply("provider answered the bounded projection"))],
            Managed {
                model: Some(model.clone()),
                host: Some(Arc::new(OversizedHistoryHooks)),
                spending_limit_reached: Some(Arc::new(move || over_cap)),
                extras: HarnessExtras {
                    context_transform: Some(GenerationContextTransform::new(GenerationContextOptions::for_model(
                        &model,
                        "Managed prompt",
                        Vec::new(),
                    ))),
                    ..HarnessExtras::default()
                },
                ..Managed::default()
            },
        );
        let outcome = m.harness.run_managed(append("current request"), RunOptions::default()).await.unwrap();
        assert!(matches!(m.harness.last_emergency_projection(), GenerationEmergencyProjection::HistoryRemoved { .. }));
        assert_eq!(m.model.call_count(), 1);
        assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Compaction));
        assert!(!m.session.branch().await.unwrap().iter().any(|e| matches!(e.kind, EntryKind::Compaction { .. })));
    }
}

/// ts: a provider output cap below the configured maximum stays terminal and Continue skips compaction
#[tokio::test]
async fn a_provider_output_cap_below_the_configured_maximum_stays_terminal_and_continue_skips_compaction() {
    let model = model_with_window(250_000.0);
    let mut limited = reply("Partial answer", StopReason::Length);
    limited.usage.input = 30_411.0;
    limited.usage.output = 8_192.0;
    limited.usage.total_tokens = 38_603.0;
    let m = managed(
        vec![FauxStep::Reply(limited), FauxStep::Reply(text_reply("Finished after Continue"))],
        Managed { model: Some(model), ..Managed::default() },
    );
    m.model.set_summaries(vec![text_reply("unnecessary summary")]);
    let failed = m.harness.run_managed(append("Start"), RunOptions::default()).await.unwrap();
    assert_eq!(failed.kind, OutcomeKind::ProviderFailed(FailureReason::OutputLimit));
    assert_eq!(failed.attempts, 1);
    assert_eq!(m.model.call_count(), 1);
    assert_eq!(failed.final_message.as_ref().map(|m| m.stop_reason), Some(StopReason::Length));

    let resumed = m.harness.run_managed(append("Continue"), RunOptions::default()).await.unwrap();
    assert_eq!(resumed.kind, OutcomeKind::Completed);
    assert_eq!(m.model.call_count(), 2);
    assert!(!m.session.entries().await.unwrap().iter().any(|e| matches!(e.kind, EntryKind::Compaction { .. })));
    assert!(
        m.session
            .build_context()
            .await
            .unwrap()
            .messages
            .iter()
            .any(|m| { matches!(m, AgentMessage::Assistant(a) if a.stop_reason == StopReason::Length) })
    );
}

/// ts: terminal responses skip between-turn pressure and settle through the terminal check
#[tokio::test]
async fn terminal_responses_skip_between_turn_pressure_and_settle_through_the_terminal_check() {
    let model = model_with_window(8_192.0);
    let session = memory_session("term-check");
    let faux = FauxModel::with_model(model.clone(), vec![FauxStep::Reply(text_reply("done"))]);
    let coordinator = Arc::new(
        Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: Arc::new(faux.clone()),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: ProviderRetry::default(),
            clock: clock(),
            ids: ids(),
            on_event: None,
        })
        .unwrap(),
    );
    let spy = Arc::new(SpyCompaction {
        inner: coordinator,
        continuation_checks: Arc::default(),
        terminal_checks: Arc::default(),
        projections: Arc::default(),
    });
    let harness = RuntimeHarness::with_extras(
        aiden_agent_runtime::HarnessOptions {
            model: model.clone(),
            thinking_level: "off".to_owned(),
            tools: Vec::new(),
            messages: Vec::new(),
            stream: Arc::new(faux.clone()),
            host: Arc::new(aiden_agent_core::NoHooks),
            extensions: Vec::new(),
            spending_limit_reached: None,
            on_fault: None,
            durability: Some(Durability {
                session,
                compaction: spy.clone(),
                append_messages: Arc::new(aiden_agent_runtime::AppendEach),
                effects: None,
            }),
            accounting: None,
            tool_execution: aiden_agent_core::ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        HarnessExtras {
            context_transform: Some(GenerationContextTransform::new(GenerationContextOptions::for_model(
                &model,
                "Managed prompt",
                Vec::new(),
            ))),
            ..HarnessExtras::default()
        },
    );
    let outcome = harness.run_managed(append("finish without a continuation"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(spy.continuation_checks.load(Ordering::SeqCst), 1, "only the initial provider preflight should run");
    assert_eq!(spy.terminal_checks.load(Ordering::SeqCst), 1, "the post-response lifecycle should own the idle check");
}

/// ts: context projection observers see the coordinator's projection and cannot fault the run
#[tokio::test]
async fn context_projection_observers_see_the_coordinator_s_projection_and_cannot_fault_the_run() {
    let model = model_with_window(8_192.0);
    let session = memory_session("proj-obs");
    let faux = FauxModel::with_model(model.clone(), vec![FauxStep::Reply(text_reply("done"))]);
    let coordinator = Arc::new(
        Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: Arc::new(faux.clone()),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: ProviderRetry::default(),
            clock: clock(),
            ids: ids(),
            on_event: None,
        })
        .unwrap(),
    );
    let spy = Arc::new(SpyCompaction {
        inner: coordinator,
        continuation_checks: Arc::default(),
        terminal_checks: Arc::default(),
        projections: Arc::default(),
    });
    let observed = Arc::new(Mutex::new(Vec::<(f64, f64)>::new()));
    let harness = RuntimeHarness::with_extras(
        aiden_agent_runtime::HarnessOptions {
            model: model.clone(),
            thinking_level: "off".to_owned(),
            tools: Vec::new(),
            messages: Vec::new(),
            stream: Arc::new(faux),
            host: Arc::new(aiden_agent_core::NoHooks),
            extensions: Vec::new(),
            spending_limit_reached: None,
            on_fault: None,
            durability: Some(Durability {
                session,
                compaction: spy.clone(),
                append_messages: Arc::new(aiden_agent_runtime::AppendEach),
                effects: None,
            }),
            accounting: None,
            tool_execution: aiden_agent_core::ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        HarnessExtras {
            context_transform: Some(GenerationContextTransform::new(GenerationContextOptions::for_model(
                &model,
                "Managed prompt",
                Vec::new(),
            ))),
            on_context_projection: Some(Arc::new({
                let observed = observed.clone();
                move |projection: &NextContextUsageProjection, opts: &GenerationContextOptions| {
                    observed.lock().unwrap().push((projection.context_tokens, opts.context_window));
                    panic!("meter observer failed");
                }
            })),
            ..HarnessExtras::default()
        },
    );
    let outcome = harness.run_managed(append("measure the next request"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    let checked = spy.projections.lock().unwrap();
    let obs = observed.lock().unwrap();
    assert!(!checked.is_empty());
    assert_eq!(obs[0].0, checked[0].0);
    for (ct, _, _) in checked.iter() {
        assert!(obs.iter().any(|(o, _)| o == ct));
    }
    assert!(obs.iter().all(|(_, w)| *w == 8_192.0));
}

/// ts: a persisted system-only prefix adds no hidden summary before bounded active fallback
#[tokio::test]
async fn a_persisted_system_only_prefix_adds_no_hidden_summary_before_bounded_active_fallback() {
    let mut requests = Vec::new();
    for persist_system in [false, true] {
        let model = model_with_window(16_000.0);
        let summary_calls = Arc::new(AtomicUsize::new(0));
        let mut system_prompt = "Required policy ".to_owned();
        while system_prompt.len() < 44_000 {
            system_prompt.push('s');
        }
        let mut req_text = "CURRENT_REQUEST_47 ".to_owned();
        while req_text.len() < 4_000 {
            req_text.push('u');
        }
        let current_user = AgentMessage::user_text(&req_text, 2.0);
        let mut messages = Vec::new();
        if persist_system {
            messages.push(AgentMessage::System(SystemMessage {
                content: MessageContent::Text(system_prompt.clone()),
                sections: None,
                tools_added: None,
                tools_removed: None,
                timestamp: 1.0,
            }));
        }
        messages.push(current_user);

        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let faux = FauxModel::with_model(
            model.clone(),
            vec![FauxStep::Build(Box::new({
                let seen = seen.clone();
                move |msgs: &[Message]| {
                    let users: Vec<_> = msgs
                        .iter()
                        .filter(|m| matches!(m, Message::User(_)))
                        .map(aiden_agent_testkit::llm_text)
                        .collect();
                    // TS records `JSON.stringify(users.map((message) => message.content))`.
                    seen.lock().unwrap().push(aiden_json::to_string(&json!(users)));
                    text_reply("bounded fallback acknowledged")
                }
            }))],
        );
        let session = memory_session("sys-prefix");
        let coordinator = Arc::new(
            Coordinator::new(CoordinatorOptions {
                session: session.clone(),
                runtime: Arc::new(faux.clone()),
                model: model.clone(),
                thinking_level: Some("off".to_owned()),
                settings: DEFAULT_COMPACTION_SETTINGS,
                provider_retry: ProviderRetry::default(),
                clock: clock(),
                ids: ids(),
                on_event: None,
            })
            .unwrap()
            .with_summary_runtime(Arc::new(StaticSummaryRuntime(
                text_reply("Do not summarize an empty conversation"),
                summary_calls.clone(),
            ))),
        );
        for m in &messages {
            session.append_message(m).await.unwrap();
        }
        let harness = RuntimeHarness::with_extras(
            aiden_agent_runtime::HarnessOptions {
                model: model.clone(),
                thinking_level: "off".to_owned(),
                tools: Vec::new(),
                messages: vec![AgentMessage::System(SystemMessage {
                    content: MessageContent::Text(system_prompt.clone()),
                    sections: None,
                    tools_added: None,
                    tools_removed: None,
                    timestamp: 0.0,
                })],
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
            },
            HarnessExtras {
                initial_messages: messages.clone(),
                context_transform: Some(GenerationContextTransform::new(GenerationContextOptions::for_model(
                    &model,
                    system_prompt,
                    Vec::new(),
                ))),
                ..HarnessExtras::default()
            },
        );
        let before = session.entries().await.unwrap();
        let outcome = harness.run_managed(RunInput::ContinueDurableTail, RunOptions::default()).await.unwrap();
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        assert!(matches!(
            harness.last_emergency_projection(),
            GenerationEmergencyProjection::ActivePayloadReplaced { .. }
        ));
        assert_eq!(summary_calls.load(Ordering::SeqCst), 0);
        assert_eq!(faux.call_count(), 1);
        let after = session.entries().await.unwrap();
        assert_eq!(after[..before.len()], before[..]);
        assert!(!after.iter().any(|e| matches!(e.kind, EntryKind::Compaction { .. })));
        requests.push(seen.lock().unwrap().clone());
    }
    let requests: Vec<String> = requests.into_iter().flatten().collect();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0], requests[1],
        "provider-facing bounded user fallback is independent of persisted system placement"
    );
    assert!(
        !requests[0].contains("CURRENT_REQUEST_47"),
        "the oversized active user was replaced rather than silently truncated"
    );
}

/// ts: between-tool pressure includes queued steering before the next provider request
#[tokio::test]
async fn between_tool_pressure_includes_queued_steering_before_the_next_provider_request() {
    let model = model_with_window(8_192.0);
    let session = memory_session("between-steer");
    let release = Arc::new(Notify::new());
    let tool = Arc::new(FakeTool::text("produce_large_result", "ready").gated(release.clone()));
    let at_tool = tool.started();
    let faux = FauxModel::with_model(
        model.clone(),
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "produce_large_result", json!({}))])),
            FauxStep::Reply(text_reply("continued after checkpoint")),
        ],
    );
    let coordinator = Arc::new(
        Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: Arc::new(faux.clone()),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: ProviderRetry::default(),
            clock: clock(),
            ids: ids(),
            on_event: None,
        })
        .unwrap(),
    );
    let spy = Arc::new(SpyCompaction {
        inner: coordinator,
        continuation_checks: Arc::default(),
        terminal_checks: Arc::default(),
        projections: Arc::default(),
    });
    let harness = RuntimeHarness::with_extras(
        aiden_agent_runtime::HarnessOptions {
            model: model.clone(),
            thinking_level: "off".to_owned(),
            tools: vec![tool.clone()],
            messages: Vec::new(),
            stream: Arc::new(faux),
            host: Arc::new(aiden_agent_core::NoHooks),
            extensions: Vec::new(),
            spending_limit_reached: None,
            on_fault: None,
            durability: Some(Durability {
                session: session.clone(),
                compaction: spy.clone(),
                append_messages: Arc::new(aiden_agent_runtime::AppendEach),
                effects: None,
            }),
            accounting: None,
            tool_execution: aiden_agent_core::ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        HarnessExtras {
            context_transform: Some(GenerationContextTransform::new(GenerationContextOptions::for_model(
                &model,
                "Managed prompt",
                vec![tool],
            ))),
            ..HarnessExtras::default()
        },
    );
    let running = tokio::spawn({
        let h = harness.clone();
        async move { h.run_managed(append("start"), RunOptions::default()).await }
    });
    at_tool.notified().await;
    assert_eq!(
        harness.queue_steer(user(&format!("queued {}", "q".repeat(12_000)))),
        QueueReceipt::Accepted(QueueKind::Steer)
    );
    release.notify_one();
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::Completed);
    assert!(spy.projections.lock().unwrap().iter().any(|(ct, ch, _)| *ch >= 2 && *ct >= 3_000.0));
    assert!(
        session
            .build_context()
            .await
            .unwrap()
            .messages
            .iter()
            .any(|m| { matches!(m, AgentMessage::User(_)) && message_text(m).contains("queued") })
    );
    assert!(!session.branch().await.unwrap().iter().any(|e| matches!(e.kind, EntryKind::Compaction { .. })));
}

/// ts: preflight without valid usage semantically compacts before provider I/O
#[tokio::test]
async fn preflight_without_valid_usage_semantically_compacts_before_provider_i_o() {
    let model = model_with_window(2_048.0);
    let summary = model_reply(
        &model,
        "## Goal\nContinue.\n\n## Constraints & Preferences\n- none\n\n## Progress\n### Done\n- restored history\n\n### In Progress\n- current request\n\n### Blocked\n- none\n\n## Key Decisions\n- preserve history\n\n## Next Steps\n1. Continue\n\n## Critical Context\n- current request\n",
    );
    let triggers = Arc::new(Mutex::new(Vec::<CompactionTriggerEvent>::new()));
    let session = memory_session("preflight-compact");
    let mut answer = text_reply("completed after preflight");
    answer.usage.input = 1_531.0;
    answer.usage.output = 7.0;
    answer.usage.total_tokens = 1_538.0;
    let faux = FauxModel::with_model(model.clone(), vec![FauxStep::Reply(answer)]);
    let summaries = Arc::new(AtomicUsize::new(0));
    let coordinator = Arc::new(
        Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: Arc::new(faux.clone()),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: ProviderRetry::default(),
            clock: clock(),
            ids: ids(),
            on_event: None,
        })
        .unwrap()
        .with_summary_runtime(Arc::new(StaticSummaryRuntime(summary, summaries))),
    );
    session.append_message(&AgentMessage::user_text(format!("old one {}", "a".repeat(3_000)), 10.0)).await.unwrap();
    let mut a1 = model_reply(&model, "old answer one");
    a1.timestamp = 20.0;
    session.append_message(&AgentMessage::Assistant(a1)).await.unwrap();
    session.append_message(&AgentMessage::user_text(format!("old two {}", "b".repeat(3_000)), 30.0)).await.unwrap();
    let mut a2 = model_reply(&model, "old answer two");
    a2.timestamp = 40.0;
    session.append_message(&AgentMessage::Assistant(a2)).await.unwrap();

    let harness = RuntimeHarness::with_extras(
        aiden_agent_runtime::HarnessOptions {
            model,
            thinking_level: "off".to_owned(),
            tools: Vec::new(),
            // TS `managedTestHarness` starts Pi with `systemPrompt: "Managed prompt"`.
            messages: vec![AgentMessage::System(SystemMessage {
                content: MessageContent::Text("Managed prompt".to_owned()),
                sections: None,
                tools_added: None,
                tools_removed: None,
                timestamp: 0.0,
            })],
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
        },
        HarnessExtras {
            on_compaction_trigger: Some(Arc::new({
                let triggers = triggers.clone();
                move |e| triggers.lock().unwrap().push(e.clone())
            })),
            ..HarnessExtras::default()
        },
    );
    let outcome = harness.run_managed(append("new request"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(faux.call_count(), 1);
    assert!(session.branch().await.unwrap().iter().any(|e| matches!(e.kind, EntryKind::Compaction { .. })));
    assert!(triggers.lock().unwrap().iter().any(|t| t.kind == CompactionTriggerKind::Preflight));
}

#[tokio::test]
async fn preflight_without_valid_usage_compacts_before_provider_io_when_tail_passes_cut_point() {
    let model = model_with_window(2_048.0);
    let summary = model_reply(
        &model,
        "## Goal\nContinue.\n\n## Constraints & Preferences\n- none\n\n## Progress\n### Done\n- restored history\n\n### In Progress\n- current request\n\n### Blocked\n- none\n\n## Key Decisions\n- preserve history\n\n## Next Steps\n1. Continue\n\n## Critical Context\n- current request\n",
    );
    let triggers = Arc::new(Mutex::new(Vec::<CompactionTriggerEvent>::new()));
    let session = memory_session("preflight-compact-before-io");
    let faux = FauxModel::with_model(model.clone(), vec![FauxStep::Reply(text_reply("completed after preflight"))]);
    let summaries = Arc::new(AtomicUsize::new(0));
    let coordinator = Arc::new(
        Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: Arc::new(faux.clone()),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: ProviderRetry::default(),
            clock: clock(),
            ids: ids(),
            on_event: None,
        })
        .unwrap()
        .with_summary_runtime(Arc::new(StaticSummaryRuntime(summary, summaries.clone()))),
    );
    session.append_message(&AgentMessage::user_text(format!("old one {}", "a".repeat(3_000)), 10.0)).await.unwrap();
    let mut a1 = model_reply(&model, "old answer one");
    a1.timestamp = 20.0;
    session.append_message(&AgentMessage::Assistant(a1)).await.unwrap();
    session.append_message(&AgentMessage::user_text(format!("old two {}", "b".repeat(3_200)), 30.0)).await.unwrap();
    let mut a2 = model_reply(&model, "old answer two");
    a2.timestamp = 40.0;
    session.append_message(&AgentMessage::Assistant(a2)).await.unwrap();

    let harness = RuntimeHarness::with_extras(
        aiden_agent_runtime::HarnessOptions {
            model,
            thinking_level: "off".to_owned(),
            tools: Vec::new(),
            messages: vec![AgentMessage::System(SystemMessage {
                content: MessageContent::Text("Managed prompt".to_owned()),
                sections: None,
                tools_added: None,
                tools_removed: None,
                timestamp: 0.0,
            })],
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
        },
        HarnessExtras {
            on_compaction_trigger: Some(Arc::new({
                let triggers = triggers.clone();
                move |e| triggers.lock().unwrap().push(e.clone())
            })),
            ..HarnessExtras::default()
        },
    );
    let outcome = harness.run_managed(append("new request"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(faux.call_count(), 1);
    assert_eq!(summaries.load(Ordering::SeqCst), 1);
    assert!(triggers.lock().unwrap().iter().any(|t| t.kind == CompactionTriggerKind::Preflight && t.compacted));
}

/// ts: preflight without valid usage consumes a pending summary host fault before provider I/O
#[tokio::test]
async fn preflight_without_valid_usage_consumes_a_pending_summary_host_fault_before_provider_i_o() {
    let model = model_with_window(2_048.0);
    let pending = Arc::new(Mutex::new(Some(HostFailure::Inference)));
    let session = memory_session("preflight-fault");
    let faux = FauxModel::with_model(model.clone(), vec![FauxStep::Reply(text_reply("must not run"))]);
    let summary_calls = Arc::new(AtomicUsize::new(0));
    let coordinator = Arc::new(
        Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: Arc::new(faux.clone()),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: ProviderRetry::default(),
            clock: clock(),
            ids: ids(),
            on_event: None,
        })
        .unwrap()
        .with_summary_runtime(Arc::new(CountingFailingSummaryRuntime(summary_calls)))
        .with_host_failure_consumer(Arc::new({
            let pending = pending.clone();
            move || pending.lock().unwrap().take()
        })),
    );
    session.append_message(&AgentMessage::user_text(format!("old {}", "a".repeat(100_000)), 10.0)).await.unwrap();
    let mut a1 = model_reply(&model, "answer");
    a1.timestamp = 20.0;
    session.append_message(&AgentMessage::Assistant(a1)).await.unwrap();
    session.append_message(&AgentMessage::user_text(format!("newer {}", "b".repeat(100_000)), 30.0)).await.unwrap();
    let mut a2 = model_reply(&model, "answer two");
    a2.timestamp = 40.0;
    session.append_message(&AgentMessage::Assistant(a2)).await.unwrap();

    let harness = RuntimeHarness::new(aiden_agent_runtime::HarnessOptions {
        model,
        thinking_level: "off".to_owned(),
        tools: Vec::new(),
        messages: Vec::new(),
        stream: Arc::new(faux.clone()),
        host: Arc::new(aiden_agent_core::NoHooks),
        extensions: Vec::new(),
        spending_limit_reached: None,
        on_fault: None,
        durability: Some(Durability {
            session,
            compaction: coordinator,
            append_messages: Arc::new(aiden_agent_runtime::AppendEach),
            effects: None,
        }),
        accounting: None,
        tool_execution: aiden_agent_core::ToolExecution::Parallel,
        clock: clock(),
        ids: ids(),
    });
    let outcome = harness.run_managed(append("current"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Inference));
    assert_eq!(faux.call_count(), 0);
    assert!(pending.lock().unwrap().is_none());
}

/// ts: Aiden's requests to OpenRouter carry no pi attribution headers
#[tokio::test]
async fn aidens_requests_to_openrouter_carry_no_pi_attribution_headers() {
    let server = aiden_testkit::net::FakeHttp::start(|_| {
        aiden_testkit::net::Response::text(500, "{\"error\":{\"message\":\"stop\"}}")
    });
    let mut model =
        aiden_pi_ai::catalog::pinned_models("openrouter").into_iter().next().expect("pinned OpenRouter model");
    model.base_url = format!("{}/api/v1", server.url());
    let stream = Arc::new(PricedStream(|req: StreamRequest| {
        let client = aiden_pi_ai::transport::Client::new(clock());
        let ctx = aiden_pi_ai::Context { system_prompt: None, messages: req.messages, tools: None };
        let options = aiden_pi_ai::SimpleStreamOptions {
            api_key: Some("sk-or-fixture".to_owned()),
            ..aiden_pi_ai::SimpleStreamOptions::default()
        };
        let err_msg = match aiden_pi_ai::transport::stream_simple(
            &client,
            &req.model,
            &ctx,
            &options,
            aiden_pi_ai::AbortHandle::new(),
        ) {
            Ok(es) => es.result().unwrap_or_else(|| reply("", StopReason::Error)),
            Err(e) => {
                let mut m = reply("", StopReason::Error);
                m.error_message = Some(e);
                m
            }
        };
        let out: AssistantEventStream = Box::pin(futures_util::stream::iter(vec![AssistantMessageEvent::Error {
            reason: err_msg.stop_reason,
            error: err_msg,
        }]));
        Ok(out)
    }));
    let harness = RuntimeHarness::new(aiden_agent_runtime::HarnessOptions {
        model,
        thinking_level: "off".to_owned(),
        tools: Vec::new(),
        messages: Vec::new(),
        stream,
        host: Arc::new(aiden_agent_core::NoHooks),
        extensions: Vec::new(),
        spending_limit_reached: None,
        on_fault: None,
        durability: None,
        accounting: None,
        tool_execution: aiden_agent_core::ToolExecution::Parallel,
        clock: clock(),
        ids: ids(),
    });
    harness.prompt("hi").await.unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    for name in ["http-referer", "x-openrouter-title", "x-openrouter-categories", "x-title"] {
        assert_eq!(requests[0].header(name), None, "{name}");
    }
}

/// rust-only: section patches appended after the extension prompt is composed count once in the preflight context projection
#[tokio::test]
async fn section_patches_appended_after_prompt_composition_count_once_in_the_preflight_context_projection() {
    struct PromptExtension;
    impl aiden_agent_runtime::RuntimeExtension for PromptExtension {
        fn id(&self) -> &str {
            "prompt-extension"
        }
        fn system_prompt(&self) -> Option<String> {
            Some("Extension guidance.".to_owned())
        }
    }
    let model = model_with_window(8_192.0);
    let session = memory_session("section-patches");
    let faux = FauxModel::with_model(model.clone(), vec![FauxStep::Reply(text_reply("done"))]);
    let coordinator = Arc::new(
        Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: Arc::new(faux.clone()),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: ProviderRetry::default(),
            clock: clock(),
            ids: ids(),
            on_event: None,
        })
        .unwrap(),
    );
    let observed = Arc::new(Mutex::new(Vec::<String>::new()));
    let head = AgentMessage::System(SystemMessage {
        content: MessageContent::Text("Base prompt.".to_owned()),
        sections: None,
        tools_added: None,
        tools_removed: None,
        timestamp: 1.0,
    });
    let mut sections = aiden_json::Object::new();
    sections.insert("mcp-servers", Value::from("<mcp_servers>\n- fixture: Fixture\n</mcp_servers>"));
    let patch = AgentMessage::System(SystemMessage {
        content: MessageContent::Text(String::new()),
        sections: Some(sections),
        tools_added: None,
        tools_removed: None,
        timestamp: 1.0,
    });
    let harness = RuntimeHarness::with_extras(
        aiden_agent_runtime::HarnessOptions {
            model: model.clone(),
            thinking_level: "off".to_owned(),
            tools: Vec::new(),
            messages: vec![head],
            stream: Arc::new(faux.clone()),
            host: Arc::new(aiden_agent_core::NoHooks),
            extensions: vec![Arc::new(PromptExtension)],
            spending_limit_reached: None,
            on_fault: None,
            durability: Some(Durability {
                session,
                compaction: coordinator,
                append_messages: Arc::new(aiden_agent_runtime::AppendEach),
                effects: None,
            }),
            accounting: None,
            tool_execution: aiden_agent_core::ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        HarnessExtras {
            on_context_projection: Some(Arc::new({
                let observed = observed.clone();
                move |_projection: &NextContextUsageProjection, opts: &GenerationContextOptions| {
                    observed.lock().unwrap().push(opts.system_prompt.clone());
                }
            })),
            ..HarnessExtras::default()
        },
    );
    // Before the patches: the composed head alone.
    let composed = harness.context_projection_options().unwrap().system_prompt;
    assert!(composed.contains("Extension guidance.") && !composed.contains("<mcp_servers>"), "{composed}");

    harness.append_system_section_patches(vec![patch]);

    // The transcript keeps the composed head and the patch as its own section message.
    let messages = harness.agent().state().messages;
    assert_eq!(messages.len(), 2);
    match &messages[0] {
        AgentMessage::System(sys) => {
            let text = aiden_pi_ai::transcript::system_message_text(sys);
            assert!(text.contains("Extension guidance.") && !text.contains("<mcp_servers>"), "{text}");
            assert!(sys.sections.is_none());
        }
        other => panic!("expected the head system message, got {other:?}"),
    }
    assert!(matches!(&messages[1], AgentMessage::System(sys) if sys.sections.is_some()));

    let outcome = harness.run_managed(append("measure the next request"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    let observed = observed.lock().unwrap();
    let first = observed.first().expect("a preflight context projection");
    assert_eq!(first.matches("<mcp_servers>").count(), 1, "{first}");
    assert_eq!(first.matches("Extension guidance.").count(), 1, "{first}");
    assert!(first.starts_with("Base prompt."), "{first}");
    // The request itself carries the section once.
    let request = &faux.requests()[0];
    let collapsed = aiden_pi_ai::transcript::collapse_system_messages(request);
    let Message::System(sys) = &collapsed[0] else { panic!("expected a leading system message") };
    let wire = aiden_pi_ai::transcript::system_message_text(sys);
    assert_eq!(wire.matches("<mcp_servers>").count(), 1, "{wire}");
}
