//! port-of: renderer/lib/generation-stream.test.ts

use aiden_core::FakeClock;
use aiden_json::{Value, json};
use aiden_transcript_core::live_reply::{
    LiveReplyStream, StreamChannel, StreamEvent, StreamHandlers, StreamPayloadParser, StreamScope,
};
use aiden_transcript_core::model_call_retry::ModelCallRetryView;

/// Pass-through parsers: the v0.1 tests here never exercise the injected contracts.
struct Parsers;

impl StreamPayloadParser for Parsers {
    fn agents_instruction_notices(&self, value: Option<&Value>) -> Option<Value> {
        value.cloned()
    }
    fn context_pressure(&self, _value: &Value) -> Option<(String, Value)> {
        None
    }
    fn approval(&self, value: &Value) -> Option<Value> {
        Some(value.clone())
    }
    fn questionnaire(&self, value: &Value) -> Option<Value> {
        Some(value.clone())
    }
    fn todo(&self, _value: Option<&Value>) -> Option<(String, Value)> {
        None
    }
}

fn subscribe(stream_id: &str, chat_id: &str) -> LiveReplyStream {
    let clock = FakeClock::new(0);
    let scope = StreamScope { chat_id: chat_id.to_owned(), workspace_id: None };
    LiveReplyStream::subscribe(stream_id, scope, StreamHandlers::default(), None, &[], &Parsers, &clock).0
}

fn emit(stream: &mut LiveReplyStream, channel: StreamChannel, payload: Value) -> Vec<StreamEvent> {
    stream.handle(channel, &payload, &Parsers, &FakeClock::new(1_000))
}

fn deltas(events: &[StreamEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| if let StreamEvent::Delta(text) = event { Some(text.clone()) } else { None })
        .collect()
}

fn errors(events: &[StreamEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| if let StreamEvent::Error { message, .. } = event { Some(message.clone()) } else { None })
        .collect()
}

/// ts: a subscriber sees only its own stream and releases every listener at the terminal event
#[test]
fn a_subscriber_sees_only_its_own_stream_and_releases_every_listener_at_the_terminal_event() {
    let mut stream = subscribe("design-stream-1", "chat-1");
    assert!(stream.is_attached(), "listeners exist before any invoke");
    let mut events =
        emit(&mut stream, StreamChannel::Delta, json!({ "streamId": "another-stream", "delta": "ignored" }));
    events.extend(emit(&mut stream, StreamChannel::Delta, json!({ "streamId": "design-stream-1", "delta": "Hel" })));
    events.extend(emit(&mut stream, StreamChannel::Delta, json!({ "streamId": "design-stream-1", "delta": "lo" })));
    assert_eq!(stream.projection().content, "Hello");
    let done = emit(&mut stream, StreamChannel::Done, json!({ "streamId": "design-stream-1", "content": "Hello" }));
    assert!(matches!(done.as_slice(), [StreamEvent::Done { content, .. }] if content == "Hello"));
    assert!(stream.finish_done(Ok(())).is_empty());
    assert_eq!(deltas(&events), vec!["Hel", "lo"]);
    assert!(!stream.is_attached());
}

/// ts: only the first terminal event settles a run, even while its handler is still running
#[test]
fn only_the_first_terminal_event_settles_a_run_even_while_its_handler_is_still_running() {
    let mut stream = subscribe("stream-1", "chat-1");
    let mut events = emit(&mut stream, StreamChannel::Done, json!({ "streamId": "stream-1", "content": "Saved" }));
    events.extend(emit(
        &mut stream,
        StreamChannel::Error,
        json!({ "streamId": "stream-1", "message": "late failure" }),
    ));
    events.extend(emit(&mut stream, StreamChannel::Done, json!({ "streamId": "stream-1", "content": "Saved again" })));
    assert_eq!(events.len(), 1);
    assert!(matches!(&events[0], StreamEvent::Done { content, .. } if content == "Saved"));
    assert!(stream.is_attached(), "The handler is still settling");
    stream.finish_done(Ok(()));
    assert!(!stream.is_attached());
}

/// ts: a done handler that fails still reports through onError exactly once
#[test]
fn a_done_handler_that_fails_still_reports_through_on_error_exactly_once() {
    let mut stream = subscribe("stream-1", "chat-1");
    emit(&mut stream, StreamChannel::Done, json!({ "streamId": "stream-1", "content": "Saved" }));
    let mut reported = stream.finish_done(Err("could not settle".to_owned()));
    reported.extend(stream.finish_done(Err("again".to_owned())));
    assert_eq!(errors(&reported), vec!["could not settle"]);
    assert!(!stream.is_attached());
}

/// ts: a terminal handler that throws synchronously still releases every listener
#[test]
fn a_terminal_handler_that_throws_synchronously_still_releases_every_listener() {
    let mut stream = subscribe("stream-1", "chat-1");
    emit(&mut stream, StreamChannel::Done, json!({ "streamId": "stream-1", "content": "Saved" }));
    assert_eq!(errors(&stream.finish_done(Err("could not settle".to_owned()))), vec!["could not settle"]);
    assert!(!stream.is_attached());

    // The error is handed to the view after the listeners are already released, so a view
    // that fails while applying it cannot leave them attached.
    let mut second = subscribe("stream-2", "chat-1");
    let events = emit(&mut second, StreamChannel::Error, json!({ "streamId": "stream-2", "message": "failed" }));
    assert_eq!(errors(&events), vec!["failed"]);
    assert!(!second.is_attached());
}

/// ts: dispose stops delivery before any terminal event
#[test]
fn dispose_stops_delivery_before_any_terminal_event() {
    let mut stream = subscribe("design-stream-2", "chat-2");
    stream.dispose();
    let events = emit(&mut stream, StreamChannel::Delta, json!({ "streamId": "design-stream-2", "delta": "late" }));
    assert!(events.is_empty());
    assert!(!stream.is_attached());
}

/// ts: a retry wait reaches its own stream only, and a malformed one is dropped
#[test]
fn a_retry_wait_reaches_its_own_stream_only_and_a_malformed_one_is_dropped() {
    let mut stream = subscribe("retry-stream", "chat-retry");
    let retry = json!({ "attempt": 2, "maxAttempts": 6, "retryAt": 1_000 });
    let mut events = emit(
        &mut stream,
        StreamChannel::Status,
        json!({ "streamId": "other-stream", "phase": "retrying", "retry": retry.clone() }),
    );
    events.extend(emit(
        &mut stream,
        StreamChannel::Status,
        json!({ "streamId": "retry-stream", "phase": "retrying", "retry": retry }),
    ));
    events.extend(emit(
        &mut stream,
        StreamChannel::Status,
        json!({ "streamId": "retry-stream", "phase": "retrying", "retry": { "attempt": 7, "maxAttempts": 6, "retryAt": 1_000 } }),
    ));
    assert_eq!(
        events,
        vec![StreamEvent::Retrying(ModelCallRetryView { attempt: 2.0, max_attempts: 6.0, retry_at: 1_000.0 })]
    );
}

/// ts: hook messages reach their own stream as text, never as a status, and junk entries are dropped
#[test]
fn hook_messages_reach_their_own_stream_as_text_never_as_a_status_and_junk_entries_are_dropped() {
    let mut stream = subscribe("hook-stream", "chat-hook");
    let mut events = emit(
        &mut stream,
        StreamChannel::Status,
        json!({ "streamId": "other-stream", "phase": "hook_messages", "messages": ["elsewhere"] }),
    );
    events.extend(emit(
        &mut stream,
        StreamChannel::Status,
        json!({ "streamId": "hook-stream", "phase": "hook_messages", "messages": ["Hook lint: formatted 3 files", 42, "", "x".repeat(2_000)] }),
    ));
    events.extend(emit(
        &mut stream,
        StreamChannel::Status,
        json!({ "streamId": "hook-stream", "phase": "hook_messages", "messages": "not a list" }),
    ));
    assert_eq!(events.len(), 1);
    let StreamEvent::HookMessages(messages) = &events[0] else { panic!("hook messages expected") };
    assert_eq!(messages[0], "Hook lint: formatted 3 files");
    assert_eq!(messages.len(), 2);
    assert!(messages[1].encode_utf16().count() <= 500);
}
