//! port-of: main/services/pi-compaction-core.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AgentMessage, CancelSignal};
use aiden_agent_runtime::session::{
    CompactionAppend, EntryKind, SessionContext, SessionEntry, SessionError, SessionPort,
};
use aiden_agent_runtime::{CompactionFailure, CompactionPort, CompletionRequest, MemorySession, ModelRuntimePort};
use aiden_agent_testkit::{FauxModel, TEST_EPOCH_MS, clock, ids, llm_text, memory_session, reply};
use aiden_compaction::diagnostics::{CompactionCause, CompactionSummaryBudgetError, HostFailure, RecoveryStage};
use aiden_compaction::facts::{state_update_message, state_update_text};
use aiden_compaction::session_store::PiCompactionSessionStore;
use aiden_compaction::vcc::{LocalCompileInput, LocalCompiler, VccFailureCode, local_compiler};
use aiden_compaction::{
    AccountedSummaryRuntime, CacheRetention, CompactionEvent, CompactionReason, CompactionSettings, Coordinator,
    CoordinatorOptions, DEFAULT_COMPACTION_SETTINGS, ProjectedPressure, ProviderRetry, SummaryRequestMeta,
    SummaryRetryCallbacks, SummaryRetryPolicy, SummaryRuntimePort, WithoutForgottenFactsSession,
    apply_summary_cache_breakpoints, compaction_failure_diagnostic_fields, mark_usage_limit_failure,
};
use aiden_generation_core::compaction::{
    CompactionEngine, DEFAULT_COMPACTION_KEEP_RECENT_TOKENS, DEFAULT_COMPACTION_RESERVE_TOKENS,
};
use aiden_generation_core::prompt_cache::{StableHeadRegistry, anthropic_cache_breakpoints};
use aiden_json::{Value, json};
use aiden_pi_ai::faux::faux_model;
use aiden_pi_ai::{
    AssistantMessage, Content, MessageContent, Model, StopReason, SystemMessage, ToolResultMessage, Usage,
};
use aiden_testkit::TempRoot;
use async_trait::async_trait;
use tokio::sync::Notify;

fn structured_summary(label: &str) -> String {
    format!(
        "## Goal\n{label}\n\n## Constraints & Preferences\n- none\n\n## Progress\n### Done\n- [x] preserved state\n\n### In Progress\n- [ ] continue\n\n### Blocked\n- none\n\n## Key Decisions\n- preserve continuity\n\n## Next Steps\n1. Continue\n\n## Critical Context\n- {label}"
    )
}

fn fixture_model() -> Model {
    Model { context_window: 1_000.0, max_tokens: 200.0, ..faux_model() }
}

fn user(text: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::user_text(text, timestamp)
}

struct Reply<'a> {
    input: f64,
    output: f64,
    stop: StopReason,
    error: Option<&'a str>,
    timestamp: f64,
    text: &'a str,
}

impl Default for Reply<'_> {
    fn default() -> Self {
        Self {
            input: 950.0,
            output: 20.0,
            stop: StopReason::Stop,
            error: None,
            timestamp: TEST_EPOCH_MS as f64 + 1.0,
            text: "Working state.",
        }
    }
}

fn assistant(model: &Model, options: Reply<'_>) -> AssistantMessage {
    let mut message = reply(options.text, options.stop);
    message.api = model.api.clone();
    message.provider = model.provider.clone();
    message.model = model.id.clone();
    message.usage = Usage {
        input: options.input,
        output: options.output,
        total_tokens: options.input + options.output,
        ..Usage::default()
    };
    message.error_message = options.error.map(str::to_owned);
    message.timestamp = options.timestamp;
    message
}

fn failure(model: &Model, error: &str, timestamp: f64) -> AssistantMessage {
    assistant(model, Reply { stop: StopReason::Error, error: Some(error), input: 10.0, timestamp, ..Reply::default() })
}

async fn append_compressible_history(
    session: &MemorySession,
    model: &Model,
    suffix: &str,
    at: f64,
) -> AssistantMessage {
    session.append_message(&user(&format!("old-{suffix}: {}", "x".repeat(1_200)), at)).await.unwrap();
    let middle = assistant(
        model,
        Reply { input: 400.0, text: &format!("middle-{suffix}"), timestamp: at + 1.0, ..Reply::default() },
    );
    session.append_message(&AgentMessage::Assistant(middle)).await.unwrap();
    session.append_message(&user(&format!("latest-{suffix}: {}", "y".repeat(500)), at + 2.0)).await.unwrap();
    let last = assistant(
        model,
        Reply { input: 950.0, text: &format!("answer-{suffix}"), timestamp: at + 3.0, ..Reply::default() },
    );
    session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
    last
}

const TIGHT: CompactionSettings =
    CompactionSettings { enabled: true, reserve_tokens: 100.0, keep_recent_tokens: 100.0 };

struct Built {
    coordinator: Coordinator,
    events: Arc<Mutex<Vec<CompactionEvent>>>,
}

fn coordinator(
    session: &Arc<MemorySession>,
    faux: &FauxModel,
    model: &Model,
    settings: CompactionSettings,
    retry: ProviderRetry,
) -> Result<Built, String> {
    let events: Arc<Mutex<Vec<CompactionEvent>>> = Arc::default();
    let sink = events.clone();
    let coordinator = Coordinator::new(CoordinatorOptions {
        session: session.clone(),
        runtime: Arc::new(faux.clone()),
        model: model.clone(),
        thinking_level: Some("off".to_owned()),
        settings,
        provider_retry: retry,
        clock: clock(),
        ids: Arc::new(aiden_testkit::ids(10_000)),
        on_event: Some(Arc::new(move |event: &CompactionEvent| sink.lock().unwrap().push(event.clone()))),
    })?;
    Ok(Built { coordinator, events })
}

fn quick_retry(max_retries: u32) -> ProviderRetry {
    ProviderRetry { enabled: true, max_retries, base_delay_ms: 0.0 }
}

async fn compaction_count(session: &MemorySession) -> usize {
    session.entries().await.unwrap().iter().filter(|e| matches!(e.kind, EntryKind::Compaction { .. })).count()
}

async fn has_error_reply(session: &MemorySession) -> bool {
    session
        .build_context()
        .await
        .unwrap()
        .messages
        .iter()
        .any(|m| m.as_assistant().is_some_and(|a| a.stop_reason == StopReason::Error))
}

/// ts: Pi coordinator appends a native checkpoint and rebuilds from it
#[tokio::test(start_paused = true)]
async fn pi_coordinator_appends_a_native_checkpoint_and_rebuilds_from_it() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("Continue."), StopReason::Stop)]);
    let session = memory_session("compaction-test");
    let last = append_compressible_history(&session, &model, "one", TEST_EPOCH_MS as f64 + 1.0).await;
    let before = session.entries().await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built.coordinator.check(&last, &[]).await.unwrap();

    assert!(result.compacted);
    assert!(!result.should_retry);
    assert!(matches!(result.messages.as_ref().and_then(|m| m.first()), Some(AgentMessage::CompactionSummary(_))));
    let after = session.entries().await.unwrap();
    assert_eq!(after.len(), before.len() + 1);
    let EntryKind::Compaction { usage, .. } = &after.last().unwrap().kind else {
        panic!("the last entry is a checkpoint")
    };
    let events = built.events.lock().unwrap().clone();
    let end_usage = events.iter().find_map(|e| match e {
        CompactionEvent::End { usage, .. } => Some(usage.clone()),
        CompactionEvent::Start { .. } => None,
    });
    assert_eq!(Some(usage.clone()), end_usage);
    assert!(usage.is_some());
    let kinds: Vec<_> = events.iter().map(|e| matches!(e, CompactionEvent::Start { .. })).collect();
    assert_eq!(kinds, vec![true, false]);
}

/// ts: repeated compaction updates the previous Pi summary
#[tokio::test(start_paused = true)]
async fn repeated_compaction_updates_the_previous_pi_summary() {
    let model = Model { context_window: 2_000.0, ..fixture_model() };
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![
        reply(&structured_summary("first checkpoint"), StopReason::Stop),
        reply(&structured_summary("updated checkpoint"), StopReason::Stop),
    ]);
    let session = memory_session("compaction-test");
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
    append_compressible_history(&session, &model, "first", TEST_EPOCH_MS as f64 + 1.0).await;
    assert!(built.coordinator.compact_now(None).await.unwrap().compacted);
    append_compressible_history(&session, &model, "second", TEST_EPOCH_MS as f64 + 1_000.0).await;
    assert!(built.coordinator.compact_now(None).await.unwrap().compacted);

    let summary_seen: Vec<bool> = faux.completions()[1..]
        .iter()
        .map(|request| request.messages.iter().any(|m| llm_text(m).contains("first checkpoint")))
        .collect();
    assert_eq!(summary_seen, vec![true]);
    let compactions: Vec<String> = session
        .entries()
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| if let EntryKind::Compaction { summary, .. } = e.kind { Some(summary) } else { None })
        .collect();
    assert_eq!(compactions.len(), 2);
    assert_eq!(compactions.last().unwrap(), &structured_summary("updated checkpoint"));
}

/// ts: transient provider failures remain durable but are retried without the failed tail
#[tokio::test(start_paused = true)]
async fn transient_provider_failures_remain_durable_but_are_retried_without_the_failed_tail() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("compaction-test");
    session.append_message(&user("keep this request", TEST_EPOCH_MS as f64)).await.unwrap();
    let first_failure = failure(&model, "503 service unavailable", TEST_EPOCH_MS as f64 + 1.0);
    session.append_message(&AgentMessage::Assistant(first_failure.clone())).await.unwrap();
    let built = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, quick_retry(1)).unwrap();

    let first = built.coordinator.check(&first_failure, &[]).await.unwrap();
    assert!(first.should_retry);
    assert_eq!(first.retry_delay_ms, Some(0.0));
    assert_eq!(first.messages.as_ref().and_then(|m| m.last()).map(AgentMessage::role), Some("user"));
    assert!(has_error_reply(&session).await);

    let second_failure = failure(&model, "network error: connection reset", first_failure.timestamp + 1.0);
    session.append_message(&AgentMessage::Assistant(second_failure.clone())).await.unwrap();
    let mut live = first.messages.clone().unwrap_or_default();
    live.push(AgentMessage::Assistant(second_failure.clone()));
    let second = built.coordinator.check(&second_failure, &live).await.unwrap();
    assert!(!second.should_retry);
    assert_eq!(second.failure_code, Some(CompactionFailure::RetryExhausted));
    assert!(second.error_message.unwrap_or_default().to_lowercase().contains("after one automatic retry"));
    assert_eq!(second.messages.as_ref().and_then(|m| m.last()).map(AgentMessage::role), Some("user"));
    assert!(has_error_reply(&session).await);
}

/// ts: provider retry state does not consume overflow recovery
#[tokio::test(start_paused = true)]
async fn provider_retry_state_does_not_consume_overflow_recovery() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("overflow after provider retry"), StopReason::Stop)]);
    let session = memory_session("independent-recovery-state");
    let at = TEST_EPOCH_MS as f64 + 1.0;
    append_compressible_history(&session, &model, "one", at).await;
    let provider_failure = assistant(
        &model,
        Reply {
            stop: StopReason::Error,
            error: Some("503 service unavailable"),
            timestamp: at + 10.0,
            ..Reply::default()
        },
    );
    session.append_message(&AgentMessage::Assistant(provider_failure.clone())).await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, quick_retry(1)).unwrap();

    let provider_retry = built.coordinator.check(&provider_failure, &[]).await.unwrap();
    assert!(provider_retry.should_retry);

    let overflow = assistant(
        &model,
        Reply {
            stop: StopReason::Error,
            error: Some("Request exceeds the context window."),
            timestamp: provider_failure.timestamp + 1.0,
            ..Reply::default()
        },
    );
    session.append_message(&AgentMessage::Assistant(overflow.clone())).await.unwrap();
    let mut live = provider_retry.messages.clone().unwrap_or_default();
    live.push(AgentMessage::Assistant(overflow.clone()));
    let overflow_retry = built.coordinator.check(&overflow, &live).await.unwrap();
    assert!(overflow_retry.compacted);
    assert!(overflow_retry.should_retry);
    assert_eq!(overflow_retry.failure_code, None);
}

/// ts: transient provider failures retry five times with growing waits before giving up
#[tokio::test(start_paused = true)]
async fn transient_provider_failures_retry_five_times_with_growing_waits_before_giving_up() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("provider-backoff");
    let request = user("keep trying", 10.0);
    session.append_message(&request).await.unwrap();
    let built = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, ProviderRetry::default()).unwrap();
    let mut retries = Vec::new();
    for index in 0..6 {
        let failed = failure(&model, "502 Bad Gateway", 20.0 + f64::from(index));
        let result = built
            .coordinator
            .check(&failed, &[request.clone(), AgentMessage::Assistant(failed.clone())])
            .await
            .unwrap();
        if !result.should_retry {
            assert_eq!(result.failure_code, Some(CompactionFailure::RetryExhausted));
            assert!(result.error_message.unwrap_or_default().contains("after 5 automatic retries"));
            break;
        }
        retries.push((result.retry_delay_ms, result.retry_attempt, result.max_attempts));
    }
    assert_eq!(
        retries,
        vec![
            (Some(2_000.0), Some(2), Some(6)),
            (Some(4_000.0), Some(3), Some(6)),
            (Some(8_000.0), Some(4), Some(6)),
            (Some(16_000.0), Some(5), Some(6)),
            (Some(32_000.0), Some(6), Some(6)),
        ]
    );
}

/// ts: a timed-out request is tried three times in all
#[tokio::test(start_paused = true)]
async fn a_timed_out_request_is_tried_three_times_in_all() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("provider-timeout");
    let request = user("slow provider", 10.0);
    session.append_message(&request).await.unwrap();
    let built = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, ProviderRetry::default()).unwrap();
    let check = |timestamp: f64| {
        let timeout = failure(&model, "Request timed out.", timestamp);
        let live = vec![request.clone(), AgentMessage::Assistant(timeout.clone())];
        let coordinator = &built.coordinator;
        async move { coordinator.check(&timeout, &live).await.unwrap() }
    };
    let first = check(20.0).await;
    assert_eq!((first.should_retry, first.retry_attempt, first.max_attempts), (true, Some(2), Some(3)));
    let second = check(21.0).await;
    assert_eq!((second.should_retry, second.retry_attempt, second.max_attempts), (true, Some(3), Some(3)));
    let third = check(22.0).await;
    assert!(!third.should_retry);
    assert_eq!(third.failure_code, Some(CompactionFailure::RetryExhausted));
}

/// ts: an answer between failures starts a fresh set of retries
#[tokio::test(start_paused = true)]
async fn an_answer_between_failures_starts_a_fresh_set_of_retries() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("provider-progress");
    let request = user("long task", 10.0);
    session.append_message(&request).await.unwrap();
    let built = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, quick_retry(1)).unwrap();
    let fail = |t: f64| failure(&model, "fetch failed", t);
    let a = |m: AssistantMessage| AgentMessage::Assistant(m);
    let first = built.coordinator.check(&fail(20.0), &[request.clone(), a(fail(20.0))]).await.unwrap();
    assert!(first.should_retry);
    // The retried request answered with a tool call, and a later request failed.
    let step = assistant(
        &model,
        Reply { stop: StopReason::ToolUse, text: "checking", input: 10.0, timestamp: 21.0, ..Reply::default() },
    );
    let later = built.coordinator.check(&fail(22.0), &[request.clone(), a(step.clone()), a(fail(22.0))]).await.unwrap();
    assert!(later.should_retry);
    assert_eq!(later.retry_attempt, Some(2));
    // With no answer since, the next failure has used up the one retry.
    let again = built.coordinator.check(&fail(23.0), &[request.clone(), a(step), a(fail(23.0))]).await.unwrap();
    assert!(!again.should_retry);
    assert_eq!(again.failure_code, Some(CompactionFailure::RetryExhausted));

    // Compaction between the retry and the answer shortens the transcript; the answer still
    // counts once the history is rebuilt around it.
    let mut history: Vec<AgentMessage> = (0..6).map(|i| user(&format!("earlier {i}"), 10.0)).collect();
    history.push(request.clone());
    history.push(a(fail(30.0)));
    let before_compaction = built.coordinator.check(&fail(30.0), &history).await.unwrap();
    assert!(before_compaction.should_retry);
    let summary = user("Summary of the earlier conversation", 10.0);
    let answered = assistant(
        &model,
        Reply { stop: StopReason::ToolUse, text: "found it", input: 10.0, timestamp: 31.0, ..Reply::default() },
    );
    let after_compaction = built.coordinator.check(&fail(32.0), &[summary, a(answered), a(fail(32.0))]).await.unwrap();
    assert!(after_compaction.should_retry);
    assert_eq!(after_compaction.retry_attempt, Some(2));
}

/// ts: a new prompt starts with every retry even when the last one was stopped mid-wait
#[tokio::test(start_paused = true)]
async fn a_new_prompt_starts_with_every_retry_even_when_the_last_one_was_stopped_mid_wait() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("provider-new-prompt");
    let request = user("first question", 10.0);
    session.append_message(&request).await.unwrap();
    let built = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, quick_retry(1)).unwrap();
    let fail = |t: f64| failure(&model, "fetch failed", t);
    let first =
        built.coordinator.check(&fail(20.0), &[request.clone(), AgentMessage::Assistant(fail(20.0))]).await.unwrap();
    assert!(first.should_retry);
    // Stop during the wait: no answer and no give-up reaches the coordinator.
    built.coordinator.begin_prompt();
    let next = user("second question", 10.0);
    let result =
        built.coordinator.check(&fail(30.0), &[request, next, AgentMessage::Assistant(fail(30.0))]).await.unwrap();
    assert!(result.should_retry);
    assert_eq!(result.retry_attempt, Some(2));
}

/// ts: text kept from a dropped stream is not an answer that starts fresh retries
#[tokio::test(start_paused = true)]
async fn text_kept_from_a_dropped_stream_is_not_an_answer_that_starts_fresh_retries() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("provider-kept-cut-off");
    let request = user("long answer", 10.0);
    session.append_message(&request).await.unwrap();
    let built = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, quick_retry(1)).unwrap();
    let fail = |t: f64| failure(&model, "terminated", t);
    let first =
        built.coordinator.check(&fail(20.0), &[request.clone(), AgentMessage::Assistant(fail(20.0))]).await.unwrap();
    assert!(first.should_retry);
    // The dropped stream's text was kept as a cut-off reply, then the continuation failed too.
    let kept = assistant(
        &model,
        Reply { stop: StopReason::Length, text: "half of it", input: 10.0, timestamp: 21.0, ..Reply::default() },
    );
    let continued = user("continue", 22.0);
    let again = built
        .coordinator
        .check(&fail(23.0), &[request, AgentMessage::Assistant(kept), continued, AgentMessage::Assistant(fail(23.0))])
        .await
        .unwrap();
    assert!(!again.should_retry);
    assert_eq!(again.failure_code, Some(CompactionFailure::RetryExhausted));
}

/// ts: summary failure leaves the append-only history authoritative
#[tokio::test(start_paused = true)]
async fn summary_failure_leaves_the_append_only_history_authoritative() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let mut unavailable = reply("", StopReason::Error);
    unavailable.error_message = Some("summarizer unavailable".to_owned());
    faux.set_summaries(vec![unavailable]);
    let session = memory_session("compaction-test");
    let last = append_compressible_history(&session, &model, "one", TEST_EPOCH_MS as f64 + 1.0).await;
    let before = session.entries().await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
    let result = built.coordinator.check(&last, &[]).await.unwrap();
    assert!(!result.compacted);
    assert!(!result.should_retry);
    assert_eq!(session.entries().await.unwrap(), before);
}

/// ts: feasible default compaction settings keep Pi's fixed 16384 token reserve
#[tokio::test(start_paused = true)]
async fn feasible_default_compaction_settings_keep_pi_s_fixed_16384_token_reserve() {
    let model = Model { context_window: 64_000.0, max_tokens: 4_000.0, ..fixture_model() };
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("fixed defaults"), StopReason::Stop)]);
    let session = memory_session("fixed-default-settings");
    session.append_message(&user(&format!("old {}", "x".repeat(100_000)), 10.0)).await.unwrap();
    let earlier = assistant(&model, Reply { input: 12_000.0, timestamp: 20.0, ..Reply::default() });
    session.append_message(&AgentMessage::Assistant(earlier)).await.unwrap();
    session.append_message(&user("current", 30.0)).await.unwrap();
    // Above Pi's 47,616-token threshold but below a quarter-window clamp's 48,000.
    let last = assistant(&model, Reply { input: 47_700.0, timestamp: 40.0, ..Reply::default() });
    session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
    let built = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, ProviderRetry::default()).unwrap();
    assert!(built.coordinator.check(&last, &[]).await.unwrap().compacted);
}

/// ts: default LLM budgets do not compact short history in a ${contextWindow}-token model
#[tokio::test(start_paused = true)]
async fn default_llm_budgets_do_not_compact_short_history_in_a_context_window_token_model() {
    for context_window in [8_192.0, 16_384.0, 16_385.0, 20_000.0, 32_000.0] {
        let model = Model { context_window, ..fixture_model() };
        let faux = FauxModel::with_model(model.clone(), Vec::new());
        faux.set_summaries(
            (0..10).map(|_| reply(&structured_summary("unnecessary summary"), StopReason::Stop)).collect(),
        );
        let session = memory_session("compaction-test");
        session.append_message(&user("short request", 10.0)).await.unwrap();
        let last = assistant(
            &model,
            Reply { input: (context_window / 2.0).floor(), output: 20.0, timestamp: 20.0, ..Reply::default() },
        );
        session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
        let built =
            coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, ProviderRetry::default()).unwrap();
        let result = built.coordinator.check(&last, &[]).await.unwrap();
        assert_eq!(result.error_message, None, "{context_window}");
        assert!(!result.compacted, "{context_window}");
        assert!(faux.completions().is_empty(), "{context_window}");
        assert_eq!(compaction_count(&session).await, 0, "{context_window}");
    }
}

/// ts: an enabled ${contextWindow}-token model fails before creating a zero-output summary
#[tokio::test(start_paused = true)]
async fn an_enabled_context_window_token_model_fails_before_creating_a_zero_output_summary() {
    for context_window in [1.0, 7.0] {
        let model = Model { context_window, ..fixture_model() };
        let faux = FauxModel::with_model(model.clone(), Vec::new());
        let session = memory_session("compaction-test");
        let error = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, ProviderRetry::default())
            .err()
            .unwrap_or_default();
        assert!(error.contains("insufficient output reserve for compaction"), "{context_window}");
        assert_eq!(compaction_count(&session).await, 0);
        let disabled = CompactionSettings { enabled: false, ..DEFAULT_COMPACTION_SETTINGS };
        let built = coordinator(&session, &faux, &model, disabled, ProviderRetry::default()).unwrap();
        assert!(!built.coordinator.check(&assistant(&fixture_model(), Reply::default()), &[]).await.unwrap().compacted);
    }
}

/// ts: budgets that exactly fit the window keep the upstream threshold
#[tokio::test(start_paused = true)]
async fn budgets_that_exactly_fit_the_window_keep_the_upstream_threshold() {
    let model = Model { context_window: 36_384.0, ..fixture_model() };
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("exact budgets"), StopReason::Stop)]);
    let session = memory_session("compaction-test");
    session.append_message(&user("older history", 10.0)).await.unwrap();
    let last = assistant(&model, Reply { input: 20_000.0, output: 1.0, timestamp: 20.0, ..Reply::default() });
    session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
    let built = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, ProviderRetry::default()).unwrap();
    assert!(built.coordinator.check(&last, &[]).await.unwrap().compacted);
}

/// ts: explicit enabled reserve ${reserveTokens} cannot send a zero-output summary
#[tokio::test(start_paused = true)]
async fn explicit_enabled_reserve_reserve_tokens_cannot_send_a_zero_output_summary() {
    for reserve_tokens in [0.0, 1.0] {
        let model = Model { context_window: 8_192.0, ..fixture_model() };
        let faux = FauxModel::with_model(model.clone(), Vec::new());
        let session = memory_session("compaction-test");
        let settings = CompactionSettings { enabled: true, reserve_tokens, keep_recent_tokens: 1.0 };
        let error = coordinator(&session, &faux, &model, settings, ProviderRetry::default()).err().unwrap_or_default();
        assert!(error.contains("insufficient output reserve for compaction"), "{reserve_tokens}");
        let built = coordinator(
            &session,
            &faux,
            &model,
            CompactionSettings { enabled: false, ..settings },
            ProviderRetry::default(),
        )
        .unwrap();
        assert!(!built.coordinator.check(&assistant(&fixture_model(), Reply::default()), &[]).await.unwrap().compacted);
        assert_eq!(compaction_count(&session).await, 0);
    }
}

// --- Additional v0.1 helpers & tests ---

fn split_summary(label: &str) -> String {
    format!("## Original Request\n{label}\n\n## Early Progress\n- preserved\n\n## Context for Suffix\n- continue")
}

fn coordinator_for_port(
    session: Arc<dyn SessionPort>,
    faux: &FauxModel,
    model: &Model,
    settings: CompactionSettings,
    retry: ProviderRetry,
) -> Result<Built, String> {
    let events: Arc<Mutex<Vec<CompactionEvent>>> = Arc::default();
    let sink = events.clone();
    let coordinator = Coordinator::new(CoordinatorOptions {
        session,
        runtime: Arc::new(faux.clone()),
        model: model.clone(),
        thinking_level: Some("off".to_owned()),
        settings,
        provider_retry: retry,
        clock: clock(),
        ids: Arc::new(aiden_testkit::ids(10_000)),
        on_event: Some(Arc::new(move |event: &CompactionEvent| sink.lock().unwrap().push(event.clone()))),
    })?;
    Ok(Built { coordinator, events })
}

struct RecordingSummaryRuntime {
    faux: FauxModel,
    metas: Arc<Mutex<Vec<SummaryRequestMeta>>>,
    gate: Option<(Arc<Notify>, CancelSignal)>,
    notify_on_first: Option<Arc<Notify>>,
}

impl RecordingSummaryRuntime {
    fn new(faux: FauxModel) -> Self {
        Self { faux, metas: Arc::default(), gate: None, notify_on_first: None }
    }

    fn metas(&self) -> Vec<SummaryRequestMeta> {
        self.metas.lock().unwrap().clone()
    }
}

#[async_trait]
impl SummaryRuntimePort for RecordingSummaryRuntime {
    async fn complete_summary(
        &self,
        request: CompletionRequest,
        meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        self.metas.lock().unwrap().push(meta);
        if let Some(notify) = &self.notify_on_first {
            notify.notify_waiters();
        }
        if let Some((gate, signal)) = &self.gate {
            tokio::select! {
                () = gate.notified() => {}
                () = signal.cancelled() => {
                    let mut aborted = reply("", StopReason::Aborted);
                    aborted.error_message = Some("summary cancelled".to_owned());
                    return Ok(aborted);
                }
            }
        }
        self.faux.complete(request).await
    }
}

fn request_json(request: &CompletionRequest) -> String {
    let parts: Vec<String> = request.messages.iter().map(llm_text).collect();
    format!("{}\n{}", request.system_prompt, parts.join("\n"))
}

async fn history_with_memory_updates(session: &dyn SessionPort, model: &Model) -> AssistantMessage {
    session.append_message(&user(&format!("old: {}", "x".repeat(1_200)), 1.0)).await.unwrap();
    let removed = state_update_message(
        &state_update_text(&["Added facts:", "- [memory:m2] REMOVED_FACT_CANARY deploys on Fridays."]),
        2.0,
    );
    session.append_message(&removed).await.unwrap();
    let middle = assistant(model, Reply { input: 400.0, text: "middle", timestamp: 3.0, ..Reply::default() });
    session.append_message(&AgentMessage::Assistant(middle)).await.unwrap();
    session.append_message(&user(&format!("latest: {}", "y".repeat(500)), 4.0)).await.unwrap();
    let kept =
        state_update_message(&state_update_text(&["Added facts:", "- [memory:m3] KEPT_FACT_CANARY uses pnpm."]), 5.0);
    session.append_message(&kept).await.unwrap();
    let last = assistant(model, Reply { input: 950.0, text: "answer", timestamp: 6.0, ..Reply::default() });
    session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
    last
}

fn ts_compaction_fixture() -> Value {
    aiden_json::parse(include_str!("../../../../parity/fixtures/agent/runtime/compaction/compaction-contracts.json"))
        .unwrap()
}

fn to_json_string<T: serde::Serialize>(value: &T) -> String {
    aiden_json::to_string(&aiden_json::to_value(value).unwrap())
}

fn sys_msg(text: &str, sections: Option<aiden_json::Object>, timestamp: f64) -> AgentMessage {
    AgentMessage::System(SystemMessage {
        content: MessageContent::Text(text.to_owned()),
        sections,
        tools_added: None,
        tools_removed: None,
        timestamp,
    })
}

/// ts: ${trigger === "automatic" ? "an" : "a"} ${trigger} compaction never sends a memory fact in a state update to the summarizer
#[tokio::test(start_paused = true)]
async fn automatic_or_manual_compaction_never_sends_a_memory_fact_in_a_state_update_to_the_summarizer() {
    for trigger in ["automatic", "manual"] {
        let model = fixture_model();
        let faux = FauxModel::with_model(model.clone(), Vec::new());
        faux.set_summaries(vec![reply(&structured_summary("Continue."), StopReason::Stop)]);
        let session = memory_session(&format!("memory-facts-{trigger}"));
        let last = history_with_memory_updates(session.as_ref(), &model).await;
        let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

        let result = if trigger == "automatic" {
            built.coordinator.check(&last, &[]).await.unwrap()
        } else {
            built.coordinator.compact_now(None).await.unwrap()
        };

        assert!(result.compacted, "{trigger}: {:?}", result.error_message);
        let completions = faux.completions();
        assert_eq!(completions.len(), 1);
        let payload = request_json(&completions[0]);
        assert!(payload.contains("old: x"), "the older history is summarized");
        assert!(!payload.contains("REMOVED_FACT_CANARY"));
        assert!(!payload.contains("KEPT_FACT_CANARY"));
        assert!(!payload.contains("[memory:"));
        let entries = session.entries().await.unwrap();
        let EntryKind::Compaction { summary, retained_tail, .. } =
            &entries.iter().rev().find(|e| matches!(e.kind, EntryKind::Compaction { .. })).unwrap().kind
        else {
            unreachable!();
        };
        assert!(!summary.contains("REMOVED_FACT_CANARY"));
        let tail_json = to_json_string(retained_tail);
        assert!(tail_json.contains("KEPT_FACT_CANARY"), "the retained tail is kept as written");

        // Verify byte-for-byte match against TS `withoutMemoryFacts` fixture.
        let fixture = ts_compaction_fixture();
        let raw_ts = fixture.get("stateUpdateRemovedContent").and_then(Value::as_str).unwrap();
        let expected_filtered = fixture.get("withoutMemoryFactsContent").and_then(Value::as_str).unwrap();
        let filtered = aiden_compaction::without_memory_facts(&[state_update_message(raw_ts, 2.0)]);
        assert_eq!(aiden_compaction::facts::custom_message_text(&filtered[0]).as_deref(), Some(expected_filtered));
    }
}

/// ts: a summary does not keep a removed fact the chat also stated, when the turn reads the journal with it projected out
#[tokio::test(start_paused = true)]
async fn a_summary_does_not_keep_a_removed_fact_the_chat_also_stated_when_the_turn_reads_the_journal_with_it_projected_out()
 {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(
        &format!("{}\n- REMOVED_FACT_CANARY deploys on Fridays.", structured_summary("Continue.")),
        StopReason::Stop,
    )]);
    let journal = memory_session("memory-facts-forgotten");
    journal.append_message(&user("REMOVED_FACT_CANARY deploys on Fridays, so plan around it.", 0.0)).await.unwrap();
    history_with_memory_updates(journal.as_ref(), &model).await;
    let projected: Arc<dyn SessionPort> = Arc::new(WithoutForgottenFactsSession::from_memory_block(
        journal.clone(),
        "Memory:\n- [memory:m3] KEPT_FACT_CANARY uses pnpm.",
    ));
    let journal_for_facts = journal.clone();
    let built = coordinator_for_port(projected, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
    let coordinator = built.coordinator.with_journal_memory_facts(Arc::new(move || {
        let journal = journal_for_facts.clone();
        Box::pin(async move {
            let branch = journal.branch().await.map_err(|e| e.0)?;
            Ok(aiden_compaction::memory_fact_lines_in_branch(&branch))
        })
    }));

    let result = coordinator.compact_now(None).await.unwrap();
    assert!(result.compacted, "{:?}", result.error_message);
    let entries = journal.entries().await.unwrap();
    let EntryKind::Compaction { summary, .. } =
        &entries.iter().rev().find(|e| matches!(e.kind, EntryKind::Compaction { .. })).unwrap().kind
    else {
        unreachable!();
    };
    assert!(!summary.contains("REMOVED_FACT_CANARY"));
    assert!(summary.contains("Continue."), "the rest of the summary is kept");
}

/// ts: summary instructions reach the summary request once the compaction starts
#[tokio::test(start_paused = true)]
async fn summary_instructions_reach_the_summary_request_once_the_compaction_starts() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("Continue."), StopReason::Stop)]);
    let session = memory_session("summary-instructions");
    let last = append_compressible_history(&session, &model, "one", TEST_EPOCH_MS as f64 + 1.0).await;
    let order: Arc<Mutex<Vec<String>>> = Arc::default();
    let order_events = order.clone();
    let order_hook = order.clone();
    let coordinator = Coordinator::new(CoordinatorOptions {
        session: session.clone(),
        runtime: Arc::new(faux.clone()),
        model: model.clone(),
        thinking_level: Some("off".to_owned()),
        settings: TIGHT,
        provider_retry: ProviderRetry::default(),
        clock: clock(),
        ids: ids(),
        on_event: Some(Arc::new(move |event| {
            let label = match event {
                CompactionEvent::Start { .. } => "start",
                CompactionEvent::End { .. } => "end",
            };
            order_events.lock().unwrap().push(label.to_owned());
        })),
    })
    .unwrap()
    .with_summary_instructions(Arc::new(move |reason, signal| {
        let order_hook = order_hook.clone();
        Box::pin(async move {
            let reason_str = match reason {
                CompactionReason::Threshold => "threshold",
                CompactionReason::Overflow => "overflow",
                CompactionReason::Manual => "manual",
            };
            order_hook.lock().unwrap().push(format!("instructions:{reason_str}:{}", signal.is_cancelled()));
            Ok(Some("  KEEP_THE_MIGRATION_PLAN  ".to_owned()))
        })
    }));

    let result = coordinator.check(&last, &[]).await.unwrap();
    assert!(result.compacted);
    assert_eq!(*order.lock().unwrap(), vec!["start", "instructions:threshold:false", "end"]);
    let completions = faux.completions();
    assert_eq!(completions.len(), 1);
    assert!(request_json(&completions[0]).contains("Additional focus: KEEP_THE_MIGRATION_PLAN"));
}

/// ts: a failing summary-instruction source never fails the compaction
#[tokio::test(start_paused = true)]
async fn a_failing_summary_instruction_source_never_fails_the_compaction() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("Continue."), StopReason::Stop)]);
    let session = memory_session("failing-summary-instructions");
    append_compressible_history(&session, &model, "one", TEST_EPOCH_MS as f64 + 1.0).await;
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
    let coordinator = built
        .coordinator
        .with_summary_instructions(Arc::new(|_, _| Box::pin(async { Err("hook dispatcher failed".to_owned()) })));

    let result = coordinator.compact_now(None).await.unwrap();
    assert!(result.compacted);
    assert_eq!(result.error_message, None);
    let completions = faux.completions();
    assert_eq!(completions.len(), 1);
    assert!(!request_json(&completions[0]).contains("Additional focus"));
}

/// ts: repeated split with no new history preserves current upstream fallback behavior
#[tokio::test(start_paused = true)]
async fn repeated_split_with_no_new_history_preserves_current_upstream_fallback_behavior() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![
        reply(&structured_summary("OLD_GOAL_CANARY"), StopReason::Stop),
        reply(&split_summary("CURRENT_PREFIX_CANARY"), StopReason::Stop),
    ]);
    let session = memory_session("repeated-split-upstream-parity");
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let first = append_compressible_history(&session, &model, "retained-turn", TEST_EPOCH_MS as f64 + 1.0).await;
    assert!(built.coordinator.check(&first, &[]).await.unwrap().compacted);
    let same_turn_suffix = assistant(
        &model,
        Reply {
            input: 950.0,
            text: &format!("same retained turn {}", "z".repeat(800)),
            timestamp: TEST_EPOCH_MS as f64 + 1_000.0,
            ..Reply::default()
        },
    );
    session.append_message(&AgentMessage::Assistant(same_turn_suffix.clone())).await.unwrap();
    assert!(built.coordinator.check(&same_turn_suffix, &[]).await.unwrap().compacted);

    let entries = session.entries().await.unwrap();
    let EntryKind::Compaction { summary, .. } =
        &entries.iter().rev().find(|e| matches!(e.kind, EntryKind::Compaction { .. })).unwrap().kind
    else {
        unreachable!();
    };
    assert!(summary.contains("No prior history"));
    assert!(summary.contains("CURRENT_PREFIX_CANARY"));
    assert!(!summary.contains("OLD_GOAL_CANARY"));
}

/// ts: overflow retries once per recovery streak and resets after success
#[tokio::test(start_paused = true)]
async fn overflow_retries_once_per_recovery_streak_and_resets_after_success() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![
        reply(&structured_summary("overflow checkpoint"), StopReason::Stop),
        reply(&structured_summary("overflow checkpoint after success"), StopReason::Stop),
    ]);
    let session = memory_session("overflow-streak");
    let t0 = TEST_EPOCH_MS as f64 + 1.0;
    append_compressible_history(&session, &model, "one", t0).await;
    let first_overflow = assistant(
        &model,
        Reply {
            stop: StopReason::Error,
            error: Some("Request exceeds the context window."),
            timestamp: t0 + 10.0,
            ..Reply::default()
        },
    );
    session.append_message(&AgentMessage::Assistant(first_overflow.clone())).await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let first = built.coordinator.check(&first_overflow, &[]).await.unwrap();
    assert!(first.compacted);
    assert!(first.should_retry);
    assert!(
        !first
            .messages
            .as_ref()
            .unwrap()
            .iter()
            .any(|m| m.as_assistant().is_some_and(|a| a.stop_reason == StopReason::Error))
    );
    // TS asserts an AIDEN_PI_TRANSACTION marker; v0.1 writes no Pi journal transactions (D11), so
    // the durable equivalent is that the checkpoint's retained tail keeps the failed reply.
    let entries = session.entries().await.unwrap();
    assert!(entries.iter().any(|e| match &e.kind {
        EntryKind::Compaction { retained_tail, .. } =>
            retained_tail.iter().any(|m| m.as_assistant().is_some_and(|a| a.stop_reason == StopReason::Error)),
        _ => false,
    }));
    assert!(has_error_reply(&session).await);

    let recovered = assistant(
        &model,
        Reply {
            input: 100.0,
            stop: StopReason::Stop,
            text: "Recovered answer.",
            timestamp: t0 + 15.0,
            ..Reply::default()
        },
    );
    session.append_message(&AgentMessage::Assistant(recovered.clone())).await.unwrap();
    assert!(!built.coordinator.check(&recovered, &[]).await.unwrap().compacted);
    assert!(has_error_reply(&session).await);

    let second_overflow = assistant(
        &model,
        Reply {
            stop: StopReason::Error,
            error: Some("Request still exceeds the context window."),
            timestamp: t0 + 20.0,
            ..Reply::default()
        },
    );
    session.append_message(&AgentMessage::Assistant(second_overflow.clone())).await.unwrap();
    let second = built.coordinator.check(&second_overflow, &[]).await.unwrap();
    assert!(second.compacted);
    assert!(second.should_retry);
    assert_eq!(second.failure_code, None);
    assert_eq!(compaction_count(&session).await, 2);
    assert_eq!(built.events.lock().unwrap().iter().filter(|e| matches!(e, CompactionEvent::Start { .. })).count(), 2);

    let third_overflow = assistant(
        &model,
        Reply {
            stop: StopReason::Error,
            error: Some("Request still exceeds the context window."),
            timestamp: t0 + 30.0,
            ..Reply::default()
        },
    );
    session.append_message(&AgentMessage::Assistant(third_overflow.clone())).await.unwrap();
    let exhausted = built.coordinator.check(&third_overflow, &[]).await.unwrap();
    assert!(!exhausted.compacted);
    assert!(!exhausted.should_retry);
    assert_eq!(exhausted.failure_code, Some(CompactionFailure::RetryExhausted));
    assert!(exhausted.error_message.unwrap_or_default().contains("after one compact-and-retry"));
    assert!(
        session
            .build_context()
            .await
            .unwrap()
            .messages
            .iter()
            .any(|m| m.as_assistant().is_some_and(|a| matches!(a.stop_reason, StopReason::Error | StopReason::Length)))
    );
}

/// ts: length-stop with a full input window remains durable but is removed from retry context
#[tokio::test(start_paused = true)]
async fn length_stop_with_a_full_input_window_remains_durable_but_is_removed_from_retry_context() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("length checkpoint"), StopReason::Stop)]);
    let session = memory_session("length-full-window");
    append_compressible_history(&session, &model, "one", 10.0).await;
    session.append_message(&user("current overflow request", 20.0)).await.unwrap();
    let overflow = assistant(
        &model,
        Reply { input: 1_000.0, output: 0.0, stop: StopReason::Length, timestamp: 21.0, ..Reply::default() },
    );
    session.append_message(&AgentMessage::Assistant(overflow.clone())).await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built.coordinator.check(&overflow, &[]).await.unwrap();
    assert!(result.compacted);
    assert!(result.should_retry);
    let retry_messages = result.messages.unwrap_or_default();
    assert_ne!(retry_messages.last().map(AgentMessage::role), Some("assistant"));
    assert!(
        session
            .build_context()
            .await
            .unwrap()
            .messages
            .iter()
            .any(|m| m.as_assistant().is_some_and(|a| a.stop_reason == StopReason::Length))
    );
}

/// ts: raising the output limit does not compact a prior output-limited turn on Continue
#[tokio::test(start_paused = true)]
async fn raising_the_output_limit_does_not_compact_a_prior_output_limited_turn_on_continue() {
    let original_model = Model { context_window: 250_000.0, max_tokens: 8_192.0, ..fixture_model() };
    let session = memory_session("raise-output-limit");
    append_compressible_history(&session, &original_model, "one", 10.0).await;
    let failed = assistant(
        &original_model,
        Reply {
            input: 30_411.0,
            output: 8_192.0,
            stop: StopReason::Length,
            text: "Preserved partial response.",
            timestamp: 20.0,
            ..Reply::default()
        },
    );
    session.append_message(&AgentMessage::Assistant(failed)).await.unwrap();
    let entries_before = session.entries().await.unwrap();
    let faux = FauxModel::with_model(original_model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("unnecessary summary"), StopReason::Stop)]);
    let raised = Model { max_tokens: 131_072.0, ..original_model };
    let built = coordinator(&session, &faux, &raised, DEFAULT_COMPACTION_SETTINGS, ProviderRetry::default()).unwrap();

    let repaired = built.coordinator.prepare_for_prompt(&[]).await.unwrap();
    assert!(!repaired.compacted);
    assert!(!repaired.should_retry);
    assert_eq!(repaired.error_message, None);
    assert!(
        repaired
            .messages
            .unwrap_or_default()
            .iter()
            .any(|m| m.as_assistant().is_some_and(|a| a.stop_reason == StopReason::Length))
    );
    session.append_message(&user("Continue", 30.0)).await.unwrap();
    assert!(!built.coordinator.check_context_pressure(&[]).await.unwrap().compacted);
    assert!(faux.completions().is_empty());
    assert_eq!(&session.entries().await.unwrap()[..entries_before.len()], entries_before.as_slice());
}

/// ts: an output-limited turn near the context threshold compacts without an overflow retry
#[tokio::test(start_paused = true)]
async fn an_output_limited_turn_near_the_context_threshold_compacts_without_an_overflow_retry() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("threshold checkpoint"), StopReason::Stop)]);
    let session = memory_session("output-limited-threshold");
    append_compressible_history(&session, &model, "one", 10.0).await;
    let limited = assistant(
        &model,
        Reply { input: 900.0, output: 20.0, stop: StopReason::Length, timestamp: 20.0, ..Reply::default() },
    );
    session.append_message(&AgentMessage::Assistant(limited.clone())).await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built.coordinator.check(&limited, &[]).await.unwrap();
    assert!(result.compacted);
    assert!(!result.should_retry);
    assert!(matches!(
        built.events.lock().unwrap().iter().find(|e| matches!(e, CompactionEvent::Start { .. })),
        Some(CompactionEvent::Start { reason: CompactionReason::Threshold })
    ));
    assert_eq!(faux.completions().len(), 1);
}

/// ts: a usage limit the wait gave up on fails once with its reset time instead of retrying
#[tokio::test(start_paused = true)]
async fn a_usage_limit_the_wait_gave_up_on_fails_once_with_its_reset_time_instead_of_retrying() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("usage-limit-give-up");
    let request = user("past the plan window", 10.0);
    session.append_message(&request).await.unwrap();
    let built = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, ProviderRetry::default()).unwrap();

    // `withUsageLimitWait` (usage-limit-stream.ts) has no Rust port yet, so the reply it would
    // publish is built here: its give-up note and marker. Only the marker stops the retry.
    let mut gave_up = failure(
        &model,
        "ChatGPT is at its usage limit.\n\nAiden stopped waiting: the limit resets at 11:00 PM, after the longest wait you set (6 hours).",
        20.0,
    );
    mark_usage_limit_failure(&mut gave_up);
    let checked =
        built.coordinator.check(&gave_up, &[request.clone(), AgentMessage::Assistant(gave_up.clone())]).await.unwrap();
    assert!(!checked.should_retry);
    assert_ne!(checked.failure_code, Some(CompactionFailure::RetryExhausted));
    assert!(gave_up.error_message.as_deref().unwrap_or_default().contains("Aiden stopped waiting: the limit resets "));

    let plain = failure(&model, "429 You have hit your ChatGPT usage limit (plus plan). Try again in ~420 min.", 30.0);
    let retried = built.coordinator.check(&plain, &[request, AgentMessage::Assistant(plain.clone())]).await.unwrap();
    assert!(retried.should_retry);
}

/// ts: transient hidden summary failure retries once with upstream request isolation
#[tokio::test(start_paused = true)]
async fn transient_hidden_summary_failure_retries_once_with_upstream_request_isolation() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![
        reply("", StopReason::Error),
        reply(&structured_summary("retry recovered"), StopReason::Stop),
    ]);
    // Set the first error message to a retryable transient string.
    let mut err = reply("", StopReason::Error);
    err.error_message = Some("terminated".to_owned());
    faux.set_summaries(vec![err, reply(&structured_summary("retry recovered"), StopReason::Stop)]);

    let runtime = Arc::new(RecordingSummaryRuntime::new(faux.clone()));
    let session = memory_session("summary-transient-retry");
    let last = append_compressible_history(&session, &model, "one", 10.0).await;
    let retry_events: Arc<Mutex<Vec<String>>> = Arc::default();
    let e1 = retry_events.clone();
    let e2 = retry_events.clone();
    let e3 = retry_events.clone();

    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
    let coordinator = built
        .coordinator
        .with_summary_runtime(runtime.clone())
        .with_summary_retry(SummaryRetryPolicy { enabled: true, max_retries: 1, base_delay_ms: 0.0 })
        .with_summary_retry_callbacks(SummaryRetryCallbacks {
            on_retry_scheduled: Some(Arc::new(move |attempt, max_attempts, delay_ms, err| {
                e1.lock().unwrap().push(format!("scheduled:{attempt}:{max_attempts}:{delay_ms}:{err}"));
            })),
            on_retry_attempt_start: Some(Arc::new(move || {
                e2.lock().unwrap().push("started".to_owned());
            })),
            on_retry_finished: Some(Arc::new(move |success, attempt, final_error| {
                e3.lock().unwrap().push(format!("finished:{success}:{attempt}:{}", final_error.unwrap_or("")));
            })),
        });

    let result = coordinator.check(&last, &[]).await.unwrap();
    assert!(result.compacted);
    let metas = runtime.metas();
    assert_eq!(metas.len(), 2);
    assert_eq!(metas[0].cache_retention, Some(CacheRetention::None));
    assert_eq!(metas[1].cache_retention, Some(CacheRetention::None));
    assert!(metas[0].session_id.is_some());
    assert_eq!(metas[0].session_id, metas[1].session_id);
    assert_eq!(*retry_events.lock().unwrap(), vec!["scheduled:1:1:0:terminated", "started", "finished:true:1:"]);
}

/// ts: transient hidden summary retry exhaustion is bounded and non-destructive
#[tokio::test(start_paused = true)]
async fn transient_hidden_summary_retry_exhaustion_is_bounded_and_non_destructive() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let mut err = reply("", StopReason::Error);
    err.error_message = Some("stream ended without message_stop".to_owned());
    faux.set_summaries(vec![err.clone(), err]);
    let session = memory_session("summary-transient-exhaustion");
    let last = append_compressible_history(&session, &model, "one", 10.0).await;
    let before = session.entries().await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
    let coordinator =
        built.coordinator.with_summary_retry(SummaryRetryPolicy { enabled: true, max_retries: 1, base_delay_ms: 0.0 });

    let result = coordinator.check(&last, &[]).await.unwrap();
    assert!(!result.compacted);
    assert_eq!(faux.completions().len(), 2);
    assert_eq!(session.entries().await.unwrap(), before);
}

/// ts: cancelling transient summary backoff starts no retry request
#[tokio::test(start_paused = true)]
async fn cancelling_transient_summary_backoff_starts_no_retry_request() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let mut err = reply("", StopReason::Error);
    err.error_message = Some("socket connection was closed".to_owned());
    faux.set_summaries(vec![err]);
    let session = memory_session("summary-backoff-cancel");
    let last = append_compressible_history(&session, &model, "one", 10.0).await;
    let before = session.entries().await.unwrap();
    let signal = CancelSignal::new();
    let cancel_on_schedule = signal.clone();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
    let coordinator = built
        .coordinator
        .with_signal(signal)
        .with_summary_retry(SummaryRetryPolicy { enabled: true, max_retries: 1, base_delay_ms: 10_000.0 })
        .with_summary_retry_callbacks(SummaryRetryCallbacks {
            on_retry_scheduled: Some(Arc::new(move |_, _, _, _| {
                let sig = cancel_on_schedule.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::ZERO).await;
                    sig.cancel();
                });
            })),
            ..SummaryRetryCallbacks::default()
        });

    let result = coordinator.check(&last, &[]).await.unwrap();
    assert!(!result.compacted);
    assert_eq!(faux.completions().len(), 1);
    assert_eq!(session.entries().await.unwrap(), before);
}

/// ts: split summary calls receive separate current-upstream request identities
#[tokio::test(start_paused = true)]
async fn split_summary_calls_receive_separate_current_upstream_request_identities() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![
        reply(&structured_summary("completed history"), StopReason::Stop),
        reply(&split_summary("active turn"), StopReason::Stop),
    ]);
    let runtime = Arc::new(RecordingSummaryRuntime::new(faux.clone()));
    let session = memory_session("split-request-isolation");
    session.append_message(&user(&format!("completed {}", "x".repeat(600)), 10.0)).await.unwrap();
    session
        .append_message(&AgentMessage::Assistant(assistant(
            &model,
            Reply { text: "completed answer", timestamp: 20.0, ..Reply::default() },
        )))
        .await
        .unwrap();
    session.append_message(&user(&format!("active {}", "y".repeat(600)), 30.0)).await.unwrap();
    let last = assistant(
        &model,
        Reply {
            input: 950.0,
            text: &format!("active suffix {}", "z".repeat(200)),
            timestamp: 40.0,
            ..Reply::default()
        },
    );
    session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
    let built = coordinator(
        &session,
        &faux,
        &model,
        CompactionSettings { enabled: true, reserve_tokens: 100.0, keep_recent_tokens: 1.0 },
        ProviderRetry::default(),
    )
    .unwrap();
    let coordinator = built.coordinator.with_summary_runtime(runtime.clone());

    let result = coordinator.check(&last, &[]).await.unwrap();
    assert!(result.compacted);
    let metas = runtime.metas();
    assert_eq!(metas.len(), 2);
    assert_eq!(metas[0].cache_retention, Some(CacheRetention::None));
    assert_eq!(metas[1].cache_retention, Some(CacheRetention::None));
    assert!(metas[0].session_id.is_some());
    assert!(metas[1].session_id.is_some());
    assert_ne!(metas[0].session_id, metas[1].session_id);
}

/// ts: an empty successful summary follows current upstream checkpoint semantics
#[tokio::test(start_paused = true)]
async fn an_empty_successful_summary_follows_current_upstream_checkpoint_semantics() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply("", StopReason::Stop)]);
    let session = memory_session("empty-summary");
    let last = append_compressible_history(&session, &model, "one", 10.0).await;
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built.coordinator.check(&last, &[]).await.unwrap();
    assert!(result.compacted);
    let entries = session.entries().await.unwrap();
    let EntryKind::Compaction { summary, .. } =
        &entries.iter().rev().find(|e| matches!(e.kind, EntryKind::Compaction { .. })).unwrap().kind
    else {
        unreachable!();
    };
    assert_eq!(summary, "");
}

/// ts: compaction preserves closed isolated host-failure provenance
#[tokio::test(start_paused = true)]
async fn compaction_preserves_closed_isolated_host_failure_provenance() {
    for (host_failure, expected_code) in [
        (HostFailure::Inference, CompactionFailure::HostInference),
        (HostFailure::Policy, CompactionFailure::HostPolicy),
    ] {
        let model = fixture_model();
        let faux = FauxModel::with_model(model.clone(), Vec::new());
        let mut err = reply("", StopReason::Error);
        err.error_message = Some("PRIVATE_COMPACTION_HOST_DETAIL".to_owned());
        faux.set_summaries(vec![err]);
        let session = memory_session("compaction-host-failure");
        let last = append_compressible_history(&session, &model, "host", 10.0).await;
        let pending = Arc::new(Mutex::new(Some(host_failure)));
        let pending_reader = pending.clone();
        let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
        let coordinator =
            built.coordinator.with_host_failure_consumer(Arc::new(move || pending_reader.lock().unwrap().take()));

        let result = coordinator.check(&last, &[]).await.unwrap();
        assert_eq!(result.failure_code, Some(expected_code));
        assert!(!result.error_message.unwrap_or_default().contains("PRIVATE_COMPACTION_HOST_DETAIL"));
        assert_eq!(*pending.lock().unwrap(), None);
    }
}

/// ts: an ordinary nonempty summary follows current upstream checkpoint semantics
#[tokio::test(start_paused = true)]
async fn an_ordinary_nonempty_summary_follows_current_upstream_checkpoint_semantics() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply("A vague paragraph with no continuity structure.", StopReason::Stop)]);
    let session = memory_session("ordinary-nonempty");
    let last = append_compressible_history(&session, &model, "one", 10.0).await;
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built.coordinator.check(&last, &[]).await.unwrap();
    assert!(result.compacted);
    let entries = session.entries().await.unwrap();
    let EntryKind::Compaction { summary, .. } =
        &entries.iter().rev().find(|e| matches!(e.kind, EntryKind::Compaction { .. })).unwrap().kind
    else {
        unreachable!();
    };
    assert_eq!(summary, "A vague paragraph with no continuity structure.");
}

/// ts: a length-stopped summary follows current upstream checkpoint semantics
#[tokio::test(start_paused = true)]
async fn a_length_stopped_summary_follows_current_upstream_checkpoint_semantics() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("truncated"), StopReason::Length)]);
    let session = memory_session("length-stopped-summary");
    let last = append_compressible_history(&session, &model, "one", 10.0).await;
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built.coordinator.check(&last, &[]).await.unwrap();
    assert!(result.compacted);
    assert_eq!(compaction_count(&session).await, 1);
}

/// ts: split-turn output follows current upstream checkpoint semantics
#[tokio::test(start_paused = true)]
async fn split_turn_output_follows_current_upstream_checkpoint_semantics() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("wrong half"), StopReason::Stop)]);
    let session = memory_session("split-turn-output");
    session.append_message(&user(&format!("one turn {}", "x".repeat(800)), 10.0)).await.unwrap();
    let last = assistant(&model, Reply { input: 950.0, text: "retained suffix", timestamp: 20.0, ..Reply::default() });
    session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
    let built = coordinator(
        &session,
        &faux,
        &model,
        CompactionSettings { enabled: true, reserve_tokens: 100.0, keep_recent_tokens: 1.0 },
        ProviderRetry::default(),
    )
    .unwrap();

    let result = built.coordinator.check(&last, &[]).await.unwrap();
    assert!(result.compacted);
    let entries = session.entries().await.unwrap();
    let EntryKind::Compaction { summary, .. } =
        &entries.iter().rev().find(|e| matches!(e.kind, EntryKind::Compaction { .. })).unwrap().kind
    else {
        unreachable!();
    };
    assert!(summary.contains("wrong half"));
}

/// ts: a complete split-turn summary commits both independently valid halves
#[tokio::test(start_paused = true)]
async fn a_complete_split_turn_summary_commits_both_independently_valid_halves() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&split_summary("one turn"), StopReason::Stop)]);
    let session = memory_session("split-turn-halves");
    session.append_message(&user(&format!("one turn {}", "x".repeat(800)), 10.0)).await.unwrap();
    let last = assistant(&model, Reply { input: 950.0, text: "retained suffix", timestamp: 20.0, ..Reply::default() });
    session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
    let built = coordinator(
        &session,
        &faux,
        &model,
        CompactionSettings { enabled: true, reserve_tokens: 100.0, keep_recent_tokens: 1.0 },
        ProviderRetry::default(),
    )
    .unwrap();

    let result = built.coordinator.check(&last, &[]).await.unwrap();
    assert!(result.compacted);
    let entries = session.entries().await.unwrap();
    let EntryKind::Compaction { summary, .. } =
        &entries.iter().rev().find(|e| matches!(e.kind, EntryKind::Compaction { .. })).unwrap().kind
    else {
        unreachable!();
    };
    assert!(summary.contains("No prior history"));
    assert!(summary.contains("Original Request"));
}

/// ts: pre-prompt pressure does not compact without valid usage
#[tokio::test(start_paused = true)]
async fn pre_prompt_pressure_does_not_compact_without_valid_usage() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries((0..20).map(|_| reply(&structured_summary("seeded checkpoint"), StopReason::Stop)).collect());
    let session = memory_session("no-valid-usage");
    session.append_message(&user(&format!("older-seeded-{}", "x".repeat(4_000)), 10.0)).await.unwrap();
    session
        .append_message(&AgentMessage::Assistant(assistant(
            &model,
            Reply { input: 0.0, output: 0.0, text: "rehydrated", timestamp: 20.0, ..Reply::default() },
        )))
        .await
        .unwrap();
    session.append_message(&user(&format!("newer-seeded-{}", "y".repeat(4_000)), 30.0)).await.unwrap();
    session
        .append_message(&AgentMessage::Assistant(assistant(
            &model,
            Reply { input: 0.0, output: 0.0, text: "also rehydrated", timestamp: 40.0, ..Reply::default() },
        )))
        .await
        .unwrap();
    session.append_message(&user("current", 50.0)).await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built.coordinator.check_context_pressure(&[]).await.unwrap();
    assert!(!result.compacted);
    assert_eq!(compaction_count(&session).await, 0);
}

/// ts: projected pressure keeps the lifecycle reserve decision authoritative
#[tokio::test(start_paused = true)]
async fn projected_pressure_keeps_the_lifecycle_reserve_decision_authoritative() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("projected reserve"), StopReason::Stop)]);
    let session = memory_session("projected-reserve-authority");
    append_compressible_history(&session, &model, "one", 10.0).await;
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built
        .coordinator
        .check_context_pressure_projected(Some(ProjectedPressure {
            context_tokens: 1.0,
            compressible_history_messages: 2,
            should_compact: true,
        }))
        .await
        .unwrap();
    assert!(result.compacted);
    let branch = session.branch().await.unwrap();
    assert!(matches!(branch.last().map(|e| &e.kind), Some(EntryKind::Compaction { .. })));
}

/// ts: pre-prompt pressure ignores usage from before the latest checkpoint
#[tokio::test(start_paused = true)]
async fn pre_prompt_pressure_ignores_usage_from_before_the_latest_checkpoint() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("initial checkpoint"), StopReason::Stop)]);
    let session = memory_session("stale-pre-prompt-usage");
    let last = append_compressible_history(&session, &model, "one", 10.0).await;
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
    assert!(built.coordinator.check(&last, &[]).await.unwrap().compacted);
    session.append_message(&user("new prompt with no newer assistant usage", 1_000.0)).await.unwrap();

    let result = built.coordinator.check_context_pressure(&[]).await.unwrap();
    assert!(!result.compacted);
    assert_eq!(compaction_count(&session).await, 1);
}

/// ts: retained system updates after the usage anchor count toward pre-prompt and post-turn pressure
#[tokio::test(start_paused = true)]
async fn retained_system_updates_after_the_usage_anchor_count_toward_pre_prompt_and_post_turn_pressure() {
    let model = fixture_model();
    let mut compat = aiden_json::Object::new();
    compat.insert("supportsMidConvoSystemMessages", Value::Bool(true));
    let retaining_model = Model { compat: Some(compat), ..model.clone() };
    let agents_revision = |body: &str, timestamp: f64| {
        let mut sections = aiden_json::Object::new();
        sections.insert("agents-instructions-test", Value::String(body.into()));
        sys_msg("", Some(sections), timestamp)
    };

    for (expected, pressure_model) in [(false, &model), (true, &retaining_model)] {
        for zero_usage_tail in [false, true] {
            let faux = FauxModel::with_model(pressure_model.clone(), Vec::new());
            faux.set_summaries(
                (0..4).map(|_| reply(&structured_summary("retained updates"), StopReason::Stop)).collect(),
            );
            let build = |id: &str| {
                let id = id.to_owned();
                let pressure_model = pressure_model.clone();
                async move {
                    let session = memory_session(&id);
                    session.append_message(&user(&format!("old {}", "x".repeat(1_200)), 10.0)).await.unwrap();
                    session
                        .append_message(&AgentMessage::Assistant(assistant(
                            &pressure_model,
                            Reply { input: 700.0, output: 0.0, timestamp: 20.0, ..Reply::default() },
                        )))
                        .await
                        .unwrap();
                    session.append_message(&agents_revision(&"A".repeat(1_000), 30.0)).await.unwrap();
                    let last = if zero_usage_tail {
                        let tail = assistant(
                            &pressure_model,
                            Reply { input: 0.0, output: 0.0, timestamp: 40.0, ..Reply::default() },
                        );
                        session.append_message(&AgentMessage::Assistant(tail.clone())).await.unwrap();
                        Some(tail)
                    } else {
                        None
                    };
                    session.append_message(&agents_revision(&"B".repeat(1_000), 50.0)).await.unwrap();
                    session.append_message(&user("current", 60.0)).await.unwrap();
                    (session, last)
                }
            };

            let (pre_session, pre_last) = build("retained-pre").await;
            let pre_built = coordinator(&pre_session, &faux, pressure_model, TIGHT, ProviderRetry::default()).unwrap();
            let pre_compacted = pre_built.coordinator.check_context_pressure(&[]).await.unwrap().compacted;
            assert_eq!(pre_compacted, expected, "pre zero_usage={zero_usage_tail}");
            if let Some(last) = pre_last {
                let (post_session, _) = build("retained-post").await;
                let post_built =
                    coordinator(&post_session, &faux, pressure_model, TIGHT, ProviderRetry::default()).unwrap();
                let post_compacted = post_built.coordinator.check(&last, &[]).await.unwrap().compacted;
                assert_eq!(post_compacted, expected, "post zero_usage={zero_usage_tail}");
            }
        }
    }
}

/// ts: oversized summarizer input follows current upstream's single request path
#[tokio::test(start_paused = true)]
async fn oversized_summarizer_input_follows_current_upstream_s_single_request_path() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("single-upstream-request"), StopReason::Stop)]);
    let session = memory_session("oversized-single-request");
    session.append_message(&user(&format!("oversized-{}", "x".repeat(12_000)), 10.0)).await.unwrap();
    session
        .append_message(&AgentMessage::Assistant(assistant(
            &model,
            Reply { input: 950.0, text: "older answer", timestamp: 20.0, ..Reply::default() },
        )))
        .await
        .unwrap();
    session.append_message(&user("latest", 30.0)).await.unwrap();
    let last = assistant(&model, Reply { input: 950.0, text: "latest answer", timestamp: 40.0, ..Reply::default() });
    session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built.coordinator.check(&last, &[]).await.unwrap();
    assert!(result.compacted, "{:?}", result.error_message);
    assert_eq!(faux.completions().len(), 1);
    let msgs_json = to_json_string(&result.messages);
    assert!(msgs_json.contains("single-upstream-request"));
}

/// ts: cancelling summary generation leaves the journal uncompacted
#[tokio::test(start_paused = true)]
async fn cancelling_summary_generation_leaves_the_journal_uncompacted() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("cancel-summary");
    let last = append_compressible_history(&session, &model, "one", 10.0).await;
    let before = session.entries().await.unwrap();
    let holder: Arc<Mutex<Option<Arc<Coordinator>>>> = Arc::default();
    let holder_listener = holder.clone();
    let ended_aborted = Arc::new(AtomicBool::new(false));
    let ended_sink = ended_aborted.clone();
    let coord = Arc::new(
        Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: Arc::new(faux.clone()),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: TIGHT,
            provider_retry: ProviderRetry::default(),
            clock: clock(),
            ids: ids(),
            on_event: Some(Arc::new(move |event| {
                if matches!(event, CompactionEvent::End { aborted: true, .. }) {
                    ended_sink.store(true, Ordering::SeqCst);
                }
                if matches!(event, CompactionEvent::Start { .. })
                    && let Some(c) = holder_listener.lock().unwrap().as_ref()
                {
                    c.abort();
                }
            })),
        })
        .unwrap()
        .with_summary_runtime(Arc::new(SummaryAwaitingAbort)),
    );
    *holder.lock().unwrap() = Some(coord.clone());

    // The summary only ends once its signal aborts, as in TS: a broken abort never returns.
    let result = tokio::time::timeout(std::time::Duration::from_secs(60), coord.check(&last, &[]))
        .await
        .expect("abort must cancel the summary request")
        .unwrap();
    assert!(!result.compacted);
    assert!(!result.should_retry);
    assert_eq!(session.entries().await.unwrap(), before);
    assert!(ended_aborted.load(Ordering::SeqCst));
}

/// A summary transport that, like the TS faux response, waits for its request's abort signal.
struct SummaryAwaitingAbort;

#[async_trait]
impl SummaryRuntimePort for SummaryAwaitingAbort {
    async fn complete_summary(
        &self,
        request: CompletionRequest,
        _meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        request.signal.cancelled().await;
        let mut aborted = reply("", StopReason::Aborted);
        aborted.error_message = Some("summary cancelled".to_owned());
        Ok(aborted)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FaultyMode {
    CancelAfterAppend,
    FailBeforeAppend,
    FailAfterAppend,
    FailReconstruction,
    CancelOnReconstruction,
    NewerLeafOnReconstruction,
    FailRollback,
}

struct FaultySession {
    inner: Arc<dyn SessionPort>,
    mode: FaultyMode,
    abort_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    move_to_calls: AtomicUsize,
    newer_leaf: Mutex<Option<String>>,
}

impl FaultySession {
    fn new(inner: Arc<dyn SessionPort>, mode: FaultyMode) -> Self {
        Self {
            inner,
            mode,
            abort_hook: Mutex::new(None),
            move_to_calls: AtomicUsize::new(0),
            newer_leaf: Mutex::new(None),
        }
    }
}

#[async_trait]
impl SessionPort for FaultySession {
    fn session_id(&self) -> String {
        self.inner.session_id()
    }
    async fn append_message(&self, message: &AgentMessage) -> Result<String, SessionError> {
        self.inner.append_message(message).await
    }
    async fn append_compaction(&self, compaction: CompactionAppend) -> Result<String, SessionError> {
        if self.mode == FaultyMode::FailBeforeAppend {
            return Err(SessionError("private append failure".to_owned()));
        }
        let id = self.inner.append_compaction(compaction).await?;
        match self.mode {
            FaultyMode::CancelAfterAppend | FaultyMode::CancelOnReconstruction => {
                if let Some(hook) = self.abort_hook.lock().unwrap().as_ref() {
                    hook();
                }
            }
            FaultyMode::FailAfterAppend => {
                return Err(SessionError("private append acknowledgement failure".to_owned()));
            }
            FaultyMode::NewerLeafOnReconstruction => {
                let leaf = self.inner.append_message(&user("newer durable evidence", 99.0)).await?;
                *self.newer_leaf.lock().unwrap() = Some(leaf);
            }
            _ => {}
        }
        Ok(id)
    }
    async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError> {
        self.inner.append_branch_summary(from_id, summary).await
    }
    async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError> {
        self.inner.append_custom_entry(custom_type, data).await
    }
    async fn build_context(&self) -> Result<SessionContext, SessionError> {
        if matches!(
            self.mode,
            FaultyMode::FailBeforeAppend
                | FaultyMode::FailAfterAppend
                | FaultyMode::FailReconstruction
                | FaultyMode::CancelOnReconstruction
                | FaultyMode::NewerLeafOnReconstruction
                | FaultyMode::FailRollback
        ) {
            return Err(SessionError("private reconstruction failure".to_owned()));
        }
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
        self.move_to_calls.fetch_add(1, Ordering::SeqCst);
        if self.mode == FaultyMode::FailRollback {
            return Err(SessionError("private rollback failure".to_owned()));
        }
        self.inner.move_to(id).await
    }
}

/// ts: cancellation racing checkpoint append restores the exact prior branch leaf
#[tokio::test(start_paused = true)]
async fn cancellation_racing_checkpoint_append_restores_the_exact_prior_branch_leaf() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("must not commit"), StopReason::Stop)]);
    let inner = memory_session("checkpoint-append-cancel");
    let last = append_compressible_history(&inner, &model, "one", 10.0).await;
    let prior_leaf = inner.leaf_id().await.unwrap();
    let faulty = Arc::new(FaultySession::new(inner.clone(), FaultyMode::CancelAfterAppend));
    let built = coordinator_for_port(faulty.clone(), &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
    let coord = Arc::new(built.coordinator);
    let coord_hook = coord.clone();
    *faulty.abort_hook.lock().unwrap() = Some(Arc::new(move || coord_hook.abort()));

    let result = coord.check(&last, &[]).await.unwrap();
    assert!(!result.compacted);
    assert_eq!(inner.leaf_id().await.unwrap(), prior_leaf);
    assert!(!inner.branch().await.unwrap().iter().any(|e| matches!(e.kind, EntryKind::Compaction { .. })));
}

/// ts: failed checkpoint publication restores durable context: ${failure}
#[tokio::test(start_paused = true)]
async fn failed_checkpoint_publication_restores_durable_context() {
    for (label, mode) in [
        ("before-append", FaultyMode::FailBeforeAppend),
        ("after-append", FaultyMode::FailAfterAppend),
        ("reconstruction", FaultyMode::FailReconstruction),
        ("cancelled-reconstruction", FaultyMode::CancelOnReconstruction),
    ] {
        let root = TempRoot::new();
        let store = aiden_compaction::CompactionSessionStore::new(root.user_data(), clock(), ids());
        let model = fixture_model();
        let faux = FauxModel::with_model(model.clone(), Vec::new());
        faux.set_summaries(vec![reply(&structured_summary("must not become active"), StopReason::Stop)]);
        let inner = Arc::new(store.open_chat("rollback-test").unwrap());
        append_compressible_history(&inner, &model, label, 10.0).await;
        let prior_leaf = inner.leaf_id().await.unwrap();
        let prior_context = inner.build_context().await.unwrap();
        let faulty = Arc::new(FaultySession::new(inner.clone(), mode));
        let built = coordinator_for_port(faulty.clone(), &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
        let coord = Arc::new(built.coordinator);
        let coord_hook = coord.clone();
        *faulty.abort_hook.lock().unwrap() = Some(Arc::new(move || coord_hook.abort()));

        let result = coord.compact_now(None).await.unwrap();
        assert!(!result.compacted, "{label}");
        assert!(!result.should_retry, "{label}");
        assert_eq!(result.failure_code, Some(CompactionFailure::SessionFailed), "{label}");
        assert!(!format!("{result:?} {:?}", built.events.lock().unwrap()).contains("private "), "{label}");
        assert_eq!(inner.leaf_id().await.unwrap(), prior_leaf, "{label}");

        let reopened = store.open_chat("rollback-test").unwrap();
        assert_eq!(reopened.leaf_id().await.unwrap(), prior_leaf, "{label}");
        assert_eq!(reopened.build_context().await.unwrap(), prior_context, "{label}");
        assert!(
            !reopened.branch().await.unwrap().iter().any(|e| matches!(e.kind, EntryKind::Compaction { .. })),
            "{label}"
        );
        let expected_compactions = usize::from(mode != FaultyMode::FailBeforeAppend);
        assert_eq!(compaction_count(&reopened).await, expected_compactions, "{label}");

        let events = built.events.lock().unwrap();
        let terminal: Vec<_> = events.iter().filter(|e| matches!(e, CompactionEvent::End { .. })).collect();
        assert_eq!(terminal.len(), 1, "{label}");
        let CompactionEvent::End { aborted, compacted, .. } = terminal[0] else { unreachable!() };
        assert!(!compacted, "{label}");
        assert_eq!(*aborted, mode == FaultyMode::CancelOnReconstruction, "{label}");
    }
}

/// ts: failed checkpoint rollback preserves a newer journal leaf
#[tokio::test(start_paused = true)]
async fn failed_checkpoint_rollback_preserves_a_newer_journal_leaf() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("checkpoint"), StopReason::Stop)]);
    let inner = memory_session("checkpoint-newer-leaf");
    append_compressible_history(&inner, &model, "one", 10.0).await;
    let faulty = Arc::new(FaultySession::new(inner.clone(), FaultyMode::NewerLeafOnReconstruction));
    let built = coordinator_for_port(faulty.clone(), &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built.coordinator.compact_now(None).await.unwrap();
    assert_eq!(result.failure_code, Some(CompactionFailure::SessionFailed));
    assert!(!result.should_retry);
    assert_eq!(faulty.move_to_calls.load(Ordering::SeqCst), 0);
    let newer_leaf = faulty.newer_leaf.lock().unwrap().clone();
    assert!(newer_leaf.is_some());
    assert_eq!(inner.leaf_id().await.unwrap(), newer_leaf);
}

/// ts: checkpoint rollback failure remains a closed session failure
#[tokio::test(start_paused = true)]
async fn checkpoint_rollback_failure_remains_a_closed_session_failure() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("checkpoint"), StopReason::Stop)]);
    let inner = memory_session("checkpoint-rollback-failure");
    append_compressible_history(&inner, &model, "one", 10.0).await;
    let faulty = Arc::new(FaultySession::new(inner, FaultyMode::FailRollback));
    let built = coordinator_for_port(faulty.clone(), &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built.coordinator.compact_now(None).await.unwrap();
    assert_eq!(faulty.move_to_calls.load(Ordering::SeqCst), 1);
    assert_eq!(result.failure_code, Some(CompactionFailure::SessionFailed));
    assert!(!result.should_retry);
    assert!(!result.error_message.unwrap_or_default().contains("private "));
}

/// ts: compaction transport awaits exactly one usage record for success, errors and aborts
#[tokio::test(start_paused = true)]
async fn compaction_transport_awaits_exactly_one_usage_record_for_success_errors_and_aborts() {
    struct FixedSummary(AssistantMessage, Arc<AtomicUsize>);
    #[async_trait]
    impl SummaryRuntimePort for FixedSummary {
        async fn complete_summary(
            &self,
            _request: CompletionRequest,
            _meta: SummaryRequestMeta,
        ) -> Result<AssistantMessage, AgentError> {
            self.1.fetch_add(1, Ordering::SeqCst);
            Ok(self.0.clone())
        }
    }

    for reason in [StopReason::Stop, StopReason::Error, StopReason::Aborted] {
        let dispatched = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(Notify::new());
        let model = Model { id: "offline".to_owned(), provider: "offline".to_owned(), ..fixture_model() };
        let mut message = reply("synthetic summary", reason);
        message.usage = Usage {
            input: 23.0,
            output: 7.0,
            cache_read: 11.0,
            cache_write: 3.0,
            total_tokens: 44.0,
            ..Usage::default()
        };
        let inner: Arc<dyn SummaryRuntimePort> = Arc::new(FixedSummary(message, dispatched.clone()));
        let s = started.clone();
        let f = finished.clone();
        let g = gate.clone();
        let accounted = AccountedSummaryRuntime::new(
            inner,
            Arc::new(move |resp| {
                let s = s.clone();
                let f = f.clone();
                let g = g.clone();
                Box::pin(async move {
                    s.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(resp.usage.total_tokens, 44.0);
                    g.notified().await;
                    f.fetch_add(1, Ordering::SeqCst);
                })
            }),
        );

        let request = CompletionRequest {
            model,
            system_prompt: String::new(),
            messages: Vec::new(),
            max_tokens: 100.0,
            temperature: None,
            reasoning: None,
            signal: CancelSignal::new(),
        };
        let call = accounted.start_summary(request, SummaryRequestMeta::default());
        let published = Arc::new(AtomicBool::new(false));
        let p = published.clone();
        let c1 = call.clone();
        let c2 = call;
        let h1 = tokio::spawn(async move {
            let msg = c1.result().await.unwrap();
            p.store(true, Ordering::SeqCst);
            msg
        });
        let h2 = tokio::spawn(async move { c2.result().await.unwrap() });
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert!(!published.load(Ordering::SeqCst), "terminal result cannot finish before accounting completes");
        gate.notify_waiters();
        let m1 = h1.await.unwrap();
        let m2 = h2.await.unwrap();
        assert_eq!(m1, m2);
        assert_eq!(m1.stop_reason, reason);
        assert_eq!(dispatched.load(Ordering::SeqCst), 1);
        assert_eq!(finished.load(Ordering::SeqCst), 1);
    }
}

/// ts: a compaction summary sends the same split system blocks as the chat's turn
#[tokio::test(start_paused = true)]
async fn a_compaction_summary_sends_the_same_split_system_blocks_as_the_chat_s_turn() {
    let chat_id = "chat-split-head";
    let head = "Stable instructions that every turn of this chat shares.";
    let tail = "Frozen state for this chat.";
    let mut registry = StableHeadRegistry::new();
    registry.remember(chat_id, Some(head));
    let model = Model {
        id: "offline-messages".to_owned(),
        provider: "offline".to_owned(),
        api: "anthropic-messages".to_owned(),
        ..fixture_model()
    };
    let system_prompt = format!("{head}\n\n{tail}");
    let base_payload = json!({
        "system": [{ "type": "text", "text": system_prompt, "cache_control": { "type": "ephemeral" } }],
        "messages": []
    });
    let turn_payload = aiden_generation_core::prompt_cache::with_prompt_cache_breakpoints_payload(
        &base_payload,
        &model.api,
        registry.head_for(Some(chat_id)),
        aiden_generation_core::prompt_cache::CacheModel { id: Some(&model.id), name: None },
    )
    .unwrap();
    let summary_payload = apply_summary_cache_breakpoints(&base_payload, &registry, &model, Some(chat_id));
    let turn_sys = turn_payload.get("system").and_then(Value::as_array).unwrap();
    assert_eq!(turn_sys.len(), 2, "the turn caches its stable head on its own");
    assert_eq!(
        turn_sys[0].get("text").and_then(Value::as_str),
        Some("Stable instructions that every turn of this chat shares.\n\n")
    );
    assert_eq!(anthropic_cache_breakpoints(&turn_payload), 2);
    assert_eq!(summary_payload.get("system"), turn_payload.get("system"));
    let fixture = ts_compaction_fixture();
    assert_eq!(summary_payload.get("system"), fixture.get("splitSystemBlocks"));
}

/// ts: corrupt indexed headers delete with private chat data
#[tokio::test(start_paused = true)]
async fn corrupt_indexed_headers_delete_with_private_chat_data() {
    let root = TempRoot::new();
    let store = aiden_compaction::CompactionSessionStore::new(root.user_data(), clock(), ids());
    let session = store.open_chat("chat-corrupt-delete").unwrap();
    session.append_message(&user("PRIVATE BODY", 10.0)).await.unwrap();
    let path = store.journal_path("chat-corrupt-delete").unwrap();
    // A `rust-runs/` journal is one JSON document (D11): break its header, keep the private body.
    let body = std::fs::read_to_string(&path).unwrap();
    let corrupt = format!("{{broken-header,\"chatId\":\"chat-corrupt-delete\"}}{}", &body[1..]);
    std::fs::write(&path, corrupt).unwrap();
    // Reopening a corrupt journal and writing to it keeps the corrupt bytes in a rescue copy.
    if let Ok(reopened) = store.open_chat("chat-corrupt-delete") {
        let _write = reopened.append_message(&user("after corruption", 20.0)).await;
    }

    store.delete_chat("chat-corrupt-delete").unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap_err().kind(), std::io::ErrorKind::NotFound);
    for entry in std::fs::read_dir(store.runs_dir()).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(!name.contains("chat-corrupt-delete"), "{name} survived deletion");
        assert!(!std::fs::read_to_string(entry.path()).unwrap_or_default().contains("PRIVATE BODY"), "{name}");
    }
}

/// ts: model ownership: ${entryPoint} ignores stale ${changedIdentity} usage
#[tokio::test(start_paused = true)]
async fn model_ownership_entry_point_ignores_stale_changed_identity_usage() {
    for entry_point in ["check", "pressure", "prepare"] {
        for changed_identity in ["model", "provider"] {
            let model = fixture_model();
            let faux = FauxModel::with_model(model.clone(), Vec::new());
            let mut previous = model.clone();
            if changed_identity == "model" {
                previous.id = "previous".to_owned();
            } else {
                previous.provider = "previous".to_owned();
            }
            let session = memory_session("model-ownership-stale");
            session.append_message(&user("short history", 10.0)).await.unwrap();
            let last = assistant(&previous, Reply { input: 999_999.0, timestamp: 20.0, ..Reply::default() });
            session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
            let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
            let result = match entry_point {
                "check" => built.coordinator.check(&last, &[]).await.unwrap(),
                "pressure" => built.coordinator.check_context_pressure(&[]).await.unwrap(),
                _ => built.coordinator.prepare_for_prompt(&[]).await.unwrap(),
            };
            assert!(!result.compacted, "{entry_point}/{changed_identity}");
            assert!(!result.should_retry, "{entry_point}/{changed_identity}");
            assert_eq!(result.error_message, None, "{entry_point}/{changed_identity}");
            assert_eq!(compaction_count(&session).await, 0, "{entry_point}/{changed_identity}");
        }
    }
}

/// ts: model ownership: ${entryPoint} measures content after switching to a smaller model
#[tokio::test(start_paused = true)]
async fn model_ownership_entry_point_measures_content_after_switching_to_a_smaller_model() {
    for entry_point in ["check", "pressure"] {
        let model = fixture_model();
        let faux = FauxModel::with_model(model.clone(), Vec::new());
        faux.set_summaries((0..10).map(|_| reply(&structured_summary("switched model"), StopReason::Stop)).collect());
        let previous = Model { id: "previous".to_owned(), ..model.clone() };
        let session = memory_session("model-ownership-smaller");
        session.append_message(&user(&format!("large history {}", "x".repeat(8_000)), 10.0)).await.unwrap();
        session
            .append_message(&AgentMessage::Assistant(assistant(
                &previous,
                Reply { input: 1.0, output: 0.0, timestamp: 20.0, ..Reply::default() },
            )))
            .await
            .unwrap();
        session.append_message(&user("next", 30.0)).await.unwrap();
        let last = assistant(&previous, Reply { input: 1.0, output: 0.0, timestamp: 40.0, ..Reply::default() });
        session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
        let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
        let result = if entry_point == "check" {
            built.coordinator.check(&last, &[]).await.unwrap()
        } else {
            built.coordinator.check_context_pressure(&[]).await.unwrap()
        };
        assert!(result.compacted, "{entry_point}");
        assert!(!result.should_retry, "{entry_point}");
    }
}

/// ts: model ownership: ${entryPoint} rejects foreign fallback usage after a zero-usage response
#[tokio::test(start_paused = true)]
async fn model_ownership_entry_point_rejects_foreign_fallback_usage_after_a_zero_usage_response() {
    for entry_point in ["check", "pressure"] {
        let model = fixture_model();
        let faux = FauxModel::with_model(model.clone(), Vec::new());
        let foreign = Model { provider: "previous-provider".to_owned(), ..model.clone() };
        let session = memory_session("model-ownership-foreign-fallback");
        session.append_message(&user("old", 10.0)).await.unwrap();
        session
            .append_message(&AgentMessage::Assistant(assistant(
                &foreign,
                Reply { input: 999_999.0, timestamp: 20.0, ..Reply::default() },
            )))
            .await
            .unwrap();
        session.append_message(&user("new", 30.0)).await.unwrap();
        let last = assistant(&model, Reply { input: 0.0, output: 0.0, timestamp: 40.0, ..Reply::default() });
        session.append_message(&AgentMessage::Assistant(last.clone())).await.unwrap();
        let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
        let result = if entry_point == "check" {
            built.coordinator.check(&last, &[]).await.unwrap()
        } else {
            built.coordinator.check_context_pressure(&[]).await.unwrap()
        };
        assert!(!result.compacted, "{entry_point}");
        assert_eq!(result.error_message, None, "{entry_point}");
    }
}

/// ts: model ownership: ${entryPoint} remeasures a reopened checkpoint for the new model
#[tokio::test(start_paused = true)]
async fn model_ownership_entry_point_remeasures_a_reopened_checkpoint_for_the_new_model() {
    for entry_point in ["check", "pressure"] {
        let directory = tempfile::tempdir().unwrap();
        let model = fixture_model();
        let faux = FauxModel::with_model(model.clone(), Vec::new());
        faux.set_summaries(
            (0..10).map(|_| reply(&structured_summary("new model checkpoint"), StopReason::Stop)).collect(),
        );
        let store = || {
            aiden_compaction::session_store::PiCompactionSessionStore::new(
                directory.path(),
                clock(),
                Arc::new(aiden_testkit::ids(20_000)),
            )
        };
        let initial = store().open_chat("switch").await.unwrap();
        let previous = Model { id: "previous".to_owned(), ..model.clone() };
        let last = assistant(&previous, Reply { input: 1.0, output: 0.0, timestamp: 20.0, ..Reply::default() });
        initial
            .append_compaction(CompactionAppend {
                id: "prior-checkpoint".to_owned(),
                summary: "old summary".to_owned(),
                tokens_before: 10.0,
                retained_tail: vec![
                    user(&format!("retained {}", "x".repeat(8_000)), 10.0),
                    AgentMessage::Assistant(last.clone()),
                ],
                details: None,
                usage: None,
            })
            .await
            .unwrap();
        initial.append_message(&user("new turn", 30.0)).await.unwrap();
        drop(initial);
        let session: Arc<dyn SessionPort> = store().open_chat("switch").await.unwrap();
        let built = coordinator_for_port(session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
        let result = if entry_point == "check" {
            built.coordinator.check(&last, &[]).await.unwrap()
        } else {
            built.coordinator.check_context_pressure(&[]).await.unwrap()
        };
        assert!(result.compacted, "{entry_point}");
        assert!(!result.should_retry, "{entry_point}");
    }
}

/// ts: foreign response labels preserve transient retry and success resets its allowance
#[tokio::test(start_paused = true)]
async fn foreign_response_labels_preserve_transient_retry_and_success_resets_its_allowance() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("foreign-response-labels");
    session.append_message(&user("work", 10.0)).await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();
    let foreign = Model { id: "provider-response-alias".to_owned(), ..model };
    let failed = assistant(
        &foreign,
        Reply {
            stop: StopReason::Error,
            error: Some("503 Service Unavailable"),
            input: 0.0,
            output: 0.0,
            timestamp: 20.0,
            ..Reply::default()
        },
    );
    for _ in 0..5 {
        assert!(built.coordinator.check(&failed, &[]).await.unwrap().should_retry);
    }
    assert_eq!(
        built.coordinator.check(&failed, &[]).await.unwrap().failure_code,
        Some(CompactionFailure::RetryExhausted)
    );
    assert!(built.coordinator.check(&failed, &[]).await.unwrap().should_retry);
    let ok_reply = assistant(&foreign, Reply { input: 10.0, timestamp: 30.0, ..Reply::default() });
    assert!(!built.coordinator.check(&ok_reply, &[]).await.unwrap().compacted);
    assert!(built.coordinator.check(&failed, &[]).await.unwrap().should_retry);
}

/// ts: switching a long chat from a million-token model to a 272k model compacts before provider I/O
#[tokio::test(start_paused = true)]
async fn switching_a_long_chat_from_a_million_token_model_to_a_272k_model_compacts_before_provider_i_o() {
    let current_model = Model { context_window: 272_000.0, max_tokens: 128_000.0, ..fixture_model() };
    let old_model =
        Model { id: "old-million-token-model".to_owned(), context_window: 1_000_000.0, ..current_model.clone() };
    let faux = FauxModel::with_model(current_model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("model-switch-recovered"), StopReason::Stop)]);
    let session = memory_session("million-to-272k");
    for turn in 0..20 {
        session
            .append_message(&user(&format!("Old turn {turn} {}", "x".repeat(55_000)), f64::from(turn * 2)))
            .await
            .unwrap();
        session
            .append_message(&AgentMessage::Assistant(assistant(
                &old_model,
                Reply { timestamp: f64::from(turn * 2 + 1), ..Reply::default() },
            )))
            .await
            .unwrap();
    }
    let before = session.entries().await.unwrap();
    let built =
        with_compiler(&session, &faux, &current_model, DEFAULT_COMPACTION_SETTINGS, local_compiler(str::to_owned));

    let result = built
        .coordinator
        .check_context_pressure_projected(Some(ProjectedPressure {
            context_tokens: 260_000.0,
            compressible_history_messages: 40,
            should_compact: true,
        }))
        .await
        .unwrap();
    assert!(result.compacted, "{:?}", result.error_message);
    let completions = faux.completions();
    assert_eq!(completions.len(), 1);
    assert!(
        request_json(&completions[0]).len() < 30_000,
        "the oversized old history stays out of the new-model request"
    );
    let entries = session.entries().await.unwrap();
    assert_eq!(&entries[..before.len()], before.as_slice());
    assert_eq!(compaction_count(&session).await, 1);
    assert!(to_json_string(&result.messages).contains("model-switch-recovered"));
}

/// ts: compaction failure diagnostics keep the later cause after budget recovery starts
#[test]
fn compaction_failure_diagnostics_keep_the_later_cause_after_budget_recovery_starts() {
    let budget = CompactionSummaryBudgetError {
        input_tokens: 9_000.0,
        output_tokens: 800.0,
        safety_tokens: 410.0,
        context_window_tokens: 8_192.0,
    };
    let local = compaction_failure_diagnostic_fields(
        &CompactionCause::LocalCompiler("timeout".to_owned()),
        "manual",
        false,
        None,
        Some(&budget),
        Some(RecoveryStage::LocalCompiler),
    );
    assert_eq!(local.get("compactionFailure"), Some(&json!("local-compiler")));
    assert_eq!(local.get("localCompilerCause"), Some(&json!("timeout")));
    assert_eq!(local.get("recoveryStage"), Some(&json!("local-compiler")));
    assert_eq!(local.get("overBudgetTokens"), Some(&json!(2_018.0)));

    let provider = compaction_failure_diagnostic_fields(
        &CompactionCause::SummaryProvider("Summarization failed".to_owned()),
        "manual",
        false,
        None,
        Some(&budget),
        Some(RecoveryStage::SemanticSummary),
    );
    assert_eq!(provider.get("compactionFailure"), Some(&json!("summary-provider")));
    assert_eq!(provider.get("recoveryStage"), Some(&json!("semantic-summary")));

    let again = CompactionSummaryBudgetError {
        input_tokens: 8_000.0,
        output_tokens: 800.0,
        safety_tokens: 410.0,
        context_window_tokens: 8_192.0,
    };
    let still_over = compaction_failure_diagnostic_fields(
        &CompactionCause::SummaryBudget(again),
        "manual",
        false,
        None,
        Some(&budget),
        Some(RecoveryStage::SemanticSummary),
    );
    assert_eq!(still_over.get("compactionFailure"), Some(&json!("summary-budget")));
    assert_eq!(still_over.get("inputTokens"), Some(&json!(8_000.0)));

    let policy = compaction_failure_diagnostic_fields(
        &CompactionCause::Other,
        "manual",
        false,
        Some(HostFailure::Policy),
        Some(&budget),
        Some(RecoveryStage::SemanticSummary),
    );
    assert_eq!(policy.get("compactionFailure"), Some(&json!("host-policy")));

    let journal = compaction_failure_diagnostic_fields(
        &CompactionCause::Journal,
        "manual",
        true,
        None,
        Some(&budget),
        Some(RecoveryStage::Checkpoint),
    );
    assert_eq!(journal.get("compactionFailure"), Some(&json!("journal")));

    let recovery = compaction_failure_diagnostic_fields(
        &CompactionCause::Other,
        "manual",
        false,
        None,
        Some(&budget),
        Some(RecoveryStage::LocalCompiler),
    );
    assert_eq!(recovery.get("compactionFailure"), Some(&json!("budget-recovery")));

    let other = compaction_failure_diagnostic_fields(&CompactionCause::Other, "manual", false, None, None, None);
    assert_eq!(other.get("compactionFailure"), Some(&json!("other")));
}

/// ts: renderer compaction defaults match the pi runtime defaults they describe
#[test]
fn renderer_compaction_defaults_match_the_pi_runtime_defaults_they_describe() {
    let fixture = ts_compaction_fixture();
    let defaults = fixture.get("defaults").unwrap();
    assert_eq!(DEFAULT_COMPACTION_RESERVE_TOKENS, DEFAULT_COMPACTION_SETTINGS.reserve_tokens);
    assert_eq!(DEFAULT_COMPACTION_KEEP_RECENT_TOKENS, DEFAULT_COMPACTION_SETTINGS.keep_recent_tokens);
    assert_eq!(defaults.get("rendererReserveTokens").and_then(Value::as_f64), Some(DEFAULT_COMPACTION_RESERVE_TOKENS));
    assert_eq!(
        defaults.get("rendererKeepRecentTokens").and_then(Value::as_f64),
        Some(DEFAULT_COMPACTION_KEEP_RECENT_TOKENS)
    );
    // The TS assertion itself, on the values the generator read from renderer/shared/compaction.ts
    // and Pi's DEFAULT_COMPACTION_SETTINGS, and Pi's values against the Rust runtime defaults.
    assert_eq!(defaults.get("rendererReserveTokens"), defaults.get("piReserveTokens"));
    assert_eq!(defaults.get("rendererKeepRecentTokens"), defaults.get("piKeepRecentTokens"));
    assert_eq!(
        defaults.get("piReserveTokens").and_then(Value::as_f64),
        Some(DEFAULT_COMPACTION_SETTINGS.reserve_tokens)
    );
    assert_eq!(
        defaults.get("piKeepRecentTokens").and_then(Value::as_f64),
        Some(DEFAULT_COMPACTION_SETTINGS.keep_recent_tokens)
    );
}

/// ts: proactive LLM compaction skips system-only input without changing manual compaction
#[tokio::test(start_paused = true)]
async fn proactive_llm_compaction_skips_system_only_input_without_changing_manual_compaction() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("manual request remains explicit"), StopReason::Stop)]);
    let session = memory_session("system-only-proactive");
    session.append_message(&sys_msg("Required policy", None, 1.0)).await.unwrap();
    session.append_message(&user("Keep this current request", 2.0)).await.unwrap();
    let before = session.entries().await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built
        .coordinator
        .check_context_pressure_projected(Some(ProjectedPressure {
            context_tokens: 950.0,
            compressible_history_messages: 1,
            should_compact: true,
        }))
        .await
        .unwrap();
    assert!(!result.compacted);
    assert!(faux.completions().is_empty());
    assert_eq!(session.entries().await.unwrap(), before);

    let manual = built.coordinator.compact_now(None).await.unwrap();
    assert!(manual.compacted);
    assert_eq!(faux.completions().len(), 1);
}

/// ts: proactive empty-input handling leaves a previous checkpoint and its current tail intact
#[tokio::test(start_paused = true)]
async fn proactive_empty_input_handling_leaves_a_previous_checkpoint_and_its_current_tail_intact() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![reply(&structured_summary("unexpected replacement"), StopReason::Stop)]);
    let session = memory_session("system-only-prior-checkpoint");
    session
        .append_compaction(CompactionAppend {
            id: "prior-system-checkpoint".to_owned(),
            summary: "PRIOR_DECISION_73".to_owned(),
            retained_tail: vec![sys_msg("Required policy", None, 1.0), user("Current request", 2.0)],
            tokens_before: 900.0,
            details: None,
            usage: None,
        })
        .await
        .unwrap();
    session.append_message(&sys_msg("Updated required policy", None, 3.0)).await.unwrap();
    let prepared = aiden_compaction::engine::prepare_compaction(&session.branch().await.unwrap(), TIGHT).unwrap();
    assert_eq!(prepared.previous_summary.as_deref(), Some("PRIOR_DECISION_73"));
    let before = session.entries().await.unwrap();
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built
        .coordinator
        .check_context_pressure_projected(Some(ProjectedPressure {
            context_tokens: 950.0,
            compressible_history_messages: 1,
            should_compact: true,
        }))
        .await
        .unwrap();
    assert!(!result.compacted);
    assert!(faux.completions().is_empty());
    assert_eq!(session.entries().await.unwrap(), before);
    assert!(
        session
            .build_context()
            .await
            .unwrap()
            .messages
            .iter()
            .any(|m| { matches!(m, AgentMessage::CompactionSummary(s) if s.summary == "PRIOR_DECISION_73") })
    );
}

/// ts: proactive LLM compaction still summarizes a genuine active-turn prefix beside system history
#[tokio::test(start_paused = true)]
async fn proactive_llm_compaction_still_summarizes_a_genuine_active_turn_prefix_beside_system_history() {
    let model = Model { context_window: 16_000.0, max_tokens: 4_000.0, ..fixture_model() };
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(
        (0..4).map(|_| reply(&structured_summary("preserve active evidence"), StopReason::Stop)).collect(),
    );
    let session = memory_session("system-plus-active-prefix");
    session.append_message(&sys_msg("Required policy", None, 1.0)).await.unwrap();
    session.append_message(&user("ACTIVE_REQUEST_91", 2.0)).await.unwrap();
    for index in 0..100 {
        let mut response = assistant(
            &model,
            Reply {
                input: 0.0,
                output: 0.0,
                stop: StopReason::ToolUse,
                timestamp: f64::from(index * 2 + 3),
                ..Reply::default()
            },
        );
        response.content = vec![Content::ToolCall(aiden_pi_ai::ToolCall {
            id: format!("active-{index}"),
            name: "read_file".to_owned(),
            arguments: aiden_json::Object::new(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        })];
        session.append_message(&AgentMessage::Assistant(response)).await.unwrap();
        let evidence = format!("{:<512}", format!("EVIDENCE_{index}")).replace(' ', "x");
        session
            .append_message(&AgentMessage::ToolResult(
                ToolResultMessage {
                    tool_call_id: format!("active-{index}"),
                    tool_name: "read_file".to_owned(),
                    content: vec![Content::text(evidence)],
                    details: None,
                    is_error: false,
                    timestamp: f64::from(index * 2 + 4),
                }
                .into(),
            ))
            .await
            .unwrap();
    }
    let before = session.entries().await.unwrap();
    let built = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, ProviderRetry::default()).unwrap();

    let result = built
        .coordinator
        .check_context_pressure_projected(Some(ProjectedPressure {
            context_tokens: 13_000.0,
            compressible_history_messages: 1,
            should_compact: true,
        }))
        .await
        .unwrap();
    assert!(result.compacted, "{:?}", result.error_message);
    let completions = faux.completions();
    assert_eq!(
        completions.len(),
        2,
        "mixed channels preserve the existing history and split-prefix summary operations"
    );
    assert!(completions.iter().any(|c| {
        let j = request_json(c);
        j.contains("ACTIVE_REQUEST_91") && j.contains("EVIDENCE_0")
    }));
    assert_eq!(&session.entries().await.unwrap()[..before.len()], before.as_slice());
    assert!(
        result
            .messages
            .unwrap_or_default()
            .iter()
            .any(|m| matches!(m, AgentMessage::ToolResult(t) if t.tool_call_id == "active-99"))
    );
}

/// A coordinator whose local compiler is `compiler`.
fn with_compiler(
    session: &Arc<MemorySession>,
    faux: &FauxModel,
    model: &Model,
    settings: CompactionSettings,
    compiler: LocalCompiler,
) -> Built {
    let built = coordinator(session, faux, model, settings, ProviderRetry::default()).unwrap();
    Built { coordinator: built.coordinator.with_local_compiler(compiler), events: built.events }
}

fn small_model() -> Model {
    Model { context_window: 8_192.0, ..fixture_model() }
}

fn says(text: &str) -> AssistantMessage {
    reply(&structured_summary(text), StopReason::Stop)
}

async fn append(session: &dyn SessionPort, messages: Vec<AgentMessage>) {
    for message in messages {
        session.append_message(&message).await.unwrap();
    }
}

fn said(model: &Model, timestamp: f64) -> AgentMessage {
    AgentMessage::Assistant(assistant(model, Reply { timestamp, ..Reply::default() }))
}

async fn checkpoints(session: &dyn SessionPort) -> Vec<(String, Vec<AgentMessage>)> {
    let entries = session.entries().await.unwrap();
    entries
        .into_iter()
        .filter_map(|entry| match entry.kind {
            EntryKind::Compaction { summary, retained_tail, .. } => Some((summary, retained_tail)),
            _ => None,
        })
        .collect()
}

const RECOVERY: CompactionSettings =
    CompactionSettings { enabled: true, reserve_tokens: 1_000.0, keep_recent_tokens: 200.0 };

/// `channelReducer(seen, { fill })`: shrinks only channels carrying the oversized marker. With
/// `fill`, it returns the largest summary the real compiler accepts for the window it was given.
fn channel_reducer(seen: &Arc<Mutex<Vec<LocalCompileInput>>>, fill: bool) -> LocalCompiler {
    let seen = seen.clone();
    Arc::new(move |input, _signal| {
        let oversized = to_json_string(&input.preparation.messages_to_summarize).contains("OVERSIZED_HISTORY");
        let spare = input.context_window - input.preparation.settings.reserve_tokens - 64.0 - 16.0;
        let filler = if fill { "r".repeat(spare.max(0.0) as usize * 4) } else { String::new() };
        let result = local_result(&input, &format!("REDUCED_HISTORY_CANARY {filler}"), Vec::new());
        seen.lock().unwrap().push(input);
        Box::pin(async move { if oversized { Ok(result) } else { Err(VccFailureCode::InsufficientReduction) } })
    })
}

fn local_result(
    input: &LocalCompileInput,
    summary: &str,
    retained_tail: Vec<AgentMessage>,
) -> aiden_compaction::engine::CompactionResult {
    aiden_compaction::engine::CompactionResult {
        summary: summary.to_owned(),
        tokens_before: input.preparation.tokens_before,
        usage: None,
        retained_tail,
        details: json!({ "engine": "vcc", "version": 1 }),
    }
}

/// ts: a local compaction keeps a retained tail whose state update carries a memory fact
#[tokio::test(start_paused = true)]
async fn a_local_compaction_keeps_a_retained_tail_whose_state_update_carries_a_memory_fact() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("memory-facts-local");
    let last = history_with_memory_updates(session.as_ref(), &model).await;
    let built = with_compiler(&session, &faux, &model, TIGHT, local_compiler(str::to_owned));
    let coordinator = built.coordinator.with_engine(CompactionEngine::Vcc);

    let result = coordinator.check(&last, &[]).await.unwrap();

    assert!(result.compacted, "{:?}", result.error_message);
    assert!(faux.completions().is_empty());
    let (summary, tail) = checkpoints(session.as_ref()).await.pop().unwrap();
    assert!(summary.contains("[Session Goal]") || summary.contains("[user]"), "a compiled summary: {summary}");
    assert!(!summary.contains("REMOVED_FACT_CANARY") && !summary.contains("KEPT_FACT_CANARY"));
    assert!(to_json_string(&tail).contains("KEPT_FACT_CANARY"));
}

/// ts: ${mode} small-model compaction reduces retained content and survives restart
#[tokio::test(start_paused = true)]
async fn small_model_compaction_reduces_retained_content_and_survives_restart() {
    for mode in ["manual", "automatic"] {
        let root = TempRoot::new();
        let store = || PiCompactionSessionStore::new(root.path(), clock(), ids());
        let model = small_model();
        let faux = FauxModel::with_model(model.clone(), Vec::new());
        faux.set_summaries((0..10).map(|_| says("small model")).collect());
        let session = store().open_chat("small-budget").await.unwrap();
        let at = |input: f64, timestamp: f64| assistant(&model, Reply { input, timestamp, ..Reply::default() });
        let last = at(7_000.0, 40.0);
        append(
            session.as_ref(),
            vec![
                user(&format!("OLD_PAYLOAD {}", "x".repeat(8_000)), 10.0),
                AgentMessage::Assistant(at(2_000.0, 15.0)),
                user(&format!("middle context {}", "y".repeat(16_000)), 20.0),
                AgentMessage::Assistant(at(6_000.0, 25.0)),
                user("recent request", 30.0),
                AgentMessage::Assistant(last.clone()),
            ],
        )
        .await;
        let build = |session: Arc<dyn SessionPort>| {
            coordinator_for_port(session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, ProviderRetry::default())
                .unwrap()
                .coordinator
                .with_local_compiler(local_compiler(str::to_owned))
        };
        let coordinator = build(session.clone());
        let result = if mode == "manual" {
            coordinator.compact_now(None).await.unwrap()
        } else {
            coordinator.check(&last, &[]).await.unwrap()
        };
        assert_eq!(result.error_message, None, "{mode}");
        assert!(result.compacted && !result.should_retry, "{mode}");

        let reopened = store().open_chat("small-budget").await.unwrap();
        let messages = to_json_string(&reopened.build_context().await.unwrap().messages);
        assert!(!messages.contains("OLD_PAYLOAD"), "{mode}");
        assert!(messages.contains("recent request"), "{mode}");
        // The next turn comes after the checkpoint.
        let later = TEST_EPOCH_MS as f64 * 2.0;
        let next = at(300.0, later + 1.0);
        append(reopened.as_ref(), vec![user("next request", later), AgentMessage::Assistant(next.clone())]).await;
        assert!(!build(reopened.clone()).check(&next, &[]).await.unwrap().compacted, "{mode}");
        assert_eq!(checkpoints(reopened.as_ref()).await.len(), 1, "{mode}");
    }
}

/// ts: ${mode} long-history small-model summary recovers through bounded local preparation
#[tokio::test(start_paused = true)]
async fn long_history_small_model_summary_recovers_through_bounded_local_preparation() {
    for mode in ["manual", "automatic"] {
        let model = small_model();
        let faux = FauxModel::with_model(model.clone(), Vec::new());
        faux.set_summaries(vec![says("bounded-recovery")]);
        let session = memory_session("long-history");
        let at = |timestamp: f64| assistant(&model, Reply { input: 7_000.0, timestamp, ..Reply::default() });
        for turn in 0..10 {
            let turn = f64::from(turn) * 2.0;
            let old = user(&format!("old context {}", "x".repeat(8_000)), turn);
            append(session.as_ref(), vec![old, AgentMessage::Assistant(at(turn + 1.0))]).await;
        }
        let last = at(31.0);
        append(session.as_ref(), vec![user("recent request", 30.0), AgentMessage::Assistant(last.clone())]).await;
        let before = session.entries().await.unwrap();
        let built = with_compiler(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, local_compiler(str::to_owned));

        let result = if mode == "manual" {
            built.coordinator.compact_now(None).await.unwrap()
        } else {
            built.coordinator.check(&last, &[]).await.unwrap()
        };

        assert!(result.compacted && !result.should_retry, "{mode}: {:?}", result.error_message);
        let requests = faux.completions();
        assert_eq!(requests.len(), 1, "{mode}");
        assert!(request_json(&requests[0]).len() < 20_000, "the provider receives the reduced summary");
        assert_eq!(session.entries().await.unwrap()[..before.len()], before[..], "{mode}");
        assert_eq!(compaction_count(&session).await, 1, "{mode}");
        assert!(to_json_string(&result.messages).contains("bounded-recovery"), "{mode}");
    }
}

/// ts: summary preflight includes output reserve and fails closed when no channel can shrink
#[tokio::test(start_paused = true)]
async fn summary_preflight_includes_output_reserve_and_fails_closed_when_no_channel_can_shrink() {
    let model = Model { max_tokens: 1_000.0, ..fixture_model() };
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![says("must not be requested")]);
    let session = memory_session("no-channel");
    append(session.as_ref(), vec![user("short old request", 10.0), said(&model, 20.0)]).await;
    let compiles = Arc::new(AtomicUsize::new(0));
    let retries = Arc::new(AtomicUsize::new(0));
    let counted = compiles.clone();
    let built = with_compiler(
        &session,
        &faux,
        &model,
        CompactionSettings { enabled: true, reserve_tokens: 900.0, keep_recent_tokens: 100.0 },
        Arc::new(move |_input, _signal| {
            counted.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err(VccFailureCode::WorkerFailed) })
        }),
    );
    let bump = |retries: &Arc<AtomicUsize>| {
        let retries = retries.clone();
        move || {
            retries.fetch_add(1, Ordering::SeqCst);
        }
    };
    let (scheduled, started, finished) = (bump(&retries), bump(&retries), bump(&retries));
    let coordinator = built.coordinator.with_summary_retry_callbacks(SummaryRetryCallbacks {
        on_retry_scheduled: Some(Arc::new(move |_, _, _, _| scheduled())),
        on_retry_attempt_start: Some(Arc::new(started)),
        on_retry_finished: Some(Arc::new(move |_, _, _| finished())),
    });

    let result = coordinator.compact_now(None).await.unwrap();

    assert_eq!(result.failure_code, Some(CompactionFailure::CompactionFailed));
    // Everything is kept, so there is no history to reduce: the output reserve alone overflows.
    assert!(result.error_message.unwrap_or_default().contains("summary exceeds"));
    assert_eq!(compiles.load(Ordering::SeqCst), 0);
    assert!(faux.completions().is_empty());
    assert_eq!(retries.load(Ordering::SeqCst), 0);
    let events = built.events.lock().unwrap().clone();
    assert!(matches!(events.as_slice(), [CompactionEvent::Start { .. }, CompactionEvent::End { .. }]));
    assert_eq!(compaction_count(&session).await, 0);
}

/// ts: oversized recovery keeps the journal intact when local reduction fails
#[tokio::test(start_paused = true)]
async fn oversized_recovery_keeps_the_journal_intact_when_local_reduction_fails() {
    let model = small_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![says("must not be requested")]);
    let session = memory_session("failed-reduction");
    append(
        session.as_ref(),
        vec![
            user(&format!("old {}", "x".repeat(40_000)), 10.0),
            said(&model, 11.0),
            user(&format!("latest {}", "l".repeat(1_200)), 20.0),
            said(&model, 21.0),
        ],
    )
    .await;
    let before = session.entries().await.unwrap();
    let failing: LocalCompiler = Arc::new(|_input, _signal| Box::pin(async { Err(VccFailureCode::WorkerFailed) }));
    let built = with_compiler(&session, &faux, &model, RECOVERY, failing);

    let result = built.coordinator.compact_now(None).await.unwrap();

    assert_eq!(result.failure_code, Some(CompactionFailure::CompactionFailed));
    assert_eq!(result.error_message.as_deref(), Some(VccFailureCode::WorkerFailed.message()));
    assert!(faux.completions().is_empty());
    assert_eq!(session.entries().await.unwrap(), before);
}

/// ts: summary preflight reduces high-density Unicode before the provider call
#[tokio::test(start_paused = true)]
async fn summary_preflight_reduces_high_density_unicode_before_the_provider_call() {
    let model = small_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![says("unicode-recovery")]);
    let session = memory_session("dense-unicode");
    append(
        session.as_ref(),
        vec![
            user(&"漢".repeat(20_000), 10.0),
            said(&model, 20.0),
            user(&format!("retained suffix {}", "x".repeat(16_000)), 30.0),
            said(&model, 40.0),
        ],
    )
    .await;
    let built = with_compiler(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS, local_compiler(str::to_owned));

    let result = built.coordinator.compact_now(None).await.unwrap();

    assert!(result.compacted, "{:?}", result.error_message);
    let requests = faux.completions();
    assert_eq!(requests.len(), 1);
    assert!(request_json(&requests[0]).encode_utf16().count() < 20_000);
    assert_eq!(compaction_count(&session).await, 1);
}

/// ts: oversized recovery keeps the split-turn prefix in its own Pi summary channel
#[tokio::test(start_paused = true)]
async fn oversized_recovery_keeps_the_split_turn_prefix_in_its_own_pi_summary_channel() {
    let model = small_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![says("history-half"), reply(&split_summary("prefix-half"), StopReason::Stop)]);
    let session = memory_session("oversized-split-turn");
    let progress = |text: &str, timestamp: f64| {
        AgentMessage::Assistant(assistant(&model, Reply { text, timestamp, ..Reply::default() }))
    };
    append(
        session.as_ref(),
        vec![
            user(&format!("OVERSIZED_HISTORY {}", "x".repeat(40_000)), 10.0),
            said(&model, 11.0),
            user("PREFIX_REQUEST_CANARY please continue the work", 20.0),
            progress(&format!("prefix progress {}", "p".repeat(1_600)), 21.0),
            progress(&format!("retained suffix {}", "s".repeat(2_400)), 22.0),
        ],
    )
    .await;
    let seen = Arc::default();
    let settings = CompactionSettings { keep_recent_tokens: 500.0, ..RECOVERY };
    let built = with_compiler(&session, &faux, &model, settings, channel_reducer(&seen, false));

    let result = built.coordinator.compact_now(None).await.unwrap();

    assert!(result.compacted, "{:?}", result.error_message);
    // Only the oversized history is reduced; the prefix request fits and stays raw.
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    assert_eq!(seen.len(), 1);
    assert!(!seen[0].preparation.is_split_turn);
    assert_eq!(seen[0].preparation.previous_summary, None);
    let reduced = to_json_string(&seen[0].preparation.messages_to_summarize);
    assert!(reduced.contains("OVERSIZED_HISTORY") && !reduced.contains("PREFIX_REQUEST_CANARY"));
    let requests: Vec<String> = faux.completions().iter().map(request_json).collect();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains("REDUCED_HISTORY_CANARY") && !requests[0].contains("PREFIX_REQUEST_CANARY"));
    assert!(requests[1].contains("PREFIX of a turn") && requests[1].contains("PREFIX_REQUEST_CANARY"));
    let (summary, _) = checkpoints(session.as_ref()).await.pop().unwrap();
    for part in ["history-half", "Turn Context (split turn)", "prefix-half"] {
        assert!(summary.contains(part), "{part}");
    }
}

/// A chat with one checkpoint whose next compaction has an oversized history.
async fn oversized_after_checkpoint(
    prior: &str,
    updated: &str,
    fill: bool,
) -> (Arc<MemorySession>, Vec<String>, Vec<LocalCompileInput>) {
    let model = small_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![says(prior), says(updated)]);
    let session = memory_session("oversized-previous-summary");
    append(
        session.as_ref(),
        vec![
            user(&format!("first goal {}", "a".repeat(2_000)), 10.0),
            said(&model, 11.0),
            user("first follow-up", 12.0),
            said(&model, 13.0),
        ],
    )
    .await;
    let seen = Arc::default();
    let built = with_compiler(&session, &faux, &model, RECOVERY, channel_reducer(&seen, fill));
    assert!(built.coordinator.compact_now(None).await.unwrap().compacted);
    assert!(seen.lock().unwrap().is_empty(), "a fitting summary does not enter recovery");
    append(
        session.as_ref(),
        vec![
            user(&format!("OVERSIZED_HISTORY {}", "x".repeat(40_000)), 20.0),
            said(&model, 21.0),
            user(&format!("latest request {}", "l".repeat(1_200)), 22.0),
            said(&model, 23.0),
        ],
    )
    .await;
    let result = built.coordinator.compact_now(None).await.unwrap();
    assert!(result.compacted, "{:?}", result.error_message);
    let requests = faux.completions()[1..].iter().map(request_json).collect();
    let seen = seen.lock().unwrap().clone();
    (session, requests, seen)
}

/// Whether the request carries `text` inside its previous-summary block.
fn carries_previous_summary(request: &str, text: &str) -> bool {
    request.split_once("<previous-summary>").is_some_and(|(_, rest)| rest.contains(text))
}

/// ts: oversized recovery merges the prior checkpoint through Pi's previous-summary update
#[tokio::test(start_paused = true)]
async fn oversized_recovery_merges_the_prior_checkpoint_through_pis_previous_summary_update() {
    let (session, requests, seen) =
        oversized_after_checkpoint("PRIOR_GOAL_CANARY", "updated-after-recovery", false).await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].preparation.previous_summary, None, "the reducer never re-embeds the prior checkpoint");
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("REDUCED_HISTORY_CANARY"));
    assert!(carries_previous_summary(&requests[0], "PRIOR_GOAL_CANARY"));
    let written = checkpoints(session.as_ref()).await;
    assert_eq!(written.len(), 2);
    assert!(written[1].0.contains("updated-after-recovery"));
}

/// ts: oversized recovery budgets the reduction against the prior checkpoint and final request reserves
#[tokio::test(start_paused = true)]
async fn oversized_recovery_budgets_the_reduction_against_the_prior_checkpoint_and_final_request_reserves() {
    // The structured summary states its label twice, as in TS: a large prior checkpoint that the
    // update request must carry again.
    let prior = format!("PRIOR_GOAL_CANARY {}", "g".repeat(14_000));
    let (session, requests, seen) = oversized_after_checkpoint(&prior, "fits-after-budgeted-reduction", true).await;
    assert_eq!(seen.len(), 1, "the first budgeted reduction already fits");
    assert!(seen[0].context_window - RECOVERY.reserve_tokens < 4_500.0, "budget {}", seen[0].context_window);
    assert_eq!(requests.len(), 1);
    assert!(carries_previous_summary(&requests[0], "PRIOR_GOAL_CANARY"));
    assert!(requests[0].contains("REDUCED_HISTORY_CANARY"));
    assert_eq!(checkpoints(session.as_ref()).await.len(), 2);
}

/// ts: oversized recovery fails closed as a local-compiler cause when no reduction fits
#[tokio::test(start_paused = true)]
async fn oversized_recovery_fails_closed_as_a_local_compiler_cause_when_no_reduction_fits() {
    let model = small_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![says("must not be requested")]);
    let session = memory_session("oversized-no-fit");
    append(
        session.as_ref(),
        vec![
            user(&format!("OVERSIZED_HISTORY {}", "x".repeat(40_000)), 10.0),
            said(&model, 11.0),
            user(&format!("latest {}", "l".repeat(1_200)), 20.0),
            said(&model, 21.0),
        ],
    )
    .await;
    let before = session.entries().await.unwrap();
    let compiles = Arc::new(AtomicUsize::new(0));
    let counted = compiles.clone();
    // Ignores the window it is given, as a pathological estimate mismatch would.
    let oversized: LocalCompiler = Arc::new(move |input, _signal| {
        counted.fetch_add(1, Ordering::SeqCst);
        let result = local_result(&input, &"漢".repeat(8_000), Vec::new());
        Box::pin(async move { Ok(result) })
    });
    let built = with_compiler(&session, &faux, &model, RECOVERY, oversized);

    let result = built.coordinator.compact_now(None).await.unwrap();

    assert!(!result.compacted);
    assert_eq!(result.error_message.as_deref(), Some(VccFailureCode::InsufficientReduction.message()));
    assert!((1..=3).contains(&compiles.load(Ordering::SeqCst)));
    assert!(faux.completions().is_empty());
    assert_eq!(session.entries().await.unwrap(), before);
}

/// ts: system-only proactive input retains local VCC compaction behavior
#[tokio::test(start_paused = true)]
async fn system_only_proactive_input_retains_local_vcc_compaction_behavior() {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("system-only-vcc");
    let current = user("Current request", 2.0);
    append(session.as_ref(), vec![sys_msg("Required policy", None, 1.0), current.clone()]).await;
    let compiles = Arc::new(AtomicUsize::new(0));
    let (counted, tail) = (compiles.clone(), current.clone());
    let compiler: LocalCompiler = Arc::new(move |input, _signal| {
        counted.fetch_add(1, Ordering::SeqCst);
        let result = local_result(&input, "LOCAL_POLICY_STATE", vec![tail.clone()]);
        Box::pin(async move { Ok(result) })
    });
    let built = with_compiler(&session, &faux, &model, TIGHT, compiler);

    let result = built
        .coordinator
        .with_engine(CompactionEngine::Vcc)
        .check_context_pressure_projected(Some(ProjectedPressure {
            context_tokens: 950.0,
            compressible_history_messages: 1,
            should_compact: true,
        }))
        .await
        .unwrap();

    assert!(result.compacted, "{:?}", result.error_message);
    assert_eq!(compiles.load(Ordering::SeqCst), 1);
    assert!(faux.completions().is_empty());
    assert!(session.build_context().await.unwrap().messages.contains(&current));
}
