//! port-of: main/services/pi-cache-telemetry.test.ts

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AssistantEventStream, CancelSignal, StreamFn, StreamRequest};
use aiden_agent_runtime::cache_telemetry::{
    PROMPT_CACHE_TTL_MS, PromptCacheMissReport, PromptCacheMissSource, PromptCacheModelRef, PromptCacheOutcome,
    PromptCacheRequest, PromptCacheResponse, PromptCacheTelemetry, PromptCacheTelemetryStream,
    format_prompt_cache_miss_log, prompt_cache_warms_since_last_response,
};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::prompt_cache_lifetimes::PromptCacheConfig;
use aiden_pi_ai::{AssistantMessage, AssistantMessageEvent, Message, Model, ModelCost, StopReason, Usage, UsageCost};
use async_trait::async_trait;
use futures_util::StreamExt;
use pretty_assertions::assert_eq;
use sha2::{Digest, Sha256};

fn model_ref() -> PromptCacheModelRef {
    PromptCacheModelRef { provider: "acme".to_owned(), id: "large".to_owned(), cache_read_per_million: Some(0.3) }
}

fn other_model() -> PromptCacheModelRef {
    PromptCacheModelRef { provider: "acme".to_owned(), id: "small".to_owned(), cache_read_per_million: Some(0.1) }
}

fn message(value: &Value) -> Message {
    aiden_json::from_value_ref(value).expect("a message")
}

fn tool(name: &str, description: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "parameters": { "type": "object", "properties": { "path": { "type": "string" } } }
    })
}

fn read_tool() -> Value {
    tool("read", "Read a file")
}

fn write_tool() -> Value {
    tool("write", "Write a file")
}

fn sections(entries: &[(&str, &str)]) -> Value {
    Value::Object(entries.iter().map(|(name, text)| (*name, Value::from(*text))).collect::<Object>())
}

fn head_with(tools: Vec<Value>, sections: Value) -> Message {
    message(&json!({
        "role": "system",
        "content": "You are a helpful assistant.",
        "sections": sections,
        "toolsAdded": tools,
        "timestamp": 1
    }))
}

fn head_tools(tools: Vec<Value>) -> Message {
    let standard =
        sections(&[("workspace-context", "<workspace>repo</workspace>"), ("memory-recall", "<memory>none</memory>")]);
    head_with(tools, standard)
}

fn head() -> Message {
    head_tools(vec![read_tool(), write_tool()])
}

fn user(text: &str) -> Message {
    message(&json!({ "role": "user", "content": text, "timestamp": 2 }))
}

fn assistant_message(text: &str) -> AssistantMessage {
    AssistantMessage {
        timestamp: 3.0,
        provider: "acme".to_owned(),
        model: "large".to_owned(),
        ..aiden_agent_testkit::text_reply(text)
    }
}

fn assistant(text: &str) -> Message {
    Message::Assistant(assistant_message(text))
}

/// A response that billed `input` fresh tokens and read `cache_read` from cache.
fn response_from(
    model: &PromptCacheModelRef,
    at: f64,
    input: f64,
    cache_read: f64,
    cache_write: f64,
) -> PromptCacheResponse {
    PromptCacheResponse {
        provider: model.provider.clone(),
        model: model.id.clone(),
        timestamp: at,
        usage: Usage {
            input,
            cache_read,
            cache_write,
            cost: UsageCost {
                input: input * 3e-6,
                cache_read: cache_read * 0.3e-6,
                cache_write: cache_write * 3.75e-6,
                ..UsageCost::default()
            },
            ..Usage::default()
        },
    }
}

fn response(at: f64, input: f64, cache_read: f64, cache_write: f64) -> PromptCacheResponse {
    response_from(&model_ref(), at, input, cache_read, cache_write)
}

fn base_history() -> Vec<Message> {
    vec![head(), user("first question"), assistant("first answer"), user("second question")]
}

fn with_head(head: Message) -> Vec<Message> {
    let mut history = base_history();
    history[0] = head;
    history
}

fn grown(more: &[Message]) -> Vec<Message> {
    let mut history = base_history();
    history.extend_from_slice(more);
    history
}

/// Telemetry with a hand-driven clock.
struct Bench {
    clock: Arc<AtomicI64>,
    telemetry: PromptCacheTelemetry,
}

impl Bench {
    fn new() -> Self {
        let clock = Arc::new(AtomicI64::new(1_000));
        let read = Arc::clone(&clock);
        Self { clock, telemetry: PromptCacheTelemetry::new(Arc::new(move || read.load(Ordering::SeqCst) as f64), None) }
    }

    fn now(&self) -> f64 {
        self.clock.load(Ordering::SeqCst) as f64
    }

    fn pass(&self, ms: f64) {
        self.clock.fetch_add(ms as i64, Ordering::SeqCst);
    }

    /// One request and its response, stamped now.
    fn send(
        &self,
        chat: &str,
        messages: &[Message],
        input: f64,
        cache_read: f64,
        cache_write: f64,
    ) -> Option<PromptCacheMissReport> {
        self.send_to(chat, messages, &model_ref(), None, (input, cache_read, cache_write))
    }

    fn send_to(
        &self,
        chat: &str,
        messages: &[Message],
        model: &PromptCacheModelRef,
        cache_ttl_ms: Option<f64>,
        (input, cache_read, cache_write): (f64, f64, f64),
    ) -> Option<PromptCacheMissReport> {
        self.telemetry
            .begin_request(
                chat,
                &PromptCacheRequest { messages, model: model.clone(), cache_retention: None, cache_ttl_ms },
            )
            .complete(&response_from(model, self.now(), input, cache_read, cache_write))
            .miss()
    }
}

/// Warm the chat with one request that wrote its prefix to the cache, then send `messages` and bill
/// it as a full miss.
fn miss_with(
    messages: &[Message],
    model: &PromptCacheModelRef,
    idle_ms: f64,
    cache_ttl_ms: Option<f64>,
) -> PromptCacheMissReport {
    let bench = Bench::new();
    assert_eq!(bench.send("chat-1", &base_history(), 200.0, 0.0, 20_000.0), None);
    bench.pass(idle_ms);
    bench.send_to("chat-1", messages, model, cache_ttl_ms, (20_500.0, 0.0, 0.0)).expect("a miss")
}

fn miss_after(messages: &[Message]) -> PromptCacheMissReport {
    miss_with(messages, &model_ref(), 30_000.0, None)
}

fn section(name: &str) -> PromptCacheMissSource {
    PromptCacheMissSource::System(name.to_owned())
}

/// ts: a changed tool description is attributed to the tools section
#[test]
fn a_changed_tool_description_is_attributed_to_the_tools_section() {
    let miss = miss_after(&with_head(head_tools(vec![tool("read", "Read a file from the workspace"), write_tool()])));
    assert_eq!(miss.source, PromptCacheMissSource::Tools);
    assert!(miss.missed_tokens > 1_024.0);
}

/// ts: a changed system section names that section
#[test]
fn a_changed_system_section_names_that_section() {
    let changed = sections(&[
        ("workspace-context", "<workspace>repo</workspace>"),
        ("memory-recall", "<memory>a new recollection</memory>"),
    ]);
    let miss = miss_after(&with_head(head_with(vec![read_tool(), write_tool()], changed)));
    assert_eq!(miss.source, section("memory-recall"));
    assert_eq!(miss.source.to_string(), "system:memory-recall");
}

/// ts: a per-generation nonce on a section name is not reported as part of the label
#[test]
fn a_per_generation_nonce_on_a_section_name_is_not_reported() {
    let with_section = |name: &str, text: &str| {
        let sections = sections(&[("workspace-context", "<workspace>repo</workspace>"), (name, text)]);
        vec![head_with(vec![read_tool(), write_tool()], sections), user("q")]
    };
    let bench = Bench::new();
    let first = with_section("agents-instructions-0f8b2c1e-1111-4a2b-9c3d-aaaaaaaaaaaa", "rules");
    assert_eq!(bench.send("c", &first, 100.0, 0.0, 9_000.0), None);
    bench.pass(1_000.0);
    let second = with_section("agents-instructions-0f8b2c1e-2222-4a2b-9c3d-bbbbbbbbbbbb", "new rules");
    let miss = bench.send("c", &second, 9_100.0, 0.0, 0.0).expect("a miss");
    assert_eq!(miss.source, section("agents-instructions"));
}

/// ts: an edited earlier message is attributed to messages at its transcript index
#[test]
fn an_edited_earlier_message_is_attributed_to_messages_at_its_index() {
    let mut edited = grown(&[assistant("second answer"), user("third question")]);
    edited[2] = assistant("first answer, trimmed");
    let miss = miss_after(&edited);
    assert_eq!(miss.source, PromptCacheMissSource::Messages);
    assert_eq!(miss.message_index, Some(2));
    assert_eq!(miss.message_role, Some("assistant"));
}

/// ts: a model switch is attributed to the model even when the transcript also grew
#[test]
fn a_model_switch_is_attributed_to_the_model() {
    let miss = miss_with(&grown(&[assistant("second answer"), user("third")]), &other_model(), 30_000.0, None);
    assert_eq!(miss.source, PromptCacheMissSource::Model);
    assert!(miss.model_changed);
}

/// ts: an unchanged prefix after an idle gap past the cache lifetime is a TTL lapse
#[test]
fn an_unchanged_prefix_after_a_long_idle_gap_is_a_ttl_lapse() {
    let messages = grown(&[assistant("second answer"), user("third")]);
    let miss = miss_with(&messages, &model_ref(), PROMPT_CACHE_TTL_MS + 1.0, None);
    assert_eq!(miss.source, PromptCacheMissSource::Ttl);
    assert!(miss.idle_ms > PROMPT_CACHE_TTL_MS);
}

/// ts: the TTL verdict follows the model's documented cache lifetime
#[test]
fn the_ttl_verdict_follows_the_models_documented_lifetime() {
    let messages = grown(&[assistant("second answer"), user("third")]);
    let source = |minutes: f64, ttl_minutes: f64| {
        miss_with(&messages, &model_ref(), minutes * 60_000.0, Some(ttl_minutes * 60_000.0)).source
    };
    assert_eq!(source(10.0, 30.0), PromptCacheMissSource::Unknown, "a 30-minute cache was still alive");
    assert_eq!(source(31.0, 30.0), PromptCacheMissSource::Ttl);
    assert_eq!(source(10.0, 0.0), PromptCacheMissSource::Ttl, "no documented lifetime falls back to Pi's");
}

/// ts: an unchanged prefix that still missed inside the cache lifetime is not blamed on any section
#[test]
fn an_unchanged_prefix_inside_the_lifetime_is_not_blamed_on_a_section() {
    let messages = grown(&[assistant("second answer"), user("third")]);
    assert_eq!(miss_with(&messages, &model_ref(), 10_000.0, None).source, PromptCacheMissSource::Unknown);
}

/// ts: an appended turn that read its prefix from cache is not a miss
#[test]
fn an_appended_turn_that_read_its_prefix_is_not_a_miss() {
    let bench = Bench::new();
    bench.send("c", &base_history(), 200.0, 0.0, 20_000.0);
    bench.pass(5_000.0);
    assert_eq!(bench.send("c", &grown(&[assistant("a"), user("b")]), 600.0, 20_100.0, 0.0), None);
    assert_eq!(bench.telemetry.last_miss("c"), None);
}

/// ts: a miss within the cache breakpoint noise floor is ignored
#[test]
fn a_miss_within_the_noise_floor_is_ignored() {
    let bench = Bench::new();
    bench.send("c", &base_history(), 100.0, 0.0, 20_000.0);
    bench.pass(5_000.0);
    assert_eq!(bench.send("c", &grown(&[assistant("a"), user("b")]), 1_000.0, 19_500.0, 0.0), None);
}

/// ts: a provider that never reports cache usage never produces misses
#[test]
fn a_provider_that_never_reports_cache_usage_never_misses() {
    let bench = Bench::new();
    bench.send("c", &base_history(), 20_000.0, 0.0, 0.0);
    bench.pass(5_000.0);
    assert_eq!(bench.send("c", &with_head(head_tools(vec![read_tool()])), 20_000.0, 0.0, 0.0), None);
}

/// ts: a cache-warming read restarts the cache lifetime
#[test]
fn a_cache_warming_read_restarts_the_lifetime() {
    let bench = Bench::new();
    bench.send("c", &base_history(), 200.0, 0.0, 20_000.0);
    bench.pass(PROMPT_CACHE_TTL_MS - 10_000.0);
    bench.telemetry.observe_warm("c", &response(bench.now(), 1.0, 20_200.0, 0.0));
    bench.pass(PROMPT_CACHE_TTL_MS - 10_000.0);
    let miss = bench.send("c", &grown(&[assistant("a"), user("b")]), 20_500.0, 0.0, 0.0).expect("a miss");
    assert_eq!(miss.source, PromptCacheMissSource::Unknown);
    assert!(miss.idle_ms < PROMPT_CACHE_TTL_MS);
}

/// ts: a later request that reads from the cache clears the last miss
#[test]
fn a_later_cache_read_clears_the_last_miss() {
    let bench = Bench::new();
    bench.send("c", &base_history(), 200.0, 0.0, 20_000.0);
    bench.pass(5_000.0);
    let mut fewer_tools = with_head(head_tools(vec![read_tool()]));
    bench.send("c", &fewer_tools, 200.0, 0.0, 20_300.0);
    assert_eq!(bench.telemetry.last_miss("c").map(|miss| miss.source), Some(PromptCacheMissSource::Tools));
    bench.pass(5_000.0);
    fewer_tools.extend([assistant("a"), user("b")]);
    bench.send("c", &fewer_tools, 400.0, 20_500.0, 0.0);
    assert_eq!(bench.telemetry.last_miss("c"), None);
}

/// ts: a reset clears the last miss
#[test]
fn a_reset_clears_the_last_miss() {
    let bench = Bench::new();
    bench.send("c", &base_history(), 200.0, 0.0, 20_000.0);
    bench.pass(1_000.0);
    bench.send_to("c", &base_history(), &other_model(), None, (20_500.0, 0.0, 0.0));
    assert_eq!(bench.telemetry.last_miss("c").map(|miss| miss.source), Some(PromptCacheMissSource::Model));
    bench.telemetry.reset("c");
    assert_eq!(bench.telemetry.last_miss("c"), None);
}

/// ts: a warm recorded before the latest request does not roll its lifetime back
#[test]
fn a_stale_warm_does_not_roll_the_lifetime_back() {
    let bench = Bench::new();
    let stale = response(bench.now() - 500.0, 1.0, 20_000.0, 0.0);
    bench.send("c", &base_history(), 200.0, 0.0, 20_000.0);
    bench.pass(PROMPT_CACHE_TTL_MS - 10_000.0);
    bench.telemetry.observe_warm("c", &response(bench.now(), 1.0, 20_200.0, 0.0));
    bench.telemetry.observe_warm("c", &stale);
    bench.pass(PROMPT_CACHE_TTL_MS - 10_000.0);
    let miss = bench.send("c", &grown(&[assistant("a"), user("b")]), 20_500.0, 0.0, 0.0).expect("a miss");
    assert!(miss.idle_ms < PROMPT_CACHE_TTL_MS, "idle time runs from the latest warm");
}

/// ts: session warms are read back from the latest response or compaction
#[test]
fn session_warms_are_read_back_from_the_latest_response_or_compaction() {
    let usage = json!({
        "input": 1, "cacheRead": 9_000, "cacheWrite": 0,
        "cost": { "input": 0, "cacheRead": 0, "cacheWrite": 0 }
    });
    let warm = |second: u32| {
        json!({
            "type": "usage", "kind": "cache_warm", "provider": "acme", "model": "large",
            "usage": usage.clone(), "timestamp": format!("1970-01-01T00:00:0{second}.000Z")
        })
    };
    let answer = json!({ "type": "message", "message": { "role": "assistant" } });
    let tool_result = json!({ "type": "message", "message": { "role": "toolResult" } });
    let summary = json!({
        "type": "usage", "kind": "compaction_summary", "provider": "acme", "model": "large", "usage": usage.clone()
    });
    let warms =
        prompt_cache_warms_since_last_response(&[warm(1), answer.clone(), warm(2), tool_result, summary, warm(3)]);
    assert_eq!(warms.iter().map(|warm| warm.timestamp).collect::<Vec<_>>(), [2_000.0, 3_000.0]);
    assert_eq!(warms[0].usage.cache_read, 9_000.0);
    assert_eq!(prompt_cache_warms_since_last_response(&[warm(1), json!({ "type": "compaction" })]), []);
    assert_eq!(prompt_cache_warms_since_last_response(&[answer]), []);
}

/// ts: section hashes are salted, so a guessed text cannot be confirmed from a log line
#[test]
fn section_hashes_are_salted() {
    let mut edited = base_history();
    edited[1] = user("yes");
    let miss = miss_after(&edited);
    assert_eq!(miss.source, PromptCacheMissSource::Messages);
    let unsalted: String =
        Sha256::digest(aiden_json::to_string(&json!({ "role": "user", "content": "yes" })).as_bytes())
            .iter()
            .take(6)
            .map(|byte| format!("{byte:02x}"))
            .collect();
    let current = miss.current_hash.expect("a hash");
    assert_eq!(current.len(), 12);
    assert_ne!(current, unsalted);
}

/// ts: after a reset the next request has nothing to compare and is not a miss
#[test]
fn after_a_reset_the_next_request_is_not_a_miss() {
    let bench = Bench::new();
    bench.send("c", &base_history(), 200.0, 0.0, 20_000.0);
    bench.telemetry.reset("c");
    bench.pass(1_000.0);
    let compacted = [head(), user("summary of earlier work"), user("next")];
    assert_eq!(bench.send("c", &compacted, 4_000.0, 0.0, 4_000.0), None);
}

/// ts: chats are tracked independently
#[test]
fn chats_are_tracked_independently() {
    let bench = Bench::new();
    bench.send("a", &base_history(), 200.0, 0.0, 20_000.0);
    bench.pass(1_000.0);
    let first = bench.send("b", &[head_tools(vec![read_tool()]), user("hi")], 20_000.0, 0.0, 1.0);
    assert_eq!(first, None, "the first request in another chat has no previous request");
    assert_eq!(bench.telemetry.last_miss("a"), None);
}

/// ts: the miss log carries labels and hashes but none of the transcript text
#[test]
fn the_miss_log_carries_none_of_the_transcript_text() {
    let mut edited = base_history();
    edited[1] = user("the launch code is swordfish");
    let miss = miss_after(&edited);
    assert_eq!(miss.source, PromptCacheMissSource::Messages);
    let line = format_prompt_cache_miss_log(&miss);
    assert!(line.contains("source=messages"), "{line}");
    assert!(line.contains("index=1"), "{line}");
    assert!(!line.contains("swordfish"));
    let report = aiden_json::to_string(&aiden_json::to_value(&miss).unwrap());
    assert!(report.contains("\"source\":\"messages\""), "{report}");
    assert!(!report.contains("swordfish"), "the report holds no transcript text");
}

/// Answers each request with the next scripted response.
struct Scripted {
    responses: Vec<AssistantMessage>,
    calls: AtomicUsize,
}

impl Scripted {
    fn new(responses: &[PromptCacheResponse]) -> Arc<Self> {
        let responses = responses
            .iter()
            .map(|response| AssistantMessage {
                timestamp: response.timestamp,
                usage: response.usage.clone(),
                ..assistant_message("reply")
            })
            .collect();
        Arc::new(Self { responses, calls: AtomicUsize::new(0) })
    }
}

#[async_trait]
impl StreamFn for Scripted {
    async fn stream(&self, _request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let message = self.responses[self.calls.fetch_add(1, Ordering::SeqCst)].clone();
        Ok(Box::pin(futures_util::stream::iter([AssistantMessageEvent::Done { reason: StopReason::Stop, message }])))
    }
}

fn stream_model() -> Model {
    Model {
        provider: "acme".to_owned(),
        id: "large".to_owned(),
        api: "openai-responses".to_owned(),
        cost: ModelCost { input: 3.0, output: 15.0, cache_read: 0.3, cache_write: 3.75, ..ModelCost::default() },
        ..Model::default()
    }
}

/// One request through `stream`; its final reply.
async fn ask(stream: &dyn StreamFn, model: &Model, messages: Vec<Message>) -> AssistantMessage {
    let mut events = stream
        .stream(StreamRequest {
            model: model.clone(),
            messages,
            reasoning: None,
            api_key: None,
            session_id: None,
            cache_retention: None,
            disable_continuation: false,
            tool_choice: None,
            signal: CancelSignal::new(),
        })
        .await
        .unwrap();
    while let Some(event) = events.next().await {
        if let AssistantMessageEvent::Done { message, .. } = event {
            return message;
        }
    }
    panic!("the stream has a reply")
}

/// The wrapped stream and what it reported: each miss's source, or "cleared".
fn observed(
    inner: Arc<Scripted>,
    telemetry: &PromptCacheTelemetry,
) -> (PromptCacheTelemetryStream, Arc<Mutex<Vec<String>>>) {
    let heard: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&heard);
    let stream = PromptCacheTelemetryStream::new(
        inner,
        telemetry.clone(),
        "c",
        Some(Arc::new(move |outcome| {
            log.lock().unwrap().push(match outcome {
                PromptCacheOutcome::Miss(miss) => miss.source.to_string(),
                PromptCacheOutcome::Cleared => "cleared".to_owned(),
                PromptCacheOutcome::Quiet => "quiet".to_owned(),
            });
        })),
    );
    (stream, heard)
}

/// ts: the stream wrapper reports a miss once the response settles and passes the stream through
#[tokio::test]
async fn the_stream_wrapper_reports_a_miss_and_passes_the_stream_through() {
    let bench = Bench::new();
    let inner = Scripted::new(&[response(1_000.0, 200.0, 0.0, 20_000.0), response(2_000.0, 20_500.0, 0.0, 0.0)]);
    let (wrapped, heard) = observed(inner.clone(), &bench.telemetry);
    ask(&wrapped, &stream_model(), base_history()).await;
    bench.pass(1_000.0);
    let second = ask(&wrapped, &stream_model(), with_head(head_tools(vec![write_tool()]))).await;
    assert_eq!(second, inner.responses[1], "the caller gets the inner stream's result");
    assert_eq!(*heard.lock().unwrap(), ["tools"]);
    assert_eq!(bench.telemetry.last_miss("c").map(|miss| miss.source), Some(PromptCacheMissSource::Tools));
}

/// ts: the stream wrapper takes the cache lifetime from the model and reports when a miss clears
#[tokio::test]
async fn the_stream_wrapper_takes_the_lifetime_from_the_model_and_reports_a_cleared_miss() {
    let bench = Bench::new();
    let inner = Scripted::new(&[
        response(1_000.0, 200.0, 0.0, 20_000.0),
        response(1_000.0 + 10.0 * 60_000.0, 20_500.0, 0.0, 0.0),
        response(1_000.0 + 11.0 * 60_000.0, 400.0, 20_600.0, 0.0),
    ]);
    let (wrapped, heard) = observed(inner, &bench.telemetry);
    // A model that declares a 30-minute short cache.
    let model = Model { prompt_cache: Some(PromptCacheConfig { short: Some(1_800.0), long: None }), ..stream_model() };
    ask(&wrapped, &model, base_history()).await;
    bench.pass(10.0 * 60_000.0);
    ask(&wrapped, &model, grown(&[assistant("a"), user("b")])).await;
    assert_eq!(*heard.lock().unwrap(), ["unknown"], "ten idle minutes do not outlive a 30-minute cache");
    ask(&wrapped, &model, grown(&[assistant("a"), user("b"), assistant("c"), user("d")])).await;
    assert_eq!(*heard.lock().unwrap(), ["unknown", "cleared"]);
    assert_eq!(bench.telemetry.last_miss("c"), None);
}
