//! port-of: renderer/shared/subagent-transcript.test.ts

use aiden_json::{JsString, Value, json};
use aiden_protocol::{AgentStep, AgentStepStatus, AgentToolStep};
use aiden_transcript_core::subagent_transcript::{
    LiveSubagentTranscripts, MAX_LIVE_SUBAGENT_TRANSCRIPTS, MAX_SUBAGENT_TRANSCRIPT_BYTES,
    MAX_SUBAGENT_TRANSCRIPT_TEXT_CHARS, MergedSubagentTranscript, SubagentTranscriptChange, SubagentTranscriptEntry,
    SubagentTranscriptNotification, SubagentTranscriptUpdateV1, SubagentTranscriptV1,
    accumulate_subagent_transcript_update, fold_live_subagent_transcript, merge_subagent_transcript,
    parse_subagent_history_detail_with_transcript, parse_subagent_transcript, parse_subagent_transcript_notification,
    parse_subagent_transcript_update, subagent_transcript_bytes, trim_subagent_transcript_to_bytes,
};
use pretty_assertions::assert_eq;

fn tool_step(
    order: u32,
    status: AgentStepStatus,
    finished: bool,
    target: Option<&str>,
    label: Option<&str>,
) -> AgentStep {
    AgentStep::Tool(AgentToolStep {
        id: format!("tool-{}", order + 1),
        order: order as f64,
        tool_call_id: format!("call-{}", order + 1),
        tool_name: "read_file".to_owned(),
        label: JsString::from(label.unwrap_or("Read file")),
        target: target.map(JsString::from),
        detail: None,
        status,
        started_at: 1_000.0 + order as f64,
        updated_at: 1_001.0 + order as f64,
        finished_at: finished.then_some(1_001.0 + order as f64),
        line_changes: None,
        stopped_by_user: None,
        content_offset: Some(0.0),
        extra: Default::default(),
    })
}

fn msg(text: &str, steps: Vec<AgentStep>, finished: bool) -> SubagentTranscriptEntry {
    SubagentTranscriptEntry::Message {
        text: text.to_owned(),
        steps,
        started_at: 1_000.0,
        finished_at: finished.then_some(2_000.0),
    }
}

fn transcript(entries: Vec<SubagentTranscriptEntry>, revision: u64, run_id: &str) -> SubagentTranscriptV1 {
    let mut all = vec![SubagentTranscriptEntry::Task {
        text: "Find where the setting is read.".to_owned(),
        previous_run_id: None,
    }];
    all.extend(entries);
    SubagentTranscriptV1 { version: 1, run_id: run_id.to_owned(), revision, trimmed: false, entries: all }
}

fn upd(
    base_revision: u64,
    revision: u64,
    entry_count: usize,
    changes: Vec<SubagentTranscriptChange>,
    run_id: &str,
) -> SubagentTranscriptUpdateV1 {
    SubagentTranscriptUpdateV1 {
        version: 1,
        run_id: run_id.to_owned(),
        base_revision,
        revision,
        trimmed: false,
        entry_count,
        changes,
    }
}

fn with_key(mut v: Value, key: &str, val: Value) -> Value {
    v.as_object_mut().unwrap().insert(key, val);
    v
}

/// ts: a saved helper conversation survives a JSON round trip through the strict parser
#[test]
fn a_saved_helper_conversation_survives_a_json_round_trip_through_the_strict_parser() {
    let saved = transcript(
        vec![
            msg(
                "I will look at the config loader.",
                vec![
                    tool_step(0, AgentStepStatus::Completed, true, None, None),
                    tool_step(1, AgentStepStatus::Failed, true, None, None),
                ],
                true,
            ),
            msg("The setting is read in src/config.ts.", vec![], true),
        ],
        1,
        "run-1",
    );
    let roundtrip = aiden_json::parse(&aiden_json::to_string(&saved.to_value())).unwrap();
    let parsed = parse_subagent_transcript(&roundtrip);
    assert_eq!(parsed, Some(saved));
}

/// ts: the parser rejects malformed helper conversations
#[test]
fn the_parser_rejects_malformed_helper_conversations() {
    let valid = transcript(
        vec![msg("Done.", vec![tool_step(0, AgentStepStatus::Completed, true, None, None)], true)],
        1,
        "run-1",
    )
    .to_value();
    let task_entry = valid.get("entries").unwrap().as_array().unwrap()[0].clone();
    let msg_entry = msg("x", vec![], true).to_value();
    let step0 = aiden_json::to_value(&tool_step(0, AgentStepStatus::Completed, true, None, None)).unwrap();
    let step1 = aiden_json::to_value(&tool_step(1, AgentStepStatus::Completed, true, None, None)).unwrap();

    let variants: Vec<(&str, Value)> = vec![
        ("not an object", json!("transcript")),
        ("an unknown version", with_key(valid.clone(), "version", json!(2))),
        ("an unsafe run id", with_key(valid.clone(), "runId", json!("../run-1"))),
        ("revision zero", with_key(valid.clone(), "revision", json!(0))),
        ("a fractional revision", with_key(valid.clone(), "revision", json!(1.5))),
        ("an extra top-level key", with_key(valid.clone(), "extra", json!(true))),
        ("a non-boolean trimmed flag", with_key(valid.clone(), "trimmed", json!("no"))),
        ("no entries", with_key(valid.clone(), "entries", json!([]))),
        ("a message where the task belongs", with_key(valid.clone(), "entries", Value::Array(vec![msg_entry.clone()]))),
        (
            "a second task",
            with_key(
                valid.clone(),
                "entries",
                Value::Array(vec![task_entry.clone(), json!({"kind": "task", "text": "again"})]),
            ),
        ),
        (
            "a message with an extra key",
            with_key(
                valid.clone(),
                "entries",
                Value::Array(vec![task_entry.clone(), with_key(msg_entry.clone(), "html", json!("<b>"))]),
            ),
        ),
        (
            "a message that finished before it started",
            with_key(
                valid.clone(),
                "entries",
                Value::Array(vec![
                    task_entry.clone(),
                    with_key(with_key(msg_entry.clone(), "startedAt", json!(5_000)), "finishedAt", json!(4_000)),
                ]),
            ),
        ),
        (
            "oversized text",
            with_key(
                valid.clone(),
                "entries",
                Value::Array(vec![
                    task_entry.clone(),
                    msg(&"x".repeat(MAX_SUBAGENT_TRANSCRIPT_TEXT_CHARS + 1), vec![], true).to_value(),
                ]),
            ),
        ),
        (
            "a step with an absolute target",
            with_key(
                valid.clone(),
                "entries",
                Value::Array(vec![
                    task_entry.clone(),
                    with_key(
                        msg_entry.clone(),
                        "steps",
                        Value::Array(vec![with_key(step0.clone(), "target", json!("/etc/passwd"))]),
                    ),
                ]),
            ),
        ),
        (
            "a step with an unknown field",
            with_key(
                valid.clone(),
                "entries",
                Value::Array(vec![
                    task_entry.clone(),
                    with_key(
                        msg_entry.clone(),
                        "steps",
                        Value::Array(vec![with_key(step0, "command", json!("rm -rf /"))]),
                    ),
                ]),
            ),
        ),
        (
            "steps out of order",
            with_key(
                valid,
                "entries",
                Value::Array(vec![task_entry, with_key(msg_entry, "steps", Value::Array(vec![step1]))]),
            ),
        ),
    ];
    for (name, value) in variants {
        assert_eq!(parse_subagent_transcript(&value), None, "{name}");
    }
}

/// ts: live updates and stream notifications are parsed strictly
#[test]
fn live_updates_and_stream_notifications_are_parsed_strictly() {
    let good =
        upd(1, 2, 2, vec![SubagentTranscriptChange { index: 1, entry: msg("Working.", vec![], false) }], "run-1");
    let good_val = good.to_value();
    assert_eq!(parse_subagent_transcript_update(&good_val), Some(good.clone()));
    assert_eq!(
        parse_subagent_transcript_notification(&json!({ "streamId": "gen-1", "update": good_val.clone() })),
        Some(SubagentTranscriptNotification { stream_id: "gen-1".to_owned(), update: good })
    );
    assert_eq!(parse_subagent_transcript_update(&with_key(good_val.clone(), "revision", json!(1))), None);
    assert_eq!(
        parse_subagent_transcript_update(&with_key(
            good_val.clone(),
            "changes",
            json!([{ "index": 2, "entry": msg("x", vec![], true).to_value() }])
        )),
        None
    );
    assert_eq!(
        parse_subagent_transcript_update(&with_key(
            with_key(good_val.clone(), "entryCount", json!(3)),
            "changes",
            json!([
                { "index": 2, "entry": msg("b", vec![], true).to_value() },
                { "index": 1, "entry": msg("a", vec![], true).to_value() },
            ])
        )),
        None
    );
    assert_eq!(
        parse_subagent_transcript_update(&with_key(
            good_val.clone(),
            "changes",
            json!([{ "index": 0, "entry": msg("x", vec![], true).to_value() }])
        )),
        None
    );
    assert_eq!(parse_subagent_transcript_notification(&json!({ "streamId": "", "update": good_val.clone() })), None);
    assert_eq!(
        parse_subagent_transcript_notification(&json!({ "streamId": "gen-1", "update": good_val, "extra": 1 })),
        None
    );
}

/// ts: a reader that joins mid-run converges on the saved copy plus later live updates
#[test]
fn a_reader_that_joins_mid_run_converges_on_the_saved_copy_plus_later_live_updates() {
    let r1 = transcript(vec![], 1, "run-1");
    let r2 = transcript(vec![msg("Looking", vec![], false)], 2, "run-1");
    let r3 = transcript(
        vec![msg("Looking at the loader.", vec![tool_step(0, AgentStepStatus::Running, false, None, None)], false)],
        3,
        "run-1",
    );
    let r4 = transcript(
        vec![
            msg("Looking at the loader.", vec![tool_step(0, AgentStepStatus::Completed, true, None, None)], true),
            msg("It is read in src/config.ts.", vec![], true),
        ],
        4,
        "run-1",
    );

    let live = vec![
        upd(0, 1, 1, vec![SubagentTranscriptChange { index: 0, entry: r1.entries[0].clone() }], "run-1"),
        upd(1, 2, 2, vec![SubagentTranscriptChange { index: 1, entry: r2.entries[1].clone() }], "run-1"),
        upd(2, 3, 2, vec![SubagentTranscriptChange { index: 1, entry: r3.entries[1].clone() }], "run-1"),
        upd(
            3,
            4,
            3,
            vec![
                SubagentTranscriptChange { index: 1, entry: r4.entries[1].clone() },
                SubagentTranscriptChange { index: 2, entry: r4.entries[2].clone() },
            ],
            "run-1",
        ),
    ];

    let mut from_start: Option<SubagentTranscriptUpdateV1> = None;
    for next in &live {
        from_start = Some(accumulate_subagent_transcript_update(from_start.as_ref(), next.clone()));
    }
    assert_eq!(
        merge_subagent_transcript(None, from_start.as_ref()),
        MergedSubagentTranscript { transcript: Some(r4.clone()), complete: true }
    );

    let mut joined: Option<SubagentTranscriptUpdateV1> = None;
    for next in &live[2..] {
        joined = Some(accumulate_subagent_transcript_update(joined.as_ref(), next.clone()));
    }
    assert_eq!(
        merge_subagent_transcript(Some(&r2), joined.as_ref()),
        MergedSubagentTranscript { transcript: Some(r4.clone()), complete: true }
    );
    assert_eq!(
        merge_subagent_transcript(Some(&r3), joined.as_ref()),
        MergedSubagentTranscript { transcript: Some(r4.clone()), complete: true }
    );
    assert_eq!(
        merge_subagent_transcript(Some(&r4), Some(&live[2])),
        MergedSubagentTranscript { transcript: Some(r4), complete: true }
    );
    let joined_ref = joined.as_ref().unwrap();
    assert_eq!(accumulate_subagent_transcript_update(Some(joined_ref), live[2].clone()), *joined_ref);
}

/// ts: a gap between the saved copy and the live stream is reported, not papered over
#[test]
fn a_gap_between_the_saved_copy_and_the_live_stream_is_reported_not_papered_over() {
    let r1 = transcript(vec![], 1, "run-1");
    let after_gap =
        upd(3, 4, 3, vec![SubagentTranscriptChange { index: 2, entry: msg("Second message.", vec![], true) }], "run-1");
    let merged = merge_subagent_transcript(Some(&r1), Some(&after_gap));
    assert!(!merged.complete);
    assert_eq!(merged.transcript, Some(r1.clone()));

    let other = upd(1, 2, 2, vec![SubagentTranscriptChange { index: 1, entry: msg("Other.", vec![], true) }], "run-2");
    assert_eq!(
        merge_subagent_transcript(Some(&r1), Some(&other)),
        MergedSubagentTranscript { transcript: Some(r1), complete: true }
    );
}

/// ts: a window keeps live state for its newest helpers only
#[test]
fn a_window_keeps_live_state_for_its_newest_helpers_only() {
    let task = transcript(vec![], 1, "run-0").entries[0].clone();
    let mut live = LiveSubagentTranscripts::new();
    for idx in 0..=MAX_LIVE_SUBAGENT_TRANSCRIPTS {
        fold_live_subagent_transcript(
            &mut live,
            upd(0, 1, 1, vec![SubagentTranscriptChange { index: 0, entry: task.clone() }], &format!("run-{idx}")),
        );
    }
    assert_eq!(live.len(), MAX_LIVE_SUBAGENT_TRANSCRIPTS);
    assert!(!live.contains_key("run-0"));
    assert!(live.contains_key(&format!("run-{MAX_LIVE_SUBAGENT_TRANSCRIPTS}")));
    let changed = fold_live_subagent_transcript(
        &mut live,
        upd(0, 1, 1, vec![SubagentTranscriptChange { index: 0, entry: task }], "run-5"),
    );
    assert!(!changed);
}

/// ts: a conversation over 2 MB loses its oldest steps first and says so
#[test]
fn a_conversation_over_2_mb_loses_its_oldest_steps_first_and_says_so() {
    let steps: Vec<AgentStep> = (0..200u32)
        .map(|order| {
            tool_step(
                order,
                AgentStepStatus::Completed,
                true,
                Some(&format!("src/module-{order}/index.ts")),
                Some(&format!("Read file number {order} of the project tree")),
            )
        })
        .collect();
    let text = "x".repeat(190_000);
    let entries: Vec<SubagentTranscriptEntry> = (0..10).map(|_| msg(&text, steps.clone(), true)).collect();
    let big = transcript(entries, 1, "run-1");
    assert!(subagent_transcript_bytes(&big) > MAX_SUBAGENT_TRANSCRIPT_BYTES);

    let trimmed = trim_subagent_transcript_to_bytes(&big, MAX_SUBAGENT_TRANSCRIPT_BYTES);
    assert!(trimmed.trimmed);
    assert!(subagent_transcript_bytes(&trimmed) <= MAX_SUBAGENT_TRANSCRIPT_BYTES);
    let messages: Vec<(&str, &[AgentStep])> = trimmed.entries[1..]
        .iter()
        .map(|e| match e {
            SubagentTranscriptEntry::Message { text, steps, .. } => (text.as_str(), steps.as_slice()),
            SubagentTranscriptEntry::Task { .. } => panic!("expected message"),
        })
        .collect();
    assert!(messages.iter().all(|(t, _)| *t == text));
    assert_eq!(messages[0].1.len(), 0);
    assert_eq!(messages.last().unwrap().1.len(), 200);
    let counts: Vec<usize> = messages.iter().map(|(_, s)| s.len()).collect();
    let mut sorted = counts.clone();
    sorted.sort();
    assert_eq!(counts, sorted);
    if let Some((_, partial)) = messages.iter().find(|(_, s)| !s.is_empty() && s.len() < 200) {
        let newest = partial.last().unwrap();
        assert!(matches!(newest, AgentStep::Tool(t) if t.tool_call_id == "call-200"));
        let orders: Vec<u32> = partial
            .iter()
            .map(|s| match s {
                AgentStep::Tool(t) => t.order as u32,
                AgentStep::Thinking(t) => t.order as u32,
            })
            .collect();
        assert_eq!(orders, (0..partial.len() as u32).collect::<Vec<_>>());
    }
    assert_eq!(parse_subagent_transcript(&trimmed.to_value()), Some(trimmed));
    assert!(!big.trimmed);
}

/// ts: when steps are not enough, older text gives way before the newest message
#[test]
fn when_steps_are_not_enough_older_text_gives_way_before_the_newest_message() {
    let text = "y".repeat(150_000);
    let big = transcript((0..16).map(|_| msg(&text, vec![], true)).collect(), 1, "run-1");
    let trimmed = trim_subagent_transcript_to_bytes(&big, MAX_SUBAGENT_TRANSCRIPT_BYTES);
    assert!(trimmed.trimmed);
    assert!(subagent_transcript_bytes(&trimmed) <= MAX_SUBAGENT_TRANSCRIPT_BYTES);
    assert_eq!(trimmed.entries.len(), big.entries.len());
    assert_eq!(trimmed.entries[0].text(), big.entries[0].text());
    assert_eq!(trimmed.entries.last().unwrap().text(), text);
    assert_ne!(trimmed.entries[1].text(), text);
}

/// ts: a history reply carries a transcript only for the same run
#[test]
fn a_history_reply_carries_a_transcript_only_for_the_same_run() {
    let detail = json!({
        "version": 1,
        "snapshot": {
            "version": 1,
            "runId": "run-1",
            "groupId": "group-1",
            "generationId": "generation-1",
            "childId": "child-1",
            "chatId": "chat-1",
            "workspaceId": "workspace-1",
            "revision": 1,
            "role": "reviewer",
            "label": "Review",
            "taskPreview": "Review the loader.",
            "state": "completed",
            "finishedAt": 2_000,
            "terminalMarkdown": "Complete.",
            "startedAt": 1_000,
            "updatedAt": 2_000,
            "modelId": "test-model",
            "turns": 2,
            "tools": 3,
            "tokens": 100,
            "warnings": [],
        },
        "effects": [],
    });
    let parsed_detail =
        parse_subagent_history_detail_with_transcript(&detail).expect("reply without transcript parses");
    assert_eq!(parsed_detail.transcript, None);

    let saved = transcript(vec![msg("Done.", vec![], true)], 1, "run-1");
    assert_eq!(
        parse_subagent_history_detail_with_transcript(&with_key(detail.clone(), "transcript", saved.to_value()))
            .and_then(|d| d.transcript),
        Some(saved.clone())
    );
    assert_eq!(
        parse_subagent_history_detail_with_transcript(&with_key(
            detail.clone(),
            "transcript",
            transcript(vec![], 1, "run-2").to_value()
        )),
        None
    );
    assert_eq!(
        parse_subagent_history_detail_with_transcript(&with_key(
            detail,
            "transcript",
            with_key(saved.to_value(), "version", json!(9))
        )),
        None
    );
}
