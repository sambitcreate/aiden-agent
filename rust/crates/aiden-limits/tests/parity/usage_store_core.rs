//! port-of: main/services/usage-store-core.test.ts
//!
//! TS builds local times with `new Date(y, m, d, h)` in the host zone; here the store and the
//! test share the UTC zone. Records are typed, so "extra content fields" cannot be passed at all;
//! the case still checks nothing private reaches the file.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_limits::usage_accounting::*;
use aiden_limits::usage_store::*;
use aiden_limits::zone::UTC;
use aiden_pi_ai::{AssistantMessage, Model, ModelCost, StopReason, Usage, UsageCost};
use aiden_testkit::FakeClock;

use crate::support::{json, utc};

fn now() -> f64 {
    utc(2026, 6, 21, 12, 0)
}

#[derive(Default)]
struct Memory {
    value: Mutex<Option<Value>>,
    saves: AtomicUsize,
    fail_first: bool,
}

impl Memory {
    fn read(&self) -> Value {
        self.value.lock().unwrap().clone().unwrap_or_else(|| json(r#"{"version":1,"buckets":[]}"#))
    }

    fn buckets(&self) -> Vec<Value> {
        self.read().get("buckets").unwrap().as_array().unwrap().clone()
    }
}

impl UsagePersistence for Memory {
    fn load(&self) -> Result<Option<Value>, String> {
        Ok(Some(self.read()))
    }

    fn save(&self, database: &UsageDatabase) -> Result<(), String> {
        let attempt = self.saves.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_first && attempt == 1 {
            return Err("temporary write failure".into());
        }
        *self.value.lock().unwrap() = Some(json(&database.to_json()));
        Ok(())
    }
}

struct Fixed(Value);

impl UsagePersistence for Fixed {
    fn load(&self) -> Result<Option<Value>, String> {
        Ok(Some(self.0.clone()))
    }

    fn save(&self, _database: &UsageDatabase) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Default)]
struct ManualTimers(Mutex<Vec<Box<dyn FnOnce() + Send>>>);

impl SaveScheduler for ManualTimers {
    fn schedule(&self, _delay_ms: u64, task: Box<dyn FnOnce() + Send>) {
        self.0.lock().unwrap().push(task);
    }
}

impl ManualTimers {
    fn fire(&self) -> usize {
        let tasks: Vec<_> = std::mem::take(&mut *self.0.lock().unwrap());
        let n = tasks.len();
        for task in tasks {
            task();
        }
        n
    }
}

fn store(persistence: Arc<dyn UsagePersistence>) -> UsageStore {
    UsageStore::new(persistence, Arc::new(FakeClock::new(now() as i64)), Arc::new(UTC), UsageStoreOptions::default())
}

fn delayed(
    persistence: Arc<dyn UsagePersistence>,
    timers: Arc<ManualTimers>,
    errors: Option<Arc<Mutex<Vec<String>>>>,
) -> UsageStore {
    UsageStore::new(
        persistence,
        Arc::new(FakeClock::new(now() as i64)),
        Arc::new(UTC),
        UsageStoreOptions {
            save_delay_ms: 60_000,
            scheduler: Some(timers),
            on_save_error: errors
                .map(|e| -> Arc<dyn Fn(&str) + Send + Sync> { Arc::new(move |m| e.lock().unwrap().push(m.into())) }),
        },
    )
}

fn record(provider_id: &str, model_id: &str) -> UsageRequestRecord {
    UsageRequestRecord {
        timestamp: Some(now()),
        source: "chat".into(),
        provider_id: provider_id.into(),
        provider_label: provider_id.into(),
        model_id: model_id.into(),
        model_label: model_id.into(),
        local: false,
        status: UsageRequestStatus::Completed,
        tokens: None,
        cost_status: UsageCostStatus::Unavailable,
        cost_usd: None,
    }
}

fn tokens(input: f64, output: f64, cache_read: f64, reasoning: f64, total: f64) -> UsageTokens {
    UsageTokens { input, output, cache_read, cache_write: 0.0, cache_write_1h: None, reasoning, total }
}

/// ts: assistant request tracking accounts a pre-message-end cancellation exactly once
#[test]
fn assistant_request_tracking_accounts_a_cancellation_once() {
    let mut tracker = AssistantRequestUsageTracker::default();
    for _ in 0..23 {
        tracker.started();
        tracker.ended();
    }
    tracker.started();
    assert!(tracker.take_unreported_cancellation());
    assert!(!tracker.take_unreported_cancellation());
    tracker.started();
    tracker.ended();
    assert!(!tracker.take_unreported_cancellation());
}

/// ts: aggregates reported tokens while keeping unmetered and local requests visible
#[test]
fn aggregates_reported_tokens() {
    let store = store(Arc::new(Memory::default()));
    store
        .record(&UsageRequestRecord {
            provider_label: "OpenAI".into(),
            tokens: Some(tokens(80.0, 20.0, 10.0, 5.0, 110.0)),
            cost_status: UsageCostStatus::Reported,
            cost_usd: Some(0.025),
            ..record("openai", "gpt-test")
        })
        .unwrap();
    store
        .record(&UsageRequestRecord {
            provider_label: "Ollama (local)".into(),
            local: true,
            cost_status: UsageCostStatus::NotApplicable,
            ..record("ollama", "qwen-local")
        })
        .unwrap();
    store
        .record(&UsageRequestRecord {
            provider_label: "Anthropic".into(),
            tokens: Some(tokens(40.0, 10.0, 0.0, 0.0, 50.0)),
            ..record("anthropic", "claude-test")
        })
        .unwrap();
    let summary = store.summary("1y").unwrap();
    let t = &summary.totals;
    assert_eq!(
        (
            t.requests,
            t.reported_token_requests,
            t.unmetered_requests,
            t.local_requests,
            t.costed_requests,
            t.unpriced_hosted_requests
        ),
        (3.0, 2.0, 1.0, 1.0, 1.0, 1.0)
    );
    assert_eq!(t.hosted_cost_usd, 0.025);
    assert_eq!(
        aiden_json::to_string(&t.tokens.to_value()),
        r#"{"input":120,"output":30,"cacheRead":10,"cacheWrite":0,"cacheWrite1h":0,"reasoning":5,"total":160}"#
    );
    let ids: Vec<&str> = summary.models.iter().map(|m| m.model_id.as_str()).collect();
    assert_eq!(ids, ["gpt-test", "claude-test", "qwen-local"]);
    assert_eq!(summary.models.iter().find(|m| m.local).unwrap().unmetered_requests, 1.0);
}

/// ts: persists subagent requests as a first-class privacy-safe usage source
#[test]
fn persists_subagent_requests() {
    let memory = Arc::new(Memory::default());
    store(memory.clone())
        .record(&UsageRequestRecord { source: "subagent".into(), ..record("openai", "child-model") })
        .unwrap();
    assert_eq!(memory.buckets()[0].get("source").unwrap().as_str(), Some("subagent"));
    assert_eq!(store(memory).summary("7d").unwrap().totals.requests, 1.0);
}

/// ts: persists bot avatar requests without retaining their design prompts
#[test]
fn persists_bot_avatar_requests() {
    let memory = Arc::new(Memory::default());
    let s = store(memory.clone());
    s.record(&UsageRequestRecord {
        source: "bot-avatar".into(),
        provider_label: "ChatGPT".into(),
        ..record("openai-codex", "gpt-5.6-sol")
    })
    .unwrap();
    assert_eq!(memory.buckets()[0].get("source").unwrap().as_str(), Some("bot-avatar"));
    let text = aiden_json::to_string(&memory.read());
    assert!(!text.contains("prompt") && !text.contains("rationale") && !text.contains("appearance"));
    assert_eq!(s.summary("7d").unwrap().totals.requests, 1.0);
}

/// ts: computes calendar streaks and honors inclusive date ranges
#[test]
fn computes_calendar_streaks() {
    let s = store(Arc::new(Memory::default()));
    for day in [15, 18, 19, 20] {
        s.record(&UsageRequestRecord { timestamp: Some(utc(2026, 6, day, 12, 0)), ..record("openai", "gpt-test") })
            .unwrap();
    }
    s.record(&UsageRequestRecord { timestamp: Some(utc(2025, 0, 2, 12, 0)), ..record("openai", "gpt-test") }).unwrap();
    let week = s.summary("7d").unwrap();
    assert_eq!(week.start_date, "2026-07-15");
    assert_eq!(
        (week.totals.active_days, week.totals.current_streak, week.totals.longest_streak, week.totals.requests),
        (4.0, 3.0, 3.0, 4.0)
    );
    let all = s.summary("all").unwrap();
    assert_eq!(all.start_date, "2025-01-02");
    assert_eq!(all.totals.requests, 5.0);
    s.record(&UsageRequestRecord { timestamp: Some(utc(2026, 5, 30, 23, 0)), ..record("openai", "gpt-test") }).unwrap();
    let month = s.summary("month").unwrap();
    assert_eq!(month.range, "month");
    assert_eq!((month.start_date.as_str(), month.end_date.as_str()), ("2026-07-01", "2026-07-21"));
    assert_eq!(month.totals.requests, 4.0, "June 30 is last month");
}

/// ts: serializes concurrent writes and never persists extra content fields
#[test]
fn serializes_concurrent_writes() {
    let memory = Arc::new(Memory::default());
    let s = store(memory.clone());
    std::thread::scope(|scope| {
        for _ in 0..40 {
            scope.spawn(|| s.record(&record("openai", "gpt-test")).unwrap());
        }
    });
    assert_eq!(s.summary("1y").unwrap().totals.requests, 40.0);
    let text = aiden_json::to_string(&memory.read());
    assert!(!text.contains("private prompt") && !text.contains("workspacePath") && !text.contains("/private/"));
}

/// ts: persists scheduled model calls as a separate privacy-safe usage source
#[test]
fn persists_scheduled_model_calls() {
    let memory = Arc::new(Memory::default());
    let s = store(memory.clone());
    s.record(&UsageRequestRecord { source: "scheduled".into(), ..record("openai", "gpt-test") }).unwrap();
    assert_eq!(memory.buckets()[0].get("source").unwrap().as_str(), Some("scheduled"));
    assert_eq!(s.summary("1y").unwrap().totals.requests, 1.0);
}

fn usage(input: f64, output: f64, cache_read: f64, cache_write: f64, total: f64) -> Usage {
    Usage { input, output, cache_read, cache_write, total_tokens: total, ..Usage::default() }
}

fn provider(id: &str, base_url: &str, deployment: Option<&str>) -> AccountingProvider {
    AccountingProvider {
        id: id.into(),
        label: id.into(),
        base_url: base_url.into(),
        deployment: deployment.map(str::to_owned),
    }
}

fn model(id: &str, provider: &str, base_url: &str, cost: ModelCost) -> Model {
    Model {
        id: id.into(),
        name: id.into(),
        api: "openai-completions".into(),
        provider: provider.into(),
        base_url: base_url.into(),
        input: vec!["text".into()],
        cost,
        context_window: 8_192.0,
        max_tokens: 2_048.0,
        ..Model::default()
    }
}

fn message(model: &Model, usage: Usage, stop_reason: StopReason) -> AssistantMessage {
    let mut m = aiden_pi_ai::faux::faux_assistant_message(vec![], stop_reason, now());
    m.api.clone_from(&model.api);
    m.provider.clone_from(&model.provider);
    m.model.clone_from(&model.id);
    m.usage = usage;
    m
}

/// ts: normalizes provider usage without inventing unavailable token counts or local cost
#[test]
fn normalizes_provider_usage() {
    assert_eq!(reported_tokens(Some(&usage(0.0, 0.0, 0.0, 0.0, 0.0))), None);
    assert_eq!(
        reported_tokens(Some(&Usage { reasoning: Some(1.0), ..usage(4.0, 2.0, 1.0, 0.0, 0.0) })),
        Some(UsageTokens {
            input: 4.0,
            output: 2.0,
            cache_read: 1.0,
            cache_write: 0.0,
            cache_write_1h: None,
            reasoning: 1.0,
            total: 7.0
        })
    );
    assert_eq!(
        reported_tokens(Some(&Usage { cache_write_1h: Some(2.0), ..usage(4.0, 2.0, 0.0, 3.0, 9.0) }))
            .unwrap()
            .cache_write_1h,
        Some(2.0)
    );
    assert!(is_local_model_provider(&provider(
        "custom-remote-local",
        "https://model-server.example/v1",
        Some("local")
    )));
    assert!(is_local_model_provider(&provider("custom", "http://127.0.0.1:9000/v1", None)));
    assert!(!is_local_model_provider(&provider("custom-remote", "https://model-server.example/v1", None)));
    assert!(!is_local_model_provider(&provider("lmstudio", "https://model-server.example/v1", None)));
    assert!(!is_local_model_provider(&provider("custom-numeric-hostname", "https://127.models.example/v1", None)));
    assert!(is_local_model_provider(&provider("custom-ipv6", "http://[::1]:9000/v1", None)));

    let m = model("local-model", "ollama", "http://localhost:11434/v1", ModelCost::default());
    let mut u = usage(4.0, 2.0, 0.0, 0.0, 6.0);
    u.cost = UsageCost { input: 1.0, output: 1.0, total: 2.0, ..UsageCost::default() };
    let accounted =
        assistant_usage_record(&message(&m, u, StopReason::Stop), &provider("ollama", &m.base_url, None), &m, "chat");
    assert_eq!(accounted.cost_status, UsageCostStatus::NotApplicable);
    assert!(accounted.local);
    assert_eq!(accounted.tokens.unwrap().total, 6.0);
}

/// ts: maps exact OpenAI and Gemini transcription usage without double-counting cache
#[test]
fn maps_transcription_usage() {
    assert_eq!(
        openai_transcription_tokens(&json(
            r#"{"type":"tokens","input_tokens":14,"output_tokens":31,"total_tokens":45}"#
        )),
        Some(tokens(14.0, 31.0, 0.0, 0.0, 45.0))
    );
    assert_eq!(openai_transcription_tokens(&json(r#"{"type":"duration","seconds":20}"#)), None);
    assert_eq!(
        gemini_transcription_tokens(&json(
            r#"{"promptTokenCount":100,"cachedContentTokenCount":30,"candidatesTokenCount":20,"thoughtsTokenCount":10,"totalTokenCount":130}"#
        )),
        Some(tokens(70.0, 30.0, 30.0, 10.0, 130.0))
    );
    assert_eq!(
        gemini_transcription_tokens(&json(
            r#"{"total_input_tokens":100,"total_cached_tokens":30,"total_output_tokens":30,"total_thought_tokens":10,"total_tokens":140}"#
        )),
        Some(tokens(70.0, 40.0, 30.0, 10.0, 140.0))
    );
}

/// `recordTranscription`: both providers, reported and unreported usage, and on-device speech.
#[test]
fn counts_transcriptions_by_provider_outcome_and_reported_usage() {
    let memory = Arc::new(Memory::default());
    let s = store(memory.clone());
    let openai = provider("openai", "https://api.openai.com/v1", None);
    let google = provider("google", "https://generativelanguage.googleapis.com", None);
    let openai_tokens = openai_transcription_tokens(&json(
        r#"{"type":"tokens","input_tokens":14,"output_tokens":31,"total_tokens":45}"#,
    ));
    let google_tokens = gemini_transcription_tokens(&json(
        r#"{"promptTokenCount":100,"candidatesTokenCount":20,"totalTokenCount":120}"#,
    ));
    let (done, failed) = (UsageRequestStatus::Completed, UsageRequestStatus::Failed);
    for record in [
        transcription_usage_record(&openai, "whisper-1", done, openai_tokens),
        transcription_usage_record(&openai, "whisper-1", done, None),
        transcription_usage_record(&openai, "whisper-1", failed, None),
        transcription_usage_record(&google, "gemini-transcribe", done, google_tokens),
        local_transcription_usage_record("parakeet-v3", done),
        local_transcription_usage_record("parakeet-v3", failed),
    ] {
        s.record(&record).unwrap();
    }
    let counted: Vec<_> = memory
        .buckets()
        .iter()
        .map(|b| {
            let text = |k: &str| b.get(k).and_then(Value::as_str).unwrap().to_owned();
            let count = |k: &str| b.get(k).and_then(Value::as_f64).unwrap();
            let total = b.get("tokens").and_then(|t| t.get("total")).and_then(Value::as_f64).unwrap();
            assert_eq!(text("source"), "voice-transcription");
            (
                (text("providerId"), text("modelId"), b.get("local").and_then(Value::as_bool).unwrap()),
                [
                    count("completedRequests"),
                    count("failedRequests"),
                    count("unmeteredRequests"),
                    count("unpricedHostedRequests"),
                    total,
                ],
            )
        })
        .collect();
    let key = |provider: &str, model: &str, local| (provider.to_owned(), model.to_owned(), local);
    assert_eq!(
        counted,
        [
            (key("openai", "whisper-1", false), [2.0, 1.0, 2.0, 3.0, 45.0]),
            (key("google", "gemini-transcribe", false), [1.0, 0.0, 0.0, 1.0, 120.0]),
            (key("local-voice", "parakeet-v3", true), [1.0, 1.0, 2.0, 0.0, 0.0]),
        ]
    );
    assert_eq!(memory.buckets()[2].get("providerLabel").and_then(Value::as_str), Some("On-device voice"));
}

/// An OpenAI-compatible server on this computer is local, so its requests have no price to miss.
#[test]
fn a_transcription_server_on_this_computer_counts_as_local() {
    let server = provider("openai", "http://127.0.0.1:8080/v1", None);
    let record = transcription_usage_record(&server, "whisper-1", UsageRequestStatus::Completed, None);
    assert!(record.local);
    assert_eq!(record.cost_status, UsageCostStatus::NotApplicable);
}

/// ts: counts every assistant turn outcome, including tool loops, failures, and aborts
#[test]
fn counts_every_assistant_turn_outcome() {
    let s = store(Arc::new(Memory::default()));
    let p = provider("openai", "https://api.openai.com/v1", None);
    let m = model(
        "gpt-test",
        "openai",
        &p.base_url,
        ModelCost { input: 1.0, output: 2.0, cache_read: 0.5, cache_write: 1.5, ..ModelCost::default() },
    );
    for stop in [StopReason::ToolUse, StopReason::Error, StopReason::Length, StopReason::Aborted] {
        s.record(&assistant_usage_record(&message(&m, Usage::default(), stop), &p, &m, "chat")).unwrap();
    }
    let t = s.summary("7d").unwrap().totals;
    assert_eq!(
        (
            t.requests,
            t.completed_requests,
            t.failed_requests,
            t.cancelled_requests,
            t.unmetered_requests,
            t.costed_requests
        ),
        (4.0, 1.0, 2.0, 1.0, 4.0, 4.0)
    );
}

/// ts: ignores impossible persisted dates and recovers with a valid record
#[test]
fn ignores_impossible_persisted_dates() {
    struct Once(Mutex<Vec<String>>);
    impl UsagePersistence for Once {
        fn load(&self) -> Result<Option<Value>, String> {
            Ok(Some(json(
                r#"{"version":1,"buckets":[{"date":"2026-02-31","source":"chat","providerId":"openai","providerLabel":"OpenAI","modelId":"gpt-test","modelLabel":"GPT Test","local":false,"requests":99}]}"#,
            )))
        }
        fn save(&self, database: &UsageDatabase) -> Result<(), String> {
            self.0.lock().unwrap().push(database.to_json());
            Ok(())
        }
    }
    let persistence = Arc::new(Once(Mutex::default()));
    let s = store(persistence.clone());
    assert_eq!(s.summary("all").unwrap().totals.requests, 0.0);
    s.record(&record("openai", "gpt-test")).unwrap();
    assert_eq!(s.summary("all").unwrap().totals.requests, 1.0);
    let saves = persistence.0.lock().unwrap().clone();
    assert_eq!(saves.len(), 1);
    let saved = json(&saves[0]);
    let buckets = saved.get("buckets").unwrap().as_array().unwrap();
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets[0].get("date").unwrap().as_str(), Some("2026-07-21"));
}

/// ts: drops hosted cost fields from corrupt local buckets
#[test]
fn drops_hosted_cost_fields_from_corrupt_local_buckets() {
    let s = store(Arc::new(Fixed(json(
        r#"{"version":1,"buckets":[{"date":"2026-07-21","source":"chat","providerId":"ollama","providerLabel":"Ollama","modelId":"local-model","modelLabel":"Local Model","local":true,"requests":1,"completedRequests":1,"unmeteredRequests":1,"costedRequests":1,"unpricedHostedRequests":1,"hostedCostUsd":99}]}"#,
    ))));
    let summary = s.summary("7d").unwrap();
    assert_eq!(summary.totals.local_requests, 1.0);
    assert_eq!(summary.totals.costed_requests, 0.0);
    assert_eq!(summary.totals.unpriced_hosted_requests, 0.0);
    assert_eq!(summary.totals.hosted_cost_usd, 0.0);
    assert_eq!(summary.models[0].hosted_cost_usd, 0.0);
}

fn requests_in(memory: &Memory) -> f64 {
    memory.buckets().iter().map(|b| b.get("requests").unwrap().as_f64().unwrap()).sum()
}

/// ts: retains queued mutations across a transient persistence failure
#[test]
fn retains_queued_mutations_across_a_transient_failure() {
    let memory = Arc::new(Memory { fail_first: true, ..Memory::default() });
    let s = store(memory.clone());
    assert!(s.record(&record("openai", "first-model")).unwrap_err().contains("temporary write failure"));
    s.record(&record("openai", "second-model")).unwrap();
    assert_eq!(s.summary("7d").unwrap().totals.requests, 2.0);
    assert_eq!(requests_in(&memory), 2.0);
}

/// ts: a burst inside the save window is written once and survives a reload after flush
#[test]
fn a_burst_inside_the_save_window_is_written_once() {
    let memory = Arc::new(Memory::default());
    let s = delayed(memory.clone(), Arc::default(), None);
    std::thread::scope(|scope| {
        for index in 0..30 {
            let s = &s;
            scope.spawn(move || s.record(&record("openai", &format!("model-{}", index % 3))).unwrap());
        }
    });
    assert_eq!(memory.saves.load(Ordering::SeqCst), 0);
    assert_eq!(s.summary("7d").unwrap().totals.requests, 30.0);
    s.flush().unwrap();
    assert_eq!(memory.saves.load(Ordering::SeqCst), 1);
    s.flush().unwrap();
    assert_eq!(memory.saves.load(Ordering::SeqCst), 1, "a clean store does not rewrite the ledger");
    assert_eq!(store(memory.clone()).summary("7d").unwrap().totals.requests, 30.0);
    assert_eq!(memory.buckets().len(), 3);
}

/// ts: a failed coalesced save is reported and retried without waiting for another request
#[test]
fn a_failed_coalesced_save_is_reported_and_retried() {
    let memory = Arc::new(Memory { fail_first: true, ..Memory::default() });
    let timers = Arc::new(ManualTimers::default());
    let failures = Arc::new(Mutex::new(Vec::new()));
    let s = delayed(memory.clone(), timers.clone(), Some(failures.clone()));
    s.record(&record("openai", "gpt-test")).unwrap();
    assert_eq!(timers.fire(), 1);
    assert!(failures.lock().unwrap()[0].contains("temporary write failure"));
    assert_eq!(timers.fire(), 1, "the failed save is retried on the same cadence");
    assert_eq!(requests_in(&memory), 1.0);
}

/// ts: usage recorded after the shutdown flush is still persisted
#[test]
fn usage_recorded_after_the_shutdown_flush_is_persisted() {
    let memory = Arc::new(Memory::default());
    let s = delayed(memory.clone(), Arc::default(), None);
    s.record(&record("openai", "chat-model")).unwrap();
    s.flush().unwrap();
    s.record(&record("fal", "image-model")).unwrap();
    s.record(&record("fal", "image-model")).unwrap();
    assert_eq!(store(memory).summary("7d").unwrap().totals.requests, 3.0);
}

/// ts: TTS accounting survives reload and keeps unknown cost and usage separate from zero
#[test]
fn tts_accounting_survives_reload() {
    let memory = Arc::new(Memory::default());
    let s = store(memory.clone());
    for status in [UsageRequestStatus::Completed, UsageRequestStatus::Failed, UsageRequestStatus::Cancelled] {
        let known = status == UsageRequestStatus::Completed;
        s.record(&tts_usage_record(&TtsUsageReport {
            model: "gemini-3.8-flash-tts".into(),
            status,
            input_tokens: known.then_some(2.0),
            output_tokens: known.then_some(3.0),
        }))
        .unwrap();
    }
    let t = store(memory.clone()).summary("all").unwrap().totals;
    assert_eq!((t.requests, t.tokens.total, t.unmetered_requests, t.unpriced_hosted_requests), (3.0, 5.0, 2.0, 3.0));
    assert_eq!((t.costed_requests, t.failed_requests, t.cancelled_requests), (0.0, 1.0, 1.0));
    let preview = tts_usage_record(&TtsUsageReport {
        model: "tts".into(),
        status: UsageRequestStatus::Completed,
        input_tokens: Some(1.0),
        output_tokens: None,
    });
    assert_eq!(preview.tokens, None);
    assert!(memory.buckets().iter().all(|b| b.get("source").unwrap().as_str() == Some("text-to-speech")));
}

fn priced(source: &str, provider_id: &str, model_id: &str, cost: f64) -> UsageRequestRecord {
    UsageRequestRecord {
        source: source.into(),
        cost_status: UsageCostStatus::Reported,
        cost_usd: Some(cost),
        ..record(provider_id, model_id)
    }
}

/// ts: cache warming charges survive reload and are included in user-visible usage totals
#[test]
fn cache_warming_charges_survive_reload() {
    let memory = Arc::new(Memory::default());
    store(memory.clone()).record(&priced("cache-warm", "fixture", "priced", 0.10003)).unwrap();
    let summary = store(memory.clone()).summary("7d").unwrap();
    assert_eq!(summary.totals.requests, 1.0);
    assert_eq!(summary.totals.hosted_cost_usd, 0.10003);
    assert_eq!(memory.buckets()[0].get("source").unwrap().as_str(), Some("cache-warm"));
}

/// ts: operation usage follows the selected provider deployment rather than the chat provider
#[test]
fn operation_usage_follows_the_selected_provider_deployment() {
    let hosted_chat = provider("hosted-chat", "https://chat.example/v1", Some("hosted"));
    let local_operation = provider("local-images", "http://127.0.0.1:9090/v1", None);
    let hosted_operation = provider("hosted-classifier", "http://localhost:9000/proxy", Some("hosted"));
    let s = store(Arc::new(Memory::default()));
    let operation = |provider: &str, model: &str, usage: Option<Usage>| OperationUsage {
        provider: provider.into(),
        provider_label: provider.into(),
        model: model.into(),
        model_label: "Operation model".into(),
        status: UsageRequestStatus::Completed,
        usage,
    };
    for model in ["image-model", "classifier-model"] {
        let local = model_operation_usage_record(
            &operation(&local_operation.id, model, None),
            &[hosted_chat.clone(), local_operation.clone()],
            "chat",
            false,
        );
        assert!(local.local);
        assert_eq!(local.cost_status, UsageCostStatus::NotApplicable);
        s.record(&local).unwrap();
    }
    let mut u = usage(10.0, 5.0, 0.0, 0.0, 15.0);
    u.cost = UsageCost { input: 0.1, output: 0.2, total: 0.3, ..UsageCost::default() };
    let hosted = model_operation_usage_record(
        &operation(&hosted_operation.id, "operation-model", Some(u)),
        &[local_operation.clone(), hosted_operation.clone()],
        "chat",
        false,
    );
    assert!(!hosted.local, "explicit hosted deployment wins even for a loopback proxy and local chat");
    assert_eq!(hosted.cost_status, UsageCostStatus::Reported);
    s.record(&hosted).unwrap();
    let unknown = model_operation_usage_record(
        &operation("unknown-provider", "operation-model", None),
        &[local_operation],
        "chat",
        false,
    );
    assert!(!unknown.local, "a local chat does not grant unknown operations local accounting");
    s.record(&unknown).unwrap();
    let t = s.summary("1y").unwrap().totals;
    assert_eq!((t.requests, t.local_requests, t.unpriced_hosted_requests, t.hosted_cost_usd), (4.0, 2.0, 1.0, 0.3));
    let fresh = model_operation_usage_record(
        &operation(&hosted_operation.id, "operation-model", None),
        &[hosted_operation],
        "chat",
        true,
    );
    assert!(fresh.local, "a host facade can supply its newer authoritative deployment snapshot");
    assert_eq!(fresh.cost_status, UsageCostStatus::NotApplicable);
}

/// ts: design run charges survive reload under their own source
#[test]
fn design_run_charges_survive_reload() {
    let memory = Arc::new(Memory::default());
    store(memory.clone()).record(&priced("design", "fixture", "priced", 0.25)).unwrap();
    let summary = store(memory.clone()).summary("7d").unwrap();
    assert_eq!((summary.totals.requests, summary.totals.hosted_cost_usd), (1.0, 0.25));
    assert_eq!(memory.buckets()[0].get("source").unwrap().as_str(), Some("design"));
}

/// ts: Create Images requests persist as their own privacy-safe usage source
#[test]
fn create_images_requests_persist_as_their_own_source() {
    let memory = Arc::new(Memory::default());
    store(memory.clone())
        .record(&priced("create-images", "openrouter", "google/gemini-3.1-flash-image", 0.039))
        .unwrap();
    let summary = store(memory.clone()).summary("7d").unwrap();
    assert_eq!((summary.totals.requests, summary.totals.hosted_cost_usd), (1.0, 0.039));
    assert_eq!(memory.buckets()[0].get("source").unwrap().as_str(), Some("create-images"));
}

/// Rust-only (origin/main #1124): usage recorded by the retired Telegram bridge still counts.
#[test]
fn usage_recorded_by_the_retired_telegram_bridge_still_counts() {
    let memory = Arc::new(Memory::default());
    store(memory.clone()).record(&priced("telegram", "openai", "gpt-test", 0.01)).unwrap();
    assert_eq!(memory.buckets()[0].get("source").unwrap().as_str(), Some("telegram"));
    let summary = store(memory).summary("1y").unwrap();
    assert_eq!(summary.totals.requests, 1.0);
}
