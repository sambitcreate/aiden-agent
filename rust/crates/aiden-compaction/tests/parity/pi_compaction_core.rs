//! port-of: main/services/pi-compaction-core.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::session::{EntryKind, SessionPort};
use aiden_agent_runtime::{CompactionFailure, CompactionPort, MemorySession};
use aiden_agent_testkit::{FauxModel, TEST_EPOCH_MS, clock, ids, llm_text, memory_session, reply};
use aiden_compaction::{
    CompactionEvent, CompactionSettings, Coordinator, CoordinatorOptions, DEFAULT_COMPACTION_SETTINGS, ProviderRetry,
};
use aiden_pi_ai::faux::faux_model;
use aiden_pi_ai::{AssistantMessage, Model, StopReason, Usage};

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
        ids: ids(),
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
