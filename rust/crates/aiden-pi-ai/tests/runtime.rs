//! Behaviour the byte goldens do not reach: SSE framing across chunk boundaries, tolerant JSON,
//! the `ureq` transport against loopback servers (including abort), Anthropic OAuth refresh,
//! the faux provider and the bundled catalog.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on malformed fixtures")]

use std::sync::Arc;
use std::time::Duration;

use aiden_core::FakeClock;
use aiden_fake_provider::{FakeProvider, LM_STUDIO_PROVIDER_ID};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::auth::{self, refresh_anthropic_token_at};
use aiden_pi_ai::catalog::{builtin_model, builtin_models};
use aiden_pi_ai::faux::{FauxProvider, faux_assistant_message, faux_model, faux_text, faux_thinking, faux_tool_call};
use aiden_pi_ai::json_parse::{parse_streaming_json, parse_tool_call_arguments};
use aiden_pi_ai::models::calculate_cost;
use aiden_pi_ai::sse::SseDecoder;
use aiden_pi_ai::streaming_json::StreamingJsonParser;
use aiden_pi_ai::transport::{Client, stream_simple};
use aiden_pi_ai::{
    AbortHandle, AssistantMessageEvent, Content, Context, Message, MessageContent, Model, ModelCost,
    SimpleStreamOptions, StopReason, Tool, Usage, UserMessage,
};
use aiden_testkit::net::{FakeHttp, Response};

#[path = "runtime/codex.rs"]
mod codex;

const NOW: i64 = 1_767_225_600_000;

fn client() -> Client {
    Client::new(Arc::new(FakeClock::new(NOW)))
}

fn user(text: &str) -> Context {
    Context {
        system_prompt: Some("Be brief.".to_owned()),
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Text(text.to_owned()),
            timestamp: NOW as f64,
        })],
        tools: None,
    }
}

/// The fake provider only applies failure and streamed scripts to agent turns, which carry tools.
fn agent_turn(text: &str) -> Context {
    Context {
        tools: Some(vec![Tool {
            name: "read".to_owned(),
            description: "Read a file.".to_owned(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
            constrained_sampling: None,
        }]),
        ..user(text)
    }
}

fn lm_studio_model(base_url: String) -> Model {
    Model {
        id: "aiden-e2e-vision".to_owned(),
        name: "Aiden E2E Vision".to_owned(),
        api: "openai-completions".to_owned(),
        provider: LM_STUDIO_PROVIDER_ID.to_owned(),
        base_url,
        reasoning: false,
        input: vec!["text".to_owned()],
        cost: ModelCost::default(),
        context_window: 32_768.0,
        max_tokens: 4_096.0,
        ..Model::default()
    }
}

fn options() -> SimpleStreamOptions {
    SimpleStreamOptions { api_key: Some("lm-studio".to_owned()), ..SimpleStreamOptions::default() }
}

fn kinds(events: &[AssistantMessageEvent]) -> Vec<&'static str> {
    events.iter().map(AssistantMessageEvent::kind).collect()
}

fn final_message(events: &[AssistantMessageEvent]) -> &aiden_pi_ai::AssistantMessage {
    match events.last() {
        Some(AssistantMessageEvent::Done { message, .. }) => message,
        Some(AssistantMessageEvent::Error { error, .. }) => error,
        other => panic!("no terminal event: {other:?}"),
    }
}

fn text_of(message: &aiden_pi_ai::AssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|c| match c {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect()
}

// --- SSE ---------------------------------------------------------------------------------------

#[test]
fn sse_frames_survive_any_chunk_boundary_including_split_crlf_and_utf8() {
    let body = "event: message_start\r\ndata: {\"a\":\"Ünï ✓ 😀\"}\r\n\r\n: keep-alive\n\ndata: line one\ndata:line two\r\rdata: [DONE]\n\n";
    let bytes = body.as_bytes();
    let whole = {
        let mut d = SseDecoder::new();
        let mut frames = d.push(bytes);
        frames.extend(d.finish(false));
        frames
    };
    assert_eq!(whole.len(), 3);
    assert_eq!(whole[0].event.as_deref(), Some("message_start"));
    assert_eq!(whole[0].data, "{\"a\":\"Ünï ✓ 😀\"}");
    assert_eq!(whole[1].data, "line one\nline two");
    assert_eq!(whole[2].data, "[DONE]");
    for size in 1..=7 {
        let mut d = SseDecoder::new();
        let mut frames = Vec::new();
        for chunk in bytes.chunks(size) {
            frames.extend(d.push(chunk));
        }
        frames.extend(d.finish(false));
        assert_eq!(frames, whole, "chunk size {size}");
    }
}

#[test]
fn sse_a_bare_trailing_cr_ends_the_last_line() {
    let mut d = SseDecoder::new();
    assert!(d.push(b"event: error\r\ndata: {\"type\":\"message_stop\"}\r").is_empty());
    let frames = d.finish(true);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].event.as_deref(), Some("error"));
    assert_eq!(frames[0].data, "{\"type\":\"message_stop\"}");
    assert!(frames[0].raw.iter().all(|line| !line.ends_with('\r')));
}

#[test]
fn sse_trailing_event_without_blank_line_flushes_only_when_asked() {
    let mut anthropic = SseDecoder::new();
    assert!(anthropic.push(b"event: message_stop\ndata: {}").is_empty());
    let flushed = anthropic.finish(true);
    assert_eq!(flushed.len(), 1);
    assert_eq!(flushed[0].event.as_deref(), Some("message_stop"));

    let mut openai = SseDecoder::new();
    assert!(openai.push(b"data: {\"x\":1}").is_empty());
    assert!(openai.finish(false).is_empty());
}

// --- Tolerant JSON ---------------------------------------------------------------------------

#[test]
fn streaming_json_snapshots_grow_with_each_fragment() {
    let mut parser = StreamingJsonParser::default();
    let mut snapshots = Vec::new();
    for piece in ["{\"pa", "th\": \"src/ma", "in.rs\", \"lim", "it\": 4", "0}"] {
        parser.append(piece);
        snapshots.push(parser.snapshot().map(|v| aiden_json::to_string(&v)));
    }
    assert_eq!(snapshots.last().cloned().flatten().as_deref(), Some("{\"path\":\"src/main.rs\",\"limit\":40}"));
    // A partial string value is visible before its closing quote.
    assert!(snapshots[1].as_deref().is_some_and(|s| s.contains("src/ma")), "{snapshots:?}");
    assert_eq!(aiden_json::to_string(&parse_streaming_json("{\"a\": [1, 2")), "{\"a\":[1,2]}");
    assert_eq!(aiden_json::to_string(&parse_streaming_json("")), "{}");
}

#[test]
fn malformed_tool_arguments_report_the_received_text() {
    let (args, error) = parse_tool_call_arguments("{\"path\": \"a\", }}");
    let error = error.expect("malformed arguments report an error");
    assert!(error.ends_with("\n\nReceived arguments:\n{\"path\": \"a\", }}"), "{error}");
    assert!(args.is_empty() || args.get("path").is_some());
    let (args, error) = parse_tool_call_arguments("{\"command\":\"ls\"}");
    assert_eq!(error, None);
    assert_eq!(args.get("command").and_then(Value::as_str), Some("ls"));
}

// --- Transport over loopback -----------------------------------------------------------------

#[test]
fn stream_simple_streams_a_reply_from_the_fake_provider() {
    let fake = FakeProvider::start().expect("fake provider starts");
    let model = lm_studio_model(fake.base_url());
    fake.answer_tool_free_completions("Say hi", "Hi from loopback.", None).expect("scripted");
    let stream = stream_simple(&client(), &model, &user("Say hi"), &options(), AbortHandle::new()).expect("starts");
    let events: Vec<AssistantMessageEvent> = stream.collect();
    assert_eq!(kinds(&events).first(), Some(&"start"));
    assert_eq!(kinds(&events).last(), Some(&"done"));
    let message = final_message(&events);
    assert_eq!(text_of(message), "Hi from loopback.");
    assert_eq!(message.stop_reason, StopReason::Stop);
    assert_eq!(message.timestamp, NOW as f64);
    let requests = fake.requests();
    let request = requests.last().expect("one completion request");
    assert_eq!(request.header("authorization"), Some("Bearer lm-studio"));
    let body = &request.body;
    assert_eq!(body.get("model").and_then(Value::as_str), Some("aiden-e2e-vision"));
    assert_eq!(body.get("stream").and_then(Value::as_bool), Some(true));
}

#[test]
fn stream_simple_reports_http_failures_as_a_single_error_event() {
    let fake = FakeProvider::start().expect("fake provider starts");
    let model = lm_studio_model(fake.base_url());
    fake.fail_completions("Break", 1, 503).expect("scripted");
    let events: Vec<AssistantMessageEvent> =
        stream_simple(&client(), &model, &agent_turn("Break"), &options(), AbortHandle::new())
            .expect("starts")
            .collect();
    assert_eq!(kinds(&events), vec!["error"]);
    let error = final_message(&events);
    assert_eq!(error.stop_reason, StopReason::Error);
    assert!(error.error_message.as_deref().is_some_and(|m| m.starts_with("503")), "{:?}", error.error_message);
}

/// rust-only: a refused key that the server repeats is not in the error, also not in a stream.
#[test]
fn an_error_never_shows_a_registered_key() {
    let key = "hazel-otter-ninety-drums";
    aiden_shared::redaction::replace_secret_group("pi-ai-runtime-test", [key]);
    let error_of = |status: u16, body: String| {
        let server = FakeHttp::start(move |_| {
            Response::text(status, body.clone()).with_header("content-type", "text/event-stream")
        });
        let model = lm_studio_model(server.url());
        let events: Vec<AssistantMessageEvent> =
            stream_simple(&client(), &model, &user("Hello"), &options(), AbortHandle::new()).expect("starts").collect();
        final_message(&events).error_message.clone().expect("an error")
    };
    assert_eq!(error_of(401, format!("no account for {key}")), "401 no account for [redacted]");
    // The page is cut after 4000 characters, in the middle of the key.
    let page = format!("{{\"error\":{{\"code\":\"{}{key}\"}}}}", "x".repeat(3980));
    let cut = error_of(401, page);
    assert!(!cut.contains("hazel"), "{cut}");
    let streamed = error_of(200, format!("data: {{\"error\":{{\"message\":\"bad key {key}\"}}}}\n\n"));
    assert!(streamed.contains("bad key") && !streamed.contains(key), "{streamed}");
    aiden_shared::redaction::clear_secret_group("pi-ai-runtime-test");
}

#[test]
fn stream_simple_reports_a_refused_connection() {
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    };
    let model = lm_studio_model(format!("http://127.0.0.1:{closed}/v1"));
    let events: Vec<AssistantMessageEvent> =
        stream_simple(&client(), &model, &user("Hello"), &options(), AbortHandle::new()).expect("starts").collect();
    assert_eq!(kinds(&events), vec!["error"]);
    let message = final_message(&events).error_message.clone().unwrap_or_default();
    assert!(message.starts_with("Connection error."), "{message}");
}

#[test]
fn abort_mid_stream_ends_with_an_aborted_error_keeping_the_partial_text() {
    let fake = FakeProvider::start().expect("fake provider starts");
    let model = lm_studio_model(fake.base_url());
    let reply = fake.enqueue_streamed_reply("Stream slowly").expect("scripted");
    reply.push("Partial ");
    let abort = AbortHandle::new();
    let mut stream =
        stream_simple(&client(), &model, &agent_turn("Stream slowly"), &options(), abort.clone()).expect("starts");
    let mut events = Vec::new();
    while let Ok(Some(event)) = stream.next_event_timeout(Duration::from_secs(10)) {
        let saw_text = matches!(event, AssistantMessageEvent::TextDelta { .. });
        events.push(event);
        if saw_text {
            abort.abort();
        }
    }
    let last = events.last().expect("terminal event");
    match last {
        AssistantMessageEvent::Error { reason, error } => {
            assert_eq!(*reason, StopReason::Aborted);
            assert_eq!(error.error_message.as_deref(), Some("Request was aborted"));
            assert_eq!(text_of(error), "Partial ");
        }
        other => panic!("expected an aborted error, got {other:?}"),
    }
    reply.finish(false);
}

#[test]
fn abort_before_the_request_is_sent_never_reaches_the_server() {
    let fake = FakeProvider::start().expect("fake provider starts");
    let model = lm_studio_model(fake.base_url());
    let abort = AbortHandle::new();
    abort.abort();
    let events: Vec<AssistantMessageEvent> =
        stream_simple(&client(), &model, &user("Never"), &options(), abort).expect("starts").collect();
    assert_eq!(kinds(&events), vec!["error"]);
    match &events[0] {
        AssistantMessageEvent::Error { reason, error } => {
            assert_eq!(*reason, StopReason::Aborted);
            assert_eq!(error.error_message.as_deref(), Some("Request was aborted."));
        }
        other => panic!("{other:?}"),
    }
    assert!(fake.requests().iter().all(|r| r.url != "/v1/chat/completions"));
}

#[test]
fn a_missing_api_key_fails_synchronously_like_pi() {
    let model = lm_studio_model("http://127.0.0.1:9/v1".to_owned());
    let anthropic = Model { api: "anthropic-messages".to_owned(), provider: "anthropic".to_owned(), ..model.clone() };
    let result = stream_simple(&client(), &anthropic, &user("x"), &SimpleStreamOptions::default(), AbortHandle::new());
    assert!(result.is_err());
    let unknown = Model { api: "bedrock-converse".to_owned(), ..model };
    let error = stream_simple(&client(), &unknown, &user("x"), &options(), AbortHandle::new()).err();
    assert_eq!(error.as_deref(), Some("No API provider registered for api: bedrock-converse"));
}

// --- Anthropic OAuth refresh -------------------------------------------------------------------

#[test]
fn oauth_refresh_posts_the_public_client_and_computes_expiry() {
    let server = FakeHttp::start(|_| {
        Response::json("{\"access_token\":\"sk-ant-oat01-new\",\"refresh_token\":\"rt-new\",\"expires_in\":3600}")
    });
    let url = format!("{}/v1/oauth/token", server.url());
    let clock = FakeClock::new(NOW);
    let credential = refresh_anthropic_token_at(&url, &clock, "rt-old").expect("refresh succeeds");
    assert_eq!(credential.kind, "oauth");
    assert_eq!(credential.access.as_str(), Some("sk-ant-oat01-new"));
    assert_eq!(credential.refresh.as_str(), Some("rt-new"));
    assert_eq!(credential.expires, NOW as f64 + 3_600_000.0 - 300_000.0);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/v1/oauth/token");
    assert_eq!(requests[0].header("content-type"), Some("application/json"));
    let body = aiden_json::parse(&requests[0].body_text()).expect("JSON body");
    let expected = json!({
        "grant_type": "refresh_token",
        "client_id": auth::anthropic_client_id(),
        "refresh_token": "rt-old",
    });
    aiden_testkit::assert_json_eq(&body, &expected);
    assert_eq!(auth::anthropic_client_id().len(), 36);
    assert!(auth::ANTHROPIC_TOKEN_URL.starts_with("https://"));
}

#[test]
fn oauth_refresh_failures_carry_status_and_url_but_not_the_answer() {
    let server = FakeHttp::start(|_| Response::text(400, "{\"error\":\"invalid_grant\"}"));
    let url = format!("{}/v1/oauth/token", server.url());
    let error = refresh_anthropic_token_at(&url, &FakeClock::new(NOW), "rt-old").expect_err("400 fails");
    assert_eq!(
        error,
        format!(
            "Anthropic token refresh request failed. url={url}; details=Error: HTTP request failed. status=400; url={url}; error=invalid_grant"
        )
    );
    // Cut off after both new tokens: Pi's text for it holds them.
    let bad_json = FakeHttp::start(|_| {
        Response::json(r#"{"access_token":"zq7Wm-Access","refresh_token":"rT9-Refresh","expires_in":28"#)
    });
    let url = format!("{}/token", bad_json.url());
    let error = refresh_anthropic_token_at(&url, &FakeClock::new(NOW), "rt").expect_err("invalid JSON fails");
    assert!(
        error.starts_with(&format!(
            "Anthropic token refresh returned invalid JSON. status=200; url={url}; details=SyntaxError: "
        )),
        "{error}"
    );
    assert!(!error.contains("zq7Wm") && !error.contains("rT9"), "{error}");
}

// --- Faux provider ---------------------------------------------------------------------------

#[test]
fn faux_replies_stream_in_order_then_report_an_empty_queue() {
    let faux = FauxProvider::new();
    let mut args = Object::new();
    args.insert("path", Value::from("README.md"));
    faux.set_responses(vec![
        faux_assistant_message(
            vec![
                faux_thinking("Plan the read."),
                faux_text("Reading the readme now."),
                faux_tool_call("call_1", "read", args),
            ],
            StopReason::ToolUse,
            0.0,
        ),
        faux_assistant_message(vec![faux_text("Done.")], StopReason::Stop, 0.0),
    ]);
    let client = client().with_faux(faux.clone());
    let model = faux_model();
    let first: Vec<AssistantMessageEvent> =
        stream_simple(&client, &model, &user("go"), &options(), AbortHandle::new()).expect("faux starts").collect();
    let k = kinds(&first);
    assert_eq!(k.first(), Some(&"start"));
    assert_eq!(k.last(), Some(&"done"));
    for expected in
        ["thinking_start", "thinking_end", "text_start", "text_delta", "text_end", "toolcall_start", "toolcall_end"]
    {
        assert!(k.contains(&expected), "{expected} missing from {k:?}");
    }
    // Text streams in 12-UTF-16-unit chunks.
    let deltas: Vec<String> = first
        .iter()
        .filter_map(|e| match e {
            AssistantMessageEvent::TextDelta { delta, .. } => Some(delta.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, vec!["Reading the ", "readme now."]);
    let message = final_message(&first);
    assert_eq!(message.stop_reason, StopReason::ToolUse);
    assert_eq!(message.provider, "faux");
    assert_eq!(faux.pending(), 1);

    let second = stream_simple(&client, &model, &user("go"), &options(), AbortHandle::new()).expect("starts").result();
    assert_eq!(second.map(|m| text_of(&m)), Some("Done.".to_owned()));
    let empty = stream_simple(&client, &model, &user("go"), &options(), AbortHandle::new()).expect("starts").result();
    assert_eq!(empty.and_then(|m| m.error_message), Some("No more faux responses queued".to_owned()));
}

#[test]
fn faux_is_unregistered_without_a_provider_and_honours_abort() {
    let model = faux_model();
    let error = stream_simple(&client(), &model, &user("x"), &options(), AbortHandle::new()).err();
    assert_eq!(error.as_deref(), Some("No API provider registered for api: faux"));

    let faux = FauxProvider::new();
    faux.push_response(faux_assistant_message(vec![faux_text("never")], StopReason::Stop, 0.0));
    let abort = AbortHandle::new();
    abort.abort();
    let result =
        stream_simple(&client().with_faux(faux), &model, &user("x"), &options(), abort).expect("starts").result();
    let result = result.expect("terminal message");
    assert_eq!(result.stop_reason, StopReason::Aborted);
    assert_eq!(result.error_message.as_deref(), Some("Request was aborted"));
}

// --- Catalog and cost --------------------------------------------------------------------------

#[test]
fn bundled_catalog_lists_each_provider_on_its_protocol() {
    let anthropic = builtin_models("anthropic");
    let openai = builtin_models("openai");
    assert!(!anthropic.is_empty() && !openai.is_empty());
    assert!(anthropic.iter().all(|m| m.api == "anthropic-messages" && m.provider == "anthropic"));
    assert!(openai.iter().all(|m| m.provider == "openai" && m.base_url.starts_with("https://")));
    assert!(builtin_models("google").is_empty());
    let first = &anthropic[0];
    assert_eq!(builtin_model("anthropic", &first.id).as_ref(), Some(first));
    assert_eq!(builtin_model("anthropic", "no-such-model"), None);
}

#[test]
fn cost_uses_per_million_rates() {
    let model = Model {
        cost: ModelCost { input: 3.0, output: 15.0, cache_read: 0.3, cache_write: 3.75, ..ModelCost::default() },
        ..lm_studio_model(String::new())
    };
    let mut usage = Usage { input: 1_000_000.0, output: 2_000_000.0, cache_read: 1_000_000.0, ..Usage::default() };
    calculate_cost(&model, &mut usage);
    assert_eq!(usage.cost.input, 3.0);
    assert_eq!(usage.cost.output, 30.0);
    assert_eq!(usage.cost.cache_read, 0.3);
    assert_eq!(usage.cost.total, 33.3);
}

// --- Client identity and payload hook ----------------------------------------------------------

/// `main/services/pi-client-identity.ts`: Aiden ships without pi's attribution
/// (`AIDEN_PI_CLIENT_IDENTITY = { attribution: null }`), so an OpenRouter request carries no
/// `HTTP-Referer` / `X-OpenRouter-Title` / `X-OpenRouter-Categories`, and keeps pi's User-Agent.
#[test]
fn aidens_requests_to_openrouter_carry_no_pi_attribution_headers() {
    let server = FakeHttp::start(|_| Response::text(500, "{\"error\":{\"message\":\"stop\"}}"));
    let mut model =
        aiden_pi_ai::catalog::pinned_models("openrouter").into_iter().next().expect("pinned OpenRouter model");
    model.base_url = format!("{}/api/v1", server.url());
    let options = SimpleStreamOptions { api_key: Some("sk-or-fixture".to_owned()), ..SimpleStreamOptions::default() };
    stream_simple(&client(), &model, &user("hi"), &options, AbortHandle::new()).unwrap().result();
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    for name in ["http-referer", "x-openrouter-title", "x-openrouter-categories", "x-title"] {
        assert_eq!(requests[0].header(name), None, "{name}");
    }
    assert!(requests[0].header("user-agent").is_some_and(|agent| agent.starts_with("pi/")));
}

#[test]
fn a_payload_hook_replaces_the_body_that_goes_on_the_wire() {
    let server = FakeHttp::start(|_| Response::text(500, "{\"error\":{\"message\":\"stop\"}}"));
    let mut model =
        aiden_pi_ai::catalog::pinned_models("openrouter").into_iter().next().expect("pinned OpenRouter model");
    model.base_url = format!("{}/api/v1", server.url());
    let options = SimpleStreamOptions { api_key: Some("sk-or-fixture".to_owned()), ..SimpleStreamOptions::default() };
    let hook = |payload: &Value, seen: &Model| {
        let mut body = payload.as_object().cloned().unwrap_or_default();
        body.insert("hooked", Value::from(seen.id.as_str()));
        Some(Value::Object(body))
    };
    aiden_pi_ai::transport::stream_simple_with_payload(
        &client(),
        &model,
        &user("hi"),
        &options,
        AbortHandle::new(),
        Some(&hook),
    )
    .unwrap()
    .result();
    let requests = server.requests();
    let body = aiden_json::parse(&requests[0].body_text()).unwrap();
    assert_eq!(body.get("hooked").and_then(Value::as_str), Some(model.id.as_str()));
    assert!(body.get("messages").is_some());
}
