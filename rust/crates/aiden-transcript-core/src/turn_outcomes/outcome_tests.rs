//! `deriveTurnOutcomes` (`renderer/lib/turn-outcomes.ts:214-439`) over whole turns.
//!
//! port-of: renderer/lib/turn-outcomes.test.ts

use serde_json::{Value, json};

use super::*;

fn step(id: &str, tool: &str, status: &str, extra: Value) -> Value {
    let mut step = json!({
        "kind": "tool", "id": id, "order": 1, "toolCallId": format!("call-{id}"), "toolName": tool,
        "label": tool, "status": status, "startedAt": 100, "updatedAt": 200, "finishedAt": 350,
    });
    if let (Some(step), Value::Object(extra)) = (step.as_object_mut(), extra) {
        step.extend(extra);
    }
    step
}

fn timeline(steps: Vec<Value>, claim: Option<Value>) -> GenerationTimeline {
    let mut raw = json!({
        "version": 3, "generationId": "gen-1", "status": "completed", "startedAt": 100, "finishedAt": 500,
        "steps": steps,
    });
    if let Some(claim) = claim {
        raw["claimCheck"] = claim;
    }
    serde_json::from_value(raw).expect("a timeline")
}

fn attachment(id: &str, name: &str, kind: &str, mime: &str) -> Attachment {
    serde_json::from_value(json!({
        "id": id, "kind": kind, "name": name, "mimeType": mime, "size": 10, "data": "AA==",
    }))
    .expect("an attachment")
}

fn run(id: &str, label: &str, state: &str) -> SubagentRunSnapshot {
    serde_json::from_value(json!({
        "version": 1, "runId": id, "groupId": "g", "generationId": "gen-1", "childId": "c", "chatId": "chat",
        "workspaceId": "w", "revision": 1, "role": "scout", "label": label, "taskPreview": "Look", "state": state,
        "startedAt": 1, "updatedAt": 2, "modelId": "m", "turns": 0, "tools": 0, "tokens": 0, "warnings": [],
    }))
    .expect("a run")
}

fn reference(ids: &[&str], labels: &[&str]) -> SubagentMessageReferenceV1 {
    let items: Vec<Value> = ids
        .iter()
        .zip(labels)
        .map(|(id, label)| json!({ "runId": id, "label": label, "role": "scout", "state": "completed" }))
        .collect();
    serde_json::from_value(json!({
        "version": 1, "generationId": "gen-1", "runIds": ids, "items": items, "total": ids.len(),
        "completed": ids.len(), "failed": 0, "timedOut": 0, "interrupted": 0,
    }))
    .expect("a reference")
}

/// ts: records unexpected cancellations in issue.stepIds while ignoring user-stopped runs
#[test]
fn a_doubtful_claim_and_an_unexpected_cancel_are_issues() {
    let cancelled = step("s1", "run_command", "cancelled", json!({}));
    let tl = timeline(vec![cancelled.clone()], None);
    assert_eq!(
        derive_turn_outcomes(Some(&tl), &[], &[], None),
        [TurnOutcome::Issue { count: 1, label: "1 issue".into(), step_ids: vec!["s1".into()] }],
    );

    // A stop the person asked for is not one.
    let stopped = step("s1", "run_command", "cancelled", json!({ "stoppedByUser": true }));
    assert!(derive_turn_outcomes(Some(&timeline(vec![stopped], None)), &[], &[], None).is_empty());

    // A reply that claims more than it did says so even when every step completed.
    let claim = json!({ "kind": "unverified_success", "stepIds": ["s2", "s2"] });
    let done = step("s2", "read_file", "completed", json!({}));
    let tl = timeline(vec![done], Some(claim));
    assert_eq!(
        derive_turn_outcomes(Some(&tl), &[], &[], None),
        [TurnOutcome::Issue { count: 1, label: "1 issue".into(), step_ids: vec!["s2".into()] }],
    );
}

/// `\b` counts an underscore as part of the word (`turn-outcomes.ts:117`).
#[test]
fn a_check_word_inside_a_longer_name_is_not_a_check() {
    let checks = |command: &str| {
        let ran = step("s1", "run_command", "completed", json!({ "label": "Run command", "detail": command }));
        !derive_turn_outcomes(Some(&timeline(vec![ran], None)), &[], &[], None).is_empty()
    };
    assert!(checks("cargo test -p app"));
    assert!(checks("npm run build-docs"));
    for command in ["python run_tests.py", "./build_docs.sh", "cat my_checks_log"] {
        assert!(!checks(command), "{command}");
    }
}

#[test]
fn attachments_keep_the_order_they_were_added_in() {
    let attachments = [
        attachment("a", "notes.txt", "text", "text/plain"),
        attachment("b", "shot.png", "image", "image/png"),
        attachment("c", "drawing.svg", "image", "image/svg+xml"),
        attachment("d", "second.png", "image", "image/png"),
    ];
    let shown: Vec<(String, Option<usize>)> = derive_turn_outcomes(None, &attachments, &[], None)
        .into_iter()
        .map(|outcome| match outcome {
            TurnOutcome::Image { attachment, index } => (attachment.id, Some(index)),
            TurnOutcome::File { attachment } => (attachment.id, None),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(shown, [("a".into(), None), ("b".into(), Some(0)), ("c".into(), None), ("d".into(), Some(1))]);
}

#[test]
fn an_artifact_saved_twice_is_one_outcome_and_a_recording_keeps_its_length() {
    let artifact = |id: &str, title: &str| {
        step(id, "workspace_artifact", "completed", json!({ "label": "Update artifact", "detail": title }))
    };
    let recorded = step(
        "s3",
        "browser_record_stop",
        "completed",
        json!({ "recording": { "id": "rec-1", "mimeType": "video/mp4", "durationMs": 4200, "sizeBytes": 9 } }),
    );
    let tl = timeline(vec![artifact("s1", " Launch plan "), artifact("s2", "launch PLAN"), recorded], None);
    assert_eq!(
        derive_turn_outcomes(Some(&tl), &[], &[], None),
        [
            TurnOutcome::Recording { recording_id: "rec-1".into(), duration_ms: Some(4200.0), step_id: "s3".into() },
            TurnOutcome::Artifact { title: "Launch plan".into(), step_id: "s1".into() },
        ],
    );
}

#[test]
fn helper_runs_join_what_the_reply_stored_and_say_who_waits() {
    let stored = reference(&["r1", "r2"], &["Read docs", "Read tests"]);
    let live = [run("r2", "Read tests", "running"), run("r3", "Read code", "completed")];
    let joined = derive_turn_outcomes(None, &[], &live, Some(&stored));
    assert_eq!(
        joined,
        [TurnOutcome::Subagent {
            count: 3,
            needs_attention: 0,
            run_ids: vec!["r2".into(), "r3".into(), "r1".into()],
            label: "3 scouts".into(),
        }],
    );

    let one = reference(&["r1"], &["Read docs"]);
    let label = |outcomes: Vec<TurnOutcome>| match outcomes.as_slice() {
        [TurnOutcome::Subagent { label, .. }] => label.clone(),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(label(derive_turn_outcomes(None, &[], &[], Some(&one))), "Read docs");
    assert_eq!(label(derive_turn_outcomes(None, &[], &[run("r1", "Live name", "running")], Some(&one))), "Live name");
}

#[test]
fn a_helper_that_waits_is_counted() {
    let mut waiting = serde_json::to_value(run("r1", "Read docs", "running")).expect("json");
    waiting["version"] = json!(2);
    waiting["state"] = json!("needs_attention");
    waiting["depth"] = json!(1);
    waiting["execution"] = json!("background");
    waiting["context"] = json!("fresh");
    waiting["authorityRevision"] = json!(1);
    let waiting: SubagentRunSnapshot = serde_json::from_value(waiting).expect("a second-version run");
    assert!(matches!(waiting, SubagentRunSnapshot::V2(_)));
    let outcomes = derive_turn_outcomes(None, &[], &[waiting], None);
    assert!(matches!(outcomes.as_slice(), [TurnOutcome::Subagent { needs_attention: 1, count: 1, .. }]));
}
