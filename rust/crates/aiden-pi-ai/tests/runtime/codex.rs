//! Pi's `openai-codex-responses` API over a loopback server: what is sent, how the stream ends
//! and what the person reads when it fails.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_pi_ai::api::openai_codex_responses::account_id;
use aiden_pi_ai::catalog::pinned_model;
use aiden_pi_ai::transport::stream_simple;
use aiden_pi_ai::{AbortHandle, AssistantMessage, Context, Model, SimpleStreamOptions, StopReason};
use aiden_testkit::net::{FakeHttp, Request, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::{NOW, agent_turn, client, final_message, kinds, text_of, user};

fn token(account: &str) -> String {
    let claims = json!({ "https://api.openai.com/auth": { "chatgpt_account_id": account } });
    format!("header.{}.signature", URL_SAFE_NO_PAD.encode(aiden_json::to_string(&claims)))
}

fn model(base_url: &str) -> Model {
    let pinned = pinned_model("openai-codex", "gpt-5.6-sol").expect("the pinned Codex model");
    assert_eq!(pinned.api, "openai-codex-responses");
    Model { base_url: base_url.to_owned(), ..pinned }
}

fn options() -> SimpleStreamOptions {
    SimpleStreamOptions { api_key: Some(token("acct_1")), ..SimpleStreamOptions::default() }
}

fn sse(events: &[Value]) -> String {
    events.iter().map(|event| format!("data: {}\n\n", aiden_json::to_string(event))).collect()
}

fn reply(text: &str, terminal: Value) -> String {
    let item = json!({ "type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
        "content": [{ "type": "output_text", "text": text, "annotations": [] }] });
    sse(&[
        json!({ "type": "response.created", "response": { "id": "resp_1" } }),
        json!({ "type": "response.output_item.added", "output_index": 0,
            "item": { "type": "message", "id": "msg_1", "role": "assistant", "status": "in_progress", "content": [] } }),
        json!({ "type": "response.content_part.added", "output_index": 0, "content_index": 0,
            "part": { "type": "output_text", "text": "", "annotations": [] } }),
        json!({ "type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": text }),
        json!({ "type": "response.output_item.done", "output_index": 0, "item": item }),
        terminal,
    ])
}

fn completed(kind: &str, status: &str) -> Value {
    json!({ "type": kind, "response": { "id": "resp_1", "status": status, "end_turn": true,
        "usage": { "input_tokens": 12, "output_tokens": 3, "total_tokens": 15 } } })
}

fn event_stream(body: String) -> Response {
    Response {
        status: 200,
        headers: vec![("content-type".into(), "text/event-stream".into())],
        chunks: vec![body.into_bytes()],
    }
}

fn run(server: &FakeHttp, context: &Context, options: &SimpleStreamOptions) -> (Vec<&'static str>, AssistantMessage) {
    let stream = stream_simple(&client(), &model(&server.url()), context, options, AbortHandle::new()).expect("starts");
    let events: Vec<_> = stream.collect();
    (kinds(&events), final_message(&events).clone())
}

fn failing(status: u16, body: &str) -> String {
    let body = body.to_owned();
    let server = FakeHttp::start(move |_| Response::text(status, body.clone()));
    let (events, message) = run(&server, &user("Hi"), &options());
    assert_eq!(events, ["error"]);
    assert_eq!(server.requests().len(), 1, "a failed request is not sent again");
    message.error_message.expect("an error message")
}

#[test]
fn the_account_comes_from_the_access_token_and_nothing_else_is_accepted() {
    assert_eq!(account_id(&token("acct_1")).as_deref(), Some("acct_1"));
    let without_claim = format!("h.{}.s", URL_SAFE_NO_PAD.encode("{\"sub\":\"me\"}"));
    for invalid in ["", "opaque", "a.b", "a.b.c", "a.b.c.d", &without_claim, &token("")] {
        assert_eq!(account_id(invalid), None, "{invalid}");
    }
}

#[test]
fn a_turn_carries_the_bearer_account_and_session_and_the_codex_body() {
    let server = FakeHttp::start(|_| event_stream(reply("Hello.", completed("response.completed", "completed"))));
    let options = SimpleStreamOptions {
        session_id: Some("session-1".to_owned()),
        headers: vec![
            ("Authorization".to_owned(), Some("Bearer someone-else".to_owned())),
            ("x-extra".to_owned(), Some("kept".to_owned())),
        ],
        ..options()
    };
    let (events, message) = run(&server, &agent_turn("Hi"), &options);
    assert_eq!((events.first(), events.last()), (Some(&"start"), Some(&"done")));
    assert_eq!(text_of(&message), "Hello.");
    assert_eq!(message.stop_reason, StopReason::Stop);
    assert_eq!(message.end_turn, Some(true));
    assert_eq!((message.usage.input, message.usage.output), (12.0, 3.0));

    let requests = server.requests();
    let [request]: &[Request] = requests.as_slice() else { panic!("one request") };
    assert_eq!((request.method.as_str(), request.path.as_str()), ("POST", "/codex/responses"));
    let bearer = format!("Bearer {}", token("acct_1"));
    for (name, value) in [
        ("authorization", bearer.as_str()),
        ("chatgpt-account-id", "acct_1"),
        ("openai-beta", "responses=experimental"),
        ("originator", "pi"),
        ("accept", "text/event-stream"),
        ("session-id", "session-1"),
        ("x-client-request-id", "session-1"),
        ("x-extra", "kept"),
    ] {
        assert_eq!(request.header(name), Some(value), "{name}");
    }
    let body = aiden_json::parse(&request.body_text()).expect("a JSON body");
    assert_eq!(body.get("model"), Some(&json!("gpt-5.6-sol")));
    assert_eq!(body.get("store"), Some(&json!(false)));
    assert_eq!(body.get("stream"), Some(&json!(true)));
    assert_eq!(body.get("text"), Some(&json!({ "verbosity": "low" })));
    assert_eq!(body.get("include"), Some(&json!(["reasoning.encrypted_content"])));
    assert_eq!(body.get("prompt_cache_key"), Some(&json!("session-1")));
    assert_eq!(body.get("parallel_tool_calls"), Some(&json!(true)));
    let Some(Value::Array(input)) = body.get("input") else { panic!("input is sent: {body:?}") };
    let additional_tools = input
        .iter()
        .find(|item| item.get("type") == Some(&json!("additional_tools")))
        .and_then(|item| item.get("tools"))
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("additional_tools are sent for gpt-5.6-sol: {body:?}"));
    assert_eq!(additional_tools[0].get("name"), Some(&json!("read")));
    assert_eq!(additional_tools[0].get("strict"), Some(&Value::Null), "Codex takes null, not false");

    // When a Codex model does not declare additional_tools support, top-level tools also carry strict: null.
    let top_level_server =
        FakeHttp::start(|_| event_stream(reply("Ok.", completed("response.completed", "completed"))));
    let mut legacy_model = model(&top_level_server.url());
    legacy_model.compat =
        Some(aiden_json::Object::from_iter([("supportsAdditionalTools".to_owned(), Value::Bool(false))]));
    let stream =
        stream_simple(&client(), &legacy_model, &agent_turn("Hi"), &options, AbortHandle::new()).expect("starts");
    let _events: Vec<_> = stream.collect();
    let legacy_requests = top_level_server.requests();
    let legacy_body = aiden_json::parse(&legacy_requests[0].body_text()).expect("a JSON body");
    let Some(Value::Array(tools)) = legacy_body.get("tools") else { panic!("tools are sent: {legacy_body:?}") };
    assert_eq!(tools[0].get("name"), Some(&json!("read")));
    assert_eq!(tools[0].get("strict"), Some(&Value::Null), "Codex takes null, not false");
}

/// Pi 1.8: the transcript's first effort is the request's own, and only changes ride the input.
#[test]
fn the_first_effort_is_the_requests_own_and_later_changes_are_updates() {
    let server = FakeHttp::start(|_| event_stream(reply("Ok.", completed("response.completed", "completed"))));
    let high = SimpleStreamOptions { reasoning: Some("high".to_owned()), ..options() };
    // GPT-6 takes a changed effort as an input item; GPT-5.6 only takes the request's own.
    let pinned = pinned_model("openai-codex", "gpt-6.1-sol").expect("the pinned Codex model");
    let changing = Model { base_url: server.url(), ..pinned };
    let start = |context: &Context, options: &SimpleStreamOptions| {
        let stream = stream_simple(&client(), &changing, context, options, AbortHandle::new()).expect("starts");
        let events: Vec<_> = stream.collect();
        final_message(&events).clone()
    };
    let sent = |context: &Context, options: &SimpleStreamOptions| {
        start(context, options);
        let body = aiden_json::parse(&server.requests().last().expect("a request").body_text()).expect("a JSON body");
        let updates: Vec<Value> = body
            .get("input")
            .and_then(Value::as_array)
            .expect("input")
            .iter()
            .filter(|item| item.get("type") == Some(&json!("configuration_update")))
            .map(|item| item.get("reasoning").cloned().expect("a reasoning update"))
            .collect();
        (body.get("reasoning").and_then(|reasoning| reasoning.get("effort")).cloned(), updates)
    };
    assert_eq!(sent(&user("Hi"), &high), (Some(json!("high")), vec![]));

    let mut first = start(&user("Hi"), &high);
    first.provider_thinking_level = Some("low".to_owned());
    let mut context = user("Hi");
    context.messages.push(aiden_pi_ai::Message::Assistant(first));
    context.messages.extend(user("Again").messages);
    assert_eq!(sent(&context, &high), (Some(json!("low")), vec![json!({ "effort": "high" })]));
    let low = SimpleStreamOptions { reasoning: Some("low".to_owned()), ..options() };
    assert_eq!(sent(&context, &low), (Some(json!("low")), vec![]));
}

#[test]
fn every_way_codex_ends_a_response_finishes_the_turn() {
    let max_tokens_incomplete = json!({
        "type": "response.incomplete",
        "response": {
            "id": "resp_1",
            "status": "incomplete",
            "incomplete_details": { "reason": "max_output_tokens" },
            "end_turn": true,
            "usage": { "input_tokens": 12, "output_tokens": 3, "total_tokens": 15 }
        }
    });
    for (label, terminal, stop) in [
        ("response.completed", completed("response.completed", "completed"), StopReason::Stop),
        ("response.done", completed("response.done", "completed"), StopReason::Stop),
        ("response.incomplete", max_tokens_incomplete, StopReason::Length),
    ] {
        let server = FakeHttp::start(move |_| event_stream(reply("Done.", terminal.clone())));
        let (events, message) = run(&server, &user("Hi"), &options());
        assert_eq!(events.last(), Some(&"done"), "{label}");
        assert_eq!((message.stop_reason, text_of(&message).as_str()), (stop, "Done."), "{label}");
    }
    // `response.incomplete` without a max_output_tokens reason maps to an error, matching Pi.
    let server = FakeHttp::start(|_| event_stream(reply("Partial.", completed("response.incomplete", "incomplete"))));
    let (events, message) = run(&server, &user("Hi"), &options());
    assert_eq!(events.last(), Some(&"error"));
    assert_eq!(message.stop_reason, StopReason::Error);
    assert_eq!(message.error_message.as_deref(), Some("Response incomplete without a provider reason"));
}

#[test]
fn a_finished_response_does_not_wait_for_the_connection_to_close() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    let held = Arc::new(Mutex::new(None));
    let keep = Arc::clone(&held);
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("a request");
        let mut buffer = [0_u8; 64 * 1024];
        assert!(socket.read(&mut buffer).expect("the request") > 0);
        let body = reply("Prompt.", completed("response.completed", "completed"));
        write!(socket, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n{body}").expect("an answer");
        *keep.lock().expect("the socket slot") = Some(socket);
    });
    let mut stream =
        stream_simple(&client(), &model(&url), &user("Hi"), &options(), AbortHandle::new()).expect("starts");
    let mut last = None;
    while let Some(event) = stream.next_event_timeout(Duration::from_secs(20)).expect("the turn ends on its own") {
        last = Some(event);
    }
    assert_eq!(last.map(|event| event.kind()), Some("done"));
    assert!(held.lock().expect("the socket slot").is_some(), "the server never closed the connection");
}

#[test]
fn stopping_a_turn_reports_it_as_aborted() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    let (release, wait) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("a request");
        let mut buffer = [0_u8; 64 * 1024];
        assert!(socket.read(&mut buffer).expect("the request") > 0);
        let body = sse(&[json!({ "type": "response.created", "response": { "id": "resp_1" } })]);
        write!(socket, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n{body}").expect("an answer");
        wait.recv().ok();
    });
    let abort = AbortHandle::new();
    let mut stream = stream_simple(&client(), &model(&url), &user("Hi"), &options(), abort.clone()).expect("starts");
    assert_eq!(
        stream.next_event_timeout(Duration::from_secs(20)).expect("an event").map(|event| event.kind()),
        Some("start")
    );
    abort.abort();
    let events: Vec<_> = stream.collect();
    drop(release);
    let message = final_message(&events);
    assert_eq!(message.stop_reason, StopReason::Aborted);
    assert_eq!(message.error_message.as_deref(), Some("Request was aborted"));
}

#[test]
fn a_failure_inside_the_stream_is_reported_in_codex_words() {
    for (event, expected) in [
        (json!({ "type": "error", "message": "Overloaded", "code": "busy" }), "Codex error: Overloaded"),
        (json!({ "type": "error", "error": { "code": "busy" } }), "Codex error: busy"),
        (json!({ "type": "response.failed", "response": { "error": { "message": "No luck" } } }), "No luck"),
        (json!({ "type": "response.failed", "response": {} }), "Codex response failed"),
    ] {
        let body = sse(&[event]);
        let server = FakeHttp::start(move |_| event_stream(body.clone()));
        let (_, message) = run(&server, &user("Hi"), &options());
        assert_eq!(message.stop_reason, StopReason::Error);
        assert_eq!(message.error_message.as_deref(), Some(expected));
    }
}

#[test]
fn a_usage_limit_names_the_plan_and_the_wait() {
    let resets = NOW / 1_000 + 30 * 60;
    let limited = format!(
        "{{\"error\":{{\"type\":\"usage_limit_reached\",\"message\":\"raw\",\"plan_type\":\"PLUS\",\"resets_at\":{resets}}}}}"
    );
    assert_eq!(failing(429, &limited), "You have hit your ChatGPT usage limit (plus plan). Try again in ~30 min.");
    assert_eq!(
        failing(403, "{\"error\":{\"code\":\"usage_not_included\",\"message\":\"raw\"}}"),
        "You have hit your ChatGPT usage limit."
    );
}

#[test]
fn other_http_failures_keep_the_servers_message() {
    assert_eq!(failing(401, "{\"error\":{\"message\":\"Token expired\"}}"), "Token expired");
    assert_eq!(failing(502, "upstream down"), "upstream down");
    assert_eq!(failing(503, ""), "Service Unavailable");
}

#[test]
fn a_token_without_an_account_is_refused_before_anything_is_sent() {
    let server = FakeHttp::start(|_| Response::text(500, "unexpected"));
    for (key, expected) in [
        (None, "No API key for provider: openai-codex"),
        (Some("opaque".to_owned()), "Failed to extract accountId from token"),
    ] {
        let options = SimpleStreamOptions { api_key: key, ..SimpleStreamOptions::default() };
        let refused = stream_simple(&client(), &model(&server.url()), &user("Hi"), &options, AbortHandle::new()).err();
        assert_eq!(refused.as_deref(), Some(expected));
    }
    assert!(server.requests().is_empty());
}
