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

fn subagent_snapshot(generation_id: &str) -> Value {
    json!({
        "version": 1,
        "runId": "run-1",
        "groupId": "group-1",
        "generationId": generation_id,
        "childId": "child-1",
        "chatId": "chat-1",
        "workspaceId": "workspace-1",
        "revision": 1,
        "role": "scout",
        "label": "Scout",
        "taskPreview": "Look around.",
        "state": "running",
        "startedAt": 1_000,
        "updatedAt": 1_100,
        "modelId": "test-model",
        "turns": 1,
        "tools": 0,
        "tokens": 100,
        "warnings": [],
    })
}

/// ts: a subagent snapshot reaches the projection only for its own generation
#[test]
fn a_subagent_snapshot_reaches_the_projection_only_for_its_own_generation() {
    let clock = FakeClock::new(0);
    let scope = StreamScope { chat_id: "chat-1".to_owned(), workspace_id: Some("workspace-1".to_owned()) };
    let handlers = StreamHandlers { subagents: true, ..StreamHandlers::default() };
    let (mut stream, _) = LiveReplyStream::subscribe("generation-1", scope, handlers, None, &[], &Parsers, &clock);
    let own = subagent_snapshot("generation-1");
    let mut received = Vec::new();
    for ev in
        emit(&mut stream, StreamChannel::Subagents, json!({ "streamId": "generation-1", "snapshot": own.clone() }))
            .into_iter()
            .chain(emit(
                &mut stream,
                StreamChannel::Subagents,
                json!({ "streamId": "generation-1", "snapshot": subagent_snapshot("generation-2") }),
            ))
            .chain(emit(
                &mut stream,
                StreamChannel::Subagents,
                json!({ "streamId": "generation-2", "snapshot": own.clone() }),
            ))
    {
        if let StreamEvent::Subagents(snap) = ev {
            received.push(snap);
        }
    }
    assert_eq!(received, vec![own]);
    let run_ids: Vec<&str> =
        stream.projection().subagents.iter().filter_map(|s| s.get("runId").and_then(Value::as_str)).collect();
    assert_eq!(run_ids, vec!["run-1"]);
    stream.dispose();
}

/// ts: a helper's live conversation reaches only its own stream and folds into the projection
#[test]
fn a_helpers_live_conversation_reaches_only_its_own_stream_and_folds_into_the_projection() {
    let clock = FakeClock::new(0);
    let scope = StreamScope { chat_id: "chat-1".to_owned(), workspace_id: Some("workspace-1".to_owned()) };
    let handlers = StreamHandlers { subagent_transcript: true, ..StreamHandlers::default() };
    let (mut stream, _) = LiveReplyStream::subscribe("generation-1", scope, handlers, None, &[], &Parsers, &clock);
    let first = json!({
        "version": 1,
        "runId": "run-1",
        "baseRevision": 0,
        "revision": 1,
        "trimmed": false,
        "entryCount": 1,
        "changes": [{ "index": 0, "entry": { "kind": "task", "text": "Look." } }],
    });
    let second = json!({
        "version": 1,
        "runId": "run-1",
        "baseRevision": 1,
        "revision": 2,
        "trimmed": false,
        "entryCount": 2,
        "changes": [{ "index": 1, "entry": { "kind": "message", "text": "Found it.", "steps": [], "startedAt": 1_000 } }],
    });
    let junk = json!({
        "version": 1,
        "runId": "run-1",
        "baseRevision": 1,
        "revision": 2,
        "trimmed": false,
        "entryCount": 2,
        "changes": "junk",
    });
    let mut received = Vec::new();
    for ev in emit(
        &mut stream,
        StreamChannel::SubagentTranscript,
        json!({ "streamId": "generation-2", "update": first.clone() }),
    )
    .into_iter()
    .chain(emit(&mut stream, StreamChannel::SubagentTranscript, json!({ "streamId": "generation-1", "update": first })))
    .chain(emit(&mut stream, StreamChannel::SubagentTranscript, json!({ "streamId": "generation-1", "update": junk })))
    .chain(emit(
        &mut stream,
        StreamChannel::SubagentTranscript,
        json!({ "streamId": "generation-1", "update": second }),
    )) {
        if let StreamEvent::SubagentTranscript(update) = ev {
            received.push(update.revision);
        }
    }
    assert_eq!(received, vec![1, 2]);
    let live = stream.projection().subagent_transcripts.get("run-1").expect("folded helper transcript");
    assert_eq!(live.revision, 2);
    let texts: Vec<&str> = live.changes.iter().map(|c| c.entry.text()).collect();
    assert_eq!(texts, vec!["Look.", "Found it."]);
    stream.dispose();
}

/// ts: a handed-over helper conversation resumes from its seed and catches up on updates sent during the handoff
#[test]
fn a_handed_over_helper_conversation_resumes_from_its_seed_and_catches_up_on_updates_sent_during_the_handoff() {
    use aiden_transcript_core::live_reply::GenerationStreamBuffer;
    let clock = FakeClock::new(0);
    let first = json!({
        "version": 1,
        "runId": "run-1",
        "baseRevision": 0,
        "revision": 1,
        "trimmed": false,
        "entryCount": 1,
        "changes": [{ "index": 0, "entry": { "kind": "task", "text": "Look." } }],
    });
    let second = json!({
        "version": 1,
        "runId": "run-1",
        "baseRevision": 1,
        "revision": 2,
        "trimmed": false,
        "entryCount": 2,
        "changes": [{ "index": 1, "entry": { "kind": "message", "text": "Found it.", "steps": [], "startedAt": 1_000 } }],
    });
    let scope = StreamScope { chat_id: "chat-1".to_owned(), workspace_id: Some("workspace-1".to_owned()) };
    let handlers = StreamHandlers { subagent_transcript: true, ..StreamHandlers::default() };
    let (mut previous, _) =
        LiveReplyStream::subscribe("generation-1", scope.clone(), handlers, None, &[], &Parsers, &clock);
    emit(&mut previous, StreamChannel::SubagentTranscript, json!({ "streamId": "generation-1", "update": first }));
    let seed = previous.projection().clone();
    previous.dispose();

    let mut buffer = GenerationStreamBuffer::new();
    buffer.capture(StreamChannel::SubagentTranscript, json!({ "streamId": "generation-1", "update": second }));
    let drained = buffer.drain();
    let (mut stream, replayed) =
        LiveReplyStream::subscribe("generation-1", scope, handlers, Some(seed), &drained, &Parsers, &clock);
    let received: Vec<u64> = replayed
        .into_iter()
        .filter_map(|e| if let StreamEvent::SubagentTranscript(u) = e { Some(u.revision) } else { None })
        .collect();
    assert_eq!(received, vec![2]);
    let live = stream.projection().subagent_transcripts.get("run-1").expect("resumed helper transcript");
    assert_eq!(live.revision, 2);
    let texts: Vec<&str> = live.changes.iter().map(|c| c.entry.text()).collect();
    assert_eq!(texts, vec!["Look.", "Found it."]);
    stream.dispose();
}

/// ts: native visuals ride the stream projection so a detached view keeps them
#[test]
fn native_visuals_ride_the_stream_projection_so_a_detached_view_keeps_them() {
    let clock = FakeClock::new(0);
    let scope = StreamScope { chat_id: "chat-1".to_owned(), workspace_id: None };
    let handlers = StreamHandlers { artifact: true, ..StreamHandlers::default() };
    let (mut stream, _) = LiveReplyStream::subscribe("generation-ui", scope, handlers, None, &[], &Parsers, &clock);
    let visual = json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-1",
        "toolCallId": "call-1",
        "title": "Board",
        "catalogVersion": 1,
        "tree": { "t": "Visual", "k": "0" },
        "fallbackText": "Board",
    });
    let mut revised = visual.clone();
    revised.as_object_mut().unwrap().insert("fallbackText", json!("Revised"));
    emit(
        &mut stream,
        StreamChannel::Artifact,
        json!({ "streamId": "generation-ui", "event": { "version": 1, "operation": "ui", "visual": visual } }),
    );
    emit(
        &mut stream,
        StreamChannel::Artifact,
        json!({ "streamId": "generation-ui", "event": { "version": 1, "operation": "ui", "visual": revised } }),
    );
    let fallbacks: Vec<&str> =
        stream.projection().ui_visuals.iter().filter_map(|v| v.get("fallbackText").and_then(Value::as_str)).collect();
    assert_eq!(fallbacks, vec!["Revised"]);
    emit(
        &mut stream,
        StreamChannel::Artifact,
        json!({ "streamId": "generation-ui", "event": { "version": 1, "operation": "reset" } }),
    );
    assert!(stream.projection().ui_visuals.is_empty());
    stream.dispose();
}
