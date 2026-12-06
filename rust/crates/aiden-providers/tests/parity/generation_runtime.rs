//! port-of: main/services/generation-runtime.test.ts
//!
//! The three protocol cases run against a one-shot loopback server, exactly as the TS tests do: the
//! transport is `aiden-pi-ai`'s real `stream_simple`, so the assertions cover the bytes on the wire.

#![allow(
    clippy::disallowed_methods,
    clippy::type_complexity,
    reason = "the TS test bounds real deadlines and records heterogeneous captures"
)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aiden_core::Clock;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::api::{anthropic_messages, openai_completions};
use aiden_pi_ai::transport::{self, Client};
use aiden_pi_ai::{
    AbortHandle, Content, Context, Message, MessageContent, Model, ModelCost, SimpleStreamOptions, StopReason,
    TextContent, ThinkingContent, UserMessage,
};
use aiden_provider_prefs::thinking::ThinkingModel;
use aiden_providers::catalog::CatalogProvider;
use aiden_providers::generation_runtime::*;
use aiden_testkit::FakeClock;

const NOW: i64 = 1_767_225_600_000;

fn model(_id: &str, reasoning: bool, map: &str) -> ThinkingModel {
    ThinkingModel {
        reasoning: Some(reasoning),
        thinking_level_map: Some(crate::support::json(map).as_object().cloned().unwrap_or_default()),
    }
}

/// `{ reasoning }` with no `thinkingLevelMap` at all.
fn bare(reasoning: bool) -> ThinkingModel {
    ThinkingModel { reasoning: Some(reasoning), thinking_level_map: None }
}

/// `resolveRuntimeHeaders(...)` as the stream options' header deletions (`null` drops a header).
fn stream_headers(headers: Option<Object>) -> Vec<(String, Option<String>)> {
    headers.unwrap_or_default().into_iter().map(|(name, value)| (name, value.as_str().map(str::to_owned))).collect()
}

/// The request-target of the recorded request line.
fn request_target(request: &str) -> String {
    request.lines().next().unwrap_or_default().split_whitespace().nth(1).unwrap_or_default().to_owned()
}

fn object(text: &str) -> Object {
    crate::support::json(text).as_object().cloned().unwrap_or_default()
}

fn assistant(content: Value) -> Value {
    let mut message = Object::new();
    message.insert("role", Value::from("assistant"));
    message.insert("content", content);
    Value::Object(message)
}

/// A one-shot HTTP/1.1 server: records the request text and answers with `response`.
struct OneShot {
    base_url: String,
    request: Arc<Mutex<String>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl OneShot {
    fn start(status_line: &str, headers: &str, body: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback bind");
        let port = listener.local_addr().expect("addr").port();
        let request = Arc::new(Mutex::new(String::new()));
        let captured = Arc::clone(&request);
        let response =
            format!("{status_line}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let handle = std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
            let mut collected = Vec::new();
            let mut buffer = [0u8; 1024];
            loop {
                match stream.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        collected.extend_from_slice(&buffer[..n]);
                        let text = String::from_utf8_lossy(&collected).to_string();
                        if let Some(end) = text.find("\r\n\r\n") {
                            let length = text[..end]
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    (name.eq_ignore_ascii_case("content-length"))
                                        .then(|| value.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            if collected.len() >= end + 4 + length {
                                break;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            *captured.lock().unwrap() = String::from_utf8_lossy(&collected).to_string();
            stream.write_all(response.as_bytes()).ok();
            stream.flush().ok();
        });
        Self { base_url: format!("http://127.0.0.1:{port}"), request, handle: Some(handle) }
    }

    fn wait(mut self) -> String {
        if let Some(handle) = self.handle.take() {
            handle.join().ok();
        }
        Arc::try_unwrap(self.request).map(|m| m.into_inner().unwrap()).unwrap_or_default()
    }
}

fn body_of(request: &str) -> Value {
    let (_, body) = request.split_once("\r\n\r\n").expect("request body");
    aiden_json::parse(body).expect("json body")
}

fn header_of(request: &str, name: &str) -> Option<String> {
    let head = request.split("\r\n\r\n").next()?;
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim().to_owned())
    })
}

fn context() -> Context {
    Context {
        system_prompt: Some("Reply briefly.".to_owned()),
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Text("Hello".to_owned()),
            timestamp: NOW as f64,
        })],
        tools: None,
    }
}

fn options() -> SimpleStreamOptions {
    SimpleStreamOptions { api_key: Some(PI_AUTH_COMPATIBILITY_TOKEN.to_owned()), ..SimpleStreamOptions::default() }
}

fn user_model(base_url: String, api: &str) -> Model {
    Model {
        id: "local".to_owned(),
        name: "Local".to_owned(),
        api: api.to_owned(),
        provider: "local".to_owned(),
        base_url,
        reasoning: false,
        input: vec!["text".to_owned()],
        cost: ModelCost::default(),
        context_window: 128_000.0,
        max_tokens: 8_192.0,
        ..Model::default()
    }
}

fn completion_chunks() -> String {
    let chunk = |delta: Value| {
        format!(
            "data: {}\n\n",
            aiden_json::to_string(&json!({
                "id": "chatcmpl-test", "object": "chat.completion.chunk", "created": 0, "model": "local",
                "choices": [{ "index": 0, "delta": delta, "finish_reason": null }],
            }))
        )
    };
    let finish = format!(
        "data: {}\n\n",
        aiden_json::to_string(&json!({
            "id": "chatcmpl-test", "object": "chat.completion.chunk", "created": 0, "model": "local",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
        }))
    );
    [
        chunk(json!({ "role": "assistant" })),
        chunk(json!({ "reasoning": "Compare locally." })),
        chunk(json!({ "content": "ok" })),
        finish,
        "data: [DONE]\n\n".to_owned(),
    ]
    .concat()
}

fn anthropic_body(text: &str) -> String {
    let events = [
        (
            "message_start",
            json!({ "type": "message_start", "message": { "id": "msg_test", "usage": { "input_tokens": 1 } } }),
        ),
        (
            "content_block_start",
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        ),
        (
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
        ),
        ("content_block_stop", json!({ "type": "content_block_stop", "index": 0 })),
        (
            "message_delta",
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 1 } }),
        ),
        ("message_stop", json!({ "type": "message_stop" })),
    ];
    events
        .into_iter()
        .map(|(event, data)| format!("event: {event}\ndata: {}\n\n", aiden_json::to_string(&data)))
        .collect()
}

/// ts: canonical thinking spans keep separators and skip non-assistant boundaries
#[test]
fn canonical_thinking_spans_keep_separators_and_skip_non_assistant_boundaries() {
    let message = json!({ "role": "assistant", "content": [
        { "type": "thinking", "thinking": "" },
        { "type": "thinking", "thinking": "first" },
        { "type": "toolCall", "name": "read_file" },
        { "type": "thinking", "thinking": "second" },
    ] });
    assert_eq!(terminal_assistant_reasoning(&message), "\n\nfirst\n\nsecond");
    assert_eq!(
        terminal_assistant_thinking_segments(&message).unwrap(),
        vec![ThinkingSegment { start: 2, end: 7 }, ThinkingSegment { start: 9, end: 15 }]
    );
    assert_eq!(terminal_assistant_thinking_segments(&json!({ "role": "toolResult", "content": [] })), None);
    assert_eq!(
        terminal_assistant_thinking_segments(&json!({ "role": "assistant", "content": [
            { "type": "thinking", "thinking": "" },
            { "type": "toolCall", "name": "read_file" },
            { "type": "thinking", "thinking": "visible" },
        ] }))
        .unwrap(),
        vec![ThinkingSegment { start: 0, end: 0 }, ThinkingSegment { start: 2, end: 9 }]
    );
    let redacted = json!({ "role": "assistant", "content": [
        { "type": "thinking", "thinking": "visible first" },
        { "type": "thinking", "thinking": "private", "redacted": true },
        { "type": "thinking", "thinking": "visible second" },
    ] });
    assert_eq!(terminal_assistant_reasoning(&redacted), "visible first\n\nvisible second");
    assert_eq!(terminal_assistant_thinking_segments(&redacted).unwrap(), vec![ThinkingSegment { start: 0, end: 29 }]);
}

/// ts: canonical Pi content anchors activity between rewritten text blocks
#[test]
fn canonical_pi_content_anchors_activity_between_rewritten_text_blocks() {
    let anchors = terminal_assistant_activity_anchors(&json!({ "role": "assistant", "content": [
        { "type": "text", "text": "a" },
        { "type": "toolCall", "id": "call-a", "name": "read_file" },
        { "type": "text", "text": "XYZ" },
        { "type": "thinking", "thinking": "later" },
    ] }))
    .unwrap();
    assert_eq!(anchors.thinking_offsets, vec![4]);
    assert_eq!(anchors.tool_offset("call-a"), Some(1));
}

/// ts: uses only the connection-bound runtime model as the image gate
#[test]
fn uses_only_the_connection_bound_runtime_model_as_the_image_gate() {
    assert!(!runtime_supports_images(&["text".to_owned()]));
    assert!(runtime_supports_images(&["text".to_owned(), "image".to_owned()]));
}

/// ts: model thinking preserves native normalization and honors generic Pi reasoning
#[test]
fn model_thinking_preserves_native_normalization_and_honors_generic_pi_reasoning() {
    assert_eq!(resolve_generation_thinking_level("google", &bare(true), Some("high")), "high");
    assert_eq!(resolve_generation_thinking_level("google", &bare(true), None), "off");
    assert_eq!(resolve_generation_thinking_level("google", &bare(false), Some("high")), "off");
    assert_eq!(resolve_generation_thinking_level("openai", &bare(true), Some("high")), "high");
    assert_eq!(
        resolve_generation_thinking_level("bedrock", &model("bedrock", true, r#"{"low":"low"}"#), Some("high")),
        "high"
    );
    assert_eq!(
        resolve_generation_thinking_level(
            "bedrock",
            &model("bedrock", true, r#"{"off":null,"low":"low","medium":null}"#),
            None
        ),
        "off"
    );
    assert_eq!(
        resolve_generation_thinking_level(
            "bedrock",
            &model("bedrock", true, r#"{"off":null,"low":"low","medium":null}"#),
            Some("high")
        ),
        "high"
    );
    assert_eq!(
        resolve_generation_thinking_level("openai-codex", &model("codex", true, r#"{"xhigh":"xhigh"}"#), Some("xhigh")),
        "xhigh"
    );
    assert_eq!(
        resolve_generation_thinking_level("openai-codex", &model("codex", true, r#"{"xhigh":"xhigh"}"#), None),
        "medium"
    );
    assert_eq!(
        resolve_generation_thinking_level("openai-codex", &model("codex", true, r#"{"xhigh":"xhigh"}"#), Some("max")),
        "medium"
    );
    assert_eq!(
        resolve_generation_thinking_level(
            "openai-codex",
            &model("codex", true, r#"{"xhigh":"xhigh","max":"max"}"#),
            Some("max")
        ),
        "max"
    );
    assert_eq!(resolve_generation_thinking_level("openai-codex", &bare(false), Some("high")), "off");
    assert_eq!(
        resolve_generation_thinking_level(
            "anthropic",
            &model("anthropic", true, r#"{"xhigh":"xhigh","max":"max"}"#),
            None
        ),
        "high"
    );
    assert_eq!(
        resolve_generation_thinking_level("anthropic", &model("anthropic", true, r#"{"max":"max"}"#), Some("xhigh")),
        "high"
    );
    assert_eq!(
        resolve_generation_thinking_level("anthropic", &model("anthropic", true, r#"{"max":"max"}"#), Some("max")),
        "max"
    );
    assert_eq!(
        resolve_generation_thinking_level(
            "google",
            &model("google", true, r#"{"off":null,"low":"LOW","medium":null,"high":"HIGH"}"#),
            Some("medium")
        ),
        "off"
    );
    assert_eq!(
        resolve_generation_thinking_level(
            "google",
            &model(
                "google",
                true,
                r#"{"off":null,"minimal":null,"low":"low","medium":"medium","high":"high","xhigh":"xhigh","max":null}"#
            ),
            Some("xhigh")
        ),
        "xhigh"
    );
    assert_eq!(
        resolve_generation_thinking_level(
            "google",
            &model(
                "google",
                true,
                r#"{"off":null,"minimal":null,"low":"low","medium":"medium","high":"high","xhigh":null,"max":null}"#
            ),
            Some("xhigh")
        ),
        "off"
    );
}

/// A completion flag that never settles.
struct Never;
impl Completion for Never {
    fn is_complete(&self) -> bool {
        false
    }
}

/// ts: clears transient agent state before bounded helper teardown
#[test]
fn clears_transient_agent_state_before_bounded_helper_teardown() {
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let transient = Arc::new(Mutex::new(Some("sensitive-image".to_owned())));
    let never: Arc<dyn Completion> = Arc::new(Never);
    let reset_events = Arc::clone(&events);
    let reset_transient = Arc::clone(&transient);
    let close_events = Arc::clone(&events);
    let mut entries = vec![GenerationCleanupEntry {
        reset: Box::new(move || {
            reset_events.lock().unwrap().push("reset".to_owned());
            *reset_transient.lock().unwrap() = None;
        }),
        close: Some(Box::new(move || {
            close_events.lock().unwrap().push("close".to_owned());
            Some(Arc::new(Never) as Arc<dyn Completion>)
        })),
        completion: Some(never),
    }];
    let clock = aiden_core::SystemClock::new();
    let completed = settle_generation_cleanup(&mut entries, 20.0, &clock, &mut |d| std::thread::sleep(d), |_| {});
    assert!(!completed);
    assert_eq!(*transient.lock().unwrap(), None);
    assert_eq!(*events.lock().unwrap(), vec!["reset".to_owned(), "close".to_owned()]);
}

/// ts: a non-settling parent initialization cannot be mistaken for a cleared generation
#[test]
fn a_non_settling_parent_initialization_cannot_be_mistaken_for_a_cleared_generation() {
    let clock = aiden_core::SystemClock::new();
    let cleared = wait_for_generation_state_clear(
        || true,
        || vec![Some(Arc::new(Never) as Arc<dyn Completion>)],
        clock.monotonic() + Duration::from_millis(20),
        &clock,
        &mut |d| std::thread::sleep(d),
    );
    assert!(!cleared);
}

/// ts: forwards the chat identity through Pi Agent options into the native stream
#[test]
fn forwards_the_chat_identity_through_pi_agent_options_into_the_native_stream() {
    let captured: Arc<Mutex<(Option<String>, Option<String>, Option<Value>)>> = Arc::default();
    let sink = Arc::clone(&captured);
    let mut headers = Object::new();
    headers.insert("Authorization", Value::Null);
    let agent = build_agent_runtime_options(
        "chat-session-123",
        AgentRuntimeTransport {
            api_key: Some("runtime-key".to_owned()),
            headers: Some(headers),
            stream_simple: Box::new(move |_model, _context, options: &Object| {
                *sink.lock().unwrap() = (
                    options.get("sessionId").and_then(Value::as_str).map(str::to_owned),
                    options.get("apiKey").and_then(Value::as_str).map(str::to_owned),
                    options.get("headers").and_then(|h| h.get("Authorization")).cloned(),
                );
                panic!("captured");
            }),
        },
    );
    let model = Model {
        id: "gpt-5.4".to_owned(),
        name: "GPT-5.4".to_owned(),
        api: "openai-codex-responses".to_owned(),
        provider: "openai-codex".to_owned(),
        base_url: "https://chatgpt.com/backend-api".to_owned(),
        reasoning: true,
        input: vec!["text".to_owned()],
        cost: ModelCost::default(),
        context_window: 272_000.0,
        max_tokens: 128_000.0,
        ..Model::default()
    };

    assert_eq!(agent.session_id, "chat-session-123");
    let mut options = Object::new();
    options.insert("sessionId", Value::from(agent.session_id.as_str()));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        (agent.stream_fn)(&model, &json!({ "messages": [] }), Some(&options))
    }));
    let thrown = outcome.expect_err("the native stream throws");
    let thrown = thrown
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| thrown.downcast_ref::<String>().cloned())
        .unwrap_or_default();
    assert!(thrown.contains("captured"), "{thrown}");
    let (session, key, authorization) = captured.lock().unwrap().clone();
    assert_eq!(session.as_deref(), Some("chat-session-123"));
    assert_eq!(key.as_deref(), Some("runtime-key"));
    assert_eq!(authorization, Some(Value::Null));
}

/// ts: uses an in-memory non-secret credential for an explicitly keyless provider
#[test]
fn uses_an_in_memory_non_secret_credential_for_an_explicitly_keyless_provider() {
    assert_eq!(resolve_runtime_api_key(false, None).as_deref(), Some(PI_AUTH_COMPATIBILITY_TOKEN));
    assert_eq!(resolve_runtime_api_key(false, Some("old saved key")).as_deref(), Some(PI_AUTH_COMPATIBILITY_TOKEN));
    assert_eq!(resolve_runtime_headers("openai", false), Some(object(r#"{"Authorization":null}"#)));
    assert_eq!(resolve_runtime_headers("anthropic", false), Some(object(r#"{"Authorization":null,"x-api-key":null}"#)));
    assert_eq!(resolve_runtime_headers("openai", true), None);
}

/// ts: keeps keyless auth off the wire and normalizes local reasoning
#[test]
fn keeps_keyless_auth_off_the_wire_and_normalizes_local_reasoning() {
    let server = OneShot::start("HTTP/1.1 200 OK", "content-type: text/event-stream\r\n", &completion_chunks());
    let model = user_model(format!("{}/v1", server.base_url), "openai-completions");
    let mut options = options();
    options.headers = stream_headers(resolve_runtime_headers("openai", false));
    let events: Vec<_> = transport::stream_simple(
        &Client::new(Arc::new(FakeClock::new(NOW))),
        &model,
        &context(),
        &options,
        AbortHandle::new(),
    )
    .expect("starts")
    .collect();
    let message = events.iter().rev().find_map(|event| match event {
        aiden_pi_ai::AssistantMessageEvent::Done { message, .. } => Some(message.clone()),
        aiden_pi_ai::AssistantMessageEvent::Error { error, .. } => Some(error.clone()),
        _ => None,
    });
    let message = message.expect("final message");
    let request = server.wait();
    assert_eq!(request_target(&request), "/v1/chat/completions");
    assert_eq!(message.stop_reason, StopReason::Stop);
    assert_eq!(
        message.content,
        vec![
            Content::Thinking(ThinkingContent {
                thinking: "Compare locally.".to_owned(),
                thinking_signature: Some("reasoning".to_owned()),
                redacted: None,
            }),
            Content::Text(TextContent { text: "ok".to_owned(), text_signature: None }),
        ]
    );
    assert_eq!(header_of(&request, "authorization"), None);
    assert_eq!(header_of(&request, "x-api-key"), None);
}

/// ts: uses Anthropic's single version path without sending keyless auth headers
#[test]
fn uses_anthropics_single_version_path_without_sending_keyless_auth_headers() {
    let server = OneShot::start("HTTP/1.1 200 OK", "content-type: text/event-stream\r\n", &anthropic_body("ok"));
    let base = resolve_runtime_base_url("anthropic", &format!("{}/v1", server.base_url));
    let model = user_model(base, "anthropic-messages");
    let options = SimpleStreamOptions {
        api_key: Some(PI_AUTH_COMPATIBILITY_TOKEN.to_owned()),
        headers: stream_headers(resolve_runtime_headers("anthropic", false)),
        ..SimpleStreamOptions::default()
    };
    let events: Vec<_> = transport::stream_simple(
        &Client::new(Arc::new(FakeClock::new(NOW))),
        &model,
        &context(),
        &options,
        AbortHandle::new(),
    )
    .expect("starts")
    .collect();
    let message = events
        .iter()
        .rev()
        .find_map(|event| match event {
            aiden_pi_ai::AssistantMessageEvent::Done { message, .. } => Some(message.clone()),
            aiden_pi_ai::AssistantMessageEvent::Error { error, .. } => Some(error.clone()),
            _ => None,
        })
        .expect("final message");
    let request = server.wait();
    let target = request_target(&request);
    assert_eq!(target.split('?').next().unwrap_or_default(), "/v1/messages");
    assert_eq!(message.stop_reason, StopReason::Stop);
    assert_eq!(message.content, vec![Content::Text(TextContent { text: "ok".to_owned(), text_signature: None })]);
    assert_eq!(header_of(&request, "authorization"), None);
    assert_eq!(header_of(&request, "x-api-key"), None);
}

/// ts: sends adaptive Claude thinking with the selected native effort
#[test]
fn sends_adaptive_claude_thinking_with_the_selected_native_effort() {
    let server = OneShot::start("HTTP/1.1 200 OK", "content-type: text/event-stream\r\n", &anthropic_body("ok"));
    let model = Model {
        id: "claude-opus-4-8".to_owned(),
        name: "Claude Opus 4.8".to_owned(),
        api: "anthropic-messages".to_owned(),
        provider: "anthropic".to_owned(),
        base_url: server.base_url.clone(),
        reasoning: true,
        thinking_level_map: Some(object(r#"{"xhigh":"xhigh","max":"max"}"#)),
        input: vec!["text".to_owned()],
        cost: ModelCost::default(),
        context_window: 200_000.0,
        max_tokens: 128_000.0,
        compat: Some(object(r#"{"forceAdaptiveThinking":true}"#)),
        ..Model::default()
    };
    let options = SimpleStreamOptions {
        api_key: Some("test-key".to_owned()),
        reasoning: Some("xhigh".to_owned()),
        ..SimpleStreamOptions::default()
    };
    let events: Vec<_> = transport::stream_simple(
        &Client::new(Arc::new(FakeClock::new(NOW))),
        &model,
        &context(),
        &options,
        AbortHandle::new(),
    )
    .expect("starts")
    .collect();
    assert!(events.iter().any(|event| matches!(event, aiden_pi_ai::AssistantMessageEvent::Done { .. })), "{events:?}");
    let payload = body_of(&server.wait());
    assert_eq!(payload.get("thinking"), Some(&json!({ "type": "adaptive", "display": "summarized" })));
    assert_eq!(payload.get("output_config"), Some(&json!({ "effort": "xhigh" })));
}

/// ts: preserves normal API-key requirements for authenticated providers
#[test]
fn preserves_normal_api_key_requirements_for_authenticated_providers() {
    assert_eq!(resolve_runtime_api_key(true, Some("  live-key  ")).as_deref(), Some("live-key"));
    assert_eq!(resolve_runtime_api_key(true, Some("   ")), None);
    assert_eq!(resolve_runtime_api_key(true, None), None);
}

/// ts: classifies terminal Pi errors without turning an aborted turn into an error
#[test]
fn classifies_terminal_pi_errors_without_turning_an_aborted_turn_into_an_error() {
    assert_eq!(
        terminal_generation_error(
            &json!({ "role": "assistant", "stopReason": "error", "errorMessage": "No API key for provider: lmstudio" })
        )
        .as_deref(),
        Some("No API key for provider: lmstudio")
    );
    assert_eq!(
        terminal_generation_error(&json!({ "role": "assistant", "stopReason": "error", "errorMessage": "   " }))
            .as_deref(),
        Some("The model couldn't complete this response.")
    );
    assert_eq!(terminal_generation_error(&json!({ "role": "assistant", "stopReason": "aborted" })), None);
    assert!(terminal_generation_was_aborted(&json!({ "role": "assistant", "stopReason": "aborted" })));
    assert!(!terminal_generation_was_aborted(&json!({ "role": "toolResult", "stopReason": "aborted" })));
}

/// ts: surfaces output-limit stops as saved partial responses
#[test]
fn surfaces_output_limit_stops_as_saved_partial_responses() {
    let error =
        terminal_generation_length_error(&json!({ "role": "assistant", "stopReason": "length" })).unwrap_or_default();
    let pattern = regex::Regex::new(r"(?iu)output limit.*partial response was saved").expect("valid pattern");
    assert!(pattern.is_match(&error), "{error}");
    assert_eq!(terminal_generation_length_error(&json!({ "role": "assistant", "stopReason": "stop" })), None);
}

/// ts: surfaces a dependency abort unless the app explicitly requested cancellation
#[test]
fn surfaces_a_dependency_abort_unless_the_app_explicitly_requested_cancellation() {
    assert_eq!(
        terminal_generation_interruption_error(true, false).as_deref(),
        Some("The response was interrupted before it finished. Try again.")
    );
    assert_eq!(terminal_generation_interruption_error(true, true), None);
    assert_eq!(terminal_generation_interruption_error(false, false), None);
}

/// ts: retry backoff is immediately cancellable
#[test]
fn retry_backoff_is_immediately_cancellable() {
    let controller = Arc::new(AbortSignal::new());
    let started = Instant::now();
    let signal = Arc::clone(&controller);
    // The TS call arms its 5 s timer before `abort()` runs; the first sleep slice marks that point.
    let (armed, timer_armed) = mpsc::channel::<()>();
    let waiting = std::thread::spawn(move || {
        let clock = aiden_core::SystemClock::new();
        wait_for_abortable_delay(5_000.0, Some(&signal), &clock, &mut |slice| {
            armed.send(()).ok();
            std::thread::sleep(slice);
        })
    });
    timer_armed.recv_timeout(Duration::from_secs(5)).expect("the backoff timer is armed");
    controller.abort(Some("stop now".to_owned()));
    let rejection = waiting.join().expect("joins").expect_err("the backoff rejects");
    assert!(rejection.contains("stop now"), "{rejection}");
    assert!(started.elapsed() < Duration::from_millis(500));
}

/// ts: uses final assistant text when a provider does not stream text deltas
#[test]
fn uses_final_assistant_text_when_a_provider_does_not_stream_text_deltas() {
    assert_eq!(
        terminal_assistant_text(&assistant(json!([
            { "type": "thinking", "text": "hidden reasoning" },
            { "type": "text", "text": "Final answer" },
            { "type": "text", "text": " from the provider" },
        ]))),
        "Final answer from the provider"
    );
    assert_eq!(
        terminal_assistant_text(&json!({ "role": "toolResult", "content": [{ "type": "text", "text": "Nope" }] })),
        ""
    );
}

/// ts: matches Pi reasoning display for hosted providers and the local visibility preference
#[test]
fn matches_pi_reasoning_display_for_hosted_providers_and_the_local_visibility_preference() {
    for id in [
        "anthropic",
        "openai",
        "openai-codex",
        "azure",
        "deepseek",
        "google",
        "google-vertex",
        "amazon-bedrock",
        "mistral",
        "openrouter",
    ] {
        let provider =
            CatalogProvider { id: id.to_owned(), deployment: Some("hosted".to_owned()), ..CatalogProvider::default() };
        assert!(should_expose_reasoning(&provider, Some(false)), "{id} should expose normalized Pi thinking");
    }
    let local = |id: &str, base_url: &str| CatalogProvider {
        id: id.to_owned(),
        base_url: base_url.to_owned(),
        deployment: Some("local".to_owned()),
        ..CatalogProvider::default()
    };
    assert!(should_expose_reasoning(&local("lmstudio", ""), None));
    assert!(should_expose_reasoning(&local("ollama", ""), Some(true)));
    assert!(!should_expose_reasoning(&local("custom:lmstudio", ""), Some(false)));
    let custom_local = CatalogProvider {
        id: "custom".to_owned(),
        base_url: "http://127.0.0.1:1234/v1".to_owned(),
        ..CatalogProvider::default()
    };
    assert!(!should_expose_reasoning(&custom_local, Some(false)));
    let custom_hosted = CatalogProvider {
        id: "custom".to_owned(),
        base_url: "https://models.example.test/v1".to_owned(),
        ..CatalogProvider::default()
    };
    assert!(should_expose_reasoning(&custom_hosted, Some(false)));

    let message = assistant(json!([
        { "type": "thinking", "thinking": "Inspect the request." },
        { "type": "thinking", "thinking": "Do not expose this.", "redacted": true },
        { "type": "thinking", "thinking": "Draft the answer." },
        { "type": "text", "text": "Final answer." },
    ]));
    assert_eq!(terminal_assistant_reasoning(&message), "Inspect the request.\n\nDraft the answer.");
    assert_eq!(terminal_assistant_reasoning_fallback(&message, false), terminal_assistant_reasoning(&message));
    assert_eq!(terminal_assistant_reasoning_fallback(&message, true), "");
    assert_eq!(
        terminal_assistant_reasoning(
            &json!({ "role": "user", "content": message.get("content").cloned().unwrap_or(Value::Null) })
        ),
        ""
    );
}

/// ts: falls back per assistant turn instead of dropping a later terminal-only result
#[test]
fn falls_back_per_assistant_turn_instead_of_dropping_a_later_terminal_only_result() {
    let mut full = "I'll check the workspace.\n".to_owned();
    full +=
        &terminal_assistant_text_fallback(&assistant(json!([{ "type": "text", "text": "Found the issue." }])), false);
    assert_eq!(full, "I'll check the workspace.\nFound the issue.");
    assert_eq!(
        terminal_assistant_text_fallback(&assistant(json!([{ "type": "text", "text": "Already streamed." }])), true),
        ""
    );
}

/// ts: separates distinct assistant turns with one Markdown paragraph boundary
#[test]
fn separates_distinct_assistant_turns_with_one_markdown_paragraph_boundary() {
    assert_eq!(assistant_turn_text_separator("First turn.", "Second turn."), "\n\n");
    assert_eq!(assistant_turn_text_separator("First turn.\n", "Second turn."), "\n");
    assert_eq!(assistant_turn_text_separator("First turn.\n\n", "Second turn."), "");
    assert_eq!(assistant_turn_text_separator("First turn.", "\nSecond turn."), "\n");
    assert_eq!(assistant_turn_text_separator("", "Second turn."), "");
}

/// ts: terminal reconciliation preserves paragraph boundaries across tool-separated turns
#[test]
fn terminal_reconciliation_preserves_paragraph_boundaries_across_tool_separated_turns() {
    let projection = reconcile_terminal_assistant_projection(
        &TerminalAssistantProjection { full: "Before the tool.".to_owned(), reasoning: String::new(), changed: false },
        ("Before the tool.".len(), 0),
        &assistant(json!([{ "type": "text", "text": "After the tool." }])),
        false,
        false,
    );
    assert_eq!(projection.full, "Before the tool.\n\nAfter the tool.");
}

/// ts: terminal reconciliation joins a continued cut-off reply without a paragraph break
#[test]
fn terminal_reconciliation_joins_a_continued_cut_off_reply_without_a_paragraph_break() {
    let projection = reconcile_terminal_assistant_projection(
        &TerminalAssistantProjection {
            full: "The answer was cut of".to_owned(),
            reasoning: String::new(),
            changed: false,
        },
        ("The answer was cut of".len(), 0),
        &assistant(json!([{ "type": "text", "text": "f mid-word." }])),
        false,
        true,
    );
    assert_eq!(projection.full, "The answer was cut off mid-word.");
}

/// ts: reconciles interleaved streamed blocks to Pi terminal content order
#[test]
fn reconciles_interleaved_streamed_blocks_to_pi_terminal_content_order() {
    let projection = reconcile_terminal_assistant_projection(
        &TerminalAssistantProjection {
            full: "Earlier turn.Streamed second block then first.".to_owned(),
            reasoning: "Earlier reasoning.Streamed late then early.".to_owned(),
            changed: false,
        },
        ("Earlier turn.".len(), "Earlier reasoning.".len()),
        &assistant(json!([
            { "type": "thinking", "thinking": "Early thought." },
            { "type": "text", "text": "First block. " },
            { "type": "thinking", "thinking": "Late thought." },
            { "type": "text", "text": "Second block." },
        ])),
        true,
        false,
    );
    assert_eq!(projection.full, "Earlier turn.\n\nFirst block. Second block.");
    assert_eq!(projection.reasoning, "Earlier reasoning.\n\nEarly thought.\n\nLate thought.");
    assert!(projection.changed);
}

/// ts: terminal reconciliation exposes only readable Pi thinking and honors local hiding
#[test]
fn terminal_reconciliation_exposes_only_readable_pi_thinking_and_honors_local_hiding() {
    let message = assistant(json!([
        { "type": "thinking", "thinking": "Readable first thought." },
        { "type": "thinking", "thinking": "Opaque provider payload.", "redacted": true },
        { "type": "text", "text": "Final answer." },
        { "type": "thinking", "thinking": "Readable second thought." },
    ]));
    let visible = reconcile_terminal_assistant_projection(
        &TerminalAssistantProjection {
            full: "streamed".to_owned(),
            reasoning: "partial private text".to_owned(),
            changed: false,
        },
        (0, 0),
        &message,
        true,
        false,
    );
    assert_eq!(visible.full, "Final answer.");
    assert_eq!(visible.reasoning, "Readable first thought.\n\nReadable second thought.");
    assert!(!visible.reasoning.contains("Opaque provider payload."));

    let hidden = reconcile_terminal_assistant_projection(
        &TerminalAssistantProjection {
            full: "Earlier answer.streamed".to_owned(),
            reasoning: "Earlier reasoning.partial private text".to_owned(),
            changed: false,
        },
        ("Earlier answer.".len(), "Earlier reasoning.".len()),
        &message,
        false,
        false,
    );
    assert_eq!(hidden.full, "Earlier answer.\n\nFinal answer.");
    assert_eq!(hidden.reasoning, "Earlier reasoning.");
}

// Keep the protocol crates referenced so a clippy build sees the same imports as the real app.
#[allow(dead_code)]
fn builders() {
    let _ = openai_completions::build_request;
    let _ = anthropic_messages::build_request;
}
