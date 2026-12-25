//! port-of: main/services/run-event-projection.test.ts

use aiden_json::{Object, Value, json};
use aiden_remote_host::streams::project::{
    ProjectedEvent, RunContentProjection, RunProjectionContext, RunProjectionState, StreamState,
    project_run_content_notification,
};

fn context() -> RunProjectionContext<'static> {
    RunProjectionContext {
        chat_id: "chat-1",
        turn_id: "turn-1",
        last_sequence: 0,
        cancel_requested: false,
        cancellation_source: "device",
    }
}

fn object(value: Value) -> Object {
    match value {
        Value::Object(object) => object,
        other => panic!("expected an object, got {other:?}"),
    }
}

fn project(
    state: &mut RunProjectionState,
    channel: &str,
    payload: Value,
    context: &RunProjectionContext<'_>,
) -> RunContentProjection {
    project_run_content_notification(state, channel, &object(payload), context)
}

/// A projection with no earlier events.
fn fresh(channel: &str, payload: Value, context: &RunProjectionContext<'_>) -> RunContentProjection {
    project(&mut RunProjectionState::default(), channel, payload, context)
}

fn event(event_type: &'static str, payload: Value, terminal: bool, state: StreamState) -> RunContentProjection {
    RunContentProjection::Event(ProjectedEvent { event_type, payload: object(payload), terminal, state })
}

fn running(event_type: &'static str, payload: Value) -> RunContentProjection {
    event(event_type, payload, false, StreamState::Running)
}

fn cancelled(source: &str) -> RunContentProjection {
    event("cancelled", json!({ "source": source }), true, StreamState::Cancelled)
}

/// ts: a text delta projects a running text_delta event
#[test]
fn a_text_delta_projects_a_running_text_delta_event() {
    assert_eq!(
        fresh("chat:delta", json!({ "delta": "Hello" }), &context()),
        running("text_delta", json!({ "text": "Hello" }))
    );
}

/// ts: empty or non-text deltas are handled without producing an event
#[test]
fn empty_or_non_text_deltas_are_handled_without_producing_an_event() {
    let mut state = RunProjectionState::default();
    for (channel, payload) in [("chat:delta", json!({ "delta": "" })), ("chat:reasoning-delta", json!({ "delta": 42 }))]
    {
        assert_eq!(project(&mut state, channel, payload, &context()), RunContentProjection::Ignored);
    }
}

/// ts: a reasoning delta projects reasoning_delta and status projects running
#[test]
fn a_reasoning_delta_projects_reasoning_delta_and_status_projects_running() {
    let mut state = RunProjectionState::default();
    assert_eq!(
        project(&mut state, "chat:reasoning-delta", json!({ "delta": "Think" }), &context()),
        running("reasoning_delta", json!({ "text": "Think" }))
    );
    assert_eq!(
        project(&mut state, "chat:status", json!({ "status": "anything" }), &context()),
        running("status", json!({ "state": "running" }))
    );
}

/// ts: a reset delta projects a reconciling snapshot that skips past its own sequence
#[test]
fn a_reset_delta_projects_a_reconciling_snapshot_that_skips_past_its_own_sequence() {
    let context = RunProjectionContext { chat_id: "chat-9", turn_id: "turn-9", last_sequence: 7, ..context() };
    assert_eq!(
        fresh("chat:delta", json!({ "reset": true, "delta": "ignored text" }), &context),
        event(
            "snapshot",
            json!({ "chatId": "chat-9", "turnId": "turn-9", "reason": "reset", "nextSequence": 9 }),
            false,
            StreamState::Reconciling,
        )
    );
}

/// ts: tool calls and results pair by name in call order
#[test]
fn tool_calls_and_results_pair_by_name_in_call_order() {
    let mut state = RunProjectionState::default();
    let mut tool = |phase: &str, name: &str| {
        project(&mut state, "chat:tool", json!({ "phase": phase, "toolName": name }), &context())
    };
    let started = |id: &str| running("tool_started", json!({ "toolId": id, "name": "read_file" }));
    let finished = |id: &str, status: &str| running("tool_finished", json!({ "toolId": id, "status": status }));
    assert_eq!(tool("call", "read_file"), started("tool_1"));
    assert_eq!(tool("call", "read_file"), started("tool_2"));
    assert_eq!(tool("result", "read_file"), finished("tool_1", "succeeded"));
    assert_eq!(tool("error", "read_file"), finished("tool_2", "failed"));
    // A result whose call was never seen mints the next id rather than reusing one.
    assert_eq!(tool("result", "write_file"), finished("tool_3", "succeeded"));
}

/// ts: tool projection state is per run
#[test]
fn tool_projection_state_is_per_run() {
    let call = || json!({ "phase": "call", "toolName": "a" });
    let first = running("tool_started", json!({ "toolId": "tool_1", "name": "a" }));
    assert_eq!(fresh("chat:tool", call(), &context()), first);
    assert_eq!(fresh("chat:tool", call(), &context()), first);
}

/// ts: a tool without a name is labelled Tool
#[test]
fn a_tool_without_a_name_is_labelled_tool() {
    assert_eq!(
        fresh("chat:tool", json!({ "phase": "call" }), &context()),
        running("tool_started", json!({ "toolId": "tool_1", "name": "Tool" }))
    );
}

/// ts: chat:done with cancelled true is a terminal server cancellation by default
#[test]
fn chat_done_with_cancelled_true_is_a_terminal_server_cancellation_by_default() {
    let payload = json!({ "cancelled": true, "chat": { "messages": [{ "id": "assistant-1", "role": "assistant" }] } });
    assert_eq!(fresh("chat:done", payload, &context()), cancelled("server"));
}

/// ts: chat:done with a cancelled timeline uses the requested cancellation source
#[test]
fn chat_done_with_a_cancelled_timeline_uses_the_requested_cancellation_source() {
    let payload = json!({ "timeline": {
        "version": 3,
        "generationId": "stream-1",
        "status": "cancelled",
        "startedAt": 1_000,
        "finishedAt": 2_000,
        "cancellationOrigin": "user_stop",
        "steps": [],
    } });
    let requested = RunProjectionContext { cancel_requested: true, ..context() };
    assert_eq!(fresh("chat:done", payload.clone(), &requested), cancelled("device"));
    // The timeline alone is enough to end the run as cancelled.
    assert_eq!(fresh("chat:done", payload, &context()), cancelled("server"));
}

/// ts: a requested cancel turns an otherwise successful chat:done into cancelled
#[test]
fn a_requested_cancel_turns_an_otherwise_successful_chat_done_into_cancelled() {
    let context = RunProjectionContext { cancel_requested: true, cancellation_source: "server", ..context() };
    let payload = json!({ "chat": { "messages": [{ "id": "assistant-1", "role": "assistant" }] } });
    assert_eq!(fresh("chat:done", payload, &context), cancelled("server"));
}

/// ts: chat:done names the last assistant message
#[test]
fn chat_done_names_the_last_assistant_message() {
    let payload = json!({ "chat": { "messages": [
        { "id": "assistant-old", "role": "assistant" },
        { "id": "user-1", "role": "user" },
        { "id": "assistant-new", "role": "assistant" },
        { "id": "user-2", "role": "user" },
    ] } });
    assert_eq!(
        fresh("chat:done", payload, &context()),
        event("done", json!({ "messageId": "assistant-new" }), true, StreamState::Done)
    );
}

/// ts: chat:done without an assistant message falls back to the turn id
#[test]
fn chat_done_without_an_assistant_message_falls_back_to_the_turn_id() {
    let payload = json!({ "chat": { "messages": [{ "id": "user-1", "role": "user" }] } });
    assert_eq!(
        fresh("chat:done", payload, &RunProjectionContext { turn_id: "turn-42", ..context() }),
        event("done", json!({ "messageId": "assistant_turn-42" }), true, StreamState::Done)
    );
}

/// ts: chat:error is a terminal internal error unless the run was cancelled
#[test]
fn chat_error_is_a_terminal_internal_error_unless_the_run_was_cancelled() {
    assert_eq!(
        fresh("chat:error", json!({ "error": "provider exploded with secret details" }), &context()),
        event(
            "error",
            json!({ "code": "internal_error", "message": "The model provider could not complete this response." }),
            true,
            StreamState::Error,
        )
    );
    assert_eq!(fresh("chat:error", json!({ "cancelled": true }), &context()), cancelled("server"));
}

/// ts: a valid timeline projects a running timeline event and an invalid one is ignored
#[test]
fn a_valid_timeline_projects_a_running_timeline_event_and_an_invalid_one_is_ignored() {
    let timeline = json!({
        "version": 3,
        "generationId": "stream-1",
        "status": "running",
        "startedAt": 1_000,
        "steps": [],
    });
    assert_eq!(
        fresh("chat:timeline", json!({ "timeline": timeline.clone() }), &context()),
        running("timeline", json!({ "timeline": timeline }))
    );
    assert_eq!(
        fresh("chat:timeline", json!({ "timeline": { "version": 3 } }), &context()),
        RunContentProjection::Ignored
    );
}

/// ts: approval, questionnaire and unknown channels are left to the caller
#[test]
fn approval_questionnaire_and_unknown_channels_are_left_to_the_caller() {
    for channel in ["chat:approval", "chat:questionnaire", "chat:todo"] {
        assert_eq!(fresh(channel, json!({ "approvalId": "approval-1" }), &context()), RunContentProjection::Unhandled);
    }
}

// rust-only: main's "chat:command-output is ignored and never enters durable run journals"
#[test]
fn command_output_never_enters_a_journal() {
    let frame = json!({
        "streamId": "stream-1", "toolCallId": "call-1", "kind": "append", "text": "secret stdout output",
        "truncated": false, "finished": false,
    });
    assert_eq!(fresh("chat:command-output", frame, &context()), RunContentProjection::Ignored);
}

/// rust-only: #1165 chat:done accepts constant-size delta settlements without full chat payload
#[test]
fn chat_done_accepts_constant_size_delta_settlements_without_full_chat_payload() {
    let delta_only = json!({
        "settlement": {
            "chatId": "chat-1",
            "message": { "id": "assistant-delta-99", "role": "assistant", "content": "Done" },
            "meta": { "id": "chat-1", "title": "T" },
            "summaryRevision": "rev_2",
            "messageCount": 2
        }
    });
    assert_eq!(
        fresh("chat:done", delta_only, &context()),
        event("done", json!({ "messageId": "assistant-delta-99" }), true, StreamState::Done)
    );

    // When both settlement and legacy chat are present, settlement.message.id takes precedence.
    let both = json!({
        "settlement": { "message": { "id": "assistant-settlement" } },
        "chat": { "messages": [{ "id": "assistant-legacy", "role": "assistant" }] }
    });
    assert_eq!(
        fresh("chat:done", both, &context()),
        event("done", json!({ "messageId": "assistant-settlement" }), true, StreamState::Done)
    );
}
