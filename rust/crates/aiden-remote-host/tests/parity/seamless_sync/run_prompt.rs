//! port-of: main/services/aiden-remote-host-runs.test.ts
//!
//! `GET /chats/{id}/runs/current/prompt`: one read of what a chat's run waits for.

use aiden_json::Value;
use aiden_remote_host::host_runs::HostRunOrigin;
use aiden_remote_proto::Capability;

use crate::aiden_remote_host_runs::{Harness, approval, carded, drain, harness, open, phone, questionnaire};

/// ts: revision 73: currentPendingPrompt reads only summary/pendingPrompt (never read/checkpoint) and matches SSE projections byte-for-byte
#[tokio::test]
async fn revision_73_current_pending_prompt_matches_the_run_streams_projections() {
    // The journal cannot be spied on here. A run whose journal keeps one event proves the same
    // thing below: the snapshot still carries every card the stream can only recover by a gap.
    let prompts = |harness: &Harness| {
        harness.registry.publish(
            "run-1",
            "chat:approval",
            &approval(
                "approval-shell",
                &[
                    ("summary", "Run command: npm test".into()),
                    ("details", aiden_json::json!({ "kind": "command", "command": "npm test" })),
                    ("scopes", aiden_json::json!(["once", "chat", "workspace", "always"])),
                    (
                        "reading",
                        aiden_json::json!({
                            "explanation": "Runs the project's tests",
                            "tags": [{ "label": "Uses the internet", "tone": "risk" }]
                        }),
                    ),
                ],
            ),
        );
        harness.registry.publish(
            "run-1",
            "chat:approval",
            &approval(
                "approval-sched",
                &[
                    ("toolName", "assistant_automation".into()),
                    ("summary", "Create daily check".into()),
                    ("scopes", aiden_json::json!(["once"])),
                ],
            ),
        );
        harness.registry.publish("run-1", "chat:questionnaire", &questionnaire("question-1", "run-1"));
    };
    let test = harness(|_| {});
    prompts(&test);
    let words = [Capability::RunsObserve, Capability::ApprovalCards, Capability::ApprovalPlainWords];
    let devices = [
        phone("phone-plain"),
        carded("phone-cards", &words[..2]),
        carded("phone-words", &words),
        carded("phone-sched", &[Capability::RunsObserve, Capability::ScheduleCards, Capability::ScheduleRead]),
        carded("phone-all", &[&words[..], &[Capability::ScheduleCards, Capability::ScheduleRead]].concat()),
    ];
    for device in &devices {
        let snapshot = test.service.current_pending_prompt("chat-1", device);
        assert_eq!(snapshot.run, Some(("run-1".to_owned(), "needs_approval".to_owned())));
        let frames = drain(&mut open(&test.service, device, "run-1", 0.0, false));
        let streamed = |event: &str| -> Vec<String> {
            let of_kind = frames.iter().filter(|frame| frame.event == event);
            of_kind.map(|frame| aiden_json::to_string(&Value::Object(frame.payload.clone()))).collect()
        };
        let texts = |values: &[Value]| values.iter().map(aiden_json::to_string).collect::<Vec<_>>();
        assert_eq!(snapshot.approvals.len(), 2);
        assert_eq!(texts(&snapshot.approvals), streamed("approval_required"), "{}", device.id);
        assert_eq!(texts(&snapshot.questions), streamed("question_required"), "{}", device.id);
    }

    let trimmed = harness(|options| options.max_events_per_run = 1);
    prompts(&trimmed);
    let snapshot = trimmed.service.current_pending_prompt("chat-1", &phone("phone-plain"));
    assert_eq!((snapshot.approvals.len(), snapshot.questions.len()), (2, 1));

    // An idle chat answers with null runId and state and no prompts.
    assert_eq!(
        test.service.current_pending_prompt("chat-idle", &phone("phone-plain")).to_value(),
        aiden_json::json!({
            "protocolVersion": 1,
            "chatId": "chat-idle",
            "runId": Value::Null,
            "state": Value::Null,
            "approvals": [],
            "questions": []
        })
    );

    // A running chat that waits for nothing names its run and state.
    test.registry.begin("run-2", "chat-working", HostRunOrigin::Renderer);
    assert_eq!(
        test.service.current_pending_prompt("chat-working", &phone("phone-plain")).to_value(),
        aiden_json::json!({
            "protocolVersion": 1,
            "chatId": "chat-working",
            "runId": "run-2",
            "state": "working",
            "approvals": [],
            "questions": []
        })
    );
}
