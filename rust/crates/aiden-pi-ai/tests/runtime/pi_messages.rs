//! Pi's `pi-messages` API over a loopback server: what is sent, what each event becomes and how a
//! stream ends.

use aiden_json::{Value, json};
use aiden_pi_ai::catalog::pinned_model;
use aiden_pi_ai::transport::stream_simple;
use aiden_pi_ai::{
    AbortHandle, AssistantMessage, AssistantMessageEvent, Content, Model, SimpleStreamOptions, StopReason,
};
use aiden_testkit::net::{FakeHttp, Response};

use super::{client, final_message, kinds, text_of, user};

fn model(base_url: &str) -> Model {
    let pinned = pinned_model("radius", "deepseek-v4.1-flash").expect("a pinned Radius model");
    assert_eq!(pinned.api, "pi-messages");
    Model { base_url: format!("{base_url}/v1/"), ..pinned }
}

fn options() -> SimpleStreamOptions {
    SimpleStreamOptions {
        api_key: Some("radius-access".to_owned()),
        reasoning: Some("high".to_owned()),
        session_id: Some("chat-1".to_owned()),
        ..SimpleStreamOptions::default()
    }
}

fn answering(events: &[Value]) -> FakeHttp {
    let body: String = events.iter().map(|event| format!("data: {}\n\n", aiden_json::to_string(event))).collect();
    FakeHttp::start(move |_| Response::text(200, body.clone()).with_header("content-type", "text/event-stream"))
}

fn run(server: &FakeHttp) -> (Vec<AssistantMessageEvent>, AssistantMessage) {
    let stream = stream_simple(&client(), &model(&server.url()), &user("Hi"), &options(), AbortHandle::new());
    let events: Vec<_> = stream.expect("starts").collect();
    let message = final_message(&events).clone();
    (events, message)
}

fn done(reason: &str) -> Value {
    json!({ "type": "done", "reason": reason, "responseId": "r1", "responseModel": "vendor/model",
        "usage": { "input": 5, "output": 2, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 7,
            "cost": { "input": 0.1, "output": 0.2, "cacheRead": 0, "cacheWrite": 0, "total": 0.3 } } })
}

#[test]
fn a_reply_carries_its_text_thinking_and_usage() {
    let server = answering(&[
        json!({ "type": "start" }),
        json!({ "type": "thinking_start", "contentIndex": 0 }),
        json!({ "type": "thinking_delta", "contentIndex": 0, "delta": "Hm" }),
        json!({ "type": "thinking_end", "contentIndex": 0, "content": "Hm.", "contentSignature": "sig" }),
        json!({ "type": "text_start", "contentIndex": 1 }),
        json!({ "type": "text_delta", "contentIndex": 1, "delta": "Hel" }),
        json!({ "type": "text_end", "contentIndex": 1, "content": "Hello" }),
        done("stop"),
    ]);
    let (events, message) = run(&server);
    assert_eq!(
        kinds(&events),
        ["start", "thinking_start", "thinking_delta", "thinking_end", "text_start", "text_delta", "text_end", "done"]
    );
    assert_eq!(text_of(&message), "Hello");
    assert!(matches!(&message.content[0], Content::Thinking(block)
        if block.thinking == "Hm." && block.thinking_signature.as_deref() == Some("sig")));
    assert_eq!((message.usage.total_tokens, message.usage.cost.total), (7.0, 0.3));
    assert_eq!(message.response_model.as_deref(), Some("vendor/model"));

    let request = &server.requests()[0];
    assert_eq!((request.method.as_str(), request.path.as_str()), ("POST", "/v1/messages"));
    assert_eq!(request.header("authorization"), Some("Bearer radius-access"));
    let body = aiden_json::parse(&request.body_text()).unwrap();
    assert_eq!(body.get("model"), Some(&json!("deepseek-v4.1-flash")));
    assert_eq!(body.get("options"), Some(&json!({ "reasoning": "high", "sessionId": "chat-1" })));
    let messages = body.get("context").and_then(|context| context.get("messages")).and_then(Value::as_array).unwrap();
    let roles: Vec<_> = messages.iter().map(|message| message.get("role").and_then(Value::as_str).unwrap()).collect();
    assert_eq!(roles, ["system", "user"]);
}

#[test]
fn a_tool_call_streams_its_arguments_and_ends_with_the_whole_call() {
    let call = json!({ "type": "toolCall", "id": "c1", "name": "read", "arguments": { "path": "a.rs" } });
    let server = answering(&[
        json!({ "type": "toolcall_start", "contentIndex": 0, "id": "c1", "toolName": "read" }),
        json!({ "type": "toolcall_delta", "contentIndex": 0, "delta": "{\"path\":\"a.r" }),
        json!({ "type": "toolcall_end", "contentIndex": 0, "toolCall": call }),
        done("toolUse"),
    ]);
    let (events, message) = run(&server);
    assert!(events.iter().any(|event| matches!(event, AssistantMessageEvent::ToolcallDelta { partial, .. }
        if partial.name == "read" && partial.arguments.get("path") == Some(&json!("a.r")))));
    assert_eq!(message.stop_reason, StopReason::ToolUse);
    assert!(matches!(&message.content[0], Content::ToolCall(call)
        if call.id == "c1" && call.arguments.get("path") == Some(&json!("a.rs"))));
}

#[test]
fn a_reply_that_fails_or_stops_early_says_why() {
    let failed = json!({ "type": "error", "reason": "error", "errorMessage": "The model is overloaded.",
        "usage": done("stop").get("usage").unwrap().clone() });
    let forged = json!({ "type": "text_delta", "contentIndex": 4_000_000_000_u64, "delta": "x" });
    for (events, expected) in [
        (vec![failed], "The model is overloaded."),
        (vec![json!({ "type": "start" })], "radius stream ended without a terminal event"),
        (vec![forged], "Invalid contentIndex 4000000000 in pi-messages text_delta event"),
    ] {
        let (events, message) = run(&answering(&events));
        assert_eq!(kinds(&events).last(), Some(&"error"));
        assert_eq!(message.error_message.as_deref(), Some(expected));
    }
    // Every event about a block names it: one that does not ends the reply with an error.
    for part in ["text", "thinking", "toolcall"] {
        for step in ["start", "delta", "end"] {
            let kind = format!("{part}_{step}");
            let (events, message) = run(&answering(&[json!({ "type": kind.as_str(), "delta": "x" })]));
            assert!(!kinds(&events).contains(&kind.as_str()), "{events:?}");
            let expected = format!("Invalid contentIndex undefined in pi-messages {kind} event");
            assert_eq!(message.error_message, Some(expected));
        }
    }
    let server = FakeHttp::start(|_| {
        Response::text(403, r#"{"error":{"message":"This model is disabled.","code":"model_disabled"}}"#)
    });
    let (_, message) = run(&server);
    assert_eq!(message.error_message.as_deref(), Some("403 Forbidden: This model is disabled. (model_disabled)"));
}
