//! port-of: renderer/lib/ipc-stream.test.ts
//!
//! `LiveReplyStream` with the desktop's own payload parser (`startGeneration`'s subscriptions).
//! The cases that need a whole window are in `tests/e2e/ipc_stream.rs`.

use aiden_core::FakeClock;
use aiden_desktop::turns::DesktopStreamParser;
use aiden_json::{Value, json};
use aiden_transcript_core::live_reply::{
    GenerationStreamBuffer, LiveReplyStream, StreamChannel, StreamEvent, StreamHandlers, StreamProjection, StreamScope,
};

const STREAM: &str = "stream-1";
const ALL_HANDLERS: StreamHandlers =
    StreamHandlers { todo: true, subagents: true, subagent_transcript: true, artifact: true };

fn start(chat_id: &str, handlers: StreamHandlers) -> LiveReplyStream {
    let scope = StreamScope { chat_id: chat_id.to_owned(), workspace_id: Some("workspace-1".to_owned()) };
    LiveReplyStream::subscribe(STREAM, scope, handlers, None, &[], &DesktopStreamParser, &FakeClock::new(0)).0
}

fn emit(stream: &mut LiveReplyStream, channel: StreamChannel, payload: Value) -> Vec<StreamEvent> {
    stream.handle(channel, &payload, &DesktopStreamParser, &FakeClock::new(1_000))
}

fn emit_all(stream: &mut LiveReplyStream, channel: StreamChannel, payloads: Vec<Value>) -> Vec<StreamEvent> {
    payloads.into_iter().flat_map(|payload| emit(stream, channel, payload)).collect()
}

/// ts: user Stop retains terminal delivery before releasing subscriptions
#[test]
fn user_stop_retains_terminal_delivery_before_releasing_subscriptions() {
    let mut stream = start("chat-1", StreamHandlers::default());
    assert!(stream.is_attached());
    let events = emit(&mut stream, StreamChannel::Error, json!({ "streamId": STREAM, "message": "Stopped" }));
    assert!(matches!(events.as_slice(), [StreamEvent::Error { message, .. }] if message == "Stopped"), "{events:?}");
    assert!(!stream.is_attached());
}

/// ts: overflow retry reset is routed separately from text deltas
#[test]
fn overflow_retry_reset_is_routed_separately_from_text_deltas() {
    let mut stream = start("chat-reset", StreamHandlers::default());
    let events = emit_all(
        &mut stream,
        StreamChannel::Delta,
        vec![
            json!({ "streamId": "other", "delta": "ignored" }),
            json!({ "streamId": STREAM, "delta": "failed-attempt" }),
            json!({ "streamId": STREAM, "delta": "", "reset": true }),
            json!({ "streamId": STREAM, "delta": "retry" }),
        ],
    );
    assert_eq!(
        events,
        [StreamEvent::Delta("failed-attempt".to_owned()), StreamEvent::Reset, StreamEvent::Delta("retry".to_owned())]
    );
}

fn subagent_snapshot() -> Value {
    json!({
        "version": 1, "runId": "run-1", "generationId": STREAM, "chatId": "chat-1", "workspaceId": "workspace-1",
        "revision": 1, "state": "running",
    })
}

/// ts: live subagent notifications are subscribed only for enabled callbacks
#[test]
fn live_subagent_notifications_are_subscribed_only_for_enabled_callbacks() {
    let payload = json!({ "streamId": STREAM, "snapshot": subagent_snapshot() });
    let mut disabled = start("chat-1", StreamHandlers::default());
    assert_eq!(emit(&mut disabled, StreamChannel::Subagents, payload.clone()), []);
    let mut enabled = start("chat-1", StreamHandlers { subagents: true, ..StreamHandlers::default() });
    assert_eq!(
        emit(&mut enabled, StreamChannel::Subagents, payload.clone()),
        [StreamEvent::Subagents(subagent_snapshot())]
    );
    enabled.dispose();
    assert_eq!(emit(&mut enabled, StreamChannel::Subagents, payload), []);
}

/// ts: todo notifications are validated and scoped to their owning stream and chat
#[test]
fn todo_notifications_are_validated_and_scoped_to_their_owning_stream_and_chat() {
    let snapshot = |version: i64, chat_id: &str| {
        json!({
            "version": version,
            "chatId": chat_id,
            "availability": "ready",
            "tasks": [{ "id": 1, "subject": "Verify IPC", "status": "in_progress" }],
        })
    };
    let own = snapshot(1, "chat-todo");
    let mut disabled = start("chat-todo", StreamHandlers::default());
    assert_eq!(emit(&mut disabled, StreamChannel::Todo, json!({ "streamId": STREAM, "snapshot": own.clone() })), []);

    let mut enabled = start("chat-todo", ALL_HANDLERS);
    let events = emit_all(
        &mut enabled,
        StreamChannel::Todo,
        vec![
            json!({ "streamId": "other-stream", "snapshot": own.clone() }),
            json!({ "streamId": STREAM, "snapshot": snapshot(2, "chat-todo") }),
            json!({ "streamId": STREAM, "snapshot": snapshot(1, "another-chat") }),
            json!({ "streamId": STREAM, "snapshot": own.clone() }),
        ],
    );
    assert_eq!(events, [StreamEvent::Todo(own)]);
}

fn present(version: i64, artifact: Value) -> Value {
    json!({ "version": version, "operation": "present", "artifact": artifact })
}

/// ts: GUI artifact notifications are validated and scoped to their owning stream
#[test]
fn gui_artifact_notifications_are_validated_and_scoped_to_their_owning_stream() {
    let image = json!({
        "version": 1,
        "kind": "image",
        "attachment": {
            "id": "att-1", "name": "preview.png", "mimeType": "image/png", "kind": "image", "size": 1, "data": "AA==",
        },
    });
    let shown = present(1, image.clone());
    let reset = json!({ "version": 1, "operation": "reset" });
    let mut disabled = start("chat-artifact", StreamHandlers::default());
    assert_eq!(emit(&mut disabled, StreamChannel::Artifact, json!({ "streamId": STREAM, "event": shown.clone() })), []);

    let mut enabled = start("chat-artifact", ALL_HANDLERS);
    let events = emit_all(
        &mut enabled,
        StreamChannel::Artifact,
        vec![
            json!({ "streamId": "other-stream", "event": shown.clone() }),
            json!({ "streamId": STREAM, "event": present(2, image) }),
            json!({ "streamId": STREAM, "event": shown.clone() }),
            json!({ "streamId": STREAM, "event": reset.clone() }),
        ],
    );
    assert_eq!(events, [StreamEvent::Artifact(shown), StreamEvent::Artifact(reset)]);
}

/// ts: HTML GUI artifact present events are accepted without inline HTML bytes
#[test]
fn html_gui_artifact_present_events_are_accepted_without_inline_html_bytes() {
    let shown = present(
        1,
        json!({
            "version": 1, "kind": "html", "id": "html-1", "title": "Dependencies", "mimeType": "text/html",
            "size": 12, "mediaId": "media-1",
        }),
    );
    let inline = present(
        1,
        json!({
            "version": 1, "kind": "html", "id": "html-1", "title": "Dependencies", "mimeType": "text/html",
            "size": 12, "mediaId": "media-1", "html": "<script>fetch('https://evil.test')</script>",
        }),
    );
    let mut stream = start("chat-html-artifact", ALL_HANDLERS);
    let events = emit_all(
        &mut stream,
        StreamChannel::Artifact,
        vec![json!({ "streamId": STREAM, "event": inline }), json!({ "streamId": STREAM, "event": shown.clone() })],
    );
    assert_eq!(events, [StreamEvent::Artifact(shown)]);
}

fn approval(stream_id: &str) -> Value {
    json!({
        "streamId": stream_id,
        "approvalId": "approval-1",
        "toolCallId": "tool-1",
        "toolName": "schedule_task",
        "summary": "Create Morning brief",
        "details": { "kind": "assistant-automation", "action": "create", "name": "Morning brief" },
    })
}

/// ts: approval details are forwarded only to their owning stream
#[test]
fn approval_details_are_forwarded_only_to_their_owning_stream() {
    let mut stream = start("chat-approval", StreamHandlers::default());
    let events = emit_all(&mut stream, StreamChannel::Approval, vec![approval("another-stream"), approval(STREAM)]);
    assert_eq!(
        events,
        [StreamEvent::Approval(json!({
            "approvalId": "approval-1",
            "toolCallId": "tool-1",
            "toolName": "schedule_task",
            "summary": "Create Morning brief",
            "details": { "kind": "assistant-automation", "action": "create", "name": "Morning brief" },
        }))]
    );
}

/// ts: approval prompts keep the allow scopes main offered, and drop unknown ones
#[test]
fn approval_prompts_keep_the_allow_scopes_main_offered_and_drop_unknown_ones() {
    let mut stream = start("chat-approval", StreamHandlers::default());
    let events = emit_all(
        &mut stream,
        StreamChannel::Approval,
        vec![
            json!({ "streamId": STREAM, "approvalId": "a-1", "toolName": "run_command", "scopes": ["once", "chat", "forever"] }),
            json!({ "streamId": STREAM, "approvalId": "a-2", "toolName": "edit_file" }),
        ],
    );
    assert_eq!(
        events,
        [
            StreamEvent::Approval(
                json!({ "approvalId": "a-1", "toolName": "run_command", "scopes": ["once", "chat"] })
            ),
            StreamEvent::Approval(json!({ "approvalId": "a-2", "toolName": "edit_file" })),
        ]
    );
}

/// ts: createGenerationStreamBuffer + attachGenerationStream replays gap events and preserves projection
#[test]
fn a_stream_buffer_replays_gap_events_and_preserves_projection() {
    let mut buffer = GenerationStreamBuffer::new();
    buffer.capture(StreamChannel::Delta, json!({ "streamId": STREAM, "delta": " gap" }));
    buffer.capture(StreamChannel::Approval, approval(STREAM));
    let (mut stream, replayed) = LiveReplyStream::subscribe(
        STREAM,
        StreamScope { chat_id: "chat-handoff".to_owned(), workspace_id: None },
        StreamHandlers::default(),
        Some(StreamProjection { content: "Hello".to_owned(), ..StreamProjection::default() }),
        &buffer.drain(),
        &DesktopStreamParser,
        &FakeClock::new(0),
    );
    assert!(
        matches!(replayed.as_slice(), [StreamEvent::Delta(gap), StreamEvent::Approval(_)] if gap == " gap"),
        "{replayed:?}"
    );
    let live = emit(&mut stream, StreamChannel::Delta, json!({ "streamId": STREAM, "delta": "!" }));
    assert_eq!(live, [StreamEvent::Delta("!".to_owned())]);
    assert_eq!(stream.projection().content, "Hello gap!");
}
