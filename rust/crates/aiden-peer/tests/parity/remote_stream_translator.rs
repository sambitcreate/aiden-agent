//! port-of: renderer/lib/hosts/remote-stream-translator.test.ts

use aiden_json::{Value, json};
use aiden_peer::hosts::remote_stream_translator::{
    RemoteRunStatus, RemoteRunStep, RemoteRunView, apply_remote_run_event, apply_remote_run_events,
    apply_remote_run_stream_state, apply_remote_run_subscription, hand_off_remote_run, initial_remote_run_view,
    remote_run_transcript,
};
use aiden_peer::types::{PeerRunEvent, PeerRunStreamState, PeerRunSubscription};
use aiden_protocol::ChatMessage;
use aiden_transcript_core::activity::AgentActivityPhase;

fn event(sequence: u64, kind: &str, payload: Value, stream_id: &str) -> PeerRunEvent {
    let dt =
        time::OffsetDateTime::from_unix_timestamp_nanos(((1_700_000_000_000i64 + sequence as i64) as i128) * 1_000_000)
            .unwrap();
    PeerRunEvent {
        protocol_version: 1,
        stream_id: stream_id.to_owned(),
        sequence,
        timestamp: dt.format(&time::format_description::well_known::Rfc3339).unwrap(),
        event_type: kind.to_owned(),
        terminal: matches!(kind, "done" | "error" | "cancelled" | "run.ended"),
        payload: payload.as_object().cloned().unwrap_or_default(),
    }
}

fn question_json() -> Value {
    json!({
        "question": "Which branch should I use?",
        "header": "Branch",
        "multiSelect": false,
        "options": [
            { "label": "main", "description": "The default branch" },
            { "label": "release", "description": "The release branch" },
        ],
    })
}

fn fold(events: &[PeerRunEvent], from: Option<RemoteRunView>) -> RemoteRunStep {
    let base = from.unwrap_or_else(|| initial_remote_run_view(None, Some("chat-1".to_owned())));
    apply_remote_run_events(&base, events)
}

fn assistant(id: &str, content: &str) -> ChatMessage {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "role": "assistant",
        "content": content,
        "createdAt": 1,
    }))
    .unwrap()
}

/// ts: a live run streams text, reasoning and tool activity into the transcript inputs
#[test]
fn a_live_run_streams_text_reasoning_and_tool_activity_into_the_transcript_inputs() {
    let step = fold(
        &[
            event(1, "run.started", json!({ "runId": "run-1", "chatId": "chat-1", "origin": "desktop" }), "run-1"),
            event(2, "status", json!({ "state": "running" }), "run-1"),
            event(3, "reasoning_delta", json!({ "text": "Looking " }), "run-1"),
            event(4, "reasoning_delta", json!({ "text": "around" }), "run-1"),
            event(5, "tool_started", json!({ "toolId": "tool_1", "name": "read_file" }), "run-1"),
        ],
        None,
    );
    assert!(step.refetch);
    assert_eq!(step.view.origin.as_deref(), Some("desktop"));
    let t = remote_run_transcript(&step.view, &[]);
    assert_eq!(t.streaming_text.as_deref(), Some(""));
    assert_eq!(t.streaming_reasoning.as_deref(), Some("Looking around"));
    assert_eq!(t.agent_activity.as_ref().map(|a| a.phase), Some(AgentActivityPhase::Searching));

    let writing = fold(
        &[
            event(6, "tool_finished", json!({ "toolId": "tool_1", "status": "succeeded" }), "run-1"),
            event(7, "text_delta", json!({ "text": "Hello" }), "run-1"),
        ],
        Some(step.view),
    );
    let t2 = remote_run_transcript(&writing.view, &[]);
    assert!(!writing.refetch);
    assert_eq!(t2.streaming_text.as_deref(), Some("Hello"));
    assert_eq!(t2.agent_activity.as_ref().map(|a| a.label.as_str()), Some("Responding…"));
    assert!(t2.error.is_none());
}

/// ts: duplicate and replayed sequences are applied once
#[test]
fn duplicate_and_replayed_sequences_are_applied_once() {
    let evs = vec![
        event(1, "run.started", json!({ "chatId": "chat-1" }), "run-1"),
        event(2, "text_delta", json!({ "text": "ab" }), "run-1"),
    ];
    let once = fold(&evs, None).view;
    let mut doubled = evs.clone();
    doubled.extend(evs);
    let twice = fold(&doubled, None).view;
    assert_eq!(twice.text, "ab");
    assert_eq!(twice, once);
    assert_eq!(apply_remote_run_event(&once, &event(1, "text_delta", json!({ "text": "zz" }), "run-1")).view, once);
}

/// ts: run.ended repeats the terminal sequence and still settles the run exactly once
#[test]
fn run_ended_repeats_the_terminal_sequence_and_still_settles_the_run_exactly_once() {
    let done = fold(
        &[
            event(1, "run.started", json!({}), "run-1"),
            event(2, "text_delta", json!({ "text": "Answer" }), "run-1"),
            event(3, "done", json!({ "messageId": "a-1" }), "run-1"),
        ],
        None,
    );
    assert!(done.refetch);
    assert_eq!(done.view.status, RemoteRunStatus::Done);

    let ended = apply_remote_run_event(&done.view, &event(3, "run.ended", json!({ "state": "done" }), "run-1"));
    assert!(ended.view.ended);
    assert!(!ended.refetch);
    assert_eq!(
        apply_remote_run_event(&ended.view, &event(3, "run.ended", json!({ "state": "done" }), "run-1")).view,
        ended.view
    );

    let before = remote_run_transcript(&ended.view, &[]);
    assert_eq!(before.streaming_text.as_deref(), Some("Answer"));
    assert!(before.stream_complete);
    let after = remote_run_transcript(&ended.view, &[assistant("a-1", "Answer")]);
    assert!(after.streaming_text.is_none());
    assert!(after.agent_activity.is_none());
}

/// ts: a run.ended whose terminal event was missed settles from the host state and refetches
#[test]
fn a_run_ended_whose_terminal_event_was_missed_settles_from_the_host_state_and_refetches() {
    let step = fold(
        &[event(1, "run.started", json!({}), "run-1"), event(4, "run.ended", json!({ "state": "cancelled" }), "run-1")],
        None,
    );
    assert_eq!(step.view.status, RemoteRunStatus::Cancelled);
    assert!(step.view.ended);
    assert!(step.refetch);
}

/// ts: a reset snapshot restarts the reply without dropping prompts
#[test]
fn a_reset_snapshot_restarts_the_reply_without_dropping_prompts() {
    let step = fold(
        &[
            event(1, "run.started", json!({}), "run-1"),
            event(2, "text_delta", json!({ "text": "first try" }), "run-1"),
            event(
                3,
                "approval_required",
                json!({ "approvalId": "ap-1", "summary": "Run tests", "toolCallId": "c1", "toolName": "shell" }),
                "run-1",
            ),
            event(4, "snapshot", json!({ "reason": "reset", "nextSequence": 5 }), "run-1"),
            event(5, "text_delta", json!({ "text": "second" }), "run-1"),
        ],
        None,
    );
    assert_eq!(step.view.text, "second");
    assert_eq!(step.view.approvals.len(), 1);
}

/// ts: a gap snapshot reseeds pending prompts from the host and waits for the persisted transcript
#[test]
fn a_gap_snapshot_reseeds_pending_prompts_from_the_host_and_waits_for_the_persisted_transcript() {
    let before = fold(
        &[event(1, "run.started", json!({}), "run-1"), event(2, "text_delta", json!({ "text": "partial" }), "run-1")],
        None,
    )
    .view;
    let gap = apply_remote_run_event(
        &before,
        &event(
            40,
            "snapshot",
            json!({
                "reason": "gap",
                "state": "needs_input",
                "approvals": [
                    { "approvalId": "ap-9", "summary": "Write file", "toolCallId": "c9", "toolName": "write_file" },
                    { "approvalId": "ap-10", "summary": "Huge edit", "toolCallId": "c10", "toolName": "edit_file", "detailsOmitted": true },
                ],
                "questions": [{ "promptId": "q-1", "toolCallId": "c2", "questions": [question_json()] }],
                "nextSequence": 41,
            }),
            "run-1",
        ),
    );
    assert!(gap.refetch);
    assert!(gap.view.incomplete);
    assert_eq!(gap.view.cursor, 40);
    let pairs: Vec<_> =
        gap.view.approvals.iter().map(|p| (p.approval_id.as_str(), p.can_allow, p.source.as_deref())).collect();
    assert_eq!(pairs, vec![("ap-9", true, Some("remote")), ("ap-10", false, Some("remote"))]);
    assert_eq!(gap.view.questions[0].stream_id, "run-1");

    let resumed = apply_remote_run_event(&gap.view, &event(41, "text_delta", json!({ "text": "tail" }), "run-1")).view;
    let t = remote_run_transcript(&resumed, &[]);
    assert_eq!(t.streaming_text.as_deref(), Some(""));
    assert_eq!(t.agent_activity.as_ref().map(|a| a.phase), Some(AgentActivityPhase::Waiting));

    let answered = fold(
        &[
            event(42, "approval_resolved", json!({ "approvalId": "ap-9" }), "run-1"),
            event(43, "approval_resolved", json!({ "approvalId": "ap-10" }), "run-1"),
        ],
        Some(resumed),
    )
    .view;
    assert_eq!(
        remote_run_transcript(&answered, &[]).agent_activity.as_ref().map(|a| a.label.as_str()),
        Some("Waiting for an answer")
    );
}

/// ts: a legacy gap still shows later tool history through the saved-message handoff
#[test]
fn a_legacy_gap_still_shows_later_tool_history_through_the_saved_message_handoff() {
    let step = fold(
        &[
            event(40, "snapshot", json!({ "reason": "gap", "state": "working" }), "run-1"),
            event(41, "text_delta", json!({ "text": "missing its prefix" }), "run-1"),
            event(
                42,
                "timeline",
                json!({
                    "timeline": {
                        "version": 3,
                        "generationId": "run-1",
                        "status": "running",
                        "startedAt": 1000,
                        "steps": [{
                            "kind": "tool",
                            "id": "tool-1",
                            "order": 0,
                            "contentOffset": 12,
                            "toolCallId": "call-1",
                            "toolName": "read_file",
                            "label": "Inspect schema",
                            "status": "completed",
                            "startedAt": 1000,
                            "updatedAt": 1100,
                        }],
                    }
                }),
                "run-1",
            ),
        ],
        None,
    );
    let live = remote_run_transcript(&step.view, &[]);
    assert_eq!(live.streaming_text.as_deref(), Some(""));
    assert_eq!(live.timeline.as_ref().map(|tl| tl.steps[0].id()), Some("tool-1"));
    let done = apply_remote_run_event(&step.view, &event(43, "done", json!({ "messageId": "saved" }), "run-1")).view;
    assert_eq!(remote_run_transcript(&done, &[]).timeline.as_ref().map(|tl| tl.steps[0].id()), Some("tool-1"));
    assert!(remote_run_transcript(&done, &[assistant("saved", "Full answer")]).timeline.is_none());
}

/// ts: a gap snapshot that reports a finished run settles it
#[test]
fn a_gap_snapshot_that_reports_a_finished_run_settles_it() {
    let step = fold(
        &[
            event(1, "run.started", json!({}), "run-1"),
            event(
                90,
                "snapshot",
                json!({ "reason": "gap", "state": "done", "approvals": [], "questions": [] }),
                "run-1",
            ),
        ],
        None,
    );
    assert_eq!(step.view.status, RemoteRunStatus::Done);
    assert!(!step.view.incomplete);
    assert!(step.refetch);
    assert!(remote_run_transcript(&step.view, &[]).agent_activity.is_none());
}

/// ts: events from a newer run on the same chat start a fresh view
#[test]
fn events_from_a_newer_run_on_the_same_chat_start_a_fresh_view() {
    let first = fold(
        &[
            event(1, "run.started", json!({}), "run-1"),
            event(2, "text_delta", json!({ "text": "old" }), "run-1"),
            event(3, "done", json!({ "messageId": "a-1" }), "run-1"),
        ],
        None,
    )
    .view;
    let next = apply_remote_run_event(&first, &event(1, "run.started", json!({ "origin": "device" }), "run-2"));
    assert_eq!(next.view.run_id.as_deref(), Some("run-2"));
    assert_eq!(next.view.text, "");
    assert_eq!(next.view.status, RemoteRunStatus::Running);
    assert_eq!(next.view.chat_id.as_deref(), Some("chat-1"));
}

/// ts: terminal outcomes surface the right transcript state
#[test]
fn terminal_outcomes_surface_the_right_transcript_state() {
    let failed = fold(
        &[
            event(1, "run.started", json!({}), "run-1"),
            event(2, "error", json!({ "code": "internal_error", "message": "Provider down" }), "run-1"),
        ],
        None,
    );
    assert!(failed.refetch);
    assert_eq!(remote_run_transcript(&failed.view, &[]).error.as_deref(), Some("Provider down"));

    let mut persisted_failure = assistant("a-2", "");
    persisted_failure.provider_failure = Some(json!({
        "version": 1,
        "category": "service_unavailable",
        "attempts": 1,
        "retryExhausted": false,
    }));
    assert!(remote_run_transcript(&failed.view, &[persisted_failure]).error.is_none());

    let cancelled = fold(
        &[
            event(1, "run.started", json!({}), "run-1"),
            event(2, "text_delta", json!({ "text": "x" }), "run-1"),
            event(3, "cancelled", json!({ "source": "device" }), "run-1"),
        ],
        None,
    );
    let t = remote_run_transcript(&cancelled.view, &[]);
    assert!(t.streaming_text.is_none());
    assert!(t.agent_activity.is_none());
    assert!(t.error.is_none());
    assert_eq!(
        apply_remote_run_event(&cancelled.view, &event(4, "text_delta", json!({ "text": "late" }), "run-1")).view,
        cancelled.view
    );
}

/// ts: a truncated subscription waits for the transcript before applying its buffered events
#[test]
fn a_truncated_subscription_waits_for_the_transcript_before_applying_its_buffered_events() {
    let sub = PeerRunSubscription {
        subscription_id: "s1".to_owned(),
        key: "chat:chat-1".to_owned(),
        run_id: Some("run-1".to_owned()),
        chat_id: Some("chat-1".to_owned()),
        state: PeerRunStreamState::Streaming,
        events: vec![
            event(600, "text_delta", json!({ "text": "middle" }), "run-1"),
            event(601, "tool_started", json!({ "toolId": "tool_9", "name": "edit" }), "run-1"),
        ],
        truncated: true,
    };
    let step = apply_remote_run_subscription(&initial_remote_run_view(None, Some("chat-1".to_owned())), &sub);
    assert!(step.refetch);
    assert!(step.view.incomplete);
    assert_eq!(step.view.cursor, 601);
    assert_eq!(step.view.status, RemoteRunStatus::Running);
    let t = remote_run_transcript(&step.view, &[]);
    assert_eq!(t.streaming_text.as_deref(), Some(""));
    assert_eq!(t.agent_activity.as_ref().map(|a| a.label.as_str()), Some("edit"));
}

/// ts: a chat with no current run subscribes idle, and a gone stream settles the run
#[test]
fn a_chat_with_no_current_run_subscribes_idle_and_a_gone_stream_settles_the_run() {
    let idle = apply_remote_run_subscription(
        &initial_remote_run_view(None, Some("chat-1".to_owned())),
        &PeerRunSubscription {
            subscription_id: "s1".to_owned(),
            key: "chat:chat-1".to_owned(),
            run_id: None,
            chat_id: Some("chat-1".to_owned()),
            state: PeerRunStreamState::Idle,
            events: Vec::new(),
            truncated: false,
        },
    );
    assert!(!idle.refetch);
    assert!(remote_run_transcript(&idle.view, &[]).streaming_text.is_none());

    let running = fold(
        &[event(1, "run.started", json!({}), "run-1"), event(2, "text_delta", json!({ "text": "hi" }), "run-1")],
        None,
    )
    .view;
    let gone = apply_remote_run_stream_state(&running, PeerRunStreamState::Gone);
    assert!(gone.refetch);
    assert!(gone.view.ended);
    assert!(remote_run_transcript(&gone.view, &[]).agent_activity.is_none());

    let parked = apply_remote_run_stream_state(&running, PeerRunStreamState::Idle);
    assert!(parked.view.ended);
    assert!(parked.refetch);
    assert!(remote_run_transcript(&parked.view, &[]).agent_activity.is_none());
    assert_eq!(apply_remote_run_stream_state(&running, PeerRunStreamState::Waiting).view, running);
}

/// ts: a settled reply hands off to the persisted transcript even when its message id is unknown
#[test]
fn a_settled_reply_hands_off_to_the_persisted_transcript_even_when_its_message_id_is_unknown() {
    let synthetic = fold(
        &[
            event(1, "run.started", json!({}), "run-1"),
            event(2, "text_delta", json!({ "text": "Answer" }), "run-1"),
            event(3, "done", json!({ "messageId": "assistant_turn-1" }), "run-1"),
        ],
        None,
    )
    .view;
    let persisted = vec![assistant("a-1", "Answer")];
    assert_eq!(remote_run_transcript(&synthetic, &[]).streaming_text.as_deref(), Some("Answer"));
    assert_eq!(remote_run_transcript(&synthetic, &persisted).streaming_text.as_deref(), Some("Answer"));
    let handed = hand_off_remote_run(synthetic);
    assert!(remote_run_transcript(&handed, &persisted).streaming_text.is_none());
    assert!(remote_run_transcript(&handed, &persisted).agent_activity.is_none());

    let ended_only = fold(
        &[
            event(1, "run.started", json!({}), "run-1"),
            event(2, "text_delta", json!({ "text": "Answer" }), "run-1"),
            event(4, "run.ended", json!({ "state": "done" }), "run-1"),
        ],
        None,
    )
    .view;
    assert!(ended_only.done_message_id.is_none());
    assert!(remote_run_transcript(&hand_off_remote_run(ended_only), &persisted).streaming_text.is_none());

    let running = fold(
        &[event(1, "run.started", json!({}), "run-1"), event(2, "text_delta", json!({ "text": "Ans" }), "run-1")],
        None,
    )
    .view;
    assert_eq!(hand_off_remote_run(running.clone()), running);
    assert_eq!(remote_run_transcript(&hand_off_remote_run(running), &[]).streaming_text.as_deref(), Some("Ans"));

    let next = apply_remote_run_event(&handed, &event(1, "text_delta", json!({ "text": "Next" }), "run-2")).view;
    assert_eq!(remote_run_transcript(&next, &persisted).streaming_text.as_deref(), Some("Next"));
}
