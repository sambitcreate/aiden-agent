//! Each scenario API against a raw loopback HTTP client: SSE framing, 429 headers, cut-off
//! parts, hold/release (docs/plans/rust-rune-port/tests.md, `aiden-fake-provider/tests`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use aiden_fake_provider::{
    CutOffEnd, CutOffPart, E2E_ASSISTANT_RESPONSE, E2E_MODEL_ID, FakeProvider, ScriptedCall, ToolScenario,
};
use aiden_json::{Value, json};

trait At {
    fn at(&self, key: &str) -> Value;
    fn nth(&self, index: usize) -> Value;
    fn at_mut(&mut self, key: &str) -> &mut Value;
}

impl At for Value {
    fn at(&self, key: &str) -> Value {
        self.as_object().and_then(|o| o.get(key)).cloned().unwrap_or_else(|| panic!("no {key} in {self:?}"))
    }

    fn nth(&self, index: usize) -> Value {
        self.as_array().unwrap()[index].clone()
    }

    fn at_mut(&mut self, key: &str) -> &mut Value {
        self.as_object_mut().unwrap().get_mut(key).unwrap()
    }
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Value {
        aiden_json::parse(&self.body).unwrap()
    }

    /// The `data:` payloads of an SSE body.
    fn events(&self) -> Vec<String> {
        self.body.split("\n\n").filter_map(|frame| frame.strip_prefix("data: ")).map(str::to_owned).collect()
    }
}

fn send(provider: &FakeProvider, method: &str, path: &str, body: Option<&Value>) -> BufReader<TcpStream> {
    let mut stream = TcpStream::connect(provider.addr()).unwrap();
    let body = body.map(aiden_json::to_string).unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nhost: 127.0.0.1\r\nauthorization: Bearer lm-studio\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    BufReader::new(stream)
}

fn read_head(reader: &mut BufReader<TcpStream>) -> (u16, Vec<(String, String)>) {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let status = line.split(' ').nth(1).unwrap().parse().unwrap();
    let mut headers = Vec::new();
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        let (name, value) = trimmed.split_once(':').unwrap();
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
    (status, headers)
}

fn request(provider: &FakeProvider, method: &str, path: &str, body: Option<&Value>) -> Response {
    let mut reader = send(provider, method, path, body);
    let (status, headers) = read_head(&mut reader);
    let mut body = String::new();
    reader.read_to_string(&mut body).unwrap();
    Response { status, headers, body }
}

/// Read one SSE frame (through its blank line).
fn read_frame(reader: &mut BufReader<TcpStream>) -> String {
    let mut frame = String::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0, "stream ended early: {frame:?}");
        if line == "\n" {
            return frame;
        }
        frame.push_str(&line);
    }
}

/// True when nothing more arrives within a short window.
fn stays_quiet(reader: &mut BufReader<TcpStream>) -> bool {
    reader.get_ref().set_read_timeout(Some(Duration::from_millis(150))).unwrap();
    let mut byte = [0u8; 1];
    let quiet =
        matches!(reader.read(&mut byte), Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut));
    reader.get_ref().set_read_timeout(None).unwrap();
    quiet
}

fn agent_completion(prompt: &str) -> Value {
    json!({
        "model": E2E_MODEL_ID,
        "stream": true,
        "messages": [
            { "role": "system", "content": "You are Aiden." },
            { "role": "user", "content": prompt },
            { "role": "user", "content": "<turn_note>hidden</turn_note>" },
        ],
        "tools": [{ "type": "function", "function": { "name": "read_file", "description": "Read", "parameters": {} } }],
    })
}

fn delta_contents(response: &Response) -> Vec<Value> {
    response
        .events()
        .iter()
        .filter(|e| *e != "[DONE]")
        .map(|e| aiden_json::parse(e).unwrap())
        .map(|chunk| {
            let choice = chunk.at("choices").nth(0);
            json!({ "delta": choice.at("delta"), "finish": choice.at("finish_reason") })
        })
        .collect()
}

#[test]
fn model_listings_match_the_lm_studio_native_and_openai_shapes() {
    let provider = FakeProvider::start().unwrap();
    assert!(provider.base_url().starts_with("http://127.0.0.1:"));
    assert!(provider.base_url().ends_with("/v1"));

    let native = request(&provider, "GET", "/api/v1/models", None);
    assert_eq!(native.status, 200);
    assert_eq!(native.header("cache-control"), Some("no-store"));
    assert_eq!(native.header("content-type"), Some("application/json; charset=utf-8"));
    assert_eq!(
        native.body,
        r#"{"models":[{"key":"aiden-e2e-vision","display_name":"Aiden E2E Vision","type":"llm","state":"loaded","loaded_instances":[{"id":"aiden-e2e-loaded-instance"}],"capabilities":{"vision":true,"trained_for_tool_use":true,"reasoning":false},"max_context_length":32768,"params_string":"1B","quantization":{"name":"Q4_K_M"}}]}"#
    );
    assert_eq!(
        request(&provider, "GET", "/api/v0/models", None).json(),
        json!({ "data": [{ "id": "aiden-e2e-vision", "state": "loaded" }] })
    );
    assert_eq!(
        request(&provider, "GET", "/v1/models", None).json(),
        json!({ "data": [{ "id": "aiden-e2e-vision", "type": "llm" }] })
    );

    let missing = request(&provider, "GET", "/nope", None);
    assert_eq!(missing.status, 404);
    assert_eq!(missing.json(), json!({ "error": { "message": "Unhandled E2E route: GET /nope" } }));

    let captured = provider.requests();
    assert_eq!(captured.len(), 3, "an unhandled route is not captured");
    assert_eq!(captured[0].url, "/api/v1/models");
    assert_eq!(captured[0].header("Authorization"), Some("Bearer lm-studio"));
}

#[test]
fn a_catalog_renames_the_deterministic_model_and_lists_the_rest_unloaded() {
    let provider = FakeProvider::start_with_catalog(Some(&["Hero Model", "Qwen3 Coder (MLX)"])).unwrap();
    let listing = request(&provider, "GET", "/api/v0/models", None).json();
    assert_eq!(
        listing,
        json!({ "data": [{ "id": "aiden-e2e-vision", "state": "loaded" }, { "id": "qwen3-coder-mlx-", "state": "not-loaded" }] })
    );
    let native = request(&provider, "GET", "/api/v1/models", None).json();
    assert_eq!(native.at("models").nth(0).at("display_name"), json!("Hero Model"));
}

#[test]
fn a_plain_completion_streams_the_deterministic_reply_in_sse_frames() {
    let provider = FakeProvider::start().unwrap();
    let response = request(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("hello")));
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("text/event-stream; charset=utf-8"));
    assert_eq!(
        response.body,
        format!(
            "data: {{\"id\":\"chatcmpl-aiden-e2e\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"aiden-e2e-vision\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"{E2E_ASSISTANT_RESPONSE}\"}},\"finish_reason\":null}}]}}\n\n\
             data: {{\"id\":\"chatcmpl-aiden-e2e\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"aiden-e2e-vision\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
             data: [DONE]\n\n"
        )
    );
    let captured = provider.requests();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].body, agent_completion("hello"));
}

#[test]
fn tool_free_answers_match_side_calls_and_expire_after_their_count() {
    let provider = FakeProvider::start().unwrap();
    provider.answer_tool_free_completions("review the goal", "Goal met.", Some(1)).unwrap();
    let side_call = json!({ "messages": [{ "role": "user", "content": "Please review the goal now" }] });
    assert_eq!(
        delta_contents(&request(&provider, "POST", "/v1/chat/completions", Some(&side_call)))[0]
            .at("delta")
            .at("content"),
        json!("Goal met.")
    );
    assert_eq!(
        delta_contents(&request(&provider, "POST", "/v1/chat/completions", Some(&side_call)))[0]
            .at("delta")
            .at("content"),
        json!(E2E_ASSISTANT_RESPONSE),
        "the answer is used up"
    );
    // An agent completion (with tools) never takes a tool-free answer.
    provider.answer_tool_free_completions("hello", "side", None).unwrap();
    assert_eq!(
        delta_contents(&request(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("hello"))))[0]
            .at("delta")
            .at("content"),
        json!(E2E_ASSISTANT_RESPONSE)
    );
    assert_eq!(
        provider.answer_tool_free_completions(" ", "x", None).unwrap_err().0,
        "A tool-free answer needs a prompt to match."
    );
    assert_eq!(
        provider.answer_tool_free_completions("p", "x", Some(0)).unwrap_err().0,
        "times must be a positive count."
    );
}

#[test]
fn rate_limits_answer_429_with_the_given_headers_then_recover() {
    let provider = FakeProvider::start().unwrap();
    provider
        .rate_limit_completions("busy", 1, &[("retry-after", "2"), ("x-ratelimit-remaining-requests", "0")])
        .unwrap();
    let limited = request(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("busy now")));
    assert_eq!(limited.status, 429);
    assert_eq!(limited.header("retry-after"), Some("2"));
    assert_eq!(limited.header("x-ratelimit-remaining-requests"), Some("0"));
    assert_eq!(limited.header("content-type"), Some("application/json; charset=utf-8"));
    assert_eq!(limited.body, r#"{"error":{"message":"Rate limit reached for requests","type":"rate_limit_exceeded"}}"#);
    assert_eq!(request(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("busy now"))).status, 200);
    assert_eq!(
        provider.rate_limit_completions("busy", 0, &[]).unwrap_err().0,
        "A rate limit needs a prompt and a positive count."
    );
}

#[test]
fn failures_answer_their_status_and_429_is_reserved_for_rate_limits() {
    let provider = FakeProvider::start().unwrap();
    provider.fail_completions("broken", 2, 503).unwrap();
    for _ in 0..2 {
        let failed = request(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("broken")));
        assert_eq!(failed.status, 503);
        assert_eq!(
            failed.body,
            r#"{"error":{"message":"The fixture turned this request away","type":"fixture_error"}}"#
        );
    }
    assert_eq!(request(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("broken"))).status, 200);
    let message = "A failure needs a prompt, a positive count and a 4xx (not 429) or 5xx status.";
    assert_eq!(provider.fail_completions("p", 1, 429).unwrap_err().0, message);
    assert_eq!(provider.fail_completions("p", 1, 302).unwrap_err().0, message);
}

#[test]
fn cut_off_parts_follow_the_conversation_and_end_by_length_drop_or_stop() {
    let provider = FakeProvider::start().unwrap();
    provider
        .cut_off_completions(
            "write a long essay",
            &[
                CutOffPart { text: "Part one".into(), end: CutOffEnd::Length },
                CutOffPart { text: "Part two".into(), end: CutOffEnd::Drop },
                CutOffPart { text: "Part three".into(), end: CutOffEnd::Stop },
            ],
        )
        .unwrap();
    let mut continuation = agent_completion("write a long essay");
    continuation.at_mut("messages").as_array_mut().unwrap().push(json!({ "role": "user", "content": "Continue." }));

    let first = delta_contents(&request(&provider, "POST", "/v1/chat/completions", Some(&continuation)));
    assert_eq!(
        first,
        [
            json!({ "delta": { "role": "assistant", "content": "Part one" }, "finish": null }),
            json!({ "delta": {}, "finish": "length" }),
        ]
    );
    let dropped = request(&provider, "POST", "/v1/chat/completions", Some(&continuation));
    assert_eq!(dropped.events().len(), 1, "a dropped connection sends no finish and no [DONE]");
    let last = request(&provider, "POST", "/v1/chat/completions", Some(&continuation));
    assert_eq!(delta_contents(&last)[1], json!({ "delta": {}, "finish": "stop" }));
    assert!(last.body.ends_with("data: [DONE]\n\n"));
    assert_eq!(
        delta_contents(&request(&provider, "POST", "/v1/chat/completions", Some(&continuation)))[0]
            .at("delta")
            .at("content"),
        json!(E2E_ASSISTANT_RESPONSE),
        "a spent script falls through"
    );
}

#[test]
fn a_streamed_reply_buffers_pushes_until_the_request_arrives_and_streams_the_rest_live() {
    let provider = FakeProvider::start().unwrap();
    let reply = provider.enqueue_streamed_reply("stream please").unwrap();
    reply.push("Hel");
    let mut reader = send(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("stream please")));
    let (status, _) = read_head(&mut reader);
    assert_eq!(status, 200);
    assert!(read_frame(&mut reader).contains(r#""delta":{"role":"assistant","content":""}"#));
    assert!(read_frame(&mut reader).contains(r#""delta":{"content":"Hel"}"#));
    assert!(stays_quiet(&mut reader), "nothing more until the test pushes");
    reply.push_delta(json!({ "reasoning_content": "thinking" }));
    assert!(read_frame(&mut reader).contains(r#""delta":{"reasoning_content":"thinking"}"#));
    reply.finish(false);
    assert!(read_frame(&mut reader).contains(r#""delta":{},"finish_reason":"stop""#));
    assert_eq!(read_frame(&mut reader), "data: [DONE]\n");
    assert_eq!(
        provider.enqueue_streamed_reply("stream please").unwrap_err().0,
        "A streamed reply needs a unique, non-empty prompt."
    );
}

#[test]
fn closing_open_streams_ends_an_unfinished_reply_and_later_replies_stream_normally() {
    let provider = FakeProvider::start().unwrap();
    let reply = provider.enqueue_streamed_reply("never finished").unwrap();
    reply.push("Partial");
    let mut reader = send(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("never finished")));
    read_head(&mut reader);
    read_frame(&mut reader);
    assert!(read_frame(&mut reader).contains(r#""delta":{"content":"Partial"}"#));
    assert!(stays_quiet(&mut reader), "the reply waits for its controller");
    provider.close_open_streams();
    // The connection ends without a finish, as when a real server goes away.
    let mut rest = String::new();
    reader.read_to_string(&mut rest).unwrap();
    assert!(!rest.contains("finish_reason"), "{rest:?}");
    // A reply enqueued afterwards is served and finished by its own controller.
    let next = provider.enqueue_streamed_reply("after the close").unwrap();
    let mut reader = send(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("after the close")));
    read_head(&mut reader);
    read_frame(&mut reader);
    assert!(stays_quiet(&mut reader), "a later reply still waits for its controller");
    next.push("Whole");
    next.finish(false);
    assert!(read_frame(&mut reader).contains(r#""delta":{"content":"Whole"}"#));
    assert!(read_frame(&mut reader).contains(r#""finish_reason":"stop""#));
    assert_eq!(read_frame(&mut reader), "data: [DONE]\n");
}

#[test]
fn held_completions_wait_for_release_after_their_first_chunk() {
    let provider = FakeProvider::start().unwrap();
    provider.hold_completions();
    let mut reader = send(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("hello")));
    read_head(&mut reader);
    assert!(read_frame(&mut reader).contains(E2E_ASSISTANT_RESPONSE));
    assert!(stays_quiet(&mut reader), "the finish waits for the release");
    provider.release_completions();
    assert!(read_frame(&mut reader).contains(r#""finish_reason":"stop""#));
    assert_eq!(read_frame(&mut reader), "data: [DONE]\n");
    // After the release, completions finish at once again.
    assert!(
        request(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("hello")))
            .body
            .ends_with("data: [DONE]\n\n")
    );
}

#[test]
fn silently_held_completions_say_nothing_before_the_release() {
    let provider = FakeProvider::start().unwrap();
    provider.hold_completions_silently();
    let mut reader = send(&provider, "POST", "/v1/chat/completions", Some(&agent_completion("hello")));
    read_head(&mut reader);
    assert!(stays_quiet(&mut reader), "the first chunk waits for the release");
    provider.release_completions();
    assert!(read_frame(&mut reader).contains(E2E_ASSISTANT_RESPONSE));
    assert!(read_frame(&mut reader).contains(r#""finish_reason":"stop""#));
}

#[test]
fn a_tool_scenario_issues_its_calls_in_order_loading_held_back_tools_first() {
    let provider = FakeProvider::start().unwrap();
    let scenario = provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "open the page".into(),
            calls: vec![
                ScriptedCall { name: "read_file".into(), arguments: [("path", json!("a.txt"))].into_iter().collect() },
                ScriptedCall {
                    name: "browser_open".into(),
                    arguments: [("url", json!("about:blank"))].into_iter().collect(),
                },
            ],
            final_text: "All done.".into(),
        })
        .unwrap();
    // A title request quotes the prompt but has no tools: it does not consume the script.
    let title = json!({ "messages": [{ "role": "user", "content": "Title for: open the page" }] });
    assert_eq!(
        delta_contents(&request(&provider, "POST", "/v1/chat/completions", Some(&title)))[0].at("delta").at("content"),
        json!(E2E_ASSISTANT_RESPONSE)
    );

    let mut body = agent_completion("open the page");
    body.at_mut("tools").as_array_mut().unwrap().push(json!({
        "type": "function",
        "function": { "name": "load_tools", "description": "Load more tools:\n- browser_open: open a page" },
    }));
    let first = delta_contents(&request(&provider, "POST", "/v1/chat/completions", Some(&body)));
    assert_eq!(
        first[0].at("delta").at("tool_calls"),
        json!([{ "index": 0, "id": "aiden-e2e-script-0-0", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"a.txt\"}" } }])
    );
    assert_eq!(first[1].at("finish"), json!("tool_calls"));
    assert_eq!(scenario.state().issued_tool_names, ["read_file"]);

    let messages = |body: &Value| body.at("messages").as_array().unwrap().clone();
    let mut history = messages(&body);
    history.push(json!({ "role": "assistant", "tool_calls": [] }));
    history.push(json!({ "role": "tool", "tool_call_id": "aiden-e2e-script-0-0", "content": "file text" }));
    *body.at_mut("messages") = Value::Array(history.clone());
    let load = delta_contents(&request(&provider, "POST", "/v1/chat/completions", Some(&body)));
    assert_eq!(
        load[0].at("delta").at("tool_calls").nth(0).at("function"),
        json!({ "name": "load_tools", "arguments": "{\"names\":[\"browser_open\"]}" })
    );
    assert_eq!(load[0].at("delta").at("tool_calls").nth(0).at("id"), json!("aiden-e2e-script-0-load-1"));

    history.push(json!({ "role": "tool", "tool_call_id": "aiden-e2e-script-0-load-1", "content": "loaded" }));
    *body.at_mut("messages") = Value::Array(history.clone());
    body.at_mut("tools")
        .as_array_mut()
        .unwrap()
        .push(json!({ "type": "function", "function": { "name": "browser_open" } }));
    let second = delta_contents(&request(&provider, "POST", "/v1/chat/completions", Some(&body)));
    assert_eq!(second[0].at("delta").at("tool_calls").nth(0).at("id"), json!("aiden-e2e-script-0-1"));
    assert_eq!(scenario.state().issued_tool_names, ["read_file", "browser_open"]);

    history.push(json!({ "role": "tool", "tool_call_id": "aiden-e2e-script-0-1", "content": [{ "type": "text", "text": "opened" }] }));
    *body.at_mut("messages") = Value::Array(history);
    let done = delta_contents(&request(&provider, "POST", "/v1/chat/completions", Some(&body)));
    assert_eq!(done[0].at("delta").at("content"), json!("All done."));
    let state = scenario.state();
    assert!(state.completed);
    assert_eq!(
        state.results,
        [
            ("read_file".to_owned(), json!("file text")),
            ("browser_open".to_owned(), json!([{ "type": "text", "text": "opened" }])),
        ]
    );
    assert_eq!(state.error, None);
}

#[test]
fn a_scenario_whose_tool_is_never_advertised_reports_the_error() {
    let provider = FakeProvider::start().unwrap();
    let scenario = provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "use the secret tool".into(),
            calls: vec![ScriptedCall { name: "secret".into(), arguments: Default::default() }],
            final_text: "never".into(),
        })
        .unwrap();
    let reply = delta_contents(&request(
        &provider,
        "POST",
        "/v1/chat/completions",
        Some(&agent_completion("use the secret tool")),
    ));
    let error = "The real generation did not advertise required tool secret.";
    assert_eq!(reply[0].at("delta").at("content"), json!(error));
    assert_eq!(scenario.state().error.as_deref(), Some(error));
    let duplicate = provider.enqueue_tool_scenario(ToolScenario {
        prompt: "use the secret tool".into(),
        calls: vec![],
        final_text: String::new(),
    });
    assert_eq!(duplicate.unwrap_err().0, "A deterministic tool scenario prompt must be unique.");
}

#[test]
fn host_carrier_messages_are_never_the_prompt() {
    let provider = FakeProvider::start().unwrap();
    provider.fail_completions("state", 1, 500).unwrap();
    let body = json!({
        "messages": [
            { "role": "user", "content": "plain prompt" },
            { "role": "user", "content": [{ "type": "text", "text": "<state_update>state</state_update>" }] },
            { "role": "user", "content": "Attached image(s) from tool result: state" },
        ],
        "tools": [{ "type": "function", "function": { "name": "x" } }],
    });
    assert_eq!(
        request(&provider, "POST", "/v1/chat/completions", Some(&body)).status,
        200,
        "the latest real user message is the prompt"
    );
}

#[test]
fn a_malformed_body_answers_500_without_being_captured() {
    let provider = FakeProvider::start().unwrap();
    let mut stream = TcpStream::connect(provider.addr()).unwrap();
    stream.write_all(b"POST /v1/chat/completions HTTP/1.1\r\ncontent-length: 3\r\n\r\n{x}").unwrap();
    let mut reader = BufReader::new(stream);
    let (status, _) = read_head(&mut reader);
    assert_eq!(status, 500);
    assert!(provider.requests().is_empty());
}

#[test]
fn fail_tool_free_completions_honours_hold_and_skips_tool_requests() {
    let provider = FakeProvider::start().unwrap();
    provider.fail_tool_free_completions("summarize me", 1, 400).unwrap();

    // Requests with tools are untouched.
    let with_tools = json!({
        "messages": [{ "role": "user", "content": "summarize me" }],
        "tools": [{ "type": "function", "function": { "name": "read_file" } }],
    });
    assert_eq!(request(&provider, "POST", "/v1/chat/completions", Some(&with_tools)).status, 200);

    // While completions are held, the matching tool-free failure waits until release.
    provider.hold_completions();
    let tool_free = json!({ "messages": [{ "role": "user", "content": "please summarize me" }] });
    let mut reader = send(&provider, "POST", "/v1/chat/completions", Some(&tool_free));
    assert!(stays_quiet(&mut reader), "held tool-free failure must wait for release");

    provider.release_completions();
    let (status, _) = read_head(&mut reader);
    assert_eq!(status, 400);

    // Count is exhausted: a second tool-free request succeeds.
    assert_eq!(request(&provider, "POST", "/v1/chat/completions", Some(&tool_free)).status, 200);
}
