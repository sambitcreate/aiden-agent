//! port-of: main/services/bot-runtime/live-projection.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_input_entry::{BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND};
use aiden_bot_runtime::durable_harness::{ASSISTANT_ENTRY_KIND, EntryRecord, TOOL_RESULT_ENTRY_KIND};
use aiden_bot_runtime::live_projection::{
    BOT_LIVE_COLLAPSE_THRESHOLD, BotLeftOutConnector, BotLiveEvent, BotLivePhase, BotLivePhaseInputs,
    BotToolResultStatus, BotTranscriptEntry, LiveTranscriptEntry, compute_bot_live_phase, connectors_left_out_notice,
    create_bot_live_projection, filter_queued_person_ids, last_bot_reply_time, project_bot_transcript,
    project_bot_transcript_full, recent_bot_reply_times,
};
use serde_json::json;

fn entry(id: u64, kind: &str, data: Option<serde_json::Value>, model: Vec<serde_json::Value>, at: i64) -> EntryRecord {
    EntryRecord {
        id,
        conversation_id: "root".to_owned(),
        kind: kind.to_owned(),
        head: None,
        data,
        model,
        created_at: at,
    }
}

fn assistant_entry(id: u64, text: &str, stop_reason: &str, at: i64) -> EntryRecord {
    entry(
        id,
        ASSISTANT_ENTRY_KIND,
        None,
        vec![json!({
            "role": "assistant",
            "content": [{ "type": "text", "text": text }],
            "stopReason": stop_reason,
            "timestamp": at
        })],
        at,
    )
}

fn user_entry(id: u64, kind: &str, text: &str, req_id: Option<&str>, at: i64) -> EntryRecord {
    entry(
        id,
        kind,
        req_id.map(|r| json!({ "requestId": r })),
        vec![json!({
            "role": "user",
            "content": [{ "type": "text", "text": text }],
            "timestamp": at
        })],
        at,
    )
}

fn assistant_projected(id: &str, text: &str, at: Option<i64>) -> BotTranscriptEntry {
    BotTranscriptEntry::Assistant {
        id: id.to_owned(),
        text: text.to_owned(),
        tool_calls: vec![],
        stop_reason: "stop".to_owned(),
        at,
    }
}

/// rust-only: a subscriber starts with what is already shown
#[test]
fn a_subscriber_starts_with_what_is_already_shown() {
    let proj = create_bot_live_projection();
    proj.set_phase("bot:a", BotLivePhase::Writing);
    proj.push_entries("bot:a", vec![assistant_projected("1", "partial...", Some(100))]);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    let events = seen.lock().unwrap();
    assert!(
        matches!(&events[0], BotLiveEvent::Snapshot { entries, phase: BotLivePhase::Writing, .. } if entries.len() == 1)
    );
}

/// rust-only: a subscription after a drop starts further along
#[test]
fn a_subscription_after_a_drop_starts_further_along() {
    let proj = create_bot_live_projection();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    let sub1 = proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    proj.push_entries("bot:a", vec![assistant_projected("1", "one", Some(100))]);
    proj.unsubscribe("bot:a", sub1);
    proj.push_entries("bot:a", vec![assistant_projected("2", "two", Some(200))]);

    let seen2 = Arc::new(Mutex::new(Vec::new()));
    let seen2_c = Arc::clone(&seen2);
    proj.subscribe("bot:a", Arc::new(move |ev| seen2_c.lock().unwrap().push(ev))).unwrap();
    assert!(
        matches!(&seen2.lock().unwrap()[0], BotLiveEvent::Snapshot { entries, seq, .. } if entries.len() == 2 && *seq >= 2)
    );
}

/// rust-only: reopening starts a new epoch and sends a snapshot
#[test]
fn reopening_starts_a_new_epoch_and_sends_a_snapshot() {
    let proj = create_bot_live_projection();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    proj.reopen("bot:a");
    let events = seen.lock().unwrap();
    assert!(matches!(&events[0], BotLiveEvent::Snapshot { epoch: 1, .. }));
    assert!(matches!(&events[1], BotLiveEvent::Snapshot { epoch: 2, .. }));
}

/// rust-only: a large batch is sent as one snapshot
#[test]
fn a_large_batch_is_sent_as_one_snapshot() {
    let proj = create_bot_live_projection();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    let batch: Vec<_> =
        (0..=BOT_LIVE_COLLAPSE_THRESHOLD).map(|i| assistant_projected(&i.to_string(), "msg", Some(i as i64))).collect();
    proj.push_entries("bot:a", batch);
    let events = seen.lock().unwrap();
    assert_eq!(events.len(), 2, "initial snapshot + 1 collapsed snapshot");
    assert!(matches!(&events[1], BotLiveEvent::Snapshot { entries, .. } if entries.len() == 101));
}

/// rust-only: a routine turn projects its label, and a silent answer hides its turn
#[test]
fn a_routine_turn_projects_its_label_and_a_silent_answer_hides_its_turn() {
    let silent = project_bot_transcript(&[
        entry(1, "aiden.bot-notice", Some(json!({ "notice": "routine", "label": "Hourly" })), vec![], 10),
        user_entry(2, BOT_ROUTINE_INPUT_KIND, "check", Some("routine:r1:1"), 11),
        assistant_entry(3, "[SILENT]", "stop", 12),
    ]);
    assert!(silent.is_empty());

    let loud = project_bot_transcript(&[
        entry(1, "aiden.bot-notice", Some(json!({ "notice": "routine", "label": "Hourly" })), vec![], 10),
        user_entry(2, BOT_ROUTINE_INPUT_KIND, "check", Some("routine:r1:2"), 11),
        assistant_entry(3, "Found an alert", "stop", 12),
    ]);
    assert!(matches!(&loud[0], BotTranscriptEntry::Routine { label, .. } if label == "Hourly"));
}

/// rust-only: a turn says which connectors it worked without, and a silent routine doesn't
#[test]
fn a_turn_says_which_connectors_it_worked_without() {
    let left_out = BotLeftOutConnector { name: "Mail".into(), reason: "It did not answer in time.".into() };
    let turn = |answer: &str| {
        let entries = [
            entry(1, "aiden.bot-notice", Some(json!({ "notice": "routine", "label": "Hourly" })), vec![], 10),
            user_entry(2, BOT_ROUTINE_INPUT_KIND, "check", Some("routine:r1:1"), 11),
            entry(3, "aiden.bot-notice", Some(connectors_left_out_notice(std::slice::from_ref(&left_out))), vec![], 12),
            assistant_entry(4, answer, "stop", 13),
        ];
        project_bot_transcript_full(&entries, None).into_iter().find_map(|entry| match entry {
            LiveTranscriptEntry::ConnectorsLeftOut { connectors, .. } => Some(connectors),
            _ => None,
        })
    };
    assert_eq!(turn("Found an alert"), Some(vec![left_out.clone()]));
    assert_eq!(turn("[SILENT]"), None);
}

/// rust-only: a repeated phase is sent once
#[test]
fn a_repeated_phase_is_sent_once() {
    let proj = create_bot_live_projection();
    proj.set_phase("bot:a", BotLivePhase::Writing);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    proj.set_phase("bot:a", BotLivePhase::Idle);
    proj.set_phase("bot:a", BotLivePhase::Idle);
    assert_eq!(seen.lock().unwrap().len(), 2);
}

/// rust-only: a paused Bot reads paused
#[test]
fn a_paused_bot_reads_paused() {
    let proj = create_bot_live_projection();
    proj.set_paused("bot:a", true);
    assert!(proj.list_summary("bot:a").paused);
}

/// rust-only: a failed reply keeps its stop reason
#[test]
fn a_failed_reply_keeps_its_stop_reason() {
    let out = project_bot_transcript(&[
        user_entry(1, BOT_PERSON_INPUT_KIND, "hi", Some("r1"), 10),
        assistant_entry(2, "error", "error", 11),
        assistant_entry(3, "ok now", "stop", 12),
    ]);
    assert!(matches!(&out[1], BotTranscriptEntry::Assistant { stop_reason, .. } if stop_reason == "error"));
    assert!(matches!(&out[2], BotTranscriptEntry::Assistant { stop_reason, .. } if stop_reason == "stop"));
}

/// rust-only: a tool result projects ok, blocked or failed
#[test]
fn a_tool_result_projects_ok_blocked_or_failed() {
    let out = project_bot_transcript(&[
        entry(
            1,
            TOOL_RESULT_ENTRY_KIND,
            None,
            vec![json!({ "toolCallId": "c1", "toolName": "read", "isError": false })],
            10,
        ),
        entry(
            2,
            TOOL_RESULT_ENTRY_KIND,
            Some(json!({ "diagnostics": [{ "code": "blocked" }] })),
            vec![json!({ "toolCallId": "c2", "toolName": "bash", "isError": true })],
            11,
        ),
        entry(
            3,
            TOOL_RESULT_ENTRY_KIND,
            None,
            vec![json!({ "toolCallId": "c3", "toolName": "bash", "isError": true })],
            12,
        ),
    ]);
    assert!(matches!(&out[0], BotTranscriptEntry::ToolResult { status: BotToolResultStatus::Ok, .. }));
    assert!(matches!(&out[1], BotTranscriptEntry::ToolResult { status: BotToolResultStatus::Blocked, .. }));
    assert!(matches!(&out[2], BotTranscriptEntry::ToolResult { status: BotToolResultStatus::Failed, .. }));
}

/// rust-only: a denied tool is blocked, not failed
#[test]
fn a_denied_tool_is_blocked_not_failed() {
    let out = project_bot_transcript(&[
        entry(
            1,
            TOOL_RESULT_ENTRY_KIND,
            Some(json!({ "diagnostics": [{ "code": "denied" }] })),
            vec![json!({ "toolCallId": "c1", "toolName": "send", "isError": true })],
            10,
        ),
        entry(
            2,
            TOOL_RESULT_ENTRY_KIND,
            None,
            vec![json!({ "toolCallId": "c2", "toolName": "send", "isError": true })],
            11,
        ),
    ]);
    assert!(matches!(&out[0], BotTranscriptEntry::ToolResult { status: BotToolResultStatus::Blocked, .. }));
    assert!(matches!(&out[1], BotTranscriptEntry::ToolResult { status: BotToolResultStatus::Failed, .. }));
}

/// rust-only: an open issue needs the person until it settles
#[test]
fn an_open_issue_needs_the_person_until_it_settles() {
    let proj = create_bot_live_projection();
    proj.set_waiting("bot:a", "issue", "iss-2", true);
    assert!(proj.list_summary("bot:a").needs_you);
    proj.set_waiting("bot:a", "issue", "iss-2", false);
    assert!(!proj.list_summary("bot:a").needs_you);
}

/// rust-only: another Bot's issue does not need this Bot's person
#[test]
fn another_bot_s_issue_does_not_need_this_bot_s_person() {
    let proj = create_bot_live_projection();
    proj.set_waiting("bot:other", "issue", "iss-other", true);
    assert!(!proj.needs_you("bot:a"));
}

/// rust-only: a hidden prompt is not projected, but its reply is
#[test]
fn a_hidden_prompt_is_not_projected_but_its_reply_is() {
    let out = project_bot_transcript(&[
        entry(1, "aiden.bot-notice", Some(json!({ "notice": "hidden_input", "requestId": "intro:1" })), vec![], 10),
        user_entry(2, BOT_PERSON_INPUT_KIND, "secret prompt", Some("intro:1"), 11),
        assistant_entry(3, "Hello! I am your Bot.", "stop", 12),
    ]);
    assert_eq!(out.len(), 1);
    assert!(matches!(&out[0], BotTranscriptEntry::Assistant { text, .. } if text == "Hello! I am your Bot."));
}

/// rust-only: two subscribers are independent
#[test]
fn two_subscribers_are_independent() {
    let proj = create_bot_live_projection();
    let w1 = Arc::new(Mutex::new(Vec::new()));
    let w2 = Arc::new(Mutex::new(Vec::new()));
    let w1_c = Arc::clone(&w1);
    let w2_c = Arc::clone(&w2);
    let s1 = proj.subscribe("bot:a", Arc::new(move |ev| w1_c.lock().unwrap().push(ev))).unwrap();
    let _s2 = proj.subscribe("bot:a", Arc::new(move |ev| w2_c.lock().unwrap().push(ev))).unwrap();
    proj.push_entries("bot:a", vec![assistant_projected("1", "first", Some(100))]);
    proj.unsubscribe("bot:a", s1);
    proj.push_entries("bot:a", vec![assistant_projected("2", "second", Some(200))]);
    assert_eq!(w1.lock().unwrap().len(), 2);
    assert_eq!(w2.lock().unwrap().len(), 3);
}

/// rust-only: a deleted Bot sends nothing more and refuses subscribers
#[test]
fn a_deleted_bot_sends_nothing_more_and_refuses_subscribers() {
    let proj = create_bot_live_projection();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    proj.mark_deleted("bot:a");
    proj.push_entries("bot:a", vec![assistant_projected("1", "late", Some(100))]);
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(proj.subscribe("bot:a", Arc::new(|_| {})).is_err());
}

/// rust-only: a changed connect card is sent again
#[test]
fn a_changed_connect_card_is_sent_again() {
    let proj = create_bot_live_projection();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    proj.set_connect_card("bot:a", "gmail", "pending");
    proj.set_connect_card("bot:a", "gmail", "connected");
    assert_eq!(seen.lock().unwrap().len(), 3);
}

/// rust-only: a snapshot carries a connect card's newest status
#[test]
fn a_snapshot_carries_a_connect_card_s_newest_status() {
    let proj = create_bot_live_projection();
    proj.set_connect_card("bot:a", "gmail", "pending");
    proj.set_connect_card("bot:a", "gmail", "connected");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    assert!(
        matches!(&seen.lock().unwrap()[0], BotLiveEvent::Snapshot { connect_cards, .. } if connect_cards.get("gmail").map(String::as_str) == Some("connected"))
    );
}

/// rust-only: needing the person agrees with the summary
#[test]
fn needing_the_person_agrees_with_the_summary() {
    let proj = create_bot_live_projection();
    proj.set_waiting("bot:a", "approval", "a1", true);
    assert_eq!(proj.needs_you("bot:a"), proj.list_summary("bot:a").needs_you);
    assert!(proj.needs_you("bot:a"));
}

/// rust-only: a late subscriber sees a waiting hand-off
#[test]
fn a_late_subscriber_sees_a_waiting_hand_off() {
    let proj = create_bot_live_projection();
    proj.set_waiting("bot:a", "handoff", "h2", true);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    assert!(matches!(&seen.lock().unwrap()[0], BotLiveEvent::Snapshot { needs_you: true, .. }));
}

/// rust-only: a stopped hand-off stays a stopped tool result
#[test]
fn a_stopped_hand_off_stays_a_stopped_tool_result() {
    let out = project_bot_transcript(&[entry(
        1,
        TOOL_RESULT_ENTRY_KIND,
        Some(json!({ "diagnostics": [{ "code": "stopped" }] })),
        vec![json!({ "toolCallId": "c1", "toolName": "hand_off", "isError": true })],
        10,
    )]);
    assert!(matches!(&out[0], BotTranscriptEntry::ToolResult { status: BotToolResultStatus::Stopped, .. }));
}

/// rust-only: the phase follows the work
#[test]
fn the_phase_follows_the_work() {
    assert_eq!(
        compute_bot_live_phase(&BotLivePhaseInputs { running: true, ..Default::default() }),
        BotLivePhase::GettingReady
    );
    assert_eq!(
        compute_bot_live_phase(&BotLivePhaseInputs {
            running: true,
            newest_running_tool: Some("Reading".to_owned()),
            ..Default::default()
        }),
        BotLivePhase::RunningTool { label: "Reading".to_owned() }
    );
    assert_eq!(
        compute_bot_live_phase(&BotLivePhaseInputs { running: true, streaming_text: true, ..Default::default() }),
        BotLivePhase::Writing
    );
    assert_eq!(
        compute_bot_live_phase(&BotLivePhaseInputs { running: false, ..Default::default() }),
        BotLivePhase::Idle
    );
}

/// rust-only: thinking text is never projected
#[test]
fn thinking_text_is_never_projected() {
    let out = project_bot_transcript(&[entry(
        1,
        ASSISTANT_ENTRY_KIND,
        None,
        vec![json!({
            "role": "assistant",
            "content": [
                { "type": "thinking", "thinking": "secret chain of thought" },
                { "type": "text", "text": "Visible answer" }
            ],
            "stopReason": "stop",
            "timestamp": 10
        })],
        10,
    )]);
    assert!(matches!(&out[0], BotTranscriptEntry::Assistant { text, .. } if text == "Visible answer"));
}

/// rust-only: stop, a waiting card, compaction, a tool and resume outrank each other in that order
#[test]
fn stop_a_waiting_card_compaction_a_tool_and_resume_outrank_each_other_in_that_order() {
    assert_eq!(
        compute_bot_live_phase(&BotLivePhaseInputs {
            running: true,
            stopping: true,
            waiting_card: Some("approval".to_owned()),
            compacting: true,
            newest_running_tool: Some("Read".to_owned()),
            resuming: true,
            streaming_text: true,
        }),
        BotLivePhase::Stopping
    );
    assert_eq!(
        compute_bot_live_phase(&BotLivePhaseInputs {
            running: true,
            waiting_card: Some("approval".to_owned()),
            compacting: true,
            newest_running_tool: Some("Read".to_owned()),
            resuming: true,
            ..Default::default()
        }),
        BotLivePhase::WaitingCard { kind: "approval".to_owned() }
    );
    assert_eq!(
        compute_bot_live_phase(&BotLivePhaseInputs {
            running: true,
            compacting: true,
            newest_running_tool: Some("Read".to_owned()),
            resuming: true,
            ..Default::default()
        }),
        BotLivePhase::Compacting
    );
    assert_eq!(
        compute_bot_live_phase(&BotLivePhaseInputs {
            running: true,
            newest_running_tool: Some("Read".to_owned()),
            resuming: true,
            ..Default::default()
        }),
        BotLivePhase::RunningTool { label: "Read".to_owned() }
    );
    assert_eq!(
        compute_bot_live_phase(&BotLivePhaseInputs { running: true, resuming: true, ..Default::default() }),
        BotLivePhase::Resuming
    );
}

/// rust-only: Stop is ignored while nothing runs
#[test]
fn stop_is_ignored_while_nothing_runs() {
    let proj = create_bot_live_projection();
    assert!(!proj.announce_stop("bot:a"));
}

/// rust-only: a Stop leaves another Bot alone
#[test]
fn a_stop_leaves_another_bot_alone() {
    let proj = create_bot_live_projection();
    proj.set_phase("bot:a", BotLivePhase::Writing);
    proj.set_phase("bot:b", BotLivePhase::Writing);
    proj.announce_stop("bot:a");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:b", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    assert!(matches!(&seen.lock().unwrap()[0], BotLiveEvent::Snapshot { phase: BotLivePhase::Writing, .. }));
}

/// rust-only: an announced Resume is sent as a phase
#[test]
fn an_announced_resume_is_sent_as_a_phase() {
    let proj = create_bot_live_projection();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    proj.announce_resume("bot:a");
    assert!(matches!(&seen.lock().unwrap()[1], BotLiveEvent::Phase { phase: BotLivePhase::Resuming, .. }));
}

/// rust-only: a resumed run reads resuming until it writes
#[test]
fn a_resumed_run_reads_resuming_until_it_writes() {
    assert_eq!(
        compute_bot_live_phase(&BotLivePhaseInputs {
            running: true,
            resuming: true,
            streaming_text: false,
            ..Default::default()
        }),
        BotLivePhase::Resuming
    );
}

/// rust-only: a passive write is not a queued message
#[test]
fn a_passive_write_is_not_a_queued_message() {
    let ids = filter_queued_person_ids(&[
        ("1".to_owned(), "write", Some("meta-1")),
        ("2".to_owned(), "input", Some("desk-1")),
    ]);
    assert_eq!(ids, vec!["2".to_owned()]);
}

/// rust-only: a queued routine is not a queued message
#[test]
fn a_queued_routine_is_not_a_queued_message() {
    let ids = filter_queued_person_ids(&[("3".to_owned(), "input", Some("routine:r1:100"))]);
    assert!(ids.is_empty());
}

/// rust-only: a queued intro is not a queued message
#[test]
fn a_queued_intro_is_not_a_queued_message() {
    let ids = filter_queued_person_ids(&[("6".to_owned(), "input", Some("intro:bot:a"))]);
    assert!(ids.is_empty());
}

/// ts: the last reply time ignores the person's newer messages and replies with no text
#[test]
fn the_last_reply_time_ignores_the_persons_newer_messages_and_replies_with_no_text() {
    let entries = vec![
        assistant_projected("1", "real reply", Some(1_000)),
        assistant_projected("2", "   ", Some(2_000)),
        BotTranscriptEntry::User { id: "3".to_owned(), text: "newer user".to_owned(), image_count: 0, at: Some(3_000) },
    ];
    assert_eq!(last_bot_reply_time(&[]), None);
    assert_eq!(last_bot_reply_time(&entries), Some(1_000));
}

/// ts: the last reply time falls back past a reply that has no time
#[test]
fn the_last_reply_time_falls_back_past_a_reply_that_has_no_time() {
    let entries =
        vec![assistant_projected("1", "older timed", Some(500)), assistant_projected("2", "newer untimed", None)];
    assert_eq!(last_bot_reply_time(&entries), Some(500));
}

/// rust-only: recent reply times are newest first and agree with the last one
#[test]
fn recent_reply_times_are_newest_first_and_agree_with_the_last_one() {
    let entries = vec![
        assistant_projected("1", "first", Some(100)),
        assistant_projected("2", "second", Some(200)),
        assistant_projected("3", "third", Some(300)),
    ];
    let recent = recent_bot_reply_times(&entries);
    assert_eq!(recent, vec![300, 200, 100]);
    assert_eq!(recent.first().copied(), last_bot_reply_time(&entries));
}

/// rust-only: an unavailable Bot never needs the person
#[test]
fn an_unavailable_bot_never_needs_the_person() {
    let proj = create_bot_live_projection();
    proj.set_waiting("bot:a", "approval", "a1", true);
    proj.set_unavailable("bot:a", true);
    assert!(!proj.needs_you("bot:a"));
    assert!(!proj.list_summary("bot:a").needs_you);
}

/// rust-only: a later message from the person does not move the last reply time
#[test]
fn a_later_message_from_the_person_does_not_move_the_last_reply_time() {
    let entries = vec![
        assistant_projected("1", "hi", Some(100)),
        BotTranscriptEntry::User { id: "2".to_owned(), text: "thanks".to_owned(), image_count: 0, at: Some(900) },
    ];
    assert_eq!(last_bot_reply_time(&entries), Some(100));
}

/// rust-only: a summary carries the last reply time and the waiting state
#[test]
fn a_summary_carries_the_last_reply_time_and_the_waiting_state() {
    let proj = create_bot_live_projection();
    proj.push_entries("bot:a", vec![assistant_projected("1", "ready", Some(700))]);
    proj.set_waiting("bot:a", "question", "q1", true);
    let summary = proj.list_summary("bot:a");
    assert_eq!(summary.last_reply_at, Some(700));
    assert!(summary.needs_you);
}

/// rust-only: a question, a hand-off and an approval each need the person
#[test]
fn a_question_a_hand_off_and_an_approval_each_need_the_person() {
    let proj = create_bot_live_projection();
    for kind in ["question", "handoff", "approval"] {
        proj.set_waiting("bot:a", kind, "id-1", true);
        assert!(proj.list_summary("bot:a").needs_you);
        proj.set_waiting("bot:a", kind, "id-1", false);
    }
    assert!(!proj.list_summary("bot:a").needs_you);
}

/// rust-only: another Bot's queued message is not the person's
#[test]
fn another_bot_s_queued_message_is_not_the_person_s() {
    let ids = filter_queued_person_ids(&[("1".to_owned(), "input", Some("bot:bot:x:1:del-1"))]);
    assert!(ids.is_empty());
}

/// rust-only: two waiting cards settle separately
#[test]
fn two_waiting_cards_settle_separately() {
    let proj = create_bot_live_projection();
    proj.set_waiting("bot:a", "approval", "w1", true);
    proj.set_waiting("bot:a", "approval", "w2", true);
    proj.set_waiting("bot:a", "approval", "w1", false);
    assert!(proj.needs_you("bot:a"));
    proj.set_waiting("bot:a", "approval", "w2", false);
    assert!(!proj.needs_you("bot:a"));
}

/// rust-only: a plan and its clearing are sent
#[test]
fn a_plan_and_its_clearing_are_sent() {
    let proj = create_bot_live_projection();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    proj.emit_plan("bot:a", 1, Some(json!({ "id": "p1" })), true);
    proj.emit_plan("bot:a", 2, None, false);
    let events = seen.lock().unwrap();
    assert!(matches!(&events[1], BotLiveEvent::Plan { plan: Some(_), .. }));
    assert!(matches!(&events[2], BotLiveEvent::Plan { plan: None, .. }));
}

/// rust-only: the same plan revision is sent once
#[test]
fn the_same_plan_revision_is_sent_once() {
    let proj = create_bot_live_projection();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    proj.subscribe("bot:a", Arc::new(move |ev| seen_c.lock().unwrap().push(ev))).unwrap();
    proj.emit_plan("bot:a", 1, Some(json!({ "id": "p1" })), true);
    proj.emit_plan("bot:a", 1, Some(json!({ "id": "p1" })), true); // duplicate ignored
    assert_eq!(seen.lock().unwrap().len(), 2);
}

/// rust-only: a pending plan needs the person
#[test]
fn a_pending_plan_needs_the_person() {
    let proj = create_bot_live_projection();
    proj.emit_plan("bot:a", 1, Some(json!({ "id": "p1" })), true);
    assert!(proj.needs_you("bot:a"));
}

/// rust-only: a pending plan reads as waiting
#[test]
fn a_pending_plan_reads_as_waiting() {
    let phase = compute_bot_live_phase(&BotLivePhaseInputs {
        running: true,
        waiting_card: Some("plan".to_owned()),
        ..Default::default()
    });
    assert_eq!(phase, BotLivePhase::WaitingCard { kind: "plan".to_owned() });
}

// =========================================================================
// Full live projection parity tests (`main/services/bot-runtime/live-projection.test.ts`)
// =========================================================================

mod full_live_parity {
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use aiden_agent_core::signal::CancelSignal;
    use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
    use aiden_bot_runtime::active_transcript_watch::ActiveConversationView;
    use aiden_bot_runtime::bot_access_requests::create_bot_access_requests;
    use aiden_bot_runtime::bot_activity::{BotActivityPhase, BotToolPhase};
    use aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer;
    use aiden_bot_runtime::bot_extension::{BotExtensionConfig, install_bot_extension};
    use aiden_bot_runtime::bot_handoff_tool::{BotHandoffDeps, bot_handoff_candidate};
    use aiden_bot_runtime::bot_handoffs::{BotHandoffAnswerOutcome, create_bot_handoffs};
    use aiden_bot_runtime::bot_input_entry::BOT_MESSAGE_INPUT_KIND;
    use aiden_bot_runtime::bot_question_tool::bot_question_candidate;
    use aiden_bot_runtime::bot_questions::{BotQuestionAnswerOutcome, BotQuestionPrompt, create_bot_questions};
    use aiden_bot_runtime::bot_session_service::{
        BotSendInput, BotSessionService, BotSessionServiceHooks, BotSessionServiceOptions, BotSessionState,
        BotWithdrawResult, create_bot_session_service_with_hooks,
    };
    use aiden_bot_runtime::contracts::{
        BOT_HANDOFF_RESULT_ENTRY_KIND, BOT_HANDOFF_TOOL_NAME, BOT_SIGN_IN_TOOL_NAME, BotAccessChoice, BotHandoffKind,
        BotHandoffSource, BotPendingHandoff,
    };
    use aiden_bot_runtime::durable_harness::{
        ASSISTANT_ENTRY_KIND, DurableConversation, DurableModelProvider, DurableModelRequest, DurablePartialSink,
        DurableRegistry, EntryRecord, TOOL_RESULT_ENTRY_KIND, USER_ENTRY_KIND, WatchEnd,
    };
    use aiden_bot_runtime::error::BotSignal;
    use aiden_bot_runtime::live_projection::{
        BOT_CONNECT_CARD_ENTRY_KIND, BOT_SHARED_IMAGE_ENTRY_KIND, BotConnectCardStatus, BotIssueCardStatus,
        BotLastTurnEnd, BotLiveActivity, BotLiveActivityInput, BotLiveActivityStep, BotLiveSessionState,
        BotLiveSnapshot, BotQueuedMessage, BotRoutineProposalStatus, BotSettingsChangeCardStatus, BotToolResultStatus,
        BotTranscriptPreview, BotTranscriptRow, BotTranscriptToolCall, BotTurnIntent, BotTurnIntentTarget,
        LiveBoxFuture, LiveConversationPort, LiveConversationWatch, LiveTranscriptEntry, QueuedInputClassifierDeps,
        SessionBotLiveEvent, SessionBotLiveEventBody, SessionBotLiveProjection, SessionBotLiveSink,
        SessionLiveProjectionDeps, apply_bot_live_event, bot_last_reply_at, bot_recent_reply_times,
        bot_retryable_failed_turn, bot_transcript_preview, bot_transcript_rows_summary,
        create_bot_transcript_checkpoint, create_bot_turn_intents, create_queued_input_classifier,
        create_session_live_projection, live_bot_activity, live_queued_input_ids, live_queued_messages,
        parse_bot_peer_transcript_data, project_bot_transcript_full, stop_with_intents, wire_bot_live_turn_intents,
    };
    use aiden_bot_runtime::tools::{BotToolCandidate, BotToolReplay};
    use aiden_bots::issues::service::{
        BotIssueDeliveryFunnel, BotIssueDeliveryInput, BotIssueRaise, BotIssueResumeResult, BotIssueService,
        BotIssueServiceActions, BotIssueServiceDeps,
    };
    use aiden_bots::issues::store::{
        BOT_ISSUES_FILE, BotIssue, BotIssueAction, BotIssueKind, BotIssueResolution, BotIssueStore,
        bot_session_directory,
    };
    use aiden_bots::pause_store::BotPauseOrigin;
    use aiden_bots::plans::model::{BotPlanItemView, BotPlanStatus, BotPlanStepStatus, BotPlanStepView, BotPlanView};
    use aiden_bots::settings_changes::model::BotSettingsChangeMode;
    use aiden_pi_ai::types::{AssistantMessage, StopReason};
    use serde_json::{Value, json};
    use tempfile::TempDir;

    struct NoopIssueFunnel;
    impl BotIssueDeliveryFunnel for NoopIssueFunnel {
        fn deliver(&self, _input: BotIssueDeliveryInput) -> Result<String, String> {
            Ok("sent".to_owned())
        }
    }

    use crate::support::{
        access_input, faux_assistant, faux_call, faux_model, faux_text, faux_tool_use, handoff_args, json_answer,
        person_answers, registry_with,
    };

    // ---------------------------------------------------------------------
    // Shared helpers
    // ---------------------------------------------------------------------

    fn entry(id: u64, kind: &str, data: Option<Value>, model: Vec<Value>) -> EntryRecord {
        EntryRecord {
            id,
            conversation_id: "root".to_owned(),
            kind: kind.to_owned(),
            head: None,
            data,
            model,
            created_at: 0,
        }
    }

    fn plan_view(status: BotPlanStatus, revision: i64, plan_id: &str) -> BotPlanView {
        BotPlanView {
            plan_id: plan_id.to_owned(),
            bot_id: "bot:a".to_owned(),
            status,
            title: "Organize the calendar".to_owned(),
            why: "Make time for the work".to_owned(),
            steps: vec![BotPlanStepView { text: "Create the events".to_owned(), status: BotPlanStepStatus::Pending }],
            items: vec![BotPlanItemView {
                id: "i1".to_owned(),
                line: "Calendar · create events (up to 5)".to_owned(),
                details: vec!["Create event".to_owned()],
                used: Some(0),
                max: Some(5),
                file_scope: None,
            }],
            expires_at: None,
            revision,
            from: None,
        }
    }

    type ScriptedRun = Arc<dyn Fn(CancelSignal) -> LiveBoxFuture<Result<AgentToolResult, ToolFailure>> + Send + Sync>;

    /// A tool whose body is a closure and which counts its executions.
    struct ScriptedTool {
        name: String,
        parameters: aiden_json::Value,
        runs: Arc<AtomicUsize>,
        run: ScriptedRun,
    }

    #[async_trait::async_trait]
    impl AgentTool for ScriptedTool {
        fn name(&self) -> &str {
            &self.name
        }
        fn description(&self) -> &str {
            &self.name
        }
        fn parameters(&self) -> &aiden_json::Value {
            &self.parameters
        }
        async fn execute(
            &self,
            _tool_call_id: &str,
            _arguments: aiden_json::Object,
            signal: CancelSignal,
            _updates: ToolUpdates,
        ) -> Result<AgentToolResult, ToolFailure> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            (self.run)(signal).await
        }
    }

    fn counted_tool(
        name: &str,
        replay: BotToolReplay,
        runs: &Arc<AtomicUsize>,
        run: impl Fn(CancelSignal) -> LiveBoxFuture<Result<AgentToolResult, ToolFailure>> + Send + Sync + 'static,
    ) -> BotToolCandidate {
        let tool = ScriptedTool {
            name: name.to_owned(),
            parameters: serde_json::from_value(json!({ "type": "object" })).unwrap(),
            runs: Arc::clone(runs),
            run: Arc::new(run),
        };
        BotToolCandidate::new(Arc::new(tool), Some(replay))
    }

    fn scripted_tool(
        name: &str,
        replay: BotToolReplay,
        run: impl Fn(CancelSignal) -> LiveBoxFuture<Result<AgentToolResult, ToolFailure>> + Send + Sync + 'static,
    ) -> BotToolCandidate {
        counted_tool(name, replay, &Arc::default(), run)
    }

    #[derive(Clone, Default)]
    struct Recorder {
        inner: Arc<Mutex<RecorderState>>,
    }

    #[derive(Default)]
    struct RecorderState {
        events: Vec<SessionBotLiveEvent>,
        view: Option<BotLiveSnapshot>,
        gaps: usize,
    }

    impl Recorder {
        fn new() -> Self {
            Self::default()
        }

        fn sink(&self) -> Arc<dyn SessionBotLiveSink> {
            let inner = Arc::clone(&self.inner);
            Arc::new(move |event: SessionBotLiveEvent| {
                let mut s = inner.lock().unwrap();
                s.events.push(event.clone());
                if let Some(ref current) = s.view {
                    match apply_bot_live_event(current, &event) {
                        Some(next) => s.view = Some(next),
                        None => s.gaps += 1,
                    }
                }
                Ok(())
            })
        }

        fn start(&self, snapshot: BotLiveSnapshot) {
            self.inner.lock().unwrap().view = Some(snapshot);
        }

        fn view(&self) -> Option<BotLiveSnapshot> {
            self.inner.lock().unwrap().view.clone()
        }

        fn events(&self) -> Vec<SessionBotLiveEvent> {
            self.inner.lock().unwrap().events.clone()
        }

        fn gaps(&self) -> usize {
            self.inner.lock().unwrap().gaps
        }
    }

    fn visible_text(snapshot: Option<&BotLiveSnapshot>) -> Vec<String> {
        let Some(snap) = snapshot else {
            return Vec::new();
        };
        snap.entries
            .iter()
            .map(|entry| match entry.as_ref() {
                LiveTranscriptEntry::User { text, .. } => format!("user:{text}"),
                LiveTranscriptEntry::Assistant { text, .. } => format!("assistant:{text}"),
                LiveTranscriptEntry::Routine { label, .. } => format!("routine:{label}"),
                LiveTranscriptEntry::HandoffResult { .. } => "handoff_result".to_owned(),
                LiveTranscriptEntry::QuestionAnswer { .. } => "question_answer".to_owned(),
                LiveTranscriptEntry::FailedTurn { .. } => "failed_turn".to_owned(),
                LiveTranscriptEntry::ToolResult { .. } => "tool_result".to_owned(),
                LiveTranscriptEntry::ConnectCard { .. } => "connect_card".to_owned(),
                _ => "other".to_owned(),
            })
            .collect()
    }

    fn observed_phases(events: &[SessionBotLiveEvent]) -> Vec<Option<BotActivityPhase>> {
        let mut phases = Vec::new();
        for ev in events {
            let activity = match &ev.body {
                SessionBotLiveEventBody::Activity { activity } => activity.as_ref(),
                SessionBotLiveEventBody::Snapshot { snapshot } => snapshot.activity.as_ref(),
                _ => continue,
            };
            let phase = activity.map(|a| a.phase);
            if phases.last().copied() != Some(phase) {
                phases.push(phase);
            }
        }
        phases
    }

    fn observed_turns(events: &[SessionBotLiveEvent]) -> Vec<(i64, BotActivityPhase)> {
        let mut seen: Vec<(i64, BotActivityPhase)> = Vec::new();
        for ev in events {
            let activity = match &ev.body {
                SessionBotLiveEventBody::Activity { activity } => activity.as_ref(),
                SessionBotLiveEventBody::Snapshot { snapshot } => snapshot.activity.as_ref(),
                _ => None,
            };
            let Some(act) = activity else {
                continue;
            };
            if seen.last().copied() != Some((act.started_at, act.phase)) {
                seen.push((act.started_at, act.phase));
            }
        }
        seen
    }

    fn in_order(phases: &[Option<BotActivityPhase>], allowed: &[BotActivityPhase]) -> bool {
        let mut at = 0usize;
        for p in phases {
            let Some(phase) = p else {
                continue;
            };
            let Some(rel) = allowed[at..].iter().position(|a| a == phase) else {
                return false;
            };
            at += rel;
        }
        true
    }

    async fn wait_for<F>(mut pred: F, what: &str)
    where
        F: FnMut() -> bool,
    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !pred() {
            if tokio::time::Instant::now() > deadline {
                panic!("timed out waiting for {what}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_for_async<F, Fut>(mut pred: F, what: &str)
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = bool>,
    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !pred().await {
            if tokio::time::Instant::now() > deadline {
                panic!("timed out waiting for {what}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn faux_error_msg(error_message: &str) -> AssistantMessage {
        let mut msg = faux_assistant(vec![]);
        msg.stop_reason = StopReason::Error;
        msg.error_message = Some(error_message.to_owned());
        msg
    }

    type StepHandler =
        Box<dyn FnOnce(DurableModelRequest, BotSignal) -> LiveBoxFuture<Result<AssistantMessage, String>> + Send>;

    /// Answers after `ms`, long enough for the run's first state to reach a watcher.
    fn streamed_after(ms: u64, text: &'static str) -> StepHandler {
        Box::new(move |_, _| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                Ok(faux_text(text))
            })
        })
    }

    struct ScriptedModels {
        steps: Mutex<VecDeque<StepHandler>>,
        calls: AtomicUsize,
    }

    impl ScriptedModels {
        fn new(steps: Vec<StepHandler>) -> Arc<Self> {
            Arc::new(Self { steps: Mutex::new(steps.into()), calls: AtomicUsize::new(0) })
        }

        fn messages(msgs: Vec<AssistantMessage>) -> Arc<Self> {
            Self::new(
                msgs.into_iter()
                    .map(|m| -> StepHandler { Box::new(move |_, _| Box::pin(async move { Ok(m) })) })
                    .collect(),
            )
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl DurableModelProvider for ScriptedModels {
        fn generate(
            &self,
            request: DurableModelRequest,
            signal: BotSignal,
        ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let step = self.steps.lock().unwrap().pop_front();
            match step {
                Some(f) => f(request, signal),
                None => Box::pin(async move { Ok(faux_text("")) }),
            }
        }
    }

    /// A controllable in-memory `LiveConversationPort` for tests that drive frames directly
    /// (streaming partial text, `pi.live` crash snapshots, `watch.closed`, `context()` counts, etc.).
    #[derive(Clone)]
    struct FakeConversation {
        id: String,
        entries: Arc<Mutex<Vec<EntryRecord>>>,
        docs: Arc<Mutex<HashMap<String, Value>>>,
        listeners: Arc<Mutex<Vec<Arc<dyn Fn(ActiveConversationView) -> LiveBoxFuture<()> + Send + Sync>>>>,
        closed_flag: Arc<AtomicBool>,
        closed_notify: Arc<tokio::sync::Notify>,
        context_reads: Arc<AtomicUsize>,
    }

    impl FakeConversation {
        fn new(id: &str, entries: Vec<EntryRecord>, docs: HashMap<String, Value>) -> Arc<Self> {
            Arc::new(Self {
                id: id.to_owned(),
                entries: Arc::new(Mutex::new(entries)),
                docs: Arc::new(Mutex::new(docs)),
                listeners: Arc::new(Mutex::new(Vec::new())),
                closed_flag: Arc::new(AtomicBool::new(false)),
                closed_notify: Arc::new(tokio::sync::Notify::new()),
                context_reads: Arc::new(AtomicUsize::new(0)),
            })
        }

        async fn emit_frame(&self, entries: Vec<EntryRecord>, docs: HashMap<String, Value>) {
            *self.entries.lock().unwrap() = entries.clone();
            *self.docs.lock().unwrap() = docs.clone();
            let view = ActiveConversationView { conversation_id: self.id.clone(), docs, entries };
            let cbs: Vec<_> = self.listeners.lock().unwrap().clone();
            for cb in cbs {
                cb(view.clone()).await;
            }
        }

        fn end_watch(&self) {
            self.closed_flag.store(true, Ordering::SeqCst);
            self.closed_notify.notify_waiters();
        }
    }

    struct FakeWatch {
        conv: Arc<FakeConversation>,
    }

    impl LiveConversationWatch for FakeWatch {
        fn value(&self) -> ActiveConversationView {
            ActiveConversationView {
                conversation_id: self.conv.id.clone(),
                docs: self.conv.docs.lock().unwrap().clone(),
                entries: self.conv.entries.lock().unwrap().clone(),
            }
        }

        fn start(
            &self,
            listener: Arc<dyn Fn(ActiveConversationView) -> LiveBoxFuture<()> + Send + Sync>,
        ) -> Result<(), String> {
            self.conv.listeners.lock().unwrap().push(listener);
            Ok(())
        }

        fn closed(&self) -> LiveBoxFuture<WatchEnd> {
            let flag = Arc::clone(&self.conv.closed_flag);
            let notify = Arc::clone(&self.conv.closed_notify);
            Box::pin(async move {
                loop {
                    let notified = notify.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if flag.load(Ordering::SeqCst) {
                        return WatchEnd::Closed;
                    }
                    notified.await;
                }
            })
        }

        fn stop(&self) -> LiveBoxFuture<WatchEnd> {
            let flag = Arc::clone(&self.conv.closed_flag);
            let notify = Arc::clone(&self.conv.closed_notify);
            Box::pin(async move {
                flag.store(true, Ordering::SeqCst);
                notify.notify_waiters();
                WatchEnd::Stopped
            })
        }
    }

    impl LiveConversationPort for FakeConversation {
        fn id(&self) -> String {
            self.id.clone()
        }

        fn watch(&self) -> LiveBoxFuture<Result<Box<dyn LiveConversationWatch>, String>> {
            let conv = Arc::new(Self {
                id: self.id.clone(),
                entries: Arc::clone(&self.entries),
                docs: Arc::clone(&self.docs),
                listeners: Arc::clone(&self.listeners),
                closed_flag: Arc::clone(&self.closed_flag),
                closed_notify: Arc::clone(&self.closed_notify),
                context_reads: Arc::clone(&self.context_reads),
            });
            Box::pin(async move { Ok(Box::new(FakeWatch { conv }) as Box<dyn LiveConversationWatch>) })
        }

        fn context(&self) -> LiveBoxFuture<Result<Vec<EntryRecord>, String>> {
            self.context_reads.fetch_add(1, Ordering::SeqCst);
            let entries = self.entries.lock().unwrap().clone();
            Box::pin(async move { Ok(entries) })
        }

        fn newest_entry_id(&self) -> LiveBoxFuture<Result<Option<u64>, String>> {
            let newest = self.entries.lock().unwrap().last().map(|e| e.id);
            Box::pin(async move { Ok(newest) })
        }
    }

    /// Real `BotSessionService` + `SessionBotLiveProjection` test harness.
    struct LiveHarness {
        _dir: TempDir,
        service: Arc<BotSessionService>,
        projection: SessionBotLiveProjection,
    }

    impl LiveHarness {
        fn new(
            models: Arc<dyn DurableModelProvider>,
            known_bots: Vec<&str>,
            build_registry: Option<Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync>>,
            hooks_mut: impl FnOnce(&mut BotSessionServiceHooks),
            proj_mut: impl FnOnce(&mut SessionLiveProjectionDeps, Arc<BotSessionService>),
        ) -> Self {
            Self::at(tempfile::tempdir().unwrap(), models, known_bots, build_registry, hooks_mut, proj_mut)
        }

        /// Over an existing profile, such as one a killed process left.
        fn at(
            dir: TempDir,
            models: Arc<dyn DurableModelProvider>,
            known_bots: Vec<&str>,
            build_registry: Option<Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync>>,
            hooks_mut: impl FnOnce(&mut BotSessionServiceHooks),
            proj_mut: impl FnOnce(&mut SessionLiveProjectionDeps, Arc<BotSessionService>),
        ) -> Self {
            let bots: HashSet<String> = known_bots.into_iter().map(str::to_owned).collect();
            let proj_slot: Arc<Mutex<Option<SessionBotLiveProjection>>> = Arc::new(Mutex::new(None));
            let proj_slot_hook = Arc::clone(&proj_slot);
            let mut hooks = BotSessionServiceHooks {
                on_state_change: Some(Arc::new(move |bot_id, state| {
                    if let Some(proj) = proj_slot_hook.lock().unwrap().as_ref() {
                        proj.notify_state(bot_id, BotLiveSessionState::from(state.clone()));
                    }
                })),
                ..Default::default()
            };
            hooks_mut(&mut hooks);
            let service = Arc::new(
                create_bot_session_service_with_hooks(
                    BotSessionServiceOptions {
                        profile_dir: dir.path().to_path_buf(),
                        config_dir: None,
                        service_dir: None,
                        models: Arc::new(move |_| Arc::clone(&models)),
                        build_registry,
                        resolve_model: Arc::new(|_| Box::pin(async { Ok(Some(faux_model())) })),
                        known_bot_ids: Some(Arc::new(move || {
                            let bots = bots.clone();
                            Box::pin(async move { Ok(bots) })
                        })),
                        after_paused: Vec::new(),
                        delete_effects: Vec::new(),
                        on_pause_error: None,
                        on_deleted: None,
                        now: None,
                    },
                    hooks,
                )
                .unwrap(),
            );
            let svc_conv = Arc::clone(&service);
            let svc_state = Arc::clone(&service);
            let svc_quiet = Arc::clone(&service);
            let mut deps = SessionLiveProjectionDeps {
                conversation: Arc::new(move |bot_id| {
                    let svc = Arc::clone(&svc_conv);
                    Box::pin(async move {
                        let conv = svc.conversation(&bot_id).await?;
                        Ok(Arc::new(conv) as Arc<dyn LiveConversationPort>)
                    })
                }),
                state: Arc::new(move |bot_id| {
                    let svc = Arc::clone(&svc_state);
                    Box::pin(async move { svc.state(&bot_id).await.map(BotLiveSessionState::from) })
                }),
                question: None,
                handoff: None,
                access_request: None,
                plan: None,
                quiet_inputs: Arc::new(move |bot_id, ids| {
                    let svc = Arc::clone(&svc_quiet);
                    Box::pin(async move { svc.quiet_submissions(&bot_id, &ids).await.map_err(|e| e.message) })
                }),
                approval_pending: None,
                issue_pending: None,
                now: None,
                run_starts: None,
                connect_card_status: None,
                schedule: None,
                max_pending: None,
                classify_retry_ms: None,
                new_epoch: None,
                on_run_settled: None,
                on_error: None,
            };
            proj_mut(&mut deps, Arc::clone(&service));
            let projection = create_session_live_projection(deps);
            *proj_slot.lock().unwrap() = Some(projection.clone());
            Self { _dir: dir, service, projection }
        }

        async fn close(self) {
            self.projection.close(None).await;
            let _ = self.service.shutdown().await;
        }
    }

    // ---------------------------------------------------------------------
    // Group A: Pure transcript projection, activity, classifier & intents
    // ---------------------------------------------------------------------

    /// ts: files the Bot wrote in its folder and images it shared become chips; failed or elsewhere writes do not
    #[test]
    fn files_the_bot_wrote_in_its_folder_and_images_it_shared_become_chips_failed_or_elsewhere_writes_do_not() {
        let call = |id: &str, name: &str, args: Value| json!({ "type": "toolCall", "id": id, "name": name, "arguments": args });
        let result = |id: u64, tool_call_id: &str, tool_name: &str, details: Value, is_error: bool| {
            entry(
                id,
                TOOL_RESULT_ENTRY_KIND,
                None,
                vec![json!({
                    "role": "toolResult",
                    "toolCallId": tool_call_id,
                    "toolName": tool_name,
                    "isError": is_error,
                    "details": details,
                    "content": [],
                    "timestamp": 5
                })],
            )
        };
        let entries = project_bot_transcript_full(
            &[
                entry(
                    1,
                    USER_ENTRY_KIND,
                    None,
                    vec![
                        json!({ "role": "user", "content": [{ "type": "text", "text": "Write my list" }], "timestamp": 1 }),
                    ],
                ),
                entry(
                    2,
                    ASSISTANT_ENTRY_KIND,
                    None,
                    vec![json!({
                        "role": "assistant",
                        "stopReason": "toolUse",
                        "timestamp": 2,
                        "content": [
                            call("c1", "write_file", json!({ "path": "lists/groceries.md", "content": "eggs" })),
                            call("c2", "edit_file", json!({ "path": "notes.md", "old": "a", "new": "b" })),
                            call("c3", "write_file", json!({ "path": "Desktop/x.md", "content": "x", "location": "full-mac" })),
                            call("c4", "write_file", json!({ "path": "broken.md", "content": "x" })),
                        ]
                    })],
                ),
                result(
                    3,
                    "c1",
                    "write_file",
                    json!({ "producedFile": { "relativePath": "lists/groceries.md", "operation": "written", "bytes": 4 } }),
                    false,
                ),
                result(
                    4,
                    "c2",
                    "edit_file",
                    json!({ "producedFile": { "relativePath": "notes.md", "operation": "edited", "bytes": 9 } }),
                    false,
                ),
                result(
                    5,
                    "c3",
                    "write_file",
                    json!({ "producedFile": { "relativePath": "Desktop/x.md", "operation": "written", "bytes": 1 } }),
                    false,
                ),
                result(
                    6,
                    "c4",
                    "write_file",
                    json!({ "producedFile": { "relativePath": "broken.md", "operation": "written", "bytes": 1 } }),
                    true,
                ),
                entry(
                    7,
                    BOT_SHARED_IMAGE_ENTRY_KIND,
                    Some(
                        json!({ "id": "img-1", "name": "chart.png", "mimeType": "image/png", "size": 3, "data": "AAAA" }),
                    ),
                    vec![],
                ),
            ],
            None,
        );
        let chips: Vec<_> = entries
            .into_iter()
            .filter(|e| matches!(e, LiveTranscriptEntry::File { .. } | LiveTranscriptEntry::SharedImage { .. }))
            .collect();
        assert_eq!(
            chips,
            vec![
                LiveTranscriptEntry::File {
                    id: "3:file".to_owned(),
                    path: "lists/groceries.md".to_owned(),
                    operation: "written".to_owned(),
                    at: Some(5)
                },
                LiveTranscriptEntry::File {
                    id: "4:file".to_owned(),
                    path: "notes.md".to_owned(),
                    operation: "edited".to_owned(),
                    at: Some(5)
                },
                LiveTranscriptEntry::SharedImage {
                    id: "7".to_owned(),
                    name: "chart.png".to_owned(),
                    mime_type: "image/png".to_owned(),
                    size: 3,
                    data: "AAAA".to_owned()
                },
            ]
        );
    }

    /// ts: tool calls carry a kind, a past-tense label and a short safe detail; results say ok, failed or blocked
    #[test]
    fn tool_calls_carry_a_kind_a_past_tense_label_and_a_short_safe_detail_results_say_ok_failed_or_blocked() {
        let result = |id: u64, tool_call_id: &str, tool_name: &str, timestamp: i64, code: Option<&str>| {
            let diags = code.map(|c| vec![json!({ "severity": "error", "code": c, "message": c })]).unwrap_or_default();
            entry(
                id,
                TOOL_RESULT_ENTRY_KIND,
                Some(json!({ "diagnostics": diags })),
                vec![json!({
                    "role": "toolResult",
                    "toolCallId": tool_call_id,
                    "toolName": tool_name,
                    "isError": code.is_some(),
                    "content": [],
                    "timestamp": timestamp
                })],
            )
        };
        let entries = project_bot_transcript_full(
            &[
                entry(
                    1,
                    USER_ENTRY_KIND,
                    None,
                    vec![
                        json!({ "role": "user", "content": [{ "type": "text", "text": "Plan dinners" }], "timestamp": 900 }),
                    ],
                ),
                entry(
                    2,
                    ASSISTANT_ENTRY_KIND,
                    None,
                    vec![json!({
                        "role": "assistant",
                        "stopReason": "toolUse",
                        "timestamp": 1_000,
                        "content": [
                            { "type": "toolCall", "id": "c1", "name": "read_file", "arguments": { "path": "/Users/sam/lists/grocery-list.md" } },
                            { "type": "toolCall", "id": "c2", "name": "run_command", "arguments": { "command": "cat /Users/sam/.ssh/id_rsa" } },
                            { "type": "toolCall", "id": "c3", "name": "web_search", "arguments": { "query": "lisbon trains" } },
                            { "type": "toolCall", "id": "c4", "name": "web_search", "arguments": { "query": "slow thing" } },
                            { "type": "toolCall", "id": "c5", "name": "read_file", "arguments": { "path": "restart.md" } },
                        ]
                    })],
                ),
                result(3, "c1", "read_file", 1_400, None),
                result(4, "c2", "run_command", 1_050, Some("blocked")),
                result(5, "c3", "web_search", 2_000, Some("tool_error")),
                result(6, "c4", "web_search", 2_500, Some("aborted")),
                result(7, "c5", "read_file", 2_600, Some("interrupted")),
            ],
            None,
        );
        let LiveTranscriptEntry::Assistant { tool_calls, .. } =
            entries.iter().find(|e| matches!(e, LiveTranscriptEntry::Assistant { .. })).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(
            tool_calls[0],
            BotTranscriptToolCall {
                id: "c1".to_owned(),
                name: "read_file".to_owned(),
                kind: BotToolPhase::Reading,
                label: "Read 1 file".to_owned(),
                detail: Some("grocery-list.md".to_owned()),
                app: None,
            }
        );
        assert_eq!(
            tool_calls[1],
            BotTranscriptToolCall {
                id: "c2".to_owned(),
                name: "run_command".to_owned(),
                kind: BotToolPhase::Command,
                label: "Ran a command".to_owned(),
                detail: None,
                app: None,
            }
        );
        assert_eq!(
            tool_calls[2],
            BotTranscriptToolCall {
                id: "c3".to_owned(),
                name: "web_search".to_owned(),
                kind: BotToolPhase::Searching,
                label: "Searched the web".to_owned(),
                detail: Some("lisbon trains".to_owned()),
                app: None,
            }
        );
        let results: Vec<_> = entries
            .iter()
            .filter_map(|e| match e {
                LiveTranscriptEntry::ToolResult { tool_call_id, status, duration_ms, at, .. } => {
                    Some((tool_call_id.as_str(), *status, *duration_ms, *at))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            results,
            vec![
                ("c1", BotToolResultStatus::Ok, Some(400), Some(1_400)),
                ("c2", BotToolResultStatus::Blocked, Some(50), Some(1_050)),
                ("c3", BotToolResultStatus::Failed, Some(1_000), Some(2_000)),
                ("c4", BotToolResultStatus::Stopped, Some(1_500), Some(2_500)),
                ("c5", BotToolResultStatus::Stopped, Some(1_600), Some(2_600)),
            ]
        );
    }

    /// ts: memory saves show one quiet line each: in-turn saves that changed something and reviews that added
    #[test]
    fn memory_saves_show_one_quiet_line_each_in_turn_saves_that_changed_something_and_reviews_that_added() {
        let result = |id: u64, tool_call_id: &str, details: Value, is_error: bool| {
            entry(
                id,
                TOOL_RESULT_ENTRY_KIND,
                None,
                vec![json!({
                    "role": "toolResult",
                    "toolCallId": tool_call_id,
                    "toolName": "bot_memory",
                    "isError": is_error,
                    "details": details,
                    "content": [],
                    "timestamp": 5
                })],
            )
        };
        let entries = project_bot_transcript_full(
            &[
                entry(
                    1,
                    USER_ENTRY_KIND,
                    None,
                    vec![
                        json!({ "role": "user", "content": [{ "type": "text", "text": "I have a dog" }], "timestamp": 1 }),
                    ],
                ),
                entry(
                    2,
                    ASSISTANT_ENTRY_KIND,
                    None,
                    vec![json!({
                        "role": "assistant",
                        "stopReason": "toolUse",
                        "timestamp": 2,
                        "content": [
                            {
                                "type": "toolCall",
                                "id": "m1",
                                "name": "bot_memory",
                                "arguments": {
                                    "operations": [
                                        { "action": "add", "target": "user", "content": "  Has a dog named Rex.  " },
                                        { "action": "remove", "target": "user", "match": "Has no pets." },
                                        { "action": "replace", "target": "memory", "match": "Walks at noon", "content": "Walks the dog at 7 AM." }
                                    ]
                                }
                            },
                            { "type": "toolCall", "id": "m4", "name": "bot_memory", "arguments": { "operations": [{ "action": "add", "target": "memory", "content": "x".repeat(600) }] } },
                            { "type": "toolCall", "id": "m5", "name": "bot_memory", "arguments": { "operations": [{ "action": "remove", "target": "user", "match": "Rex" }] } },
                        ]
                    })],
                ),
                result(3, "m1", json!({ "changed": 1, "targets": ["user"] }), false),
                result(10, "m4", json!({ "changed": 1, "targets": ["memory"] }), false),
                result(11, "m5", json!({ "changed": 1, "targets": ["user"] }), false),
                result(4, "m2", json!({ "changed": 0, "targets": [] }), false),
                result(5, "m3", json!({ "changed": 0, "targets": [] }), true),
                entry(
                    6,
                    "aiden.memory-review",
                    Some(json!({ "source": "review", "added": 2, "targets": ["user", "memory"] })),
                    vec![],
                ),
                entry(7, "aiden.memory-review", Some(json!({ "source": "review", "added": 0, "targets": [] })), vec![]),
                entry(
                    8,
                    "aiden.memory-review",
                    Some(json!({ "source": "review", "added": 0, "targets": [], "failed": true })),
                    vec![],
                ),
                entry(
                    9,
                    "aiden.memory-review",
                    Some(json!({ "source": "compaction", "added": 1, "targets": ["memory"] })),
                    vec![],
                ),
            ],
            None,
        );
        let mem: Vec<_> =
            entries.into_iter().filter(|e| matches!(e, LiveTranscriptEntry::MemoryUpdate { .. })).collect();
        assert_eq!(
            mem,
            vec![
                LiveTranscriptEntry::MemoryUpdate {
                    id: "3:memory".to_owned(),
                    targets: vec!["user".to_owned()],
                    source: "turn".to_owned(),
                    text: Some("Has a dog named Rex.\nWalks the dog at 7 AM.".to_owned()),
                    at: Some(5),
                },
                LiveTranscriptEntry::MemoryUpdate {
                    id: "10:memory".to_owned(),
                    targets: vec!["memory".to_owned()],
                    source: "turn".to_owned(),
                    text: Some("x".repeat(500)),
                    at: Some(5),
                },
                LiveTranscriptEntry::MemoryUpdate {
                    id: "11:memory".to_owned(),
                    targets: vec!["user".to_owned()],
                    source: "turn".to_owned(),
                    text: None,
                    at: Some(5),
                },
                LiveTranscriptEntry::MemoryUpdate {
                    id: "6".to_owned(),
                    targets: vec!["user".to_owned(), "memory".to_owned()],
                    source: "review".to_owned(),
                    text: None,
                    at: None,
                },
                LiveTranscriptEntry::MemoryUpdate {
                    id: "9".to_owned(),
                    targets: vec!["memory".to_owned()],
                    source: "compaction".to_owned(),
                    text: None,
                    at: None,
                },
            ]
        );
    }

    /// ts: a routine proposal is one card that shows its newest decision
    #[test]
    fn a_routine_proposal_is_one_card_that_shows_its_newest_decision() {
        let proposal = |id: u64, pid: &str, name: &str| {
            entry(
                id,
                "aiden.routine-proposal",
                Some(json!({
                    "proposalId": pid,
                    "name": name,
                    "prompt": "Plan this week's meals.",
                    "schedule": { "kind": "weekly", "time": "09:00", "days": [0] },
                    "timezone": "Asia/Kolkata",
                    "label": "Every Sunday at 9:00 AM"
                })),
                vec![],
            )
        };
        let entries = project_bot_transcript_full(
            &[
                proposal(1, "p-1", "Weekly meal plan"),
                proposal(2, "p-2", "Daily check-in"),
                entry(
                    3,
                    "aiden.routine-proposal-status",
                    Some(json!({ "proposalId": "p-1", "status": "dismissed" })),
                    vec![],
                ),
                entry(
                    4,
                    "aiden.routine-proposal-status",
                    Some(json!({ "proposalId": "p-1", "status": "accepted", "routineId": "task-9" })),
                    vec![],
                ),
                entry(
                    5,
                    "aiden.routine-proposal-status",
                    Some(json!({ "proposalId": "unknown", "status": "accepted" })),
                    vec![],
                ),
            ],
            None,
        );
        let mapped: Vec<_> = entries
            .iter()
            .map(|e| match e {
                LiveTranscriptEntry::RoutineProposal { id, proposal, status, routine_id, .. } => {
                    (id.as_str(), proposal.name.as_str(), *status, routine_id.as_deref())
                }
                _ => panic!("unexpected entry {e:?}"),
            })
            .collect();
        assert_eq!(
            mapped,
            vec![
                ("1", "Weekly meal plan", BotRoutineProposalStatus::Accepted, Some("task-9")),
                ("2", "Daily check-in", BotRoutineProposalStatus::Pending, None),
            ]
        );
    }

    /// ts: a settings change from chat is one row that shows its newest answer; a malformed one never shows
    #[test]
    fn a_settings_change_from_chat_is_one_row_that_shows_its_newest_answer_a_malformed_one_never_shows() {
        let entries = project_bot_transcript_full(
            &[
                entry(
                    1,
                    "aiden.bot-settings-change",
                    Some(
                        json!({ "changeId": "c-1", "mode": "applied", "fields": ["name"], "lines": ["Name: Chief → Planner"] }),
                    ),
                    vec![],
                ),
                entry(
                    2,
                    "aiden.bot-settings-change",
                    Some(
                        json!({ "changeId": "c-2", "mode": "held", "fields": ["instructions"], "lines": ["Instructions"], "instructions": "Be terse." }),
                    ),
                    vec![],
                ),
                entry(
                    3,
                    "aiden.bot-settings-change",
                    Some(json!({ "changeId": "c-3", "mode": "held", "fields": ["access"], "lines": [] })),
                    vec![],
                ),
                entry(
                    4,
                    "aiden.bot-settings-change-status",
                    Some(json!({ "changeId": "c-1", "status": "restored" })),
                    vec![],
                ),
                entry(
                    5,
                    "aiden.bot-settings-change-status",
                    Some(json!({ "changeId": "c-2", "status": "bogus" })),
                    vec![],
                ),
            ],
            None,
        );
        let mapped: Vec<_> = entries
            .iter()
            .map(|e| match e {
                LiveTranscriptEntry::SettingsChange { id, change, status, .. } => (id.as_str(), change.mode, *status),
                _ => panic!("unexpected entry {e:?}"),
            })
            .collect();
        assert_eq!(
            mapped,
            vec![
                ("1", BotSettingsChangeMode::Applied, BotSettingsChangeCardStatus::Restored),
                ("2", BotSettingsChangeMode::Held, BotSettingsChangeCardStatus::Pending),
            ]
        );
    }

    /// ts: a host-raised issue is one card that settles by its newest status
    #[test]
    fn a_host_raised_issue_is_one_card_that_settles_by_its_newest_status() {
        let issue = |id: &str, dedupe: &str, routine: &str, title: &str| {
            json!({
                "id": id,
                "botId": "bot:a",
                "kind": "routine_failed",
                "dedupeKey": dedupe,
                "title": title,
                "body": "The model was unavailable.",
                "routineId": routine,
                "actions": [{ "kind": "resume_routine", "routineId": routine }],
                "createdAt": 1_000
            })
        };
        let entries = project_bot_transcript_full(
            &[
                entry(
                    1,
                    "aiden.bot-issue",
                    Some(issue("i-1", "routine:r1:failed", "r1", "Couldn’t finish the morning briefing")),
                    vec![],
                ),
                entry(
                    2,
                    "aiden.bot-issue-status",
                    Some(json!({ "issueId": "i-1", "resolution": "superseded", "resolvedAt": 2_000 })),
                    vec![],
                ),
                entry(
                    3,
                    "aiden.bot-issue-status",
                    Some(json!({ "issueId": "i-1", "resolution": "fixed", "resolvedAt": 3_000 })),
                    vec![],
                ),
                entry(
                    4,
                    "aiden.bot-issue",
                    Some(issue("i-2", "routine:r2:failed", "r2", "Couldn’t finish the morning briefing")),
                    vec![],
                ),
                entry(5, "aiden.bot-issue", Some(issue("i-3", "routine:r3:failed", "r3", &"x".repeat(81))), vec![]),
            ],
            None,
        );
        let mapped: Vec<_> = entries
            .iter()
            .map(|e| match e {
                LiveTranscriptEntry::Issue { id, issue, status, at } => (id.as_str(), issue.id.as_str(), *status, *at),
                _ => panic!("unexpected entry {e:?}"),
            })
            .collect();
        assert_eq!(
            mapped,
            vec![
                ("1", "i-1", BotIssueCardStatus::Fixed, Some(1_000)),
                ("4", "i-2", BotIssueCardStatus::Open, Some(1_000)),
            ]
        );
    }

    /// ts: only a settled hand-off becomes the person's line; a stopped or refused one stays a tool result
    #[test]
    fn only_a_settled_hand_off_becomes_the_person_s_line_a_stopped_or_refused_one_stays_a_tool_result() {
        let call = |id: &str, name: &str| json!({ "type": "toolCall", "id": id, "name": name, "arguments": { "action": "Pay the invoice" } });
        let result = |id: u64, tool_call_id: &str, tool_name: &str, is_error: bool, details: Value| {
            let diags = if is_error {
                vec![json!({ "severity": "error", "code": "aborted", "message": "stopped" })]
            } else {
                vec![]
            };
            entry(
                id,
                TOOL_RESULT_ENTRY_KIND,
                Some(json!({ "diagnostics": diags })),
                vec![json!({
                    "role": "toolResult",
                    "toolCallId": tool_call_id,
                    "toolName": tool_name,
                    "isError": is_error,
                    "details": details,
                    "content": [{ "type": "text", "text": "…" }],
                    "timestamp": 2_000 + id as i64
                })],
            )
        };
        let entries = project_bot_transcript_full(
            &[
                entry(
                    1,
                    USER_ENTRY_KIND,
                    None,
                    vec![
                        json!({ "role": "user", "content": [{ "type": "text", "text": "Pay it" }], "timestamp": 900 }),
                    ],
                ),
                entry(
                    2,
                    ASSISTANT_ENTRY_KIND,
                    None,
                    vec![json!({
                        "role": "assistant",
                        "stopReason": "toolUse",
                        "timestamp": 1_000,
                        "content": [call("h1", BOT_HANDOFF_TOOL_NAME), call("h2", BOT_HANDOFF_TOOL_NAME), call("h3", BOT_HANDOFF_TOOL_NAME), call("h4", BOT_SIGN_IN_TOOL_NAME)]
                    })],
                ),
                result(
                    3,
                    "h1",
                    BOT_HANDOFF_TOOL_NAME,
                    false,
                    json!({ "kind": "action", "outcome": "skipped", "action": "Pay the invoice" }),
                ),
                result(
                    4,
                    "h2",
                    BOT_HANDOFF_TOOL_NAME,
                    true,
                    json!({ "kind": "action", "outcome": "done", "action": "Pay the invoice" }),
                ),
                result(5, "h3", BOT_HANDOFF_TOOL_NAME, false, json!({ "answerText": "not a hand-off" })),
                result(
                    6,
                    "h4",
                    BOT_SIGN_IN_TOOL_NAME,
                    false,
                    json!({ "kind": "sign_in", "outcome": "done", "action": "Sign in to github.com", "origin": "https://github.com" }),
                ),
            ],
            None,
        );
        let lines: Vec<String> = entries
            .iter()
            .filter_map(|e| match e {
                LiveTranscriptEntry::HandoffResult { id, outcome, .. } => Some(format!("{id} {}", outcome.as_str())),
                LiveTranscriptEntry::ToolResult { tool_call_id, status, .. } => {
                    let s = match status {
                        BotToolResultStatus::Ok => "ok",
                        BotToolResultStatus::Failed => "failed",
                        BotToolResultStatus::Blocked => "blocked",
                        BotToolResultStatus::Stopped => "stopped",
                    };
                    Some(format!("tool {tool_call_id} {s}"))
                }
                _ => None,
            })
            .collect();
        assert_eq!(lines, vec!["handoff:h1 skipped", "tool h2 stopped", "tool h3 ok", "handoff:h4 done"]);
        let sign_in = entries.iter().find(|e| e.id() == "handoff:h4");
        assert!(
            matches!(sign_in, Some(LiveTranscriptEntry::HandoffResult { origin: Some(o), .. }) if o == "https://github.com")
        );
        let rows: Vec<String> = bot_transcript_rows_summary(&entries, None, false, true)
            .into_iter()
            .filter_map(|r| match r {
                BotTranscriptRow::HandoffResult { text } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(rows, vec!["You skipped this: Pay the invoice", "You signed in to github.com"]);
        assert_eq!(
            bot_transcript_preview(&entries),
            Some(BotTranscriptPreview { text: "You signed in to github.com".to_owned(), at: Some(2_006) })
        );
    }

    /// ts: a rule hand-off's answer reads right after the call it stopped; the last answer for a call wins and malformed ones never show
    #[test]
    fn a_rule_hand_off_s_answer_reads_right_after_the_call_it_stopped_the_last_answer_for_a_call_wins_and_malformed_ones_never_show()
     {
        let rule = json!({ "id": "default.purchase", "label": "Make a purchase or booking" });
        let call = |id: &str| json!({ "type": "toolCall", "id": id, "name": "computer_use", "arguments": { "action": "click", "element": 3 } });
        let blocked = |id: u64, tool_call_id: &str| {
            entry(
                id,
                TOOL_RESULT_ENTRY_KIND,
                Some(json!({ "diagnostics": [{ "severity": "error", "code": "blocked", "message": "blocked" }] })),
                vec![json!({
                    "role": "toolResult",
                    "toolCallId": tool_call_id,
                    "toolName": "computer_use",
                    "isError": true,
                    "content": [{ "type": "text", "text": "Tool call blocked: The person did this themselves." }],
                    "timestamp": 2_000 + id as i64
                })],
            )
        };
        let answer = |id: u64, data: Value| entry(id, BOT_HANDOFF_RESULT_ENTRY_KIND, Some(data), vec![]);
        let entries = project_bot_transcript_full(
            &[
                entry(
                    1,
                    USER_ENTRY_KIND,
                    None,
                    vec![
                        json!({ "role": "user", "content": [{ "type": "text", "text": "Order it" }], "timestamp": 900 }),
                    ],
                ),
                entry(
                    2,
                    ASSISTANT_ENTRY_KIND,
                    None,
                    vec![
                        json!({ "role": "assistant", "stopReason": "toolUse", "timestamp": 1_000, "content": [call("r1"), call("r2")] }),
                    ],
                ),
                answer(
                    3,
                    json!({ "kind": "action", "outcome": "skipped", "action": "Make a purchase or booking", "toolCallId": "r1", "rule": rule }),
                ),
                answer(
                    4,
                    json!({ "kind": "action", "outcome": "done", "action": "Make a purchase or booking", "note": "Booked for two", "toolCallId": "r1", "rule": rule }),
                ),
                blocked(5, "r1"),
                answer(
                    6,
                    json!({ "kind": "action", "outcome": "done", "action": "Make a purchase or booking", "toolCallId": "r2" }),
                ),
                answer(
                    7,
                    json!({ "kind": "action", "outcome": "done", "action": "x".repeat(161), "toolCallId": "r2", "rule": rule }),
                ),
                answer(
                    8,
                    json!({ "kind": "action", "outcome": "done", "action": "Make a purchase or booking", "toolCallId": "r9", "rule": rule }),
                ),
                blocked(9, "r2"),
            ],
            None,
        );
        let lines: Vec<String> = entries
            .iter()
            .filter_map(|e| match e {
                LiveTranscriptEntry::HandoffResult { id, outcome, .. } => Some(format!("{id} {}", outcome.as_str())),
                LiveTranscriptEntry::ToolResult { tool_call_id, status: BotToolResultStatus::Blocked, .. } => {
                    Some(format!("tool {tool_call_id} blocked"))
                }
                _ => None,
            })
            .collect();
        assert_eq!(lines, vec!["tool r1 blocked", "handoff:r1 done", "handoff:r9 done", "tool r2 blocked"]);
        let r1 = entries.iter().find(|e| e.id() == "handoff:r1");
        assert!(matches!(
            r1,
            Some(LiveTranscriptEntry::HandoffResult { kind: BotHandoffKind::Action, note: Some(n), at: Some(2_005), .. })
                if n == "Booked for two"
        ));
        let rows: Vec<String> = bot_transcript_rows_summary(&entries, None, false, true)
            .into_iter()
            .filter_map(|r| match r {
                BotTranscriptRow::HandoffResult { text } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(rows, vec!["You did this: Make a purchase or booking", "You did this: Make a purchase or booking"]);
    }

    /// ts: a provider that reuses a call id in every turn still gives each hand-off answer its own row, in its own turn
    #[test]
    fn a_provider_that_reuses_a_call_id_in_every_turn_still_gives_each_hand_off_answer_its_own_row_in_its_own_turn() {
        let rule = json!({ "id": "default.purchase", "label": "Make a purchase or booking" });
        let ask = |id: u64, text: &str| {
            entry(
                id,
                USER_ENTRY_KIND,
                None,
                vec![
                    json!({ "role": "user", "content": [{ "type": "text", "text": text }], "timestamp": 1_000 * id as i64 }),
                ],
            )
        };
        let calling = |id: u64, name: &str| {
            entry(
                id,
                ASSISTANT_ENTRY_KIND,
                None,
                vec![json!({
                    "role": "assistant",
                    "stopReason": "toolUse",
                    "timestamp": 1_000 * id as i64,
                    "content": [{ "type": "toolCall", "id": "call_0", "name": name, "arguments": { "action": "Pay" } }]
                })],
            )
        };
        let settled = |id: u64, tool_name: &str, is_error: bool, details: Option<Value>| {
            let diags = if is_error {
                vec![json!({ "severity": "error", "code": "blocked", "message": "blocked" })]
            } else {
                vec![]
            };
            let mut msg = json!({
                "role": "toolResult",
                "toolCallId": "call_0",
                "toolName": tool_name,
                "isError": is_error,
                "content": [{ "type": "text", "text": "…" }],
                "timestamp": 1_000 * id as i64
            });
            if let Some(d) = details {
                msg["details"] = d;
            }
            entry(id, TOOL_RESULT_ENTRY_KIND, Some(json!({ "diagnostics": diags })), vec![msg])
        };
        let rule_answer = |id: u64, outcome: &str, note: &str| {
            entry(
                id,
                BOT_HANDOFF_RESULT_ENTRY_KIND,
                Some(
                    json!({ "kind": "action", "outcome": outcome, "action": "Make a purchase or booking", "note": note, "toolCallId": "call_0", "rule": rule }),
                ),
                vec![],
            )
        };
        let entries = project_bot_transcript_full(
            &[
                ask(1, "Pay the invoice"),
                calling(2, BOT_HANDOFF_TOOL_NAME),
                settled(
                    3,
                    BOT_HANDOFF_TOOL_NAME,
                    false,
                    Some(
                        json!({ "kind": "action", "outcome": "done", "action": "Pay the invoice", "note": "Invoice paid" }),
                    ),
                ),
                ask(4, "Pay the rent"),
                calling(5, BOT_HANDOFF_TOOL_NAME),
                settled(
                    6,
                    BOT_HANDOFF_TOOL_NAME,
                    false,
                    Some(
                        json!({ "kind": "action", "outcome": "skipped", "action": "Pay the rent", "note": "Rent later" }),
                    ),
                ),
                ask(7, "Book the table"),
                calling(8, "computer_use"),
                rule_answer(9, "done", "Table booked"),
                settled(10, "computer_use", true, None),
                ask(11, "Book the flight"),
                calling(12, "computer_use"),
                rule_answer(13, "skipped", "Flight later"),
                settled(14, "computer_use", true, None),
            ],
            None,
        );
        let handoff_rows: Vec<_> =
            entries.iter().filter(|e| matches!(e, LiveTranscriptEntry::HandoffResult { .. })).collect();
        let summaries: Vec<String> = handoff_rows
            .iter()
            .map(|e| match e {
                LiveTranscriptEntry::HandoffResult { outcome, note, .. } => {
                    format!("{} ({})", outcome.as_str(), note.as_deref().unwrap_or(""))
                }
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            summaries,
            vec!["done (Invoice paid)", "skipped (Rent later)", "done (Table booked)", "skipped (Flight later)"]
        );
        let unique_ids: HashSet<&str> = handoff_rows.iter().map(|e| e.id()).collect();
        assert_eq!(unique_ids.len(), 4);
        assert_eq!(handoff_rows[0].id(), "handoff:call_0");
        let order: Vec<&str> = entries
            .iter()
            .filter_map(|e| match e {
                LiveTranscriptEntry::User { text, .. } => Some(text.as_str()),
                LiveTranscriptEntry::HandoffResult { note, .. } => Some(note.as_deref().unwrap_or("")),
                _ => None,
            })
            .collect();
        assert_eq!(
            order,
            vec![
                "Pay the invoice",
                "Invoice paid",
                "Pay the rent",
                "Rent later",
                "Book the table",
                "Table booked",
                "Book the flight",
                "Flight later"
            ]
        );
    }

    /// ts: thinking text is never projected, in the transcript or the live activity
    #[test]
    fn thinking_text_is_never_projected_in_the_transcript_or_the_live_activity() {
        let entries = vec![
            entry(
                1,
                USER_ENTRY_KIND,
                None,
                vec![json!({ "role": "user", "content": [{ "type": "text", "text": "Hi" }], "timestamp": 1 })],
            ),
            entry(
                2,
                ASSISTANT_ENTRY_KIND,
                None,
                vec![json!({
                    "role": "assistant",
                    "stopReason": "stop",
                    "timestamp": 2,
                    "content": [
                        { "type": "thinking", "thinking": "SECRET-PLAN" },
                        { "type": "text", "text": "Done." }
                    ]
                })],
            ),
        ];
        let projected = project_bot_transcript_full(&entries, None);
        assert!(!format!("{projected:?}").contains("SECRET-PLAN"));
        let mut docs = HashMap::new();
        docs.insert(
            "pi.live".to_owned(),
            json!({
                "run": { "taskId": 1, "inputs": [1] },
                "generation": { "attempt": 1, "message": { "content": [{ "type": "thinking", "thinking": "SECRET-PLAN" }] } }
            }),
        );
        let activity = live_bot_activity(&BotLiveActivityInput {
            entries: &entries,
            docs: &docs,
            waiting: false,
            stopping: false,
            resuming: false,
            resumed_from: None,
            started_at: 5,
        });
        assert_eq!(
            activity,
            Some(BotLiveActivity { phase: BotActivityPhase::Thinking, app: None, started_at: 5, step: None })
        );
    }

    /// ts: the live phase reads stop, a waiting card, compaction, the newest running tool, and resume, in that order
    #[test]
    fn the_live_phase_reads_stop_a_waiting_card_compaction_the_newest_running_tool_and_resume_in_that_order() {
        let user = entry(1, USER_ENTRY_KIND, None, vec![json!({ "role": "user", "content": "go", "timestamp": 1 })]);
        let calling = entry(
            2,
            ASSISTANT_ENTRY_KIND,
            None,
            vec![json!({
                "role": "assistant",
                "stopReason": "toolUse",
                "timestamp": 2,
                "content": [
                    { "type": "toolCall", "id": "c1", "name": "read_file", "arguments": { "path": "lists/a.md" } },
                    { "type": "toolCall", "id": "c2", "name": "web_search", "arguments": { "query": "tofu bowls" } },
                ]
            })],
        );
        let tools = json!([
            { "callId": "c1", "name": "read_file", "status": "running" },
            { "callId": "c2", "name": "web_search", "status": "running" }
        ]);
        let entries = vec![user.clone(), calling];
        let docs_with = |mut live: Value| -> HashMap<String, Value> {
            live["run"] = json!({ "taskId": 1, "inputs": [1] });
            let mut m = HashMap::new();
            m.insert("pi.live".to_owned(), live);
            m
        };
        let empty = HashMap::new();
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &empty,
                waiting: false,
                stopping: false,
                resuming: false,
                resumed_from: None,
                started_at: 9
            }),
            None
        );
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &docs_with(json!({ "tools": tools })),
                waiting: false,
                stopping: false,
                resuming: false,
                resumed_from: None,
                started_at: 9
            }),
            Some(BotLiveActivity {
                phase: BotActivityPhase::Searching,
                app: None,
                started_at: 9,
                step: Some(BotLiveActivityStep {
                    kind: BotToolPhase::Searching,
                    label: "Searching the web".to_owned(),
                    detail: Some("tofu bowls".to_owned()),
                }),
            })
        );
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &docs_with(json!({ "compactions": [{ "blocking": true }], "tools": tools })),
                waiting: false,
                stopping: false,
                resuming: false,
                resumed_from: None,
                started_at: 9
            })
            .map(|a| a.phase),
            Some(BotActivityPhase::Tidying)
        );
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &docs_with(json!({ "tools": tools })),
                waiting: true,
                stopping: false,
                resuming: false,
                resumed_from: None,
                started_at: 9
            })
            .map(|a| a.phase),
            Some(BotActivityPhase::Waiting)
        );
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &docs_with(json!({ "tools": tools })),
                waiting: true,
                stopping: true,
                resuming: false,
                resumed_from: None,
                started_at: 9
            })
            .map(|a| a.phase),
            Some(BotActivityPhase::Stopping)
        );
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &[user],
                docs: &docs_with(json!({})),
                waiting: false,
                stopping: false,
                resuming: false,
                resumed_from: None,
                started_at: 9
            })
            .map(|a| a.phase),
            Some(BotActivityPhase::Preparing)
        );
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &docs_with(json!({})),
                waiting: false,
                stopping: false,
                resuming: false,
                resumed_from: None,
                started_at: 9
            })
            .map(|a| a.phase),
            Some(BotActivityPhase::Thinking)
        );
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &docs_with(json!({})),
                waiting: false,
                stopping: false,
                resuming: true,
                resumed_from: None,
                started_at: 9
            })
            .map(|a| a.phase),
            Some(BotActivityPhase::Resuming)
        );

        let paused = docs_with(
            json!({ "tools": tools, "generation": { "attempt": 1, "message": { "content": [{ "type": "text", "text": "Half a" }] } } }),
        );
        let resumed_from = serde_json::to_string(&paused["pi.live"]).unwrap();
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &paused,
                waiting: false,
                stopping: false,
                resuming: true,
                resumed_from: Some(&resumed_from),
                started_at: 9
            })
            .map(|a| a.phase),
            Some(BotActivityPhase::Resuming)
        );
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &paused,
                waiting: false,
                stopping: true,
                resuming: true,
                resumed_from: Some(&resumed_from),
                started_at: 9
            })
            .map(|a| a.phase),
            Some(BotActivityPhase::Stopping)
        );
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &docs_with(json!({ "generation": { "attempt": 1 } })),
                waiting: false,
                stopping: false,
                resuming: true,
                resumed_from: Some(&resumed_from),
                started_at: 9
            })
            .map(|a| a.phase),
            Some(BotActivityPhase::Resuming)
        );
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &docs_with(json!({ "generation": { "attempt": 1, "message": { "content": [{ "type": "text", "text": "Half a" }] } } })),
                waiting: false,
                stopping: false,
                resuming: true,
                resumed_from: Some(&resumed_from),
                started_at: 9
            })
            .map(|a| a.phase),
            Some(BotActivityPhase::Writing)
        );
        assert_eq!(
            live_bot_activity(&BotLiveActivityInput {
                entries: &entries,
                docs: &docs_with(json!({ "generation": { "attempt": 1, "message": { "content": [{ "type": "text", "text": "Here" }] } } })),
                waiting: false,
                stopping: false,
                resuming: false,
                resumed_from: None,
                started_at: 9
            })
            .map(|a| a.phase),
            Some(BotActivityPhase::Writing)
        );
    }

    /// ts: queued inputs are listed by the person's ids only; passive writes never show
    #[test]
    fn queued_inputs_are_listed_by_the_person_s_ids_only_passive_writes_never_show() {
        let mut docs = HashMap::new();
        docs.insert(
            "pi.inbox".to_owned(),
            json!({
                "items": [
                    { "id": 1, "mode": "write", "entry": { "kind": "aiden.bot-notice", "data": { "notice": "routine", "label": "Morning check-in", "requestId": "routine:r1:1" } } },
                    { "id": 2, "mode": "followUp", "content": "Check in on today" },
                    { "id": 4, "mode": "followUp", "content": "Introduce yourself" },
                    { "id": 5, "mode": "steer", "content": [{ "type": "text", "text": "Make it vegetarian" }, { "type": "image", "data": "AA", "mimeType": "image/png" }] }
                ]
            }),
        );
        assert_eq!(live_queued_input_ids(&docs), vec!["2", "4", "5"]);
        assert_eq!(
            live_queued_messages(&docs, &HashSet::from(["5".to_owned()])),
            vec![BotQueuedMessage {
                submission_id: "5".to_owned(),
                mode: "steer".to_owned(),
                text: "Make it vegetarian".to_owned(),
                image_count: 1,
            }]
        );
        assert!(live_queued_messages(&docs, &HashSet::from(["1".to_owned()])).is_empty());
        assert!(live_queued_messages(&HashMap::new(), &HashSet::from(["5".to_owned()])).is_empty());
    }

    /// ts: recent reply times list person-facing replies newest first, agreeing with the last reply time
    #[test]
    fn recent_reply_times_list_person_facing_replies_newest_first_agreeing_with_the_last_reply_time() {
        let entries = vec![
            LiveTranscriptEntry::Assistant {
                id: "a1".to_owned(),
                text: "First.".to_owned(),
                tool_calls: vec![],
                stop_reason: "stop".to_owned(),
                error_message: None,
                at: Some(10),
            },
            LiveTranscriptEntry::Assistant {
                id: "a2".to_owned(),
                text: "  ".to_owned(),
                tool_calls: vec![],
                stop_reason: "toolUse".to_owned(),
                error_message: None,
                at: Some(20),
            },
            LiveTranscriptEntry::User { id: "u1".to_owned(), text: "More?".to_owned(), image_count: 0, at: Some(30) },
            LiveTranscriptEntry::Assistant {
                id: "a3".to_owned(),
                text: "Second.".to_owned(),
                tool_calls: vec![],
                stop_reason: "stop".to_owned(),
                error_message: None,
                at: Some(40),
            },
            LiveTranscriptEntry::Assistant {
                id: "a4".to_owned(),
                text: "Third.".to_owned(),
                tool_calls: vec![],
                stop_reason: "stop".to_owned(),
                error_message: None,
                at: Some(50),
            },
        ];
        assert_eq!(bot_recent_reply_times(&entries, None), vec![50, 40, 10]);
        assert_eq!(bot_recent_reply_times(&entries, None).first().copied(), bot_last_reply_at(&entries));
        assert_eq!(bot_recent_reply_times(&entries, Some(2)), vec![50, 40]);
        assert!(bot_recent_reply_times(&[], None).is_empty());
    }

    /// ts: peer intermediates stay visible while only the initiating root's sealed final creates attention
    #[test]
    fn peer_intermediates_stay_visible_while_only_the_initiating_root_s_sealed_final_creates_attention() {
        let mut entries = vec![
            LiveTranscriptEntry::User {
                id: "person".to_owned(),
                text: "Please check the calendar".to_owned(),
                image_count: 0,
                at: Some(10),
            },
            LiveTranscriptEntry::Assistant {
                id: "ack".to_owned(),
                text: "I will ask the calendar Bot".to_owned(),
                tool_calls: vec![],
                stop_reason: "toolUse".to_owned(),
                error_message: None,
                at: Some(20),
            },
            LiveTranscriptEntry::Peer {
                id: "sent".to_owned(),
                exchange_id: "exchange".to_owned(),
                direction: "sent".to_owned(),
                peer_bot_id: "B".to_owned(),
                peer_name: "Calendar".to_owned(),
                message_kind: "request".to_owned(),
                is_final: None,
                at: Some(25),
            },
            LiveTranscriptEntry::Assistant {
                id: "waiting".to_owned(),
                text: "Waiting for Calendar".to_owned(),
                tool_calls: vec![],
                stop_reason: "stop".to_owned(),
                error_message: None,
                at: Some(30),
            },
            LiveTranscriptEntry::Peer {
                id: "received".to_owned(),
                exchange_id: "exchange".to_owned(),
                direction: "received".to_owned(),
                peer_bot_id: "B".to_owned(),
                peer_name: "Calendar".to_owned(),
                message_kind: "result".to_owned(),
                is_final: None,
                at: Some(40),
            },
            LiveTranscriptEntry::Assistant {
                id: "final-answer".to_owned(),
                text: "Your meeting starts at 3pm".to_owned(),
                tool_calls: vec![],
                stop_reason: "stop".to_owned(),
                error_message: None,
                at: Some(50),
            },
        ];
        assert_eq!(bot_last_reply_at(&entries), None);
        assert_eq!(
            bot_transcript_preview(&entries),
            Some(BotTranscriptPreview { text: "Please check the calendar".to_owned(), at: Some(10) })
        );
        assert!(
            entries
                .iter()
                .any(|e| matches!(e, LiveTranscriptEntry::Assistant { text, .. } if text == "Waiting for Calendar"))
        );

        entries.push(LiveTranscriptEntry::User {
            id: "another-person-input".to_owned(),
            text: "An unrelated next task".to_owned(),
            image_count: 0,
            at: Some(55),
        });
        entries.push(LiveTranscriptEntry::Peer {
            id: "sealed-root-result".to_owned(),
            exchange_id: "exchange".to_owned(),
            direction: "received".to_owned(),
            peer_bot_id: "B".to_owned(),
            peer_name: "Calendar".to_owned(),
            message_kind: "result".to_owned(),
            is_final: Some(true),
            at: Some(60),
        });
        assert_eq!(bot_last_reply_at(&entries), Some(60));
        assert_eq!(
            bot_transcript_preview(&entries),
            Some(BotTranscriptPreview { text: "Your meeting starts at 3pm".to_owned(), at: Some(60) })
        );
        assert!(parse_bot_peer_transcript_data(&json!({ "exchangeId": "exchange", "direction": "received", "peerBotId": "B", "peerName": "Calendar", "messageKind": "result", "final": false })).is_err());
        assert!(parse_bot_peer_transcript_data(&json!({ "exchangeId": "exchange", "direction": "received", "peerBotId": "B", "peerName": "Calendar", "messageKind": "fyi", "final": true })).is_err());
        let recipient = &entries[4..6];
        assert_eq!(bot_last_reply_at(recipient), None);
        assert_eq!(bot_transcript_preview(recipient), None);
    }

    /// ts: Bot message projection uses clean text, preserves bounded status, and never offers Retry
    #[test]
    fn bot_message_projection_uses_clean_text_preserves_bounded_status_and_never_offers_retry() {
        let notice = entry(
            1,
            "aiden.bot-notice",
            Some(
                json!({ "notice": "bot_message", "requestId": "bot:j:1:d", "kind": "request", "deliveryId": "d", "botId": "j", "botName": "Jester", "text": "Clean question" }),
            ),
            vec![],
        );
        let input = entry(
            2,
            BOT_MESSAGE_INPUT_KIND,
            Some(
                json!({ "kind": "request", "deliveryId": "d", "botId": "j", "botName": "Jester", "text": "Clean question", "deadline": 100 }),
            ),
            vec![
                json!({ "role": "user", "content": "<bot_message from=\"Jester\">private frame</bot_message>", "timestamp": 1 }),
            ],
        );
        let status = entry(
            3,
            "aiden.bot-message-status",
            Some(
                json!({ "deliveryId": "d", "botId": "c", "botName": "COS", "outcome": "replied_while_paused", "text": "x".repeat(9000) }),
            ),
            vec![],
        );
        let mut status_dup = status.clone();
        status_dup.id = 5;
        let failed = entry(
            4,
            ASSISTANT_ENTRY_KIND,
            None,
            vec![
                json!({ "role": "assistant", "content": [], "stopReason": "error", "errorMessage": "failed", "timestamp": 2 }),
            ],
        );

        let rows = project_bot_transcript_full(
            &[notice.clone(), input.clone(), status.clone(), status_dup, failed.clone()],
            None,
        );
        assert_eq!(
            rows[0],
            LiveTranscriptEntry::BotMessage {
                id: "2".to_owned(),
                kind: "request".to_owned(),
                bot_id: "j".to_owned(),
                bot_name: "Jester".to_owned(),
                text: "Clean question".to_owned(),
                at: Some(1),
            }
        );
        assert_eq!(rows.iter().filter(|r| matches!(r, LiveTranscriptEntry::BotMessageStatus { .. })).count(), 1);
        let st_text_len = rows.iter().find_map(|r| match r {
            LiveTranscriptEntry::BotMessageStatus { data, .. } => data.text.as_ref().map(|t| t.len()),
            _ => None,
        });
        assert_eq!(st_text_len, Some(8_000));
        assert!(rows.iter().any(|r| matches!(r, LiveTranscriptEntry::FailedTurn { retry_text: None, .. })));

        let silent = project_bot_transcript_full(
            &[
                notice,
                input.clone(),
                status,
                entry(
                    6,
                    ASSISTANT_ENTRY_KIND,
                    None,
                    vec![
                        json!({ "role": "assistant", "content": [{ "type": "text", "text": "[SILENT]" }], "stopReason": "stop" }),
                    ],
                ),
            ],
            None,
        );
        assert_eq!(silent.len(), 1);
        assert!(matches!(silent[0], LiveTranscriptEntry::BotMessageStatus { .. }));

        let without_notice = project_bot_transcript_full(&[input.clone(), failed.clone()], None);
        assert_eq!(without_notice[0], rows[0]);

        let mut malformed_input = input;
        malformed_input.data = None;
        let malformed = project_bot_transcript_full(&[malformed_input, failed], None);
        assert!(
            !malformed
                .iter()
                .any(|r| matches!(r, LiveTranscriptEntry::User { .. } | LiveTranscriptEntry::BotMessage { .. }))
        );
        assert!(malformed.iter().any(|r| matches!(r, LiveTranscriptEntry::FailedTurn { retry_text: None, .. })));
    }

    /// ts: stranded Bot notices preserve person messages and later inputs use their own metadata
    #[test]
    fn stranded_bot_notices_preserve_person_messages_and_later_inputs_use_their_own_metadata() {
        let stranded = entry(
            1,
            "aiden.bot-notice",
            Some(
                json!({ "notice": "bot_message", "kind": "request", "deliveryId": "old", "botId": "old-bot", "botName": "Old Bot", "text": "Stale private text" }),
            ),
            vec![],
        );
        let person = entry(
            2,
            USER_ENTRY_KIND,
            None,
            vec![json!({ "role": "user", "content": "My own message", "timestamp": 1 })],
        );
        let failed = entry(
            3,
            ASSISTANT_ENTRY_KIND,
            None,
            vec![
                json!({ "role": "assistant", "content": [], "stopReason": "error", "errorMessage": "failed", "timestamp": 2 }),
            ],
        );
        let input = entry(
            4,
            BOT_MESSAGE_INPUT_KIND,
            Some(
                json!({ "kind": "reply", "deliveryId": "new", "botId": "cos", "botName": "COS", "text": "The current answer", "deadline": 100 }),
            ),
            vec![json!({ "role": "user", "content": "<bot_message>private frame</bot_message>", "timestamp": 3 })],
        );
        let person_only = project_bot_transcript_full(&[stranded.clone(), person.clone(), failed.clone()], None);
        assert!(matches!(&person_only[0], LiveTranscriptEntry::User { text, .. } if text == "My own message"));
        assert!(person_only.iter().any(
            |r| matches!(r, LiveTranscriptEntry::FailedTurn { retry_text: Some(t), .. } if t == "My own message")
        ));

        let all = project_bot_transcript_full(&[stranded, person, failed, input], None);
        assert_eq!(all[0], person_only[0]);
        assert!(all.contains(&LiveTranscriptEntry::BotMessage {
            id: "4".to_owned(),
            kind: "reply".to_owned(),
            bot_id: "cos".to_owned(),
            bot_name: "COS".to_owned(),
            text: "The current answer".to_owned(),
            at: Some(3),
        }));
        assert!(!format!("{all:?}").contains("Stale private text"));
    }

    /// ts: Bot statuses dedupe independently by delivery, outcome and approval wait
    #[test]
    fn bot_statuses_dedupe_independently_by_delivery_outcome_and_approval_wait() {
        let base = json!({ "deliveryId": "d", "botId": "c", "botName": "COS", "outcome": "waiting_approval", "waitId": "one", "summary": "Approve" });
        let mut wait2 = base.clone();
        wait2["waitId"] = json!("two");
        let mut other = base.clone();
        other["deliveryId"] = json!("other");
        let mut failed = base.clone();
        failed["outcome"] = json!("failed");
        let records: Vec<EntryRecord> = [base.clone(), base, wait2, other, failed]
            .into_iter()
            .enumerate()
            .map(|(i, data)| entry(i as u64 + 1, "aiden.bot-message-status", Some(data), vec![]))
            .collect();
        assert_eq!(project_bot_transcript_full(&records, None).len(), 4);
    }

    /// ts: plan events update only the plan and sequence, including clear and stale/gap handling
    #[test]
    fn plan_events_update_only_the_plan_and_sequence_including_clear_and_stale_gap_handling() {
        let u1 = Arc::new(LiveTranscriptEntry::User {
            id: "u1".to_owned(),
            text: "Please help".to_owned(),
            image_count: 0,
            at: None,
        });
        let snapshot = BotLiveSnapshot {
            bot_id: "bot:a".to_owned(),
            epoch: "e1".to_owned(),
            seq: 10,
            entries: vec![Arc::clone(&u1)],
            partial: Some("Working".to_owned()),
            state: BotLiveSessionState::Idle,
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            activity: None,
            queued: vec![],
        };
        let plan = plan_view(BotPlanStatus::Pending, 1, "p1");
        let event = SessionBotLiveEvent {
            bot_id: "bot:a".to_owned(),
            epoch: "e1".to_owned(),
            seq: 11,
            body: SessionBotLiveEventBody::Plan { plan: Some(plan.clone()) },
        };
        let applied = apply_bot_live_event(&snapshot, &event).unwrap();
        assert_eq!(applied.seq, 11);
        assert_eq!(applied.plan, Some(plan));
        assert!(Arc::ptr_eq(&applied.entries[0], &u1));
        assert_eq!(apply_bot_live_event(&applied, &event), Some(applied.clone()));
        let gap_event = SessionBotLiveEvent { seq: 12, ..event.clone() };
        assert_eq!(apply_bot_live_event(&snapshot, &gap_event), None);
        let clear_event = SessionBotLiveEvent {
            bot_id: "bot:a".to_owned(),
            epoch: "e1".to_owned(),
            seq: 12,
            body: SessionBotLiveEventBody::Plan { plan: None },
        };
        let cleared = apply_bot_live_event(&applied, &clear_event).unwrap();
        assert_eq!(cleared.seq, 12);
        assert_eq!(cleared.plan, None);
    }

    /// ts: a retry timer that fires early never opens the classification pause before its time
    #[tokio::test]
    async fn a_retry_timer_that_fires_early_never_opens_the_classification_pause_before_its_time() {
        let clock = Arc::new(AtomicI64::new(1_000));
        let calls_at = Arc::new(Mutex::new(Vec::<i64>::new()));
        let retries = Arc::new(AtomicUsize::new(0));
        let scheduled: Arc<Mutex<Vec<(u64, Box<dyn FnOnce() + Send + 'static>)>>> = Arc::new(Mutex::new(Vec::new()));

        let clock_c = Arc::clone(&clock);
        let calls_c = Arc::clone(&calls_at);
        let clock_now = Arc::clone(&clock);
        let retries_c = Arc::clone(&retries);
        let sched_c = Arc::clone(&scheduled);

        let classifier = create_queued_input_classifier(QueuedInputClassifierDeps {
            classify: Arc::new(move |_| {
                calls_c.lock().unwrap().push(clock_c.load(Ordering::SeqCst));
                Box::pin(async { Err("inspect failed".to_owned()) })
            }),
            now: Arc::new(move || clock_now.load(Ordering::SeqCst)),
            retry_ms: 150,
            report: Arc::new(|_| {}),
            retry: Arc::new(move || {
                retries_c.fetch_add(1, Ordering::SeqCst);
            }),
            set_timer: Some(Arc::new(move |delay, cb| {
                sched_c.lock().unwrap().push((delay, cb));
                Box::new(|| {})
            })),
        });

        let mut docs = HashMap::new();
        docs.insert("pi.inbox".to_owned(), json!({ "items": [{ "id": "desk-3", "mode": "followUp" }] }));

        assert!(classifier.personal(&docs).await.is_empty());
        // Timer fires early while clock only moved 100 ms.
        clock.fetch_add(100, Ordering::SeqCst);
        let first_timers: Vec<_> = scheduled.lock().unwrap().drain(..).collect();
        assert_eq!(first_timers.len(), 1);
        for (_, cb) in first_timers {
            cb();
        }
        assert_eq!(retries.load(Ordering::SeqCst), 0);
        let _ = classifier.personal(&docs).await;
        assert_eq!(*calls_at.lock().unwrap(), vec![1_000]);

        // Once the remaining 50 ms passes, the re-armed timer fires the retry.
        clock.fetch_add(50, Ordering::SeqCst);
        let second_timers: Vec<_> = scheduled.lock().unwrap().drain(..).collect();
        assert_eq!(second_timers.len(), 1);
        assert_eq!(second_timers[0].0, 50);
        for (_, cb) in second_timers {
            cb();
        }
        assert_eq!(retries.load(Ordering::SeqCst), 1);
        let _ = classifier.personal(&docs).await;
        assert_eq!(*calls_at.lock().unwrap(), vec![1_000, 1_150]);
        classifier.close();
    }

    /// ts: each Stop and Resume intent reaches the desktop projection as its own call, until unwired
    #[tokio::test]
    async fn each_stop_and_resume_intent_reaches_the_desktop_projection_as_its_own_call_until_unwired() {
        let reported = Arc::new(Mutex::new(Vec::<String>::new()));
        let reported_c = Arc::clone(&reported);
        let intents = create_bot_turn_intents(Some(Arc::new(move |bot_id, intent, err| {
            reported_c.lock().unwrap().push(format!("{} {bot_id}: {err}", intent.as_str()));
        })));
        struct RecordingTarget(Arc<Mutex<Vec<String>>>);
        impl BotTurnIntentTarget for RecordingTarget {
            fn notify_stopping(&self, bot_id: &str) {
                self.0.lock().unwrap().push(format!("stopping {bot_id}"));
            }
            fn cancel_stopping(&self, bot_id: &str) {
                self.0.lock().unwrap().push(format!("cancel {bot_id}"));
            }
            fn notify_resuming(&self, bot_id: &str) {
                self.0.lock().unwrap().push(format!("resuming {bot_id}"));
            }
        }
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let target: Arc<dyn BotTurnIntentTarget> = Arc::new(RecordingTarget(Arc::clone(&calls)));
        let _broken = intents.on_intent(Arc::new(|_, _| Err("a broken surface".to_owned())));
        let unwire = wire_bot_live_turn_intents(&intents, Arc::new(move || Arc::clone(&target)));

        let ok = stop_with_intents(&intents, "bot:a", || async { Ok::<_, String>("stopped") }).await.unwrap();
        assert_eq!(ok, "stopped");
        assert_eq!(*calls.lock().unwrap(), vec!["stopping bot:a"]);
        assert_eq!(*reported.lock().unwrap(), vec!["stopping bot:a: a broken surface"]);

        calls.lock().unwrap().clear();
        let err =
            stop_with_intents(&intents, "bot:b", || async { Err::<(), _>("The Bot is held by another Aiden.") }).await;
        assert_eq!(err, Err("The Bot is held by another Aiden."));
        assert_eq!(*calls.lock().unwrap(), vec!["stopping bot:b", "cancel bot:b"]);

        calls.lock().unwrap().clear();
        intents.announce("bot:c", BotTurnIntent::Resuming);
        assert_eq!(*calls.lock().unwrap(), vec!["resuming bot:c"]);

        calls.lock().unwrap().clear();
        unwire();
        intents.announce("bot:a", BotTurnIntent::Stopping);
        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(
            *reported.lock().unwrap(),
            vec![
                "stopping bot:a: a broken surface",
                "stopping bot:b: a broken surface",
                "stopCancelled bot:b: a broken surface",
                "resuming bot:c: a broken surface",
                "stopping bot:a: a broken surface",
            ]
        );
    }

    // ---------------------------------------------------------------------
    // Group B (Batch 1): Live session projection integration tests
    // ---------------------------------------------------------------------

    /// ts: subscribing mid-stream returns a snapshot that already has the partial reply
    #[tokio::test]
    async fn subscribing_mid_stream_returns_a_snapshot_that_already_has_the_partial_reply() {
        let mut docs = HashMap::new();
        docs.insert(
            "pi.live".to_owned(),
            json!({
                "run": { "taskId": 1, "inputs": [1] },
                "generation": { "attempt": 1, "message": { "content": [{ "type": "text", "text": "word word word" }] } }
            }),
        );
        let conv = FakeConversation::new(
            "conv:a",
            vec![entry(
                1,
                USER_ENTRY_KIND,
                None,
                vec![
                    json!({ "role": "user", "content": [{ "type": "text", "text": "tell me a story" }], "timestamp": 1 }),
                ],
            )],
            docs,
        );
        let conv_c = Arc::clone(&conv);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let c = Arc::clone(&conv_c);
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(|_| Box::pin(async { Ok(BotLiveSessionState::Running { submission_id: "1".to_owned() }) })),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });
        let tape = Recorder::new();
        let sub = proj.subscribe("bot:a", tape.sink()).await.unwrap();
        assert_eq!(sub.snapshot.state.kind_str(), "running");
        assert!(sub.snapshot.partial.as_deref().unwrap_or("").starts_with("word word"));
        assert_eq!(sub.snapshot.activity.as_ref().map(|a| a.phase), Some(BotActivityPhase::Writing));
        assert_eq!(visible_text(Some(&sub.snapshot)), vec!["user:tell me a story"]);
        sub.unsubscribe();
        proj.close(None).await;
    }

    /// ts: events extend the snapshot, and a fresh subscription after a drop starts further along
    #[tokio::test]
    async fn events_extend_the_snapshot_and_a_fresh_subscription_after_a_drop_starts_further_along() {
        let models = ScriptedModels::messages(vec![faux_text("first answer"), faux_text("second answer")]);
        let live = LiveHarness::new(models, vec!["bot:a"], None, |_| {}, |_, _| {});
        let tape = Recorder::new();
        let first = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(first.snapshot.clone());
        let mut req1 = BotSendInput::new("one");
        req1.request_id = Some("desk-1".to_owned());
        let sent = live.service.send("bot:a", req1).await.unwrap();
        live.service.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();
        wait_for(
            || {
                let v = tape.view();
                visible_text(v.as_ref()).contains(&"assistant:first answer".to_owned())
                    && v.as_ref().is_some_and(|s| s.state == BotLiveSessionState::Idle)
            },
            "the reply to reach the subscriber",
        )
        .await;
        assert_eq!(tape.gaps(), 0);
        assert_eq!(visible_text(tape.view().as_ref()), vec!["user:one", "assistant:first answer"]);
        assert_eq!(tape.view().unwrap().partial, None);

        let prev_seq = tape.view().unwrap().seq;
        first.unsubscribe();
        let mut req2 = BotSendInput::new("two");
        req2.request_id = Some("desk-2".to_owned());
        let again = live.service.send("bot:a", req2).await.unwrap();
        live.service.await_reply("bot:a", &again.submission_id, BotSignal::new()).await.unwrap();

        let reloaded = Recorder::new();
        let second = live.projection.subscribe("bot:a", reloaded.sink()).await.unwrap();
        assert!(second.snapshot.seq > prev_seq);
        assert_eq!(
            visible_text(Some(&second.snapshot)),
            vec!["user:one", "assistant:first answer", "user:two", "assistant:second answer"]
        );
        second.unsubscribe();
        live.close().await;
    }

    /// ts: reopening the Bot's session starts a new epoch and re-sends a snapshot
    #[tokio::test]
    async fn reopening_the_bot_s_session_starts_a_new_epoch_and_re_sends_a_snapshot() {
        let models = ScriptedModels::messages(vec![faux_text("before close"), faux_text("after reopen")]);
        let live = LiveHarness::new(
            models,
            vec!["bot:a"],
            None,
            |hooks| {
                hooks.idle_close_ms = Some(60);
            },
            |_, _| {},
        );
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        let initial_epoch = sub.snapshot.epoch.clone();
        tape.start(sub.snapshot.clone());

        let conv1 = live.service.conversation("bot:a").await.unwrap();
        let mut req1 = BotSendInput::new("hi");
        req1.request_id = Some("desk-1".to_owned());
        let first = live.service.send("bot:a", req1).await.unwrap();
        live.service.await_reply("bot:a", &first.submission_id, BotSignal::new()).await.unwrap();
        wait_for(|| conv1.is_closed(), "idle close").await;
        // Let the watch closure propagate.
        tokio::time::sleep(Duration::from_millis(40)).await;

        let mut req2 = BotSendInput::new("again");
        req2.request_id = Some("desk-2".to_owned());
        let second = live.service.send("bot:a", req2).await.unwrap();
        live.service.await_reply("bot:a", &second.submission_id, BotSignal::new()).await.unwrap();
        wait_for(
            || visible_text(tape.view().as_ref()).contains(&"assistant:after reopen".to_owned()),
            "the reopened feed",
        )
        .await;
        assert_ne!(tape.view().unwrap().epoch, initial_epoch);
        assert!(
            tape.events()
                .iter()
                .any(|ev| { matches!(ev.body, SessionBotLiveEventBody::Snapshot { .. }) && ev.epoch != initial_epoch })
        );
        assert_eq!(
            visible_text(tape.view().as_ref()),
            vec!["user:hi", "assistant:before close", "user:again", "assistant:after reopen"]
        );
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: more than 100 undelivered events collapse into one snapshot
    #[tokio::test]
    async fn more_than_100_undelivered_events_collapse_into_one_snapshot() {
        let flushes: Arc<Mutex<Vec<Box<dyn FnOnce() + Send + 'static>>>> = Arc::new(Mutex::new(Vec::new()));
        let flushes_c = Arc::clone(&flushes);
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.schedule = Some(Arc::new(move |flush| {
                    flushes_c.lock().unwrap().push(flush);
                }));
            },
        );
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());
        let conv = live.service.conversation("bot:a").await.unwrap();
        for index in 0..120 {
            conv.append_entry(
                BOT_CONNECT_CARD_ENTRY_KIND,
                Some(json!({ "type": "connect_card", "pluginId": "notion", "reason": format!("card {index}"), "status": "pending" })),
                vec![],
            )
            .unwrap();
        }
        live.projection.refresh("bot:a").await;
        let drained: Vec<_> = flushes.lock().unwrap().drain(..).collect();
        for f in drained {
            f();
        }
        let events = tape.events();
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0].body, SessionBotLiveEventBody::Snapshot { .. }));
        let card_count = tape
            .view()
            .unwrap()
            .entries
            .iter()
            .filter(|e| matches!(e.as_ref(), LiveTranscriptEntry::ConnectCard { .. }))
            .count();
        assert_eq!(card_count, 120);
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a routine turn shows as its label, and a [SILENT] answer hides the whole turn
    #[tokio::test]
    async fn a_routine_turn_shows_as_its_label_and_a_silent_answer_hides_the_whole_turn() {
        let models = ScriptedModels::messages(vec![faux_text("Here is your meal plan."), faux_text("[SILENT]")]);
        let live = LiveHarness::new(models, vec!["bot:a"], None, |_| {}, |_, _| {});
        let mut shown = BotSendInput::new("Plan this week's meals.");
        shown.request_id = Some("routine:t1:1".to_owned());
        shown.routine_label = Some("Weekly meal plan".to_owned());
        let s1 = live.service.send("bot:a", shown).await.unwrap();
        live.service.await_reply("bot:a", &s1.submission_id, BotSignal::new()).await.unwrap();

        let mut quiet = BotSendInput::new("Anything new?");
        quiet.request_id = Some("routine:t2:1".to_owned());
        quiet.routine_label = Some("Inbox check".to_owned());
        let s2 = live.service.send("bot:a", quiet).await.unwrap();
        live.service.await_reply("bot:a", &s2.submission_id, BotSignal::new()).await.unwrap();
        live.service.mark_silent("bot:a", &s2.submission_id).await.unwrap();

        let sub = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(
            visible_text(Some(&sub.snapshot)),
            vec!["routine:Weekly meal plan", "assistant:Here is your meal plan."]
        );
        sub.unsubscribe();
        let summary = live.projection.summary("bot:a").await.unwrap();
        assert_eq!(summary.preview.as_deref(), Some("Here is your meal plan."));
        live.close().await;
    }

    /// ts: a run that ends while its feed is still opening is reported settled, and never reads running again
    #[tokio::test]
    async fn a_run_that_ends_while_its_feed_is_still_opening_is_reported_settled_and_never_reads_running_again() {
        let held = Arc::new(AtomicBool::new(true));
        let gate = Arc::new(tokio::sync::Notify::new());
        let settled = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let held_c = Arc::clone(&held);
        let gate_c = Arc::clone(&gate);
        let settled_c = Arc::clone(&settled);

        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("Done already.")]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, svc| {
                deps.conversation = Arc::new(move |bot_id| {
                    let svc = Arc::clone(&svc);
                    let held = Arc::clone(&held_c);
                    let gate = Arc::clone(&gate_c);
                    Box::pin(async move {
                        while held.load(Ordering::SeqCst) {
                            let n = gate.notified();
                            tokio::pin!(n);
                            n.as_mut().enable();
                            if !held.load(Ordering::SeqCst) {
                                break;
                            }
                            n.await;
                        }
                        let conv = svc.conversation(&bot_id).await?;
                        Ok(Arc::new(conv) as Arc<dyn LiveConversationPort>)
                    })
                });
                deps.on_run_settled = Some(Arc::new(move |bot_id, state| {
                    settled_c.lock().unwrap().push((bot_id, state.kind_str().to_owned()));
                }));
            },
        );

        let mut req = BotSendInput::new("Quick one");
        req.request_id = Some("desk-1".to_owned());
        let sent = live.service.send("bot:a", req).await.unwrap();
        live.service.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();
        assert!(settled.lock().unwrap().is_empty());

        held.store(false, Ordering::SeqCst);
        gate.notify_waiters();
        wait_for(|| !settled.lock().unwrap().is_empty(), "settled run").await;
        assert_eq!(*settled.lock().unwrap(), vec![("bot:a".to_owned(), "idle".to_owned())]);

        let sub = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(sub.snapshot.state.kind_str(), "idle");
        assert_eq!(visible_text(Some(&sub.snapshot)).last().map(String::as_str), Some("assistant:Done already."));
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a run that ends after its opening feed read the state is reported settled once
    #[tokio::test]
    async fn a_run_that_ends_after_its_opening_feed_read_the_state_is_reported_settled_once() {
        let held = Arc::new(AtomicBool::new(true));
        let reached_plan = Arc::new(AtomicBool::new(false));
        let reached_notify = Arc::new(tokio::sync::Notify::new());
        let plan_gate = Arc::new(tokio::sync::Notify::new());
        let settled = Arc::new(Mutex::new(Vec::<String>::new()));

        let held_c = Arc::clone(&held);
        let reached_c = Arc::clone(&reached_plan);
        let reached_n = Arc::clone(&reached_notify);
        let gate_c = Arc::clone(&plan_gate);
        let settled_c = Arc::clone(&settled);

        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("Done already.")]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.plan = Some(Arc::new(move |_| {
                    let held = Arc::clone(&held_c);
                    let reached = Arc::clone(&reached_c);
                    let reached_n = Arc::clone(&reached_n);
                    let gate = Arc::clone(&gate_c);
                    Box::pin(async move {
                        if held.load(Ordering::SeqCst) {
                            reached.store(true, Ordering::SeqCst);
                            reached_n.notify_waiters();
                            while held.load(Ordering::SeqCst) {
                                let n = gate.notified();
                                tokio::pin!(n);
                                n.as_mut().enable();
                                if !held.load(Ordering::SeqCst) {
                                    break;
                                }
                                n.await;
                            }
                        }
                        None
                    })
                }));
                deps.on_run_settled = Some(Arc::new(move |_, state| {
                    settled_c.lock().unwrap().push(state.kind_str().to_owned());
                }));
            },
        );

        let mut req = BotSendInput::new("Quick one");
        req.request_id = Some("desk-1".to_owned());
        let sent = live.service.send("bot:a", req).await.unwrap();
        wait_for(|| reached_plan.load(Ordering::SeqCst), "plan read").await;
        live.service.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();
        held.store(false, Ordering::SeqCst);
        plan_gate.notify_waiters();
        wait_for(|| !settled.lock().unwrap().is_empty(), "settled once").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(*settled.lock().unwrap(), vec!["idle"]);
        live.close().await;
    }

    /// ts: a Bot paused while its feed is still opening reads paused, not running
    #[tokio::test]
    async fn a_bot_paused_while_its_feed_is_still_opening_reads_paused_not_running() {
        let held = Arc::new(AtomicBool::new(true));
        let gate = Arc::new(tokio::sync::Notify::new());
        let settled = Arc::new(Mutex::new(Vec::<String>::new()));
        let held_c = Arc::clone(&held);
        let gate_c = Arc::clone(&gate);
        let settled_c = Arc::clone(&settled);

        let slow_step: StepHandler = Box::new(|_, signal| {
            Box::pin(async move {
                while !signal.aborted() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err("aborted".to_owned())
            })
        });
        let live = LiveHarness::new(
            ScriptedModels::new(vec![slow_step]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, svc| {
                deps.conversation = Arc::new(move |bot_id| {
                    let svc = Arc::clone(&svc);
                    let held = Arc::clone(&held_c);
                    let gate = Arc::clone(&gate_c);
                    Box::pin(async move {
                        while held.load(Ordering::SeqCst) {
                            let n = gate.notified();
                            tokio::pin!(n);
                            n.as_mut().enable();
                            if !held.load(Ordering::SeqCst) {
                                break;
                            }
                            n.await;
                        }
                        let conv = svc.conversation(&bot_id).await?;
                        Ok(Arc::new(conv) as Arc<dyn LiveConversationPort>)
                    })
                });
                deps.on_run_settled = Some(Arc::new(move |_, state| {
                    settled_c.lock().unwrap().push(state.kind_str().to_owned());
                }));
            },
        );

        let mut req = BotSendInput::new("Take your time");
        req.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", req).await.unwrap();
        live.service.pause("bot:a", BotPauseOrigin::Mac).await.unwrap();
        assert!(matches!(live.service.state("bot:a").await.unwrap(), BotSessionState::Paused { .. }));

        held.store(false, Ordering::SeqCst);
        gate.notify_waiters();
        wait_for(|| !settled.lock().unwrap().is_empty(), "paused settled").await;
        assert_eq!(*settled.lock().unwrap(), vec!["paused"]);
        let sub = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(sub.snapshot.state.kind_str(), "paused");
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a Bot paused after its opening feed read the state is still reported paused
    #[tokio::test]
    async fn a_bot_paused_after_its_opening_feed_read_the_state_is_still_reported_paused() {
        let held = Arc::new(AtomicBool::new(true));
        let reached_plan = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(tokio::sync::Notify::new());
        let settled = Arc::new(Mutex::new(Vec::<String>::new()));

        let held_c = Arc::clone(&held);
        let reached_c = Arc::clone(&reached_plan);
        let gate_c = Arc::clone(&gate);
        let settled_c = Arc::clone(&settled);

        let slow_step: StepHandler = Box::new(|_, signal| {
            Box::pin(async move {
                while !signal.aborted() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err("aborted".to_owned())
            })
        });
        let live = LiveHarness::new(
            ScriptedModels::new(vec![slow_step]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.plan = Some(Arc::new(move |_| {
                    let held = Arc::clone(&held_c);
                    let reached = Arc::clone(&reached_c);
                    let gate = Arc::clone(&gate_c);
                    Box::pin(async move {
                        if held.load(Ordering::SeqCst) {
                            reached.store(true, Ordering::SeqCst);
                            while held.load(Ordering::SeqCst) {
                                let n = gate.notified();
                                tokio::pin!(n);
                                n.as_mut().enable();
                                if !held.load(Ordering::SeqCst) {
                                    break;
                                }
                                n.await;
                            }
                        }
                        None
                    })
                }));
                deps.on_run_settled = Some(Arc::new(move |_, state| {
                    settled_c.lock().unwrap().push(state.kind_str().to_owned());
                }));
            },
        );

        let mut req = BotSendInput::new("Take your time");
        req.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", req).await.unwrap();
        wait_for(|| reached_plan.load(Ordering::SeqCst), "reached plan").await;
        // Second running notice joins the same opening.
        live.projection.notify_state("bot:a", BotLiveSessionState::from(live.service.state("bot:a").await.unwrap()));
        live.service.pause("bot:a", BotPauseOrigin::Mac).await.unwrap();
        held.store(false, Ordering::SeqCst);
        gate.notify_waiters();
        wait_for(|| !settled.lock().unwrap().is_empty(), "paused settled").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(*settled.lock().unwrap(), vec!["paused"]);
        let sub = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(sub.snapshot.state.kind_str(), "paused");
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a running notice that joins a failed opening behind a notice that wasn't running still reports its run settled
    #[tokio::test]
    async fn a_running_notice_that_joins_a_failed_opening_behind_a_notice_that_wasnt_running_still_reports_its_run_settled()
     {
        let first_conv = FakeConversation::new("conv:1", vec![], HashMap::new());
        let failing = Arc::new(AtomicBool::new(false));
        let failed_opens = Arc::new(AtomicUsize::new(0));
        let fail_gate = Arc::new(tokio::sync::Notify::new());
        let fail_released = Arc::new(AtomicBool::new(false));
        let settled = Arc::new(Mutex::new(Vec::<String>::new()));
        let reports = Arc::new(AtomicUsize::new(0));

        let conv_c = Arc::clone(&first_conv);
        let failing_c = Arc::clone(&failing);
        let opens_c = Arc::clone(&failed_opens);
        let gate_c = Arc::clone(&fail_gate);
        let released_c = Arc::clone(&fail_released);
        let settled_c = Arc::clone(&settled);
        let reports_c = Arc::clone(&reports);

        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let conv = Arc::clone(&conv_c);
                let failing = Arc::clone(&failing_c);
                let opens = Arc::clone(&opens_c);
                let gate = Arc::clone(&gate_c);
                let released = Arc::clone(&released_c);
                Box::pin(async move {
                    if failing.load(Ordering::SeqCst) {
                        opens.fetch_add(1, Ordering::SeqCst);
                        while !released.load(Ordering::SeqCst) {
                            let n = gate.notified();
                            tokio::pin!(n);
                            n.as_mut().enable();
                            if released.load(Ordering::SeqCst) {
                                break;
                            }
                            n.await;
                        }
                        return Err("the conversation closed while the feed opened".to_owned());
                    }
                    Ok(conv as Arc<dyn LiveConversationPort>)
                })
            }),
            state: Arc::new(|_| Box::pin(async { Ok(BotLiveSessionState::Idle) })),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: Some(Arc::new(move |_, st| {
                settled_c.lock().unwrap().push(st.kind_str().to_owned());
            })),
            on_error: Some(Arc::new(move |_, _| {
                reports_c.fetch_add(1, Ordering::SeqCst);
            })),
        });

        let watching = proj.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        first_conv.end_watch();
        tokio::time::sleep(Duration::from_millis(30)).await;

        failing.store(true, Ordering::SeqCst);
        proj.notify_state("bot:a", BotLiveSessionState::Idle);
        // Let the first notify_state register the opening cell before the running notice joins it.
        wait_for(|| failed_opens.load(Ordering::SeqCst) == 1, "first opening to start").await;
        proj.notify_state("bot:a", BotLiveSessionState::Running { submission_id: "sub-joined".to_owned() });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(failed_opens.load(Ordering::SeqCst), 1, "both notices share one opening");

        fail_released.store(true, Ordering::SeqCst);
        fail_gate.notify_waiters();
        wait_for(|| !settled.lock().unwrap().is_empty(), "joined running notice settled").await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(*settled.lock().unwrap(), vec!["idle"]);
        assert_eq!(reports.load(Ordering::SeqCst), 1);
        watching.unsubscribe();
        proj.close(None).await;
    }

    /// ts: a failed reply is a typed failed turn, and Retry as a new submission answers after it
    #[tokio::test]
    async fn a_failed_reply_is_a_typed_failed_turn_and_retry_as_a_new_submission_answers_after_it() {
        let models = ScriptedModels::messages(vec![faux_error_msg("provider is down"), faux_text("Here it is.")]);
        let live = LiveHarness::new(models, vec!["bot:a"], None, |_| {}, |_, _| {});
        let mut req1 = BotSendInput::new("Plan dinner");
        req1.request_id = Some("desk-1".to_owned());
        let first = live.service.send("bot:a", req1).await.unwrap();
        let _ = live.service.await_reply("bot:a", &first.submission_id, BotSignal::new()).await;

        let failed = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        let owned: Vec<LiveTranscriptEntry> = failed.snapshot.entries.iter().map(|e| (**e).clone()).collect();
        let last = owned.last().unwrap();
        assert!(matches!(
            last,
            LiveTranscriptEntry::FailedTurn { retry_text: Some(rt), error_message: Some(em), .. }
                if rt == "Plan dinner" && em == "provider is down"
        ));
        assert_eq!(bot_retryable_failed_turn(&owned), Some(last));
        let retry_text = match last {
            LiveTranscriptEntry::FailedTurn { retry_text: Some(rt), .. } => rt.clone(),
            _ => unreachable!(),
        };
        failed.unsubscribe();

        let failed_summary = live.projection.summary("bot:a").await.unwrap();
        assert_eq!(failed_summary.state, BotLiveSessionState::Idle);
        assert_eq!(failed_summary.last_turn_end, Some(BotLastTurnEnd::Failed));

        let mut req2 = BotSendInput::new(retry_text);
        req2.request_id = Some("desk-2".to_owned());
        let retry = live.service.send("bot:a", req2).await.unwrap();
        assert!(!retry.deduped);
        live.service.await_reply("bot:a", &retry.submission_id, BotSignal::new()).await.unwrap();

        let after = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        let after_owned: Vec<LiveTranscriptEntry> = after.snapshot.entries.iter().map(|e| (**e).clone()).collect();
        let vis = visible_text(Some(&after.snapshot));
        assert_eq!(&vis[vis.len() - 2..], &["user:Plan dinner", "assistant:Here it is."]);
        assert_eq!(bot_retryable_failed_turn(&after_owned), None);
        after.unsubscribe();
        assert_eq!(live.projection.summary("bot:a").await.unwrap().last_turn_end, None);
        live.close().await;
    }

    /// ts: a tool the Bot's access or the person refused is blocked, a tool that broke is failed, and neither looks like the other
    #[tokio::test]
    async fn a_tool_the_bot_s_access_or_the_person_refused_is_blocked_a_tool_that_broke_is_failed_and_neither_looks_like_the_other()
     {
        let shell_runs = Arc::new(AtomicUsize::new(0));
        let gated_runs = Arc::new(AtomicUsize::new(0));
        let (shell_c, gated_c) = (Arc::clone(&shell_runs), Arc::clone(&gated_runs));
        // The production extension refuses `run_command` by policy and asks the person about `send_email`.
        let registry_fn: Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync> = Arc::new(move |_| {
            let registry = registry_with(vec![
                counted_tool("run_command", BotToolReplay::Unsafe, &shell_c, |_| {
                    Box::pin(async { Ok(AgentToolResult::text("ran")) })
                }),
                scripted_tool("web_search", BotToolReplay::Unsafe, |_| {
                    Box::pin(async { Err(ToolFailure("The search service is down.".to_owned())) })
                }),
                counted_tool("send_email", BotToolReplay::Unsafe, &gated_c, |_| {
                    Box::pin(async { Ok(AgentToolResult::text("sent")) })
                }),
            ]);
            let mut config = BotExtensionConfig::new(
                "bot:a",
                Arc::new(|call| {
                    Box::pin(async move {
                        match call.tool_name.as_str() {
                            "run_command" => Err("The shell is off for this Bot.".to_owned()),
                            "send_email" => Ok(Some("Send an email".to_owned())),
                            _ => Ok(None),
                        }
                    })
                }),
                Arc::new(|_, _| Box::pin(async { Ok(None) })),
            );
            config.approve = Some(Arc::new(|prompt| {
                let decision = person_answers(&prompt, BotApprovalAnswer::Deny);
                Box::pin(async move { Ok(decision) })
            }));
            install_bot_extension(&registry, config);
            registry
        });

        let models = ScriptedModels::messages(vec![
            faux_tool_use(vec![
                faux_call("c1", "run_command", json!({ "text": "ls" })),
                faux_call("c2", "web_search", json!({ "text": "trains" })),
                faux_call("c3", "send_email", json!({ "text": "hi" })),
            ]),
            faux_text("I couldn't do that one."),
        ]);
        let live = LiveHarness::new(models, vec!["bot:a"], Some(registry_fn), |_| {}, |_, _| {});
        let mut req = BotSendInput::new("go");
        req.request_id = Some("desk-1".to_owned());
        let sent = live.service.send("bot:a", req).await.unwrap();
        live.service.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();

        let conv = live.service.conversation("bot:a").await.unwrap();
        let raw = conv.context(None).unwrap().entries;
        let projected = project_bot_transcript_full(&raw, None);
        let statuses: HashMap<String, (BotToolResultStatus, Option<i64>)> = projected
            .iter()
            .filter_map(|e| match e {
                LiveTranscriptEntry::ToolResult { tool_name, status, duration_ms, .. } => {
                    Some((tool_name.clone(), (*status, *duration_ms)))
                }
                _ => None,
            })
            .collect();
        assert_eq!(statuses.get("run_command").map(|v| v.0), Some(BotToolResultStatus::Blocked));
        assert_eq!(statuses.get("web_search").map(|v| v.0), Some(BotToolResultStatus::Failed));
        assert_eq!(statuses.get("send_email").map(|v| v.0), Some(BotToolResultStatus::Blocked));
        assert_eq!(shell_runs.load(Ordering::SeqCst), 0);
        assert_eq!(gated_runs.load(Ordering::SeqCst), 0);
        for (_, dur) in statuses.values() {
            assert!(dur.is_some_and(|d| d >= 0));
        }
        live.close().await;
    }

    /// ts: an open issue marks the Bot as needing the person; resolving it clears that
    #[tokio::test]
    async fn an_open_issue_marks_the_bot_as_needing_the_person_resolving_it_clears_that() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().to_path_buf();
        let store = BotIssueStore::new(Arc::new(move || profile.clone()));
        let issues = Arc::new(BotIssueService::new(BotIssueServiceDeps {
            store,
            append_entry: Arc::new(|_, _, _| Ok(())),
            funnel: Arc::new(NoopIssueFunnel),
            actions: BotIssueServiceActions {
                resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Resumed)),
                stop_run: Arc::new(|_| Ok(())),
                snooze_stall: Arc::new(|_| {}),
                open_settings: Arc::new(|_, _| {}),
                allow_folder: None,
            },
            now: Arc::new(|| 1_000),
            on_error: None,
        }));
        let issues_c = Arc::clone(&issues);
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("Hello.")]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.issue_pending = Some(Arc::new(move |bot_id| {
                    let svc = Arc::clone(&issues_c);
                    Box::pin(async move { !svc.list(&bot_id, true).unwrap_or_default().is_empty() })
                }));
            },
        );
        assert!(!live.projection.summary("bot:a").await.unwrap().needs_you);
        issues
            .raise(&BotIssueRaise {
                bot_id: "bot:a".to_owned(),
                kind: BotIssueKind::RoutineFailed,
                dedupe_key: "routine:r1:failed".to_owned(),
                title: "Couldn’t finish the morning briefing".to_owned(),
                body: "The model was unavailable.".to_owned(),
                routine_id: Some("r1".to_owned()),
                access: None,
                actions: vec![BotIssueAction::ResumeRoutine { routine_id: "r1".to_owned() }],
                quiet: false,
            })
            .unwrap();
        assert!(live.projection.summary("bot:a").await.unwrap().needs_you);
        issues.resolve("bot:a", "routine:r1:failed", BotIssueResolution::Fixed).unwrap();
        assert!(!live.projection.summary("bot:a").await.unwrap().needs_you);
        live.close().await;
    }

    /// ts: a malformed or another Bot's issue row never breaks the Bot’s Needs you state
    #[tokio::test]
    async fn a_malformed_or_another_bot_s_issue_row_never_breaks_the_bot_s_needs_you_state() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().to_path_buf();
        let session_dir = bot_session_directory(&profile, "bot:a").unwrap();
        std::fs::create_dir_all(&session_dir).unwrap();
        let file = session_dir.join(BOT_ISSUES_FILE);
        std::fs::write(
            &file,
            serde_json::to_string(&json!([
                { "id": "not-an-issue" },
                { "id": "i-other", "botId": "bot:b", "kind": "routine_failed", "dedupeKey": "routine:r9:failed", "title": "Another Bot’s problem", "body": "", "actions": [], "createdAt": 1 },
                { "id": "i-long-title", "botId": "bot:a", "kind": "routine_failed", "dedupeKey": "routine:r8:failed", "title": "x".repeat(400), "body": "", "actions": [], "createdAt": 2 }
            ]))
            .unwrap(),
        )
        .unwrap();

        let profile_c = profile.clone();
        let store = BotIssueStore::new(Arc::new(move || profile_c.clone()));
        let issues = Arc::new(BotIssueService::new(BotIssueServiceDeps {
            store,
            append_entry: Arc::new(|_, _, _| Ok(())),
            funnel: Arc::new(NoopIssueFunnel),
            actions: BotIssueServiceActions {
                resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Resumed)),
                stop_run: Arc::new(|_| Ok(())),
                snooze_stall: Arc::new(|_| {}),
                open_settings: Arc::new(|_, _| {}),
                allow_folder: None,
            },
            now: Arc::new(|| 1_000),
            on_error: None,
        }));
        let issues_c = Arc::clone(&issues);
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("Hello.")]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.issue_pending = Some(Arc::new(move |bot_id| {
                    let svc = Arc::clone(&issues_c);
                    Box::pin(async move { !svc.list(&bot_id, true).unwrap_or_default().is_empty() })
                }));
            },
        );
        assert!(!live.projection.summary("bot:a").await.unwrap().needs_you);
        assert!(issues.list("bot:a", false).unwrap().is_empty());

        let raised: BotIssue = issues
            .raise(&BotIssueRaise {
                bot_id: "bot:a".to_owned(),
                kind: BotIssueKind::RoutineFailed,
                dedupe_key: "routine:r1:failed".to_owned(),
                title: "Couldn’t finish the morning briefing".to_owned(),
                body: "The model was unavailable.".to_owned(),
                routine_id: Some("r1".to_owned()),
                access: None,
                actions: vec![BotIssueAction::ResumeRoutine { routine_id: "r1".to_owned() }],
                quiet: false,
            })
            .unwrap();
        assert!(live.projection.summary("bot:a").await.unwrap().needs_you);
        let stored: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let stored_ids: Vec<&str> = stored.iter().filter_map(|v| v.get("id").and_then(Value::as_str)).collect();
        assert_eq!(stored_ids, vec![raised.id.as_str()]);
        live.close().await;
    }

    /// ts: a hidden prompt never shows, but its reply does
    #[tokio::test]
    async fn a_hidden_prompt_never_shows_but_its_reply_does() {
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("Hi! I'm your Meal Planner.")]),
            vec!["bot:a"],
            None,
            |_| {},
            |_, _| {},
        );
        let mut intro = BotSendInput::new("Introduce yourself.");
        intro.request_id = Some("intro:bot:a".to_owned());
        intro.hidden = true;
        let sent = live.service.send("bot:a", intro).await.unwrap();
        live.service.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();
        let sub = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(visible_text(Some(&sub.snapshot)), vec!["assistant:Hi! I'm your Meal Planner."]);
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: Stop ends the running reply, keeps what was written, and the Bot is idle again
    #[tokio::test]
    async fn stop_ends_the_running_reply_keeps_what_was_written_and_the_bot_is_idle_again() {
        let conv = FakeConversation::new("conv:a", vec![], HashMap::new());
        let state = Arc::new(Mutex::new(BotLiveSessionState::Idle));
        let conv_c = Arc::clone(&conv);
        let state_c = Arc::clone(&state);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let c = Arc::clone(&conv_c);
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(move |_| {
                let st = state_c.lock().unwrap().clone();
                Box::pin(async move { Ok(st) })
            }),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });
        let tape = Recorder::new();
        let sub = proj.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        *state.lock().unwrap() = BotLiveSessionState::Running { submission_id: "1".to_owned() };
        proj.notify_state("bot:a", BotLiveSessionState::Running { submission_id: "1".to_owned() });
        let user = entry(1, USER_ENTRY_KIND, None, vec![json!({ "role": "user", "content": "go", "timestamp": 1 })]);
        let mut live_docs = HashMap::new();
        live_docs.insert(
            "pi.live".to_owned(),
            json!({ "run": { "inputs": [1] }, "generation": { "message": { "content": [{ "type": "text", "text": "word word" }] } } }),
        );
        conv.emit_frame(vec![user.clone()], live_docs).await;
        wait_for(
            || tape.view().as_ref().and_then(|v| v.partial.as_ref()).is_some_and(|p| !p.is_empty()),
            "partial reply",
        )
        .await;

        proj.notify_stopping("bot:a");
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Stopping)
            },
            "stopping phase",
        )
        .await;

        let aborted = entry(
            2,
            ASSISTANT_ENTRY_KIND,
            None,
            vec![
                json!({ "role": "assistant", "content": [{ "type": "text", "text": "word word" }], "stopReason": "aborted", "timestamp": 2 }),
            ],
        );
        *state.lock().unwrap() = BotLiveSessionState::Idle;
        conv.emit_frame(vec![user, aborted], HashMap::new()).await;
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.partial.is_none() && v.state == BotLiveSessionState::Idle),
            "stop landed",
        )
        .await;

        let phases = observed_phases(&tape.events());
        assert!(phases.contains(&Some(BotActivityPhase::Stopping)));
        assert_eq!(phases.last().copied(), Some(None));
        let last = tape.view().unwrap().entries.last().cloned().unwrap();
        assert!(
            matches!(last.as_ref(), LiveTranscriptEntry::Assistant { stop_reason, text, .. } if stop_reason == "aborted" && text.starts_with("word"))
        );
        sub.unsubscribe();
        proj.close(None).await;
    }

    /// ts: two windows on one Bot both follow the reply, and one leaving does not stop the other
    #[tokio::test]
    async fn two_windows_on_one_bot_both_follow_the_reply_and_one_leaving_does_not_stop_the_other() {
        let models = ScriptedModels::messages(vec![faux_text("first answer"), faux_text("second answer")]);
        let live = LiveHarness::new(models, vec!["bot:a"], None, |_| {}, |_, _| {});
        let left = Recorder::new();
        let right = Recorder::new();
        let a = live.projection.subscribe("bot:a", left.sink()).await.unwrap();
        left.start(a.snapshot.clone());
        let b = live.projection.subscribe("bot:a", right.sink()).await.unwrap();
        right.start(b.snapshot.clone());

        let mut req1 = BotSendInput::new("one");
        req1.request_id = Some("desk-1".to_owned());
        let sent = live.service.send("bot:a", req1).await.unwrap();
        live.service.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();
        let answered = |rec: &Recorder, text: &str| {
            let v = rec.view();
            visible_text(v.as_ref()).contains(&format!("assistant:{text}"))
                && v.as_ref().is_some_and(|s| s.state == BotLiveSessionState::Idle)
        };
        wait_for(|| answered(&left, "first answer") && answered(&right, "first answer"), "both windows").await;

        a.unsubscribe();
        let mut req2 = BotSendInput::new("two");
        req2.request_id = Some("desk-2".to_owned());
        let again = live.service.send("bot:a", req2).await.unwrap();
        live.service.await_reply("bot:a", &again.submission_id, BotSignal::new()).await.unwrap();
        wait_for(|| answered(&right, "second answer"), "remaining window").await;
        assert!(!visible_text(left.view().as_ref()).contains(&"assistant:second answer".to_owned()));
        assert_eq!(left.gaps() + right.gaps(), 0);
        b.unsubscribe();
        live.close().await;
    }

    /// ts: a Bot deleted while its chat is open sends that chat nothing more and cannot be reopened
    #[tokio::test]
    async fn a_bot_deleted_while_its_chat_is_open_sends_that_chat_nothing_more_and_cannot_be_reopened() {
        let flushes: Arc<Mutex<Vec<Box<dyn FnOnce() + Send + 'static>>>> = Arc::new(Mutex::new(Vec::new()));
        let flushes_c = Arc::clone(&flushes);
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("hello")]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.schedule = Some(Arc::new(move |flush| {
                    flushes_c.lock().unwrap().push(flush);
                }));
            },
        );
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        let mut req = BotSendInput::new("hi");
        req.request_id = Some("desk-1".to_owned());
        let sent = live.service.send("bot:a", req).await.unwrap();
        live.service.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();
        wait_for(|| !flushes.lock().unwrap().is_empty(), "pending events").await;

        live.service.delete_bot("bot:a").await.unwrap();
        live.projection.close(Some("bot:a")).await;
        let drained: Vec<_> = flushes.lock().unwrap().drain(..).collect();
        for f in drained {
            f();
        }
        assert_eq!(tape.events().len(), 0);
        live.projection.notify_state("bot:a", BotLiveSessionState::Idle);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(tape.events().len(), 0);
        assert!(live.projection.subscribe("bot:a", Recorder::new().sink()).await.is_err());
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: connect cards carry their current status, and refresh re-sends a changed one
    #[tokio::test]
    async fn connect_cards_carry_their_current_status_and_refresh_re_sends_a_changed_one() {
        let dismissed = Arc::new(Mutex::new(HashSet::<String>::new()));
        let dismissed_c = Arc::clone(&dismissed);
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.connect_card_status = Some(Arc::new(move |_, card| {
                    let dis = Arc::clone(&dismissed_c);
                    Box::pin(async move {
                        if dis.lock().unwrap().contains(&card.plugin_id) {
                            Ok(BotConnectCardStatus::Dismissed)
                        } else {
                            Ok(card.status)
                        }
                    })
                }));
            },
        );
        let conv = live.service.conversation("bot:a").await.unwrap();
        conv.append_entry(
            BOT_CONNECT_CARD_ENTRY_KIND,
            Some(json!({ "type": "connect_card", "pluginId": "notion", "reason": "Notes", "status": "pending" })),
            vec![],
        )
        .unwrap();
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());
        let card_status = |rec: &Recorder| {
            rec.view().and_then(|v| {
                v.entries.iter().find_map(|e| match e.as_ref() {
                    LiveTranscriptEntry::ConnectCard { card, .. } => Some(card.status),
                    _ => None,
                })
            })
        };
        assert_eq!(card_status(&tape), Some(BotConnectCardStatus::Pending));
        dismissed.lock().unwrap().insert("notion".to_owned());
        live.projection.refresh("bot:a").await;
        wait_for(|| card_status(&tape) == Some(BotConnectCardStatus::Dismissed), "dismissed status").await;
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a pending connect card picks up its new status from a frame that only streams reply text
    #[tokio::test]
    async fn a_pending_connect_card_picks_up_its_new_status_from_a_frame_that_only_streams_reply_text() {
        let dismissed = Arc::new(AtomicBool::new(false));
        let dismissed_c = Arc::clone(&dismissed);
        let card_entry = entry(
            1,
            BOT_CONNECT_CARD_ENTRY_KIND,
            Some(json!({ "type": "connect_card", "pluginId": "notion", "reason": "Notes", "status": "pending" })),
            vec![],
        );
        let conv = FakeConversation::new("conv:a", vec![card_entry.clone()], HashMap::new());
        let conv_c = Arc::clone(&conv);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let c = Arc::clone(&conv_c);
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(|_| Box::pin(async { Ok(BotLiveSessionState::Running { submission_id: "1".to_owned() }) })),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: Some(Arc::new(move |_, card| {
                let dis = dismissed_c.load(Ordering::SeqCst);
                Box::pin(async move {
                    Ok(if dis && card.plugin_id == "notion" { BotConnectCardStatus::Dismissed } else { card.status })
                })
            })),
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });
        let tape = Recorder::new();
        let sub = proj.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());
        let card_status = |rec: &Recorder| {
            rec.view().and_then(|v| {
                v.entries.iter().find_map(|e| match e.as_ref() {
                    LiveTranscriptEntry::ConnectCard { card, .. } => Some(card.status),
                    _ => None,
                })
            })
        };
        assert_eq!(card_status(&tape), Some(BotConnectCardStatus::Pending));

        // Stream reply text frame (same entries, no new entry).
        dismissed.store(true, Ordering::SeqCst);
        let mut docs = HashMap::new();
        docs.insert(
            "pi.live".to_owned(),
            json!({ "run": { "inputs": [1] }, "generation": { "message": { "content": [{ "type": "text", "text": "word word" }] } } }),
        );
        conv.emit_frame(vec![card_entry], docs).await;
        wait_for(|| card_status(&tape) == Some(BotConnectCardStatus::Dismissed), "dismissed on stream frame").await;
        assert_eq!(tape.view().unwrap().entries.len(), 1);
        assert!(tape.view().unwrap().partial.is_some());
        sub.unsubscribe();
        proj.close(None).await;
    }

    // ---------------------------------------------------------------------
    // Group B (Batch 2): Questions, hand-offs, Stop/Resume, queued inputs
    // ---------------------------------------------------------------------

    /// ts: a durable pending connect card that resolved to connected still re-resolves when status reverts on streaming frames or late subscribe
    #[tokio::test]
    async fn a_durable_pending_connect_card_that_resolved_to_connected_still_re_resolves_when_status_reverts_on_streaming_frames_or_late_subscribe()
     {
        let live_status = Arc::new(Mutex::new(BotConnectCardStatus::Connected));
        let status_c = Arc::clone(&live_status);
        let card_entry = entry(
            1,
            BOT_CONNECT_CARD_ENTRY_KIND,
            Some(json!({ "type": "connect_card", "pluginId": "notion", "reason": "Notes", "status": "pending" })),
            vec![],
        );
        let conv = FakeConversation::new("conv:a", vec![card_entry.clone()], HashMap::new());
        let conv_c = Arc::clone(&conv);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let c = Arc::clone(&conv_c);
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(|_| Box::pin(async { Ok(BotLiveSessionState::Running { submission_id: "1".to_owned() }) })),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: Some(Arc::new(move |_, card| {
                let st = *status_c.lock().unwrap();
                Box::pin(async move { Ok(if card.plugin_id == "notion" { st } else { card.status }) })
            })),
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });
        let card_status_of = |entries: &[Arc<LiveTranscriptEntry>]| {
            entries.iter().find_map(|e| match e.as_ref() {
                LiveTranscriptEntry::ConnectCard { card, .. } => Some(card.status),
                _ => None,
            })
        };
        let tape = Recorder::new();
        let first = proj.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(first.snapshot.clone());
        assert_eq!(card_status_of(&tape.view().unwrap().entries), Some(BotConnectCardStatus::Connected));

        *live_status.lock().unwrap() = BotConnectCardStatus::NeedsAccess;
        let second = proj.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(card_status_of(&second.snapshot.entries), Some(BotConnectCardStatus::NeedsAccess));
        wait_for(
            || card_status_of(&tape.view().unwrap().entries) == Some(BotConnectCardStatus::NeedsAccess),
            "needs_access pushed",
        )
        .await;
        second.unsubscribe();

        *live_status.lock().unwrap() = BotConnectCardStatus::Connected;
        proj.refresh("bot:a").await;
        wait_for(
            || card_status_of(&tape.view().unwrap().entries) == Some(BotConnectCardStatus::Connected),
            "connected restored",
        )
        .await;

        *live_status.lock().unwrap() = BotConnectCardStatus::Pending;
        let mut docs = HashMap::new();
        docs.insert(
            "pi.live".to_owned(),
            json!({ "run": { "inputs": [1] }, "generation": { "message": { "content": [{ "type": "text", "text": "streaming" }] } } }),
        );
        conv.emit_frame(vec![card_entry], docs).await;
        wait_for(
            || card_status_of(&tape.view().unwrap().entries) == Some(BotConnectCardStatus::Pending),
            "reverted pending status",
        )
        .await;
        first.unsubscribe();
        proj.close(None).await;
    }

    /// ts: a waiting question reaches subscribers and late joiners, and its answer replaces it with a reply
    #[tokio::test]
    async fn a_waiting_question_reaches_subscribers_and_late_joiners_and_its_answer_replaces_it_with_a_reply() {
        let questions = create_bot_questions();
        let q_args = json!({
            "questions": [{
                "question": "Which colour should the banner use?",
                "header": "Colour",
                "options": [
                    { "label": "Blue", "description": "Calm and cool." },
                    { "label": "Red", "description": "Loud and warm." }
                ]
            }]
        });
        let models = ScriptedModels::messages(vec![
            faux_tool_use(vec![faux_call("q-call", "ask_user_question", q_args)]),
            faux_text("Blue banner coming up."),
        ]);
        let q_reg = questions.clone();
        let q_proj = questions.clone();
        let live = LiveHarness::new(
            models,
            vec!["bot:a"],
            Some(Arc::new(move |bot_id| registry_with(vec![bot_question_candidate(bot_id, &q_reg)]))),
            |_| {},
            |deps, _| {
                deps.question = Some(Arc::new(move |bot_id| q_proj.pending(Some(bot_id)).into_iter().next()));
            },
        );
        let proj_c = live.projection.clone();
        let _unsub_q = questions.on_change(move |bot_id| {
            let proj = proj_c.clone();
            let id = bot_id.to_owned();
            tokio::spawn(async move {
                proj.refresh_question(&id).await;
            });
        });

        let tape = Recorder::new();
        let first = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(first.snapshot.clone());
        assert_eq!(first.snapshot.question, None);

        let mut req = BotSendInput::new("pick a colour");
        req.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", req).await.unwrap();
        wait_for(|| tape.view().as_ref().and_then(|v| v.question.as_ref()).is_some(), "question event").await;
        let wait_id = tape.view().unwrap().question.unwrap().wait_id;

        let late = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(late.snapshot.question.as_ref().map(|q| q.wait_id.as_str()), Some(wait_id.as_str()));
        late.unsubscribe();

        let answer = aiden_json::to_value(&json_answer(&wait_id, "Blue")).unwrap();
        assert_eq!(questions.answer("bot:a", &wait_id, &answer), BotQuestionAnswerOutcome::Answered);
        wait_for(
            || {
                let v = tape.view();
                v.as_ref().is_some_and(|s| s.question.is_none())
                    && visible_text(v.as_ref()).contains(&"assistant:Blue banner coming up.".to_owned())
            },
            "answer and reply",
        )
        .await;
        assert_eq!(tape.gaps(), 0);
        let answer_entry = tape.view().unwrap().entries.iter().find_map(|e| match e.as_ref() {
            LiveTranscriptEntry::QuestionAnswer { text, .. } => Some(text.clone()),
            _ => None,
        });
        assert_eq!(answer_entry.as_deref(), Some("Blue"));
        first.unsubscribe();
        live.close().await;
    }

    /// ts: needsYou agrees with the summary, with or without an open feed, and never reads the transcript
    #[tokio::test]
    async fn needs_you_agrees_with_the_summary_with_or_without_an_open_feed_and_never_reads_the_transcript() {
        let transcript_reads = Arc::new(AtomicUsize::new(0));
        let issue_open = Arc::new(AtomicBool::new(false));
        let unavailable = Arc::new(AtomicBool::new(false));

        let reads_c = Arc::clone(&transcript_reads);
        let issue_c = Arc::clone(&issue_open);
        let unavail_c = Arc::clone(&unavailable);

        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("Hello.")]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, svc| {
                let svc_conv = Arc::clone(&svc);
                deps.conversation = Arc::new(move |bot_id| {
                    let svc = Arc::clone(&svc_conv);
                    let reads = Arc::clone(&reads_c);
                    Box::pin(async move {
                        reads.fetch_add(1, Ordering::SeqCst);
                        let conv = svc.conversation(&bot_id).await?;
                        Ok(Arc::new(conv) as Arc<dyn LiveConversationPort>)
                    })
                });
                let svc_state = Arc::clone(&svc);
                deps.state = Arc::new(move |bot_id| {
                    let svc = Arc::clone(&svc_state);
                    let unavail = Arc::clone(&unavail_c);
                    Box::pin(async move {
                        if unavail.load(Ordering::SeqCst) {
                            return Ok(BotLiveSessionState::Unavailable { reason: "held_by_live_process".to_owned() });
                        }
                        svc.state(&bot_id).await.map(BotLiveSessionState::from)
                    })
                });
                deps.issue_pending = Some(Arc::new(move |_| {
                    let open = issue_c.load(Ordering::SeqCst);
                    Box::pin(async move { open })
                }));
            },
        );

        let states = [(false, false), (true, false), (false, true), (true, true)];
        for (open, gone) in states {
            issue_open.store(open, Ordering::SeqCst);
            unavailable.store(gone, Ordering::SeqCst);
            let before = transcript_reads.load(Ordering::SeqCst);
            let ny = live.projection.needs_you("bot:a").await.unwrap();
            assert_eq!(transcript_reads.load(Ordering::SeqCst), before);
            assert_eq!(ny, open && !gone);
            let summary = live.projection.summary("bot:a").await.unwrap();
            assert_eq!(summary.needs_you, open && !gone);
        }

        issue_open.store(false, Ordering::SeqCst);
        unavailable.store(false, Ordering::SeqCst);
        let tape = Recorder::new();
        let watching = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(watching.snapshot.clone());
        for (open, gone) in states {
            issue_open.store(open, Ordering::SeqCst);
            unavailable.store(gone, Ordering::SeqCst);
            let before = transcript_reads.load(Ordering::SeqCst);
            let ny = live.projection.needs_you("bot:a").await.unwrap();
            assert_eq!(transcript_reads.load(Ordering::SeqCst), before);
            assert_eq!(ny, open);
            assert_eq!(live.projection.summary("bot:a").await.unwrap().needs_you, open);
        }

        issue_open.store(false, Ordering::SeqCst);
        unavailable.store(false, Ordering::SeqCst);
        let mut req = BotSendInput::new("hello");
        req.request_id = Some("feed-signals".to_owned());
        live.service.send("bot:a", req).await.unwrap();
        wait_for(|| visible_text(tape.view().as_ref()).contains(&"assistant:Hello.".to_owned()), "live reply").await;
        let before = transcript_reads.load(Ordering::SeqCst);
        assert!(live.projection.summary("bot:a").await.unwrap().last_reply_at.is_some());
        assert_eq!(transcript_reads.load(Ordering::SeqCst), before);

        watching.unsubscribe();
        tokio::time::sleep(Duration::from_millis(30)).await;
        issue_open.store(true, Ordering::SeqCst);
        unavailable.store(true, Ordering::SeqCst);
        assert!(!live.projection.needs_you("bot:a").await.unwrap());
        assert!(!live.projection.summary("bot:a").await.unwrap().needs_you);
        live.close().await;
    }

    /// ts: a waiting hand-off reaches subscribers and late joiners, reads as waiting, and Done becomes the person's line before the reply
    #[tokio::test]
    async fn a_waiting_hand_off_reaches_subscribers_and_late_joiners_reads_as_waiting_and_done_becomes_the_person_s_line_before_the_reply()
     {
        let handoffs = create_bot_handoffs();
        let models = ScriptedModels::messages(vec![
            faux_tool_use(vec![faux_call("h-call", BOT_HANDOFF_TOOL_NAME, handoff_args())]),
            faux_text("Thanks, the transfer is through."),
        ]);
        let h_reg = handoffs.clone();
        let h_proj = handoffs.clone();
        let live = LiveHarness::new(
            models,
            vec!["bot:a"],
            Some(Arc::new(move |bot_id| {
                registry_with(vec![bot_handoff_candidate(bot_id, &h_reg, BotHandoffDeps::default())])
            })),
            |_| {},
            |deps, _| {
                deps.handoff = Some(Arc::new(move |bot_id| h_proj.pending(Some(bot_id)).into_iter().next()));
            },
        );
        let proj_c = live.projection.clone();
        let _unsub_h = handoffs.on_change(move |bot_id| {
            let proj = proj_c.clone();
            let id = bot_id.to_owned();
            tokio::spawn(async move {
                proj.refresh_handoff(&id).await;
            });
        });

        let tape = Recorder::new();
        let first = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(first.snapshot.clone());
        assert_eq!(first.snapshot.handoff, None);

        let mut req = BotSendInput::new("move the savings");
        req.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", req).await.unwrap();
        wait_for(|| tape.view().as_ref().and_then(|v| v.handoff.as_ref()).is_some(), "handoff event").await;
        let card = tape.view().unwrap().handoff.unwrap();
        assert_eq!(card.action, "Enter the 2FA code for your bank");
        assert_eq!(card.open.as_ref().map(|o| o.url.as_str()), Some("https://bank.example/verify"));
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Waiting)
            },
            "waiting line",
        )
        .await;
        assert!(live.projection.summary("bot:a").await.unwrap().needs_you);

        let late = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(late.snapshot.handoff.as_ref().map(|h| h.wait_id.as_str()), Some(card.wait_id.as_str()));
        late.unsubscribe();

        assert_eq!(
            handoffs.answer("bot:a", &card.wait_id, &json!({ "outcome": "done", "note": "Code entered." })),
            BotHandoffAnswerOutcome::Answered
        );
        wait_for(
            || {
                let v = tape.view();
                v.as_ref().is_some_and(|s| s.handoff.is_none())
                    && visible_text(v.as_ref()).contains(&"assistant:Thanks, the transfer is through.".to_owned())
            },
            "answer and reply",
        )
        .await;
        assert_eq!(tape.gaps(), 0);
        let shown = visible_text(tape.view().as_ref());
        let h_pos = shown.iter().position(|s| s == "handoff_result").unwrap();
        let a_pos = shown.iter().position(|s| s == "assistant:Thanks, the transfer is through.").unwrap();
        assert!(h_pos < a_pos);
        let entries_owned: Vec<LiveTranscriptEntry> =
            tape.view().unwrap().entries.iter().map(|e| (**e).clone()).collect();
        let rows = bot_transcript_rows_summary(&entries_owned, None, false, true);
        assert!(rows.iter().any(|r| matches!(r, BotTranscriptRow::HandoffResult { text } if text == "You did this: Enter the 2FA code for your bank")));
        assert!(!live.projection.summary("bot:a").await.unwrap().needs_you);
        first.unsubscribe();
        live.close().await;
    }

    /// ts: a hand-off that opens or settles without a refresh reaching the open chat is caught up when the next window subscribes
    #[tokio::test]
    async fn a_hand_off_that_opens_or_settles_without_a_refresh_reaching_the_open_chat_is_caught_up_when_the_next_window_subscribes()
     {
        let handoffs = create_bot_handoffs();
        let models = ScriptedModels::messages(vec![
            faux_tool_use(vec![faux_call("h-call", BOT_HANDOFF_TOOL_NAME, handoff_args())]),
            faux_text("Thanks, the transfer is through."),
        ]);
        let h_reg = handoffs.clone();
        let h_proj = handoffs.clone();
        let live = LiveHarness::new(
            models,
            vec!["bot:a"],
            Some(Arc::new(move |bot_id| {
                registry_with(vec![bot_handoff_candidate(bot_id, &h_reg, BotHandoffDeps::default())])
            })),
            |_| {},
            |deps, _| {
                deps.handoff = Some(Arc::new(move |bot_id| h_proj.pending(Some(bot_id)).into_iter().next()));
            },
        );
        let tape = Recorder::new();
        let first = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(first.snapshot.clone());

        let mut req = BotSendInput::new("move the savings");
        req.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", req).await.unwrap();
        wait_for(|| !handoffs.pending(Some("bot:a")).is_empty(), "handoff pending").await;
        let card = handoffs.pending(Some("bot:a"))[0].clone();
        assert_eq!(tape.view().unwrap().handoff, None);

        let opened = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(opened.snapshot.handoff.as_ref().map(|h| h.wait_id.as_str()), Some(card.wait_id.as_str()));
        wait_for(
            || {
                tape.view().as_ref().and_then(|v| v.handoff.as_ref()).map(|h| h.wait_id.as_str())
                    == Some(card.wait_id.as_str())
            },
            "catch-up in open chat",
        )
        .await;
        opened.unsubscribe();

        assert_eq!(
            handoffs.answer("bot:a", &card.wait_id, &json!({ "outcome": "done" })),
            BotHandoffAnswerOutcome::Answered
        );
        wait_for(
            || visible_text(tape.view().as_ref()).contains(&"assistant:Thanks, the transfer is through.".to_owned()),
            "reply",
        )
        .await;
        assert_eq!(tape.view().unwrap().handoff.as_ref().map(|h| h.wait_id.as_str()), Some(card.wait_id.as_str()));

        let settled = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(settled.snapshot.handoff, None);
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.handoff.is_none()), "open chat losing card").await;
        settled.unsubscribe();
        assert_eq!(tape.gaps(), 0);
        first.unsubscribe();
        live.close().await;
    }

    /// ts: Stop pressed while a slow tool runs ends the chat with the person's stopped line
    #[tokio::test]
    async fn stop_pressed_while_a_slow_tool_runs_ends_the_chat_with_the_person_s_stopped_line() {
        let models = ScriptedModels::messages(vec![
            faux_tool_use(vec![faux_call("c1", "read_file", json!({ "path": "groceries.md" }))]),
            faux_text("never"),
        ]);
        let models_c = Arc::clone(&models);
        let slow_reader: Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync> = Arc::new(|_| {
            registry_with(vec![scripted_tool("read_file", BotToolReplay::Safe, |signal| {
                Box::pin(async move {
                    while !signal.is_cancelled() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(ToolFailure("aborted".to_owned()))
                })
            })])
        });
        let live = LiveHarness::new(models, vec!["bot:a"], Some(slow_reader), |_| {}, |_, _| {});
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        let mut req = BotSendInput::new("What's on my list?");
        req.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", req).await.unwrap();
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Reading)
            },
            "tool running",
        )
        .await;
        live.projection.notify_stopping("bot:a");
        live.service.stop("bot:a").await.unwrap();
        assert_eq!(live.service.state("bot:a").await.unwrap(), BotSessionState::Idle);
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.activity.is_none() && v.state == BotLiveSessionState::Idle),
            "stop landed",
        )
        .await;

        let entries_owned: Vec<LiveTranscriptEntry> =
            tape.view().unwrap().entries.iter().map(|e| (**e).clone()).collect();
        let results: Vec<BotToolResultStatus> = entries_owned
            .iter()
            .filter_map(|e| match e {
                LiveTranscriptEntry::ToolResult { status, .. } => Some(*status),
                _ => None,
            })
            .collect();
        assert_eq!(results, vec![BotToolResultStatus::Stopped]);
        for summary_level in [false, true] {
            let rows = bot_transcript_rows_summary(
                &entries_owned,
                tape.view().unwrap().partial.as_deref(),
                false,
                summary_level,
            );
            assert_eq!(rows.last(), Some(&BotTranscriptRow::Stopped));
            if summary_level {
                let recap = rows.iter().find_map(|r| match r {
                    BotTranscriptRow::Recap { step_statuses } => Some(step_statuses.clone()),
                    _ => None,
                });
                assert_eq!(recap, Some(vec![BotToolResultStatus::Stopped]));
            }
        }
        assert_eq!(models_c.calls(), 1);
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a reply's activity follows the work: getting ready, reading while a file tool runs, writing, then nothing
    #[tokio::test]
    async fn a_reply_s_activity_follows_the_work_getting_ready_reading_while_a_file_tool_runs_writing_then_nothing() {
        let conv = FakeConversation::new("conv:a", vec![], HashMap::new());
        let state = Arc::new(Mutex::new(BotLiveSessionState::Idle));
        let conv_c = Arc::clone(&conv);
        let state_c = Arc::clone(&state);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let c = Arc::clone(&conv_c);
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(move |_| {
                let st = state_c.lock().unwrap().clone();
                Box::pin(async move { Ok(st) })
            }),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
            approval_pending: None,
            issue_pending: None,
            now: Some(Arc::new(|| 5_000)),
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });
        let tape = Recorder::new();
        let sub = proj.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());
        assert_eq!(sub.snapshot.activity, None);

        // 1. Preparing
        *state.lock().unwrap() = BotLiveSessionState::Running { submission_id: "1".to_owned() };
        proj.notify_state("bot:a", BotLiveSessionState::Running { submission_id: "1".to_owned() });
        let user = entry(
            1,
            USER_ENTRY_KIND,
            None,
            vec![json!({ "role": "user", "content": "What's on my list?", "timestamp": 1 })],
        );
        let mut docs = HashMap::new();
        docs.insert("pi.live".to_owned(), json!({ "run": { "inputs": [1] } }));
        conv.emit_frame(vec![user.clone()], docs).await;
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Preparing)
            },
            "preparing",
        )
        .await;

        // 2. Reading tool
        let call = entry(
            2,
            ASSISTANT_ENTRY_KIND,
            None,
            vec![
                json!({ "role": "assistant", "stopReason": "toolUse", "timestamp": 2, "content": [{ "type": "toolCall", "id": "c1", "name": "read_file", "arguments": { "text": "groceries" } }] }),
            ],
        );
        let mut docs_read = HashMap::new();
        docs_read.insert("pi.live".to_owned(), json!({ "run": { "inputs": [1] }, "tools": [{ "callId": "c1", "name": "read_file", "status": "running" }] }));
        conv.emit_frame(vec![user.clone(), call.clone()], docs_read).await;
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Reading)
            },
            "reading",
        )
        .await;
        assert_eq!(
            tape.view().unwrap().activity.as_ref().unwrap().step,
            Some(BotLiveActivityStep { kind: BotToolPhase::Reading, label: "Reading".to_owned(), detail: None })
        );
        assert!(tape.view().unwrap().activity.as_ref().unwrap().started_at > 0);

        // 3. Writing
        let mut docs_write = HashMap::new();
        docs_write.insert("pi.live".to_owned(), json!({ "run": { "inputs": [1] }, "generation": { "message": { "content": [{ "type": "text", "text": "Eggs and milk." }] } } }));
        conv.emit_frame(vec![user.clone(), call.clone()], docs_write).await;
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Writing)
            },
            "writing",
        )
        .await;

        // 4. Idle
        *state.lock().unwrap() = BotLiveSessionState::Idle;
        conv.emit_frame(vec![user, call], HashMap::new()).await;
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.activity.is_none() && v.state == BotLiveSessionState::Idle),
            "idle",
        )
        .await;

        let phases = observed_phases(&tape.events());
        assert!(in_order(
            &phases,
            &[
                BotActivityPhase::Preparing,
                BotActivityPhase::Thinking,
                BotActivityPhase::Reading,
                BotActivityPhase::Thinking,
                BotActivityPhase::Writing
            ]
        ));
        assert!(phases.contains(&Some(BotActivityPhase::Writing)));
        assert_eq!(phases.last().copied(), Some(None));
        sub.unsubscribe();
        proj.close(None).await;
    }

    /// ts: Stop pressed while nothing runs is ignored, so the next reply never starts at Stopping
    #[tokio::test]
    async fn stop_pressed_while_nothing_runs_is_ignored_so_the_next_reply_never_starts_at_stopping() {
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("hello world")]),
            vec!["bot:a"],
            None,
            |_| {},
            |_, _| {},
        );
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());
        live.projection.notify_stopping("bot:a");
        let mut req = BotSendInput::new("hi");
        req.request_id = Some("desk-1".to_owned());
        let sent = live.service.send("bot:a", req).await.unwrap();
        live.service.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.activity.is_none() && v.state == BotLiveSessionState::Idle),
            "reply landed",
        )
        .await;
        assert!(!observed_phases(&tape.events()).contains(&Some(BotActivityPhase::Stopping)));
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a Stop for one Bot leaves another Bot's running reply on its work, never Stopping
    #[tokio::test]
    async fn a_stop_for_one_bot_leaves_another_bot_s_running_reply_on_its_work_never_stopping() {
        let conv_a = FakeConversation::new("conv:a", vec![], HashMap::new());
        let conv_b = FakeConversation::new("conv:b", vec![], HashMap::new());
        let st_a = Arc::new(Mutex::new(BotLiveSessionState::Running { submission_id: "1".to_owned() }));
        let st_b = Arc::new(Mutex::new(BotLiveSessionState::Running { submission_id: "1".to_owned() }));
        let mut docs_writing = HashMap::new();
        docs_writing.insert("pi.live".to_owned(), json!({ "run": { "inputs": [1] }, "generation": { "message": { "content": [{ "type": "text", "text": "word word" }] } } }));
        *conv_a.docs.lock().unwrap() = docs_writing.clone();
        *conv_b.docs.lock().unwrap() = docs_writing;

        let ca = Arc::clone(&conv_a);
        let cb = Arc::clone(&conv_b);
        let sa = Arc::clone(&st_a);
        let sb = Arc::clone(&st_b);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |bot_id| {
                let c = if bot_id == "bot:a" { Arc::clone(&ca) } else { Arc::clone(&cb) };
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(move |bot_id| {
                let st = if bot_id == "bot:a" { sa.lock().unwrap().clone() } else { sb.lock().unwrap().clone() };
                Box::pin(async move { Ok(st) })
            }),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });
        let intents = create_bot_turn_intents(None);
        let proj_target: Arc<dyn BotTurnIntentTarget> = Arc::new(proj.clone());
        let unwire = wire_bot_live_turn_intents(&intents, Arc::new(move || Arc::clone(&proj_target)));

        let tape_a = Recorder::new();
        let tape_b = Recorder::new();
        let sub_a = proj.subscribe("bot:a", tape_a.sink()).await.unwrap();
        tape_a.start(sub_a.snapshot.clone());
        let sub_b = proj.subscribe("bot:b", tape_b.sink()).await.unwrap();
        tape_b.start(sub_b.snapshot.clone());
        assert_eq!(tape_a.view().unwrap().activity.as_ref().unwrap().phase, BotActivityPhase::Writing);
        assert_eq!(tape_b.view().unwrap().activity.as_ref().unwrap().phase, BotActivityPhase::Writing);

        let st_a_stop = Arc::clone(&st_a);
        let conv_a_stop = Arc::clone(&conv_a);
        stop_with_intents(&intents, "bot:a", || async move {
            *st_a_stop.lock().unwrap() = BotLiveSessionState::Idle;
            conv_a_stop.emit_frame(vec![], HashMap::new()).await;
            Ok::<(), String>(())
        })
        .await
        .unwrap();
        wait_for(
            || tape_a.view().as_ref().is_some_and(|v| v.activity.is_none() && v.state == BotLiveSessionState::Idle),
            "bot A stopped",
        )
        .await;
        assert!(observed_phases(&tape_a.events()).contains(&Some(BotActivityPhase::Stopping)));

        proj.refresh_activity("bot:b").await;
        assert_eq!(tape_b.view().unwrap().state.kind_str(), "running");
        assert_eq!(tape_b.view().unwrap().activity.as_ref().unwrap().phase, BotActivityPhase::Writing);
        assert!(!observed_phases(&tape_b.events()).contains(&Some(BotActivityPhase::Stopping)));
        sub_a.unsubscribe();
        sub_b.unsubscribe();
        unwire();
        proj.close(None).await;
    }

    /// ts: a Stop announced while nothing runs changes nothing, and the next reply starts at Getting ready
    #[tokio::test]
    async fn a_stop_announced_while_nothing_runs_changes_nothing_and_the_next_reply_starts_at_getting_ready() {
        let gate = Arc::new(tokio::sync::Notify::new());
        let opened = Arc::new(AtomicBool::new(false));
        let gate_c = Arc::clone(&gate);
        let opened_c = Arc::clone(&opened);
        let gated_step: StepHandler = Box::new(move |_, _| {
            Box::pin(async move {
                while !opened_c.load(Ordering::SeqCst) {
                    let n = gate_c.notified();
                    tokio::pin!(n);
                    n.as_mut().enable();
                    if opened_c.load(Ordering::SeqCst) {
                        break;
                    }
                    n.await;
                }
                Ok(faux_text("word word word"))
            })
        });
        let live = LiveHarness::new(ScriptedModels::new(vec![gated_step]), vec!["bot:a"], None, |_| {}, |_, _| {});
        let intents = create_bot_turn_intents(None);
        let target: Arc<dyn BotTurnIntentTarget> = Arc::new(live.projection.clone());
        let unwire = wire_bot_live_turn_intents(&intents, Arc::new(move || Arc::clone(&target)));

        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        let svc = Arc::clone(&live.service);
        stop_with_intents(&intents, "bot:a", || async move { svc.stop("bot:a").await }).await.unwrap();

        let mut req = BotSendInput::new("hi");
        req.request_id = Some("desk-1".to_owned());
        let sent = live.service.send("bot:a", req).await.unwrap();
        wait_for(|| tape.view().as_ref().and_then(|v| v.activity.as_ref()).is_some(), "next reply line").await;
        assert_eq!(tape.view().unwrap().activity.unwrap().phase, BotActivityPhase::Preparing);

        opened.store(true, Ordering::SeqCst);
        gate.notify_waiters();
        live.service.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.activity.is_none() && v.state == BotLiveSessionState::Idle),
            "reply landed",
        )
        .await;
        assert!(!observed_phases(&tape.events()).contains(&Some(BotActivityPhase::Stopping)));
        sub.unsubscribe();
        unwire();
        live.close().await;
    }

    /// ts: a Stop that fails stops reading Stopping and the reply goes on; the Stop after it ends the reply
    #[tokio::test]
    async fn a_stop_that_fails_stops_reading_stopping_and_the_reply_goes_on_the_stop_after_it_ends_the_reply() {
        let conv = FakeConversation::new("conv:a", vec![], HashMap::new());
        let state = Arc::new(Mutex::new(BotLiveSessionState::Running { submission_id: "1".to_owned() }));
        let mut docs_writing = HashMap::new();
        docs_writing.insert("pi.live".to_owned(), json!({ "run": { "inputs": [1] }, "generation": { "message": { "content": [{ "type": "text", "text": "word word" }] } } }));
        *conv.docs.lock().unwrap() = docs_writing;

        let conv_c = Arc::clone(&conv);
        let state_c = Arc::clone(&state);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let c = Arc::clone(&conv_c);
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(move |_| {
                let st = state_c.lock().unwrap().clone();
                Box::pin(async move { Ok(st) })
            }),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });
        let intents = create_bot_turn_intents(None);
        let target: Arc<dyn BotTurnIntentTarget> = Arc::new(proj.clone());
        let unwire = wire_bot_live_turn_intents(&intents, Arc::new(move || Arc::clone(&target)));

        let tape = Recorder::new();
        let sub = proj.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());
        assert_eq!(tape.view().unwrap().activity.as_ref().unwrap().phase, BotActivityPhase::Writing);
        let pressed = tape.events().len();

        let res =
            stop_with_intents(&intents, "bot:a", || async { Err::<(), _>("The Bot is held by another Aiden.") }).await;
        assert!(res.is_err());
        wait_for(
            || {
                let phases = observed_phases(&tape.events()[pressed..]);
                phases.last().copied() == Some(Some(BotActivityPhase::Writing))
            },
            "return to writing",
        )
        .await;
        assert_eq!(
            observed_phases(&tape.events()[pressed..]),
            vec![Some(BotActivityPhase::Stopping), Some(BotActivityPhase::Writing)]
        );
        assert_eq!(tape.view().unwrap().state.kind_str(), "running");

        let st_stop = Arc::clone(&state);
        let conv_stop = Arc::clone(&conv);
        stop_with_intents(&intents, "bot:a", || async move {
            *st_stop.lock().unwrap() = BotLiveSessionState::Idle;
            conv_stop.emit_frame(vec![], HashMap::new()).await;
            Ok::<(), String>(())
        })
        .await
        .unwrap();
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.activity.is_none() && v.state == BotLiveSessionState::Idle),
            "second stop landed",
        )
        .await;
        let since = observed_phases(&tape.events()[pressed..]);
        assert!(since.iter().rposition(|p| *p == Some(BotActivityPhase::Stopping)).unwrap() > 0);
        sub.unsubscribe();
        unwire();
        proj.close(None).await;
    }

    /// ts: Resume is announced only for a Resume the session carried out, and before the resumed run is published
    #[tokio::test]
    async fn resume_is_announced_only_for_a_resume_the_session_carried_out_and_before_the_resumed_run_is_published() {
        let dir = tempfile::tempdir().unwrap();
        crate::bot_session_service::kill_mid_stream(dir.path()).await;
        let intents = create_bot_turn_intents(None);
        let heard = Arc::new(Mutex::new(Vec::<String>::new()));
        let heard_i = Arc::clone(&heard);
        let _unsub_i = intents.on_intent(Arc::new(move |bot_id, intent| {
            heard_i.lock().unwrap().push(format!("{} {bot_id}", intent.as_str()));
            Ok(())
        }));
        let intents_resumed = intents.clone();
        let heard_st = Arc::clone(&heard);
        let proj_slot: Arc<Mutex<Option<SessionBotLiveProjection>>> = Arc::new(Mutex::new(None));
        let proj_slot_h = Arc::clone(&proj_slot);

        let live = LiveHarness::at(
            dir,
            ScriptedModels::messages(vec![faux_text("resumed answer")]),
            vec!["bot:a", "bot:killed"],
            None,
            |hooks| {
                hooks.on_resumed = Some(Arc::new(move |bot_id| {
                    intents_resumed.announce(bot_id, BotTurnIntent::Resuming);
                }));
                hooks.on_state_change = Some(Arc::new(move |bot_id, st| {
                    let live_st = BotLiveSessionState::from(st.clone());
                    heard_st.lock().unwrap().push(format!("{} {bot_id}", live_st.kind_str()));
                    if let Some(p) = proj_slot_h.lock().unwrap().as_ref() {
                        p.notify_state(bot_id, live_st);
                    }
                }));
            },
            |_, _| {},
        );
        *proj_slot.lock().unwrap() = Some(live.projection.clone());
        let target: Arc<dyn BotTurnIntentTarget> = Arc::new(live.projection.clone());
        let unwire = wire_bot_live_turn_intents(&intents, Arc::new(move || Arc::clone(&target)));

        live.service.initialize().await.unwrap();
        heard.lock().unwrap().clear();
        // Nothing to pick up: an idle Bot's Resume announces nothing.
        live.service.resume("bot:a").await.unwrap();
        live.service.resume("bot:a").await.unwrap();
        assert_eq!(*heard.lock().unwrap(), Vec::<String>::new());

        live.service.resume("bot:killed").await.unwrap();
        live.service.resume("bot:killed").await.unwrap();
        // Heard before the running state, so the projection marks the run it starts.
        let first_two: Vec<String> = heard.lock().unwrap().iter().take(2).cloned().collect();
        assert_eq!(first_two, vec!["resuming bot:killed", "running bot:killed"]);
        wait_for_async(
            || {
                let svc = Arc::clone(&live.service);
                async move { svc.state("bot:killed").await.ok() == Some(BotSessionState::Idle) }
            },
            "the resumed turn to finish",
        )
        .await;
        assert_eq!(heard.lock().unwrap().iter().filter(|line| line.starts_with("resuming")).count(), 1);
        heard.lock().unwrap().clear();
        live.service.resume("bot:killed").await.unwrap();
        assert_eq!(*heard.lock().unwrap(), Vec::<String>::new());
        unwire();
        live.close().await;
    }

    /// Streams `first` then `second`, then holds its reply until released or aborted.
    struct StreamingModel {
        release: Arc<tokio::sync::Notify>,
    }

    impl DurableModelProvider for StreamingModel {
        fn generate(
            &self,
            _: DurableModelRequest,
            _: BotSignal,
        ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
            panic!("the harness asks for a streamed answer");
        }

        fn generate_streaming(
            &self,
            _: DurableModelRequest,
            _: BotSignal,
            partial: DurablePartialSink,
        ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
            let release = Arc::clone(&self.release);
            Box::pin(async move {
                partial(&faux_text("Once"));
                tokio::time::sleep(Duration::from_millis(50)).await;
                partial(&faux_text("Once upon"));
                release.notified().await;
                Ok(faux_text("Once upon a time."))
            })
        }
    }

    /// rust-only: the durable engine publishes a streaming answer, keeps it on Stop, and saves it when it closes
    #[tokio::test]
    async fn a_streaming_answer_reaches_the_chat_survives_stop_and_is_recovered_after_a_pause() {
        let release = Arc::new(tokio::sync::Notify::new());
        let models = Arc::new(StreamingModel { release: Arc::clone(&release) });
        let live = LiveHarness::new(models, vec!["bot:a"], None, |_| {}, |_, _| {});
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());
        let partial = |text: &'static str| {
            let tape = &tape;
            move || tape.view().is_some_and(|view| view.partial.as_deref() == Some(text))
        };
        let settled = || {
            tape.view()
                .is_some_and(|view| view.partial.is_none() && view.activity.is_none() && !view.state.is_running())
        };
        let answers = || -> Vec<String> {
            tape.view()
                .unwrap()
                .entries
                .iter()
                .filter_map(|entry| match entry.as_ref() {
                    LiveTranscriptEntry::Assistant { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };

        live.service.send("bot:a", BotSendInput::new("a story")).await.unwrap();
        wait_for(partial("Once upon"), "the streamed text").await;
        assert_eq!(tape.view().unwrap().activity.unwrap().phase, BotActivityPhase::Writing);
        release.notify_one();
        wait_for(settled, "the whole answer").await;
        assert_eq!(answers(), ["Once upon a time."]);

        live.service.send("bot:a", BotSendInput::new("another")).await.unwrap();
        wait_for(partial("Once upon"), "the second streamed text").await;
        live.service.stop("bot:a").await.unwrap();
        wait_for(settled, "the stopped answer").await;
        assert_eq!(answers(), ["Once upon a time.", "Once upon"]);

        live.service.send("bot:a", BotSendInput::new("a third")).await.unwrap();
        wait_for(partial("Once upon"), "the third streamed text").await;
        live.service.pause("bot:a", BotPauseOrigin::Mac).await.unwrap();
        wait_for(|| tape.view().is_some_and(|view| view.state.kind_str() == "paused"), "the pause").await;
        assert_eq!(answers(), ["Once upon a time.", "Once upon", "Once upon"], "what it wrote is recovered once");
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a Resume after a crash mid-reply picks up where it left off; the killed run's text is not new writing
    #[tokio::test]
    async fn a_resume_after_a_crash_mid_reply_picks_up_where_it_left_off_the_killed_run_s_text_is_not_new_writing() {
        let mut killed_docs = HashMap::new();
        killed_docs.insert(
            "pi.live".to_owned(),
            json!({
                "run": { "taskId": 1, "inputs": [1] },
                "generation": { "attempt": 1, "message": { "content": [{ "type": "text", "text": "word word" }] } }
            }),
        );
        let conv = FakeConversation::new("conv:killed", vec![], killed_docs.clone());
        let state = Arc::new(Mutex::new(BotLiveSessionState::Interrupted { submission_id: "1".to_owned() }));
        let conv_c = Arc::clone(&conv);
        let state_c = Arc::clone(&state);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let c = Arc::clone(&conv_c);
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(move |_| {
                let st = state_c.lock().unwrap().clone();
                Box::pin(async move { Ok(st) })
            }),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });
        let intents = create_bot_turn_intents(None);
        let target: Arc<dyn BotTurnIntentTarget> = Arc::new(proj.clone());
        let unwire = wire_bot_live_turn_intents(&intents, Arc::new(move || Arc::clone(&target)));

        let tape = Recorder::new();
        let sub = proj.subscribe("bot:killed", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());
        assert_eq!(sub.snapshot.state.kind_str(), "interrupted");
        assert!(sub.snapshot.partial.as_deref().unwrap_or("").contains("word"));

        // Resume announced before running state: killed run's text is still in pi.live, so phase MUST be Resuming!
        intents.announce("bot:killed", BotTurnIntent::Resuming);
        *state.lock().unwrap() = BotLiveSessionState::Running { submission_id: "1".to_owned() };
        proj.notify_state("bot:killed", BotLiveSessionState::Running { submission_id: "1".to_owned() });
        wait_for(|| tape.view().as_ref().and_then(|v| v.activity.as_ref()).is_some(), "resumed line").await;
        proj.refresh_activity("bot:killed").await;
        assert_eq!(tape.view().unwrap().activity.unwrap().phase, BotActivityPhase::Resuming);

        // Once the resumed run streams new text, phase becomes Writing, then Idle.
        let mut new_docs = HashMap::new();
        new_docs.insert(
            "pi.live".to_owned(),
            json!({
                "run": { "taskId": 2, "inputs": [1] },
                "generation": { "attempt": 2, "message": { "content": [{ "type": "text", "text": "resumed answer" }] } }
            }),
        );
        conv.emit_frame(vec![], new_docs).await;
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Writing)
            },
            "writing",
        )
        .await;

        *state.lock().unwrap() = BotLiveSessionState::Idle;
        conv.emit_frame(vec![], HashMap::new()).await;
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.activity.is_none() && v.state == BotLiveSessionState::Idle),
            "idle",
        )
        .await;

        let phases: Vec<BotActivityPhase> = observed_phases(&tape.events()).into_iter().flatten().collect();
        assert_eq!(phases.first().copied(), Some(BotActivityPhase::Resuming));
        assert!(in_order(&observed_phases(&tape.events()), &[BotActivityPhase::Resuming, BotActivityPhase::Writing]));
        sub.unsubscribe();
        unwire();
        proj.close(None).await;
    }

    /// ts: a Resume marks the run it started, and the turn after it reads normally
    #[tokio::test]
    async fn a_resume_marks_the_run_it_started_and_the_turn_after_it_reads_normally() {
        let live = LiveHarness::new(
            ScriptedModels::new(vec![streamed_after(150, "first reply"), streamed_after(150, "second reply")]),
            vec!["bot:a"],
            None,
            |_| {},
            |_, _| {},
        );
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        live.projection.notify_resuming("bot:a");
        let mut r1 = BotSendInput::new("resumed turn");
        r1.request_id = Some("desk-1".to_owned());
        let s1 = live.service.send("bot:a", r1).await.unwrap();
        live.service.await_reply("bot:a", &s1.submission_id, BotSignal::new()).await.unwrap();
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.activity.is_none() && v.state == BotLiveSessionState::Idle),
            "turn 1 idle",
        )
        .await;
        assert!(observed_phases(&tape.events()).contains(&Some(BotActivityPhase::Resuming)));

        let after = tape.events().len();
        let mut r2 = BotSendInput::new("the next turn");
        r2.request_id = Some("desk-2".to_owned());
        let s2 = live.service.send("bot:a", r2).await.unwrap();
        live.service.await_reply("bot:a", &s2.submission_id, BotSignal::new()).await.unwrap();
        wait_for(
            || {
                visible_text(tape.view().as_ref()).contains(&"assistant:second reply".to_owned())
                    && tape.view().unwrap().state == BotLiveSessionState::Idle
            },
            "turn 2 idle",
        )
        .await;
        assert!(!observed_phases(&tape.events()[after..]).contains(&Some(BotActivityPhase::Resuming)));
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a tool round hands the run to a new generation but is still one turn: one start time, and Stop keeps reading Stopping
    #[tokio::test]
    async fn a_tool_round_hands_the_run_to_a_new_generation_but_is_still_one_turn_one_start_time_and_stop_keeps_reading_stopping()
     {
        let gate = Arc::new(tokio::sync::Notify::new());
        let released = Arc::new(AtomicBool::new(false));
        let gate_c = Arc::clone(&gate);
        let rel_c = Arc::clone(&released);
        let tick = Arc::new(AtomicI64::new(1_000));
        let tick_c = Arc::clone(&tick);

        let reader: Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync> = Arc::new(move |_| {
            let gate = Arc::clone(&gate_c);
            let rel = Arc::clone(&rel_c);
            registry_with(vec![scripted_tool("read_file", BotToolReplay::Safe, move |_| {
                let gate = Arc::clone(&gate);
                let rel = Arc::clone(&rel);
                Box::pin(async move {
                    while !rel.load(Ordering::SeqCst) {
                        let n = gate.notified();
                        tokio::pin!(n);
                        n.as_mut().enable();
                        if rel.load(Ordering::SeqCst) {
                            break;
                        }
                        n.await;
                    }
                    Ok(AgentToolResult::text("eggs, milk"))
                })
            })])
        });
        let models = ScriptedModels::messages(vec![
            faux_tool_use(vec![faux_call("c1", "read_file", json!({ "path": "groceries.md" }))]),
            faux_text("Here are your groceries."),
        ]);
        let live = LiveHarness::new(
            models,
            vec!["bot:a"],
            Some(reader),
            |_| {},
            |deps, _| {
                deps.now = Some(Arc::new(move || tick_c.fetch_add(1_000, Ordering::SeqCst) + 1_000));
            },
        );
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        let mut req = BotSendInput::new("list?");
        req.request_id = Some("desk-1".to_owned());
        let sent = live.service.send("bot:a", req).await.unwrap();
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Reading)
            },
            "reading phase",
        )
        .await;
        live.projection.notify_stopping("bot:a");
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Stopping)
            },
            "stopping line",
        )
        .await;
        let stopped_at = tape.events().len();

        released.store(true, Ordering::SeqCst);
        gate.notify_waiters();
        live.service.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.activity.is_none() && v.state == BotLiveSessionState::Idle),
            "reply landed",
        )
        .await;

        let turns = observed_turns(&tape.events());
        let unique_starts: HashSet<i64> = turns.iter().map(|(s, _)| *s).collect();
        assert_eq!(unique_starts.len(), 1);
        let after: Vec<BotActivityPhase> =
            observed_phases(&tape.events()[stopped_at..]).into_iter().flatten().collect();
        assert!(after.is_empty());
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a follow-up turn queued behind a running one gets its own start time and a clean line
    #[tokio::test]
    async fn a_follow_up_turn_queued_behind_a_running_one_gets_its_own_start_time_and_a_clean_line() {
        let conv = FakeConversation::new("conv:a", vec![], HashMap::new());
        let state = Arc::new(Mutex::new(BotLiveSessionState::Running { submission_id: "1".to_owned() }));
        let tick = Arc::new(AtomicI64::new(1_000));
        let tick_c = Arc::clone(&tick);
        let conv_c = Arc::clone(&conv);
        let state_c = Arc::clone(&state);

        let mut docs1 = HashMap::new();
        docs1.insert("pi.live".to_owned(), json!({ "run": { "inputs": [1] }, "generation": { "message": { "content": [{ "type": "text", "text": "first" }] } } }));
        *conv.docs.lock().unwrap() = docs1;

        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let c = Arc::clone(&conv_c);
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(move |_| {
                let st = state_c.lock().unwrap().clone();
                Box::pin(async move { Ok(st) })
            }),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
            approval_pending: None,
            issue_pending: None,
            now: Some(Arc::new(move || tick_c.fetch_add(1_000, Ordering::SeqCst) + 1_000)),
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });
        let tape = Recorder::new();
        let sub = proj.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());
        let start1 = tape.view().unwrap().activity.as_ref().unwrap().started_at;
        proj.notify_stopping("bot:a");
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Stopping)
            },
            "stopping",
        )
        .await;

        // Follow-up replaces the run with a new runKey (inputs: [2]) without an idle gap!
        let mut docs2 = HashMap::new();
        docs2.insert("pi.live".to_owned(), json!({ "run": { "inputs": [2] }, "generation": { "message": { "content": [{ "type": "text", "text": "second" }] } } }));
        conv.emit_frame(vec![], docs2).await;
        wait_for(
            || tape.view().as_ref().and_then(|v| v.activity.as_ref()).is_some_and(|a| a.started_at > start1),
            "new start time",
        )
        .await;
        let act2 = tape.view().unwrap().activity.unwrap();
        assert!(act2.started_at > start1);
        assert_ne!(act2.phase, BotActivityPhase::Stopping);
        sub.unsubscribe();
        proj.close(None).await;
    }

    /// ts: a follow-up sent while the Bot works shows as queued, and Remove withdraws it before it runs
    #[tokio::test]
    async fn a_follow_up_sent_while_the_bot_works_shows_as_queued_and_remove_withdraws_it_before_it_runs() {
        let gate = Arc::new(tokio::sync::Notify::new());
        let gate_c = Arc::clone(&gate);
        let slow_first: StepHandler = Box::new(move |_, signal| {
            Box::pin(async move {
                while !signal.aborted() {
                    tokio::select! {
                        _ = gate_c.notified() => {}
                        _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                    }
                }
                Err("aborted".to_owned())
            })
        });
        let models = ScriptedModels::new(vec![slow_first, Box::new(|_, _| Box::pin(async { Ok(faux_text("never")) }))]);
        let models_c = Arc::clone(&models);
        let live = LiveHarness::new(models, vec!["bot:a"], None, |_| {}, |_, _| {});
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());
        assert!(sub.snapshot.queued.is_empty());

        let mut req1 = BotSendInput::new("Plan dinners");
        req1.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", req1).await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.state.is_running()), "running").await;

        let mut req2 = BotSendInput::new("Also add dessert");
        req2.request_id = Some("desk-2".to_owned());
        req2.when_busy = Some("followUp".to_owned());
        let queued = live.service.send("bot:a", req2).await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.queued.len() == 1), "queued message").await;
        assert_eq!(
            tape.view().unwrap().queued,
            vec![BotQueuedMessage {
                submission_id: queued.submission_id.clone(),
                mode: "followUp".to_owned(),
                text: "Also add dessert".to_owned(),
                image_count: 0,
            }]
        );
        assert_eq!(
            live.service.withdraw("bot:a", &queued.submission_id, false).await.unwrap(),
            BotWithdrawResult::Withdrawn
        );
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.queued.is_empty()), "queued removed").await;
        live.service.stop("bot:a").await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.state == BotLiveSessionState::Idle), "stopped").await;
        assert_eq!(models_c.calls(), 1);
        assert!(!visible_text(tape.view().as_ref()).contains(&"user:Also add dessert".to_owned()));
        sub.unsubscribe();
        gate.notify_waiters();
        live.close().await;
    }

    /// ts: Remove on a queued message whose turn already started withdraws nothing
    #[tokio::test]
    async fn remove_on_a_queued_message_whose_turn_already_started_withdraws_nothing() {
        let gate1 = Arc::new(tokio::sync::Notify::new());
        let open1 = Arc::new(AtomicBool::new(false));
        let gate1_c = Arc::clone(&gate1);
        let open1_c = Arc::clone(&open1);
        let step1: StepHandler = Box::new(move |_, _| {
            Box::pin(async move {
                while !open1_c.load(Ordering::SeqCst) {
                    let n = gate1_c.notified();
                    tokio::pin!(n);
                    n.as_mut().enable();
                    if open1_c.load(Ordering::SeqCst) {
                        break;
                    }
                    n.await;
                }
                Ok(faux_text("first done"))
            })
        });
        let step2: StepHandler = Box::new(|_, signal| {
            Box::pin(async move {
                while !signal.aborted() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err("aborted".to_owned())
            })
        });
        let live = LiveHarness::new(ScriptedModels::new(vec![step1, step2]), vec!["bot:a"], None, |_| {}, |_, _| {});
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        let mut req1 = BotSendInput::new("one");
        req1.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", req1).await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.state.is_running()), "turn 1 running").await;

        let mut req2 = BotSendInput::new("two");
        req2.request_id = Some("desk-2".to_owned());
        req2.when_busy = Some("followUp".to_owned());
        let second = live.service.send("bot:a", req2).await.unwrap();
        open1.store(true, Ordering::SeqCst);
        gate1.notify_waiters();
        wait_for(|| visible_text(tape.view().as_ref()).contains(&"user:two".to_owned()), "follow-up started").await;
        assert_eq!(
            live.service.withdraw("bot:a", &second.submission_id, false).await.unwrap(),
            BotWithdrawResult::Started
        );
        assert_eq!(live.service.withdraw("bot:a", "999999", false).await.unwrap(), BotWithdrawResult::Gone);
        live.service.stop("bot:a").await.unwrap();
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a routine queued behind a reply that calls a tool is never listed, even once its notice is placed
    #[tokio::test]
    async fn a_routine_queued_behind_a_reply_that_calls_a_tool_is_never_listed_even_once_its_notice_is_placed() {
        let gate = Arc::new(tokio::sync::Notify::new());
        let released = Arc::new(AtomicBool::new(false));
        let gate_c = Arc::clone(&gate);
        let rel_c = Arc::clone(&released);
        let reader: Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync> = Arc::new(move |_| {
            let gate = Arc::clone(&gate_c);
            let rel = Arc::clone(&rel_c);
            registry_with(vec![scripted_tool("read_file", BotToolReplay::Safe, move |_| {
                let gate = Arc::clone(&gate);
                let rel = Arc::clone(&rel);
                Box::pin(async move {
                    while !rel.load(Ordering::SeqCst) {
                        let n = gate.notified();
                        tokio::pin!(n);
                        n.as_mut().enable();
                        if rel.load(Ordering::SeqCst) {
                            break;
                        }
                        n.await;
                    }
                    Ok(AgentToolResult::text("eggs, milk"))
                })
            })])
        });
        let models = ScriptedModels::messages(vec![
            faux_tool_use(vec![faux_call("c1", "read_file", json!({ "path": "groceries.md" }))]),
            faux_text("first reply"),
            faux_text("routine reply"),
        ]);
        let live = LiveHarness::new(models, vec!["bot:a"], Some(reader), |_| {}, |_, _| {});
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        let mut req1 = BotSendInput::new("list?");
        req1.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", req1).await.unwrap();
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Reading)
            },
            "reading",
        )
        .await;

        let mut routine_req = BotSendInput::new("Check in on today");
        routine_req.request_id = Some("routine:r1:1".to_owned());
        routine_req.routine_label = Some("Morning check-in".to_owned());
        live.service.send("bot:a", routine_req).await.unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        released.store(true, Ordering::SeqCst);
        gate.notify_waiters();

        wait_for(
            || visible_text(tape.view().as_ref()).contains(&"assistant:routine reply".to_owned()),
            "routine reply",
        )
        .await;
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.state == BotLiveSessionState::Idle), "idle").await;
        let queued_texts: Vec<String> = tape
            .events()
            .into_iter()
            .flat_map(|ev| match ev.body {
                SessionBotLiveEventBody::Queued { queued } => queued.into_iter().map(|q| q.text).collect(),
                _ => Vec::new(),
            })
            .collect();
        assert!(queued_texts.is_empty());
        assert!(tape.view().unwrap().queued.is_empty());
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a notice left behind by Stop does not hide the person's next queued message
    #[tokio::test]
    async fn a_notice_left_behind_by_stop_does_not_hide_the_person_s_next_queued_message() {
        let slow = || -> StepHandler {
            Box::new(|_, signal| {
                Box::pin(async move {
                    while !signal.aborted() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err("aborted".to_owned())
                })
            })
        };
        let live =
            LiveHarness::new(ScriptedModels::new(vec![slow(), slow(), slow()]), vec!["bot:a"], None, |_| {}, |_, _| {});
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        let mut r1 = BotSendInput::new("one");
        r1.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", r1).await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.state.is_running()), "turn 1 running").await;

        let mut routine_req = BotSendInput::new("Check in on today");
        routine_req.request_id = Some("routine:r1:1".to_owned());
        routine_req.routine_label = Some("Morning check-in".to_owned());
        live.service.send("bot:a", routine_req).await.unwrap();
        live.service.stop("bot:a").await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.state == BotLiveSessionState::Idle), "stopped").await;

        let mut r2 = BotSendInput::new("two");
        r2.request_id = Some("desk-2".to_owned());
        live.service.send("bot:a", r2).await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.state.is_running()), "turn 2 running").await;

        let mut r3 = BotSendInput::new("three");
        r3.request_id = Some("desk-3".to_owned());
        r3.when_busy = Some("followUp".to_owned());
        live.service.send("bot:a", r3).await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.queued.iter().any(|q| q.text == "three")), "three queued")
            .await;
        let queued_texts: Vec<String> = tape
            .events()
            .into_iter()
            .flat_map(|ev| match ev.body {
                SessionBotLiveEventBody::Queued { queued } => queued.into_iter().map(|q| q.text).collect(),
                _ => Vec::new(),
            })
            .collect();
        assert!(!queued_texts.contains(&"Check in on today".to_owned()));
        live.service.stop("bot:a").await.unwrap();
        sub.unsubscribe();
        live.close().await;
    }

    // ---------------------------------------------------------------------
    // Group B (Batch 3): Classifier retries, summaries, access, plans, checkpoints, observeRun
    // ---------------------------------------------------------------------

    /// ts: an intro prompt queued behind a running reply is not listed as the person's message
    #[tokio::test]
    async fn an_intro_prompt_queued_behind_a_running_reply_is_not_listed_as_the_person_s_message() {
        let slow: StepHandler = Box::new(|_, signal| {
            Box::pin(async move {
                while !signal.aborted() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err("aborted".to_owned())
            })
        });
        let live = LiveHarness::new(
            ScriptedModels::new(vec![slow, Box::new(|_, _| Box::pin(async { Ok(faux_text("hello there")) }))]),
            vec!["bot:a"],
            None,
            |_| {},
            |_, _| {},
        );
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        let mut r1 = BotSendInput::new("one");
        r1.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", r1).await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.state.is_running()), "turn 1 running").await;

        let mut intro = BotSendInput::new("Introduce yourself");
        intro.request_id = Some("intro:bot:a".to_owned());
        intro.hidden = true;
        live.service.send("bot:a", intro).await.unwrap();

        let mut r2 = BotSendInput::new("two");
        r2.request_id = Some("desk-2".to_owned());
        r2.when_busy = Some("followUp".to_owned());
        live.service.send("bot:a", r2).await.unwrap();

        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.queued.iter().any(|q| q.text == "two")),
            "person msg queued",
        )
        .await;
        let texts: Vec<String> = tape.view().unwrap().queued.into_iter().map(|q| q.text).collect();
        assert_eq!(texts, vec!["two"]);
        let all_queued: Vec<String> = tape
            .events()
            .into_iter()
            .flat_map(|ev| match ev.body {
                SessionBotLiveEventBody::Queued { queued } => queued.into_iter().map(|q| q.text).collect(),
                _ => Vec::new(),
            })
            .collect();
        assert!(!all_queued.contains(&"Introduce yourself".to_owned()));
        live.service.stop("bot:a").await.unwrap();
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: while classifying fails, a cached routine stays hidden and the person's classified message stays listed; the new one waits, then appears
    #[tokio::test]
    async fn while_classifying_fails_a_cached_routine_stays_hidden_and_the_person_s_classified_message_stays_listed_the_new_one_waits_then_appears()
     {
        let mode = Arc::new(Mutex::new("ok"));
        let calls = Arc::new(AtomicUsize::new(0));
        let reports = Arc::new(AtomicUsize::new(0));
        let call_times = Arc::new(Mutex::new(Vec::<tokio::time::Instant>::new()));

        let mode_c = Arc::clone(&mode);
        let calls_c = Arc::clone(&calls);
        let reports_c = Arc::clone(&reports);
        let times_c = Arc::clone(&call_times);

        let slow: StepHandler = Box::new(|_, signal| {
            Box::pin(async move {
                while !signal.aborted() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err("aborted".to_owned())
            })
        });
        let live = LiveHarness::new(
            ScriptedModels::new(vec![slow]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, svc| {
                deps.classify_retry_ms = Some(120);
                deps.on_error = Some(Arc::new(move |_, _| {
                    reports_c.fetch_add(1, Ordering::SeqCst);
                }));
                deps.quiet_inputs = Arc::new(move |bot_id, ids| {
                    let svc = Arc::clone(&svc);
                    let m = *mode_c.lock().unwrap();
                    calls_c.fetch_add(1, Ordering::SeqCst);
                    times_c.lock().unwrap().push(tokio::time::Instant::now());
                    Box::pin(async move {
                        if m == "throw" {
                            return Err("inspect failed".to_owned());
                        }
                        if m == "empty" {
                            return Ok(HashMap::new());
                        }
                        svc.quiet_submissions(&bot_id, &ids).await.map_err(|e| e.message)
                    })
                });
            },
        );
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        let mut r1 = BotSendInput::new("one");
        r1.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", r1).await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.state.is_running()), "running").await;

        let mut routine_req = BotSendInput::new("Check in on today");
        routine_req.request_id = Some("routine:r1:1".to_owned());
        routine_req.routine_label = Some("Morning check-in".to_owned());
        live.service.send("bot:a", routine_req).await.unwrap();

        let mut r2 = BotSendInput::new("dessert");
        r2.request_id = Some("desk-2".to_owned());
        r2.when_busy = Some("followUp".to_owned());
        live.service.send("bot:a", r2).await.unwrap();
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.queued.iter().any(|q| q.text == "dessert")),
            "dessert classified",
        )
        .await;

        *mode.lock().unwrap() = "throw";
        calls.store(0, Ordering::SeqCst);
        call_times.lock().unwrap().clear();
        reports.store(0, Ordering::SeqCst);

        let mut r3 = BotSendInput::new("drinks");
        r3.request_id = Some("desk-3".to_owned());
        r3.when_busy = Some("followUp".to_owned());
        live.service.send("bot:a", r3).await.unwrap();
        wait_for(|| calls.load(Ordering::SeqCst) >= 3, "two retries").await;

        let queued_now: Vec<String> = tape.view().unwrap().queued.into_iter().map(|q| q.text).collect();
        assert_eq!(queued_now, vec!["dessert"]);
        assert_eq!(reports.load(Ordering::SeqCst), 1);
        let times = call_times.lock().unwrap().clone();
        assert!(times[2].duration_since(times[0]) >= Duration::from_millis(220));

        *mode.lock().unwrap() = "ok";
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.queued.iter().any(|q| q.text == "drinks")),
            "drinks appeared",
        )
        .await;
        let queued_after: Vec<String> = tape.view().unwrap().queued.into_iter().map(|q| q.text).collect();
        assert_eq!(queued_after, vec!["dessert", "drinks"]);
        live.service.stop("bot:a").await.unwrap();
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: an id the session cannot find stays hidden and is retried
    #[tokio::test]
    async fn an_id_the_session_cannot_find_stays_hidden_and_is_retried() {
        let mode = Arc::new(Mutex::new("empty"));
        let calls = Arc::new(AtomicUsize::new(0));
        let mode_c = Arc::clone(&mode);
        let calls_c = Arc::clone(&calls);

        let slow: StepHandler = Box::new(|_, signal| {
            Box::pin(async move {
                while !signal.aborted() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err("aborted".to_owned())
            })
        });
        let live = LiveHarness::new(
            ScriptedModels::new(vec![slow]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, svc| {
                deps.classify_retry_ms = Some(80);
                deps.quiet_inputs = Arc::new(move |bot_id, ids| {
                    let svc = Arc::clone(&svc);
                    let m = *mode_c.lock().unwrap();
                    calls_c.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async move {
                        if m == "empty" {
                            return Ok(HashMap::new());
                        }
                        svc.quiet_submissions(&bot_id, &ids).await.map_err(|e| e.message)
                    })
                });
            },
        );
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        let mut r1 = BotSendInput::new("one");
        r1.request_id = Some("desk-1".to_owned());
        live.service.send("bot:a", r1).await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.state.is_running()), "running").await;

        calls.store(0, Ordering::SeqCst);
        let mut r2 = BotSendInput::new("dessert");
        r2.request_id = Some("desk-2".to_owned());
        r2.when_busy = Some("followUp".to_owned());
        live.service.send("bot:a", r2).await.unwrap();

        wait_for(|| calls.load(Ordering::SeqCst) >= 3, "classification retries").await;
        assert!(tape.view().unwrap().queued.is_empty());

        *mode.lock().unwrap() = "ok";
        wait_for(
            || tape.view().as_ref().is_some_and(|v| v.queued.iter().any(|q| q.text == "dessert")),
            "dessert appeared",
        )
        .await;
        live.service.stop("bot:a").await.unwrap();
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a Bot held by another process is never reported as needing the person
    #[tokio::test]
    async fn a_bot_held_by_another_process_is_never_reported_as_needing_the_person() {
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("Hello.")]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.state = Arc::new(|_| {
                    Box::pin(async {
                        Ok(BotLiveSessionState::Unavailable { reason: "held_by_live_process".to_owned() })
                    })
                });
                deps.approval_pending = Some(Arc::new(|_| true));
            },
        );
        let summary = live.projection.summary("bot:a").await.unwrap();
        assert!(!summary.needs_you);
        assert_eq!(summary.last_reply_at, None);
        live.close().await;
    }

    /// ts: a message the person sent after the last reply does not move the last reply time
    #[tokio::test]
    async fn a_message_the_person_sent_after_the_last_reply_does_not_move_the_last_reply_time() {
        let slow: StepHandler = Box::new(|_, signal| {
            Box::pin(async move {
                while !signal.aborted() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err("aborted".to_owned())
            })
        });
        let live = LiveHarness::new(
            ScriptedModels::new(vec![Box::new(|_, _| Box::pin(async { Ok(faux_text("First answer.")) })), slow]),
            vec!["bot:a"],
            None,
            |_| {},
            |_, _| {},
        );
        let mut r1 = BotSendInput::new("One");
        r1.request_id = Some("desk-1".to_owned());
        let first = live.service.send("bot:a", r1).await.unwrap();
        live.service.await_reply("bot:a", &first.submission_id, BotSignal::new()).await.unwrap();
        let answered = live.projection.summary("bot:a").await.unwrap();

        let mut r2 = BotSendInput::new("Two");
        r2.request_id = Some("desk-2".to_owned());
        live.service.send("bot:a", r2).await.unwrap();
        let waiting = live.projection.summary("bot:a").await.unwrap();
        assert_eq!(waiting.preview.as_deref(), Some("Two"));
        assert_eq!(waiting.last_reply_at, answered.last_reply_at);
        assert!(waiting.last_reply_at.is_some());
        live.service.stop("bot:a").await.unwrap();
        live.close().await;
    }

    /// ts: list summaries of a closed Bot read its transcript again only once it has changed
    #[tokio::test]
    async fn list_summaries_of_a_closed_bot_read_its_transcript_again_only_once_it_has_changed() {
        struct CountingConv {
            inner: DurableConversation,
            context_reads: Arc<AtomicUsize>,
        }
        impl LiveConversationPort for CountingConv {
            fn id(&self) -> String {
                self.inner.id().to_owned()
            }
            fn watch(&self) -> LiveBoxFuture<Result<Box<dyn LiveConversationWatch>, String>> {
                LiveConversationPort::watch(&self.inner)
            }
            fn context(&self) -> LiveBoxFuture<Result<Vec<EntryRecord>, String>> {
                self.context_reads.fetch_add(1, Ordering::SeqCst);
                LiveConversationPort::context(&self.inner)
            }
            fn newest_entry_id(&self) -> LiveBoxFuture<Result<Option<u64>, String>> {
                LiveConversationPort::newest_entry_id(&self.inner)
            }
        }

        let context_reads = Arc::new(AtomicUsize::new(0));
        let reads_c = Arc::clone(&context_reads);
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("First answer."), faux_text("Second answer.")]),
            vec!["bot:a"],
            None,
            |_| {},
            |_, _| {},
        );
        let svc_conv = Arc::clone(&live.service);
        let svc_state = Arc::clone(&live.service);
        let svc_quiet = Arc::clone(&live.service);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |bot_id| {
                let svc = Arc::clone(&svc_conv);
                let reads = Arc::clone(&reads_c);
                Box::pin(async move {
                    let conv = svc.conversation(&bot_id).await?;
                    Ok(Arc::new(CountingConv { inner: conv, context_reads: reads }) as Arc<dyn LiveConversationPort>)
                })
            }),
            state: Arc::new(move |bot_id| {
                let svc = Arc::clone(&svc_state);
                Box::pin(async move { svc.state(&bot_id).await.map(BotLiveSessionState::from) })
            }),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(move |bot_id, ids| {
                let svc = Arc::clone(&svc_quiet);
                Box::pin(async move { svc.quiet_submissions(&bot_id, &ids).await.map_err(|e| e.message) })
            }),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });

        let mut r1 = BotSendInput::new("One");
        r1.request_id = Some("desk-1".to_owned());
        let first = live.service.send("bot:a", r1).await.unwrap();
        live.service.await_reply("bot:a", &first.submission_id, BotSignal::new()).await.unwrap();
        let answered = proj.summary("bot:a").await.unwrap();
        assert_eq!(answered.preview.as_deref(), Some("First answer."));
        let reads = context_reads.load(Ordering::SeqCst);
        for _ in 0..5 {
            assert_eq!(proj.summary("bot:a").await.unwrap(), answered);
        }
        assert_eq!(context_reads.load(Ordering::SeqCst), reads);

        let mut r2 = BotSendInput::new("Two");
        r2.request_id = Some("desk-2".to_owned());
        let second = live.service.send("bot:a", r2).await.unwrap();
        live.service.await_reply("bot:a", &second.submission_id, BotSignal::new()).await.unwrap();
        let next = proj.summary("bot:a").await.unwrap();
        assert_eq!(next.preview.as_deref(), Some("Second answer."));
        assert!(next.last_reply_at.unwrap_or(0) >= answered.last_reply_at.unwrap_or(0));
        assert_eq!(context_reads.load(Ordering::SeqCst), reads + 1);
        proj.close(None).await;
        live.close().await;
    }

    /// ts: a list summary says when the last reply arrived and whether the Bot is waiting on the person
    #[tokio::test]
    async fn a_list_summary_says_when_the_last_reply_arrived_and_whether_the_bot_is_waiting_on_the_person() {
        let waiting = Arc::new(AtomicBool::new(false));
        let waiting_c = Arc::clone(&waiting);
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("Here is your meal plan.")]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.approval_pending = Some(Arc::new(move |_| waiting_c.load(Ordering::SeqCst)));
            },
        );
        let before = live.projection.summary("bot:a").await.unwrap();
        assert_eq!(before.last_reply_at, None);
        assert!(!before.needs_you);
        let mut r1 = BotSendInput::new("Plan dinners");
        r1.request_id = Some("desk-1".to_owned());
        let sent = live.service.send("bot:a", r1).await.unwrap();
        live.service.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();
        let after = live.projection.summary("bot:a").await.unwrap();
        assert_eq!(after.preview.as_deref(), Some("Here is your meal plan."));
        assert!(after.last_reply_at.is_some());
        assert_eq!(after.last_reply_at, after.updated_at);
        waiting.store(true, Ordering::SeqCst);
        assert!(live.projection.summary("bot:a").await.unwrap().needs_you);
        live.close().await;
    }

    /// ts: a list summary reads a waiting question, hand-off and approval whether or not a chat is open
    #[tokio::test]
    async fn a_list_summary_reads_a_waiting_question_hand_off_and_approval_whether_or_not_a_chat_is_open() {
        let question: Arc<Mutex<Option<BotQuestionPrompt>>> = Arc::new(Mutex::new(None));
        let handoff: Arc<Mutex<Option<BotPendingHandoff>>> = Arc::new(Mutex::new(None));
        let approval = Arc::new(AtomicBool::new(false));
        let q_c = Arc::clone(&question);
        let h_c = Arc::clone(&handoff);
        let a_c = Arc::clone(&approval);
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![faux_text("Hello.")]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.question = Some(Arc::new(move |_| q_c.lock().unwrap().clone()));
                deps.handoff = Some(Arc::new(move |_| h_c.lock().unwrap().clone()));
                deps.approval_pending = Some(Arc::new(move |_| a_c.load(Ordering::SeqCst)));
            },
        );
        assert!(!live.projection.summary("bot:a").await.unwrap().needs_you);
        *question.lock().unwrap() = Some(BotQuestionPrompt {
            bot_id: "bot:a".to_owned(),
            wait_id: "w1".to_owned(),
            tool_call_id: "t1".to_owned(),
            questions: vec![],
        });
        assert!(live.projection.summary("bot:a").await.unwrap().needs_you);
        *question.lock().unwrap() = None;
        *handoff.lock().unwrap() = Some(BotPendingHandoff {
            bot_id: "bot:a".to_owned(),
            wait_id: "w2".to_owned(),
            tool_call_id: "t2".to_owned(),
            kind: BotHandoffKind::Action,
            action: "Pay the invoice".to_owned(),
            why: None,
            open: None,
            origin: None,
            target: None,
            source: BotHandoffSource::Tool,
            rule: None,
            takes_note: None,
        });
        assert!(live.projection.summary("bot:a").await.unwrap().needs_you);
        *handoff.lock().unwrap() = None;
        approval.store(true, Ordering::SeqCst);
        assert!(live.projection.summary("bot:a").await.unwrap().needs_you);
        approval.store(false, Ordering::SeqCst);

        let sub = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert!(!live.projection.summary("bot:a").await.unwrap().needs_you);
        approval.store(true, Ordering::SeqCst);
        assert!(live.projection.summary("bot:a").await.unwrap().needs_you);
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: a waiting access request reaches subscribers, needs-you and late joiners; a failed grant keeps it and an answer clears it
    #[tokio::test]
    async fn a_waiting_access_request_reaches_subscribers_needs_you_and_late_joiners_a_failed_grant_keeps_it_and_an_answer_clears_it()
     {
        let requests = create_bot_access_requests();
        let req_p = requests.clone();
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.access_request = Some(Arc::new(move |bot_id| req_p.pending(Some(bot_id)).into_iter().next()));
            },
        );
        let proj_c = live.projection.clone();
        let _unsub = requests.on_change(move |bot_id| {
            let proj = proj_c.clone();
            let id = bot_id.to_owned();
            tokio::spawn(async move {
                proj.refresh_access_request(&id).await;
            });
        });

        let tape = Recorder::new();
        let first = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(first.snapshot.clone());
        assert_eq!(first.snapshot.access_request, None);
        assert!(!live.projection.needs_you("bot:a").await.unwrap());

        let req_task = {
            let requests = requests.clone();
            tokio::spawn(async move { requests.request(access_input(|_| {})).await })
        };
        wait_for(|| !requests.pending(Some("bot:a")).is_empty(), "access request pending").await;
        let card = requests.pending(Some("bot:a"))[0].clone();
        wait_for(
            || {
                tape.view().as_ref().and_then(|v| v.access_request.as_ref()).map(|a| a.wait_id.as_str())
                    == Some(card.wait_id.as_str())
            },
            "public access event",
        )
        .await;
        assert!(live.projection.summary("bot:a").await.unwrap().needs_you);

        let err = requests
            .answer(
                "bot:a",
                &card.wait_id,
                BotAccessChoice::Always,
                Arc::new(|_, _| Box::pin(async { Err(aiden_bot_runtime::error::BotError::new("Access changed")) })),
                None,
            )
            .await;
        assert!(err.is_err());
        live.projection.refresh_access_request("bot:a").await;
        assert_eq!(
            tape.view().unwrap().access_request.as_ref().map(|a| a.wait_id.as_str()),
            Some(card.wait_id.as_str())
        );

        let late = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(late.snapshot.access_request.as_ref().map(|a| a.wait_id.as_str()), Some(card.wait_id.as_str()));
        late.unsubscribe();

        requests
            .answer(
                "bot:a",
                &card.wait_id,
                BotAccessChoice::NotNow,
                Arc::new(|_, _| Box::pin(async { Ok(None) })),
                None,
            )
            .await
            .unwrap();
        let _ = req_task.await.unwrap();
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.access_request.is_none()), "access card removal").await;
        assert!(!live.projection.summary("bot:a").await.unwrap().needs_you);
        assert!(!live.projection.needs_you("bot:a").await.unwrap());
        assert_eq!(tape.gaps(), 0);
        first.unsubscribe();
        live.close().await;
    }

    /// ts: access requests opened without a feed and settled without refresh are caught up on subscribe
    #[tokio::test]
    async fn access_requests_opened_without_a_feed_and_settled_without_refresh_are_caught_up_on_subscribe() {
        let requests = create_bot_access_requests();
        let req_p = requests.clone();
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.access_request = Some(Arc::new(move |bot_id| req_p.pending(Some(bot_id)).into_iter().next()));
            },
        );
        let req_task = {
            let requests = requests.clone();
            tokio::spawn(async move { requests.request(access_input(|_| {})).await })
        };
        wait_for(|| !requests.pending(Some("bot:a")).is_empty(), "access request pending").await;
        let card = requests.pending(Some("bot:a"))[0].clone();
        assert!(live.projection.needs_you("bot:a").await.unwrap());

        let tape = Recorder::new();
        let first = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(first.snapshot.clone());
        assert_eq!(first.snapshot.access_request.as_ref().map(|a| a.wait_id.as_str()), Some(card.wait_id.as_str()));

        requests
            .answer(
                "bot:a",
                &card.wait_id,
                BotAccessChoice::NotNow,
                Arc::new(|_, _| Box::pin(async { Ok(None) })),
                None,
            )
            .await
            .unwrap();
        let _ = req_task.await.unwrap();

        let settled = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(settled.snapshot.access_request, None);
        wait_for(|| tape.view().as_ref().is_some_and(|v| v.access_request.is_none()), "subscribe catch-up").await;
        first.unsubscribe();
        settled.unsubscribe();
        live.close().await;
    }

    /// ts: a plan change pushes one event per identity or revision and clearing removes it
    #[tokio::test]
    async fn a_plan_change_pushes_one_event_per_identity_or_revision_and_clearing_removes_it() {
        let plan: Arc<Mutex<Option<BotPlanView>>> =
            Arc::new(Mutex::new(Some(plan_view(BotPlanStatus::Pending, 1, "p1"))));
        let plan_c = Arc::clone(&plan);
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.plan = Some(Arc::new(move |_| {
                    let p = plan_c.lock().unwrap().clone();
                    Box::pin(async move { p })
                }));
            },
        );
        let tape = Recorder::new();
        let first = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(first.snapshot.clone());
        assert_eq!(first.snapshot.plan, Some(plan_view(BotPlanStatus::Pending, 1, "p1")));

        live.projection.refresh_plan("bot:a").await;
        let plan_event_count = |rec: &Recorder| {
            rec.events().iter().filter(|e| matches!(e.body, SessionBotLiveEventBody::Plan { .. })).count()
        };
        assert_eq!(plan_event_count(&tape), 0);

        *plan.lock().unwrap() = Some(plan_view(BotPlanStatus::Active, 2, "p1"));
        live.projection.refresh_plan("bot:a").await;
        wait_for(|| plan_event_count(&tape) == 1, "revised plan event").await;
        assert_eq!(tape.view().unwrap().plan.as_ref().map(|p| p.status), Some(BotPlanStatus::Active));

        live.projection.refresh_plan("bot:a").await;
        *plan.lock().unwrap() = Some(plan_view(BotPlanStatus::Pending, 2, "p2"));
        live.projection.refresh_plan("bot:a").await;
        *plan.lock().unwrap() = None;
        live.projection.refresh_plan("bot:a").await;
        live.projection.refresh_plan("bot:a").await;
        wait_for(|| plan_event_count(&tape) == 3, "replacement and clear").await;
        assert_eq!(tape.view().unwrap().plan, None);
        assert_eq!(tape.gaps(), 0);
        first.unsubscribe();
        live.close().await;
    }

    /// ts: pending plans need the person offscreen and subscribe catches unannounced changes
    #[tokio::test]
    async fn pending_plans_need_the_person_offscreen_and_subscribe_catches_unannounced_changes() {
        let plan: Arc<Mutex<Option<BotPlanView>>> =
            Arc::new(Mutex::new(Some(plan_view(BotPlanStatus::Pending, 1, "p1"))));
        let plan_c = Arc::clone(&plan);
        let live = LiveHarness::new(
            ScriptedModels::messages(vec![]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.plan = Some(Arc::new(move |_| {
                    let p = plan_c.lock().unwrap().clone();
                    Box::pin(async move { p })
                }));
            },
        );
        for status in [
            BotPlanStatus::Pending,
            BotPlanStatus::Active,
            BotPlanStatus::Finished,
            BotPlanStatus::Stopped,
            BotPlanStatus::Expired,
        ] {
            *plan.lock().unwrap() = Some(plan_view(status, 1, "p1"));
            assert_eq!(live.projection.needs_you("bot:a").await.unwrap(), status == BotPlanStatus::Pending);
            assert_eq!(live.projection.summary("bot:a").await.unwrap().needs_you, status == BotPlanStatus::Pending);
        }
        *plan.lock().unwrap() = Some(plan_view(BotPlanStatus::Pending, 1, "p1"));
        let tape = Recorder::new();
        let first = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(first.snapshot.clone());
        assert_eq!(first.snapshot.plan.as_ref().map(|p| p.status), Some(BotPlanStatus::Pending));

        *plan.lock().unwrap() = Some(plan_view(BotPlanStatus::Active, 2, "p1"));
        assert!(!live.projection.summary("bot:a").await.unwrap().needs_you);
        let late = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(late.snapshot.plan.as_ref().map(|p| p.status), Some(BotPlanStatus::Active));
        wait_for(
            || tape.view().as_ref().and_then(|v| v.plan.as_ref()).map(|p| p.status) == Some(BotPlanStatus::Active),
            "subscribe catches plan up",
        )
        .await;
        first.unsubscribe();
        late.unsubscribe();
        live.close().await;
    }

    /// ts: a pending plan makes a running reply wait for the person until approved
    #[tokio::test]
    async fn a_pending_plan_makes_a_running_reply_wait_for_the_person_until_approved() {
        let plan: Arc<Mutex<Option<BotPlanView>>> = Arc::new(Mutex::new(None));
        let plan_c = Arc::clone(&plan);
        let slow: StepHandler = Box::new(|_, signal| {
            Box::pin(async move {
                while !signal.aborted() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err("aborted".to_owned())
            })
        });
        let live = LiveHarness::new(
            ScriptedModels::new(vec![slow]),
            vec!["bot:a"],
            None,
            |_| {},
            |deps, _| {
                deps.plan = Some(Arc::new(move |_| {
                    let p = plan_c.lock().unwrap().clone();
                    Box::pin(async move { p })
                }));
            },
        );
        let tape = Recorder::new();
        let sub = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());

        let mut req = BotSendInput::new("Help");
        req.request_id = Some("desk-plan".to_owned());
        live.service.send("bot:a", req).await.unwrap();
        wait_for(|| tape.view().as_ref().and_then(|v| v.activity.as_ref()).is_some(), "running activity").await;

        *plan.lock().unwrap() = Some(plan_view(BotPlanStatus::Pending, 1, "p1"));
        live.projection.refresh_plan("bot:a").await;
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase == BotActivityPhase::Waiting)
            },
            "plan waiting activity",
        )
        .await;

        *plan.lock().unwrap() = Some(plan_view(BotPlanStatus::Active, 2, "p1"));
        live.projection.refresh_plan("bot:a").await;
        wait_for(
            || {
                tape.view()
                    .as_ref()
                    .and_then(|v| v.activity.as_ref())
                    .is_some_and(|a| a.phase != BotActivityPhase::Waiting)
            },
            "approved plan releases activity",
        )
        .await;

        live.service.stop("bot:a").await.unwrap();
        sub.unsubscribe();
        live.close().await;
    }

    /// ts: checkpointed active turns skip JSON.stringify on settled prefix entries while preserving cross-turn card revisions and silent-turn retention
    #[tokio::test]
    async fn checkpointed_active_turns_skip_json_stringify_on_settled_prefix_entries_while_preserving_cross_turn_card_revisions_and_silent_turn_retention()
     {
        let png_sentinel =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        let proposal_id = "7d0c5c8e-2f0b-4c4e-9a59-3b6f1f0e9a11";
        let settled_prefix = vec![
            entry(
                1,
                USER_ENTRY_KIND,
                None,
                vec![
                    json!({ "role": "user", "content": [{ "type": "text", "text": "Set up a morning brief" }], "timestamp": 1_000 }),
                ],
            ),
            entry(
                2,
                "aiden.routine-proposal",
                Some(
                    json!({ "proposalId": proposal_id, "name": "Morning brief", "prompt": "Brief me", "schedule": { "kind": "daily", "time": "08:00" }, "timezone": "UTC", "label": "Every day at 8:00 AM" }),
                ),
                vec![],
            ),
            entry(
                3,
                BOT_SHARED_IMAGE_ENTRY_KIND,
                Some(
                    json!({ "id": "img-settled", "name": "chart.png", "mimeType": "image/png", "size": 68, "data": png_sentinel }),
                ),
                vec![],
            ),
            entry(
                4,
                ASSISTANT_ENTRY_KIND,
                None,
                vec![
                    json!({ "role": "assistant", "stopReason": "stop", "timestamp": 2_000, "content": [{ "type": "text", "text": "Proposed." }] }),
                ],
            ),
            entry(
                5,
                USER_ENTRY_KIND,
                None,
                vec![json!({ "role": "user", "content": [{ "type": "text", "text": "Thanks" }], "timestamp": 2_500 })],
            ),
            entry(
                6,
                ASSISTANT_ENTRY_KIND,
                None,
                vec![
                    json!({ "role": "assistant", "stopReason": "stop", "timestamp": 2_600, "content": [{ "type": "text", "text": "Anytime." }] }),
                ],
            ),
        ];

        let conv = FakeConversation::new("conv:cp", settled_prefix.clone(), HashMap::new());
        let conv_c = Arc::clone(&conv);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let c = Arc::clone(&conv_c);
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(|_| {
                Box::pin(async { Ok(BotLiveSessionState::Running { submission_id: "sub_active".to_owned() }) })
            }),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, ids| {
                Box::pin(async move { Ok(ids.into_iter().map(|id| (id, false)).collect()) })
            }),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });

        let tape = Recorder::new();
        let sub = proj.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(sub.snapshot.clone());
        let initial_prefix = tape.view().unwrap().entries.clone();
        assert_eq!(initial_prefix.len(), 6);

        let active_steps = vec![
            entry(
                7,
                USER_ENTRY_KIND,
                None,
                vec![
                    json!({ "role": "user", "content": [{ "type": "text", "text": "Check my notes" }], "timestamp": 3_000 }),
                ],
            ),
            entry(
                8,
                ASSISTANT_ENTRY_KIND,
                None,
                vec![
                    json!({ "role": "assistant", "stopReason": "toolUse", "timestamp": 3_100, "content": [{ "type": "toolCall", "id": "c1", "name": "read_file", "arguments": { "path": "notes.md" } }] }),
                ],
            ),
            entry(
                9,
                TOOL_RESULT_ENTRY_KIND,
                Some(json!({ "diagnostics": [] })),
                vec![
                    json!({ "role": "toolResult", "toolCallId": "c1", "toolName": "read_file", "isError": false, "content": [{ "type": "text", "text": "milk" }], "timestamp": 3_200 }),
                ],
            ),
            entry(
                10,
                ASSISTANT_ENTRY_KIND,
                None,
                vec![
                    json!({ "role": "assistant", "stopReason": "stop", "timestamp": 3_300, "content": [{ "type": "text", "text": "Your notes list milk." }] }),
                ],
            ),
        ];

        let mut cp = create_bot_transcript_checkpoint();
        assert_eq!(
            project_bot_transcript_full(&settled_prefix, Some(&mut cp)),
            project_bot_transcript_full(&settled_prefix, None)
        );
        let mut current = settled_prefix;
        for step in active_steps {
            current.push(step);
            assert_eq!(
                project_bot_transcript_full(&current, Some(&mut cp)),
                project_bot_transcript_full(&current, None)
            );
            conv.emit_frame(current.clone(), HashMap::new()).await;
        }
        wait_for(
            || visible_text(tape.view().as_ref()).contains(&"assistant:Your notes list milk.".to_owned()),
            "active turn flushed",
        )
        .await;
        // Settled prefix entries keep Arc::ptr_eq identity across active-turn step commits!
        let view_entries = tape.view().unwrap().entries;
        for i in 0..4 {
            assert!(Arc::ptr_eq(&view_entries[i], &initial_prefix[i]), "prefix entry {i} keeps Arc identity");
        }

        // Cross-turn card revision emits a snapshot with updated status.
        current.push(entry(
            11,
            "aiden.routine-proposal-status",
            Some(json!({ "proposalId": proposal_id, "status": "accepted", "routineId": "r_1" })),
            vec![],
        ));
        assert_eq!(project_bot_transcript_full(&current, Some(&mut cp)), project_bot_transcript_full(&current, None));
        conv.emit_frame(current.clone(), HashMap::new()).await;
        wait_for(
            || {
                tape.view().unwrap().entries.iter().any(|e| {
                    matches!(
                        e.as_ref(),
                        LiveTranscriptEntry::RoutineProposal { status: BotRoutineProposalStatus::Accepted, .. }
                    )
                })
            },
            "accepted routine proposal",
        )
        .await;
        assert_eq!(tape.gaps(), 0);

        // Silent routine turn hides its label while retaining OUTLIVES_SILENT_TURN cards (wake_up).
        current.extend([
            entry(12, "aiden.bot-notice", Some(json!({ "notice": "routine", "label": "Quiet check", "requestId": "routine:q:1" })), vec![]),
            entry(13, USER_ENTRY_KIND, None, vec![json!({ "role": "user", "content": [{ "type": "text", "text": "Check follow-ups" }], "timestamp": 4_000 })]),
            entry(14, "aiden.wake-up", Some(json!({ "wakeUpId": "wake_1", "fireAt": 9_000 })), vec![]),
            entry(15, ASSISTANT_ENTRY_KIND, None, vec![json!({ "role": "assistant", "stopReason": "stop", "timestamp": 4_200, "content": [{ "type": "text", "text": "[SILENT]" }] })]),
        ]);
        assert_eq!(project_bot_transcript_full(&current, Some(&mut cp)), project_bot_transcript_full(&current, None));
        conv.emit_frame(current, HashMap::new()).await;
        wait_for(
            || {
                tape.view().unwrap().entries.iter().any(
                    |e| matches!(e.as_ref(), LiveTranscriptEntry::WakeUp { wake_up_id, .. } if wake_up_id == "wake_1"),
                )
            },
            "silent turn wake_up retained",
        )
        .await;
        assert!(
            !tape.view().unwrap().entries.iter().any(|e| matches!(e.as_ref(), LiveTranscriptEntry::Routine { .. }))
        );
        assert_eq!(tape.gaps(), 0);
        sub.unsubscribe();
        conv.end_watch();
        proj.close(None).await;
    }

    /// ts: a run observer that attaches while the feed is busy still sees the progress that work makes
    #[tokio::test]
    async fn a_run_observer_that_attaches_while_the_feed_is_busy_still_sees_the_progress_that_work_makes() {
        let mut docs = HashMap::new();
        docs.insert("pi.live".to_owned(), json!({ "run": { "taskId": 1, "inputs": [1] } }));
        docs.insert(
            "pi.inbox".to_owned(),
            json!({ "items": [{ "id": 10, "mode": "followUp", "content": [{ "type": "text", "text": "Queued" }] }] }),
        );
        let entries = vec![entry(
            1,
            USER_ENTRY_KIND,
            None,
            vec![json!({ "role": "user", "content": [{ "type": "text", "text": "Start" }], "timestamp": 1_000 })],
        )];
        let conv = FakeConversation::new("conv:busy", entries.clone(), docs.clone());

        let hold = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(tokio::sync::Notify::new());
        let hold_c = Arc::clone(&hold);
        let gate_c = Arc::clone(&gate);
        let conv_c = Arc::clone(&conv);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let c = Arc::clone(&conv_c);
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(|_| {
                Box::pin(async { Ok(BotLiveSessionState::Running { submission_id: "sub_busy".to_owned() }) })
            }),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(move |_, ids| {
                let hold = Arc::clone(&hold_c);
                let gate = Arc::clone(&gate_c);
                Box::pin(async move {
                    while hold.load(Ordering::SeqCst) {
                        let n = gate.notified();
                        tokio::pin!(n);
                        n.as_mut().enable();
                        if !hold.load(Ordering::SeqCst) {
                            break;
                        }
                        n.await;
                    }
                    Ok(ids.into_iter().map(|id| (id, false)).collect())
                })
            }),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });

        let first = proj.observe_run("bot:a", Arc::new(|_| {})).await.unwrap();
        hold.store(true, Ordering::SeqCst);
        let mut next_entries = entries;
        next_entries.push(entry(2, ASSISTANT_ENTRY_KIND, None, vec![json!({ "role": "assistant", "stopReason": "toolUse", "timestamp": 1_500, "content": [{ "type": "text", "text": "Working" }] })]));
        let mut docs2 = docs;
        docs2.insert("pi.inbox".to_owned(), json!({ "items": [{ "id": 10, "mode": "followUp", "content": [{ "type": "text", "text": "Queued" }] }, { "id": 11, "mode": "followUp", "content": [{ "type": "text", "text": "Queued2" }] }] }));
        let conv_emit = Arc::clone(&conv);
        let frame_task = tokio::spawn(async move {
            conv_emit.emit_frame(next_entries, docs2).await;
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_c = Arc::clone(&ticks);
        let proj_late = proj.clone();
        let late_task = tokio::spawn(async move {
            proj_late
                .observe_run(
                    "bot:a",
                    Arc::new(move |_| {
                        ticks_c.fetch_add(1, Ordering::SeqCst);
                    }),
                )
                .await
                .unwrap()
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        hold.store(false, Ordering::SeqCst);
        gate.notify_waiters();

        frame_task.await.unwrap();
        let observed = late_task.await.unwrap();
        assert!(ticks.load(Ordering::SeqCst) >= 1);
        observed.unsubscribe();
        first.unsubscribe();
        conv.end_watch();
        proj.close(None).await;
    }

    /// ts: an unwatched background run updates observeRun progress and fires onRunSettled without projecting entries, and subscribe skips reproject without pending connect cards
    #[tokio::test]
    async fn an_unwatched_background_run_updates_observe_run_progress_and_fires_on_run_settled_without_projecting_entries_and_subscribe_skips_reproject_without_pending_connect_cards()
     {
        let mut initial_docs = HashMap::new();
        initial_docs.insert("pi.live".to_owned(), json!({ "run": { "taskId": 1, "inputs": [3] } }));
        initial_docs.insert("pi.inbox".to_owned(), json!({ "items": [{ "id": 10, "mode": "followUp", "content": [{ "type": "text", "text": "First queued" }] }] }));
        let mut current_entries = vec![
            entry(
                1,
                USER_ENTRY_KIND,
                None,
                vec![
                    json!({ "role": "user", "content": [{ "type": "text", "text": "Earlier chat" }], "timestamp": 1_000 }),
                ],
            ),
            entry(
                2,
                ASSISTANT_ENTRY_KIND,
                None,
                vec![
                    json!({ "role": "assistant", "stopReason": "stop", "timestamp": 1_500, "content": [{ "type": "text", "text": "Earlier answer." }] }),
                ],
            ),
        ];
        let conv = FakeConversation::new("conv:bg", current_entries.clone(), initial_docs);
        let state = Arc::new(Mutex::new(BotLiveSessionState::Running { submission_id: "sub_bg".to_owned() }));
        let settled_runs = Arc::new(Mutex::new(Vec::<String>::new()));

        let conv_c = Arc::clone(&conv);
        let state_c = Arc::clone(&state);
        let settled_c = Arc::clone(&settled_runs);
        let proj = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let c = Arc::clone(&conv_c);
                Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(move |_| {
                let st = state_c.lock().unwrap().clone();
                Box::pin(async move { Ok(st) })
            }),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, ids| {
                Box::pin(async move { Ok(ids.into_iter().map(|id| (id, false)).collect()) })
            }),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: None,
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: Some(Arc::new(move |bot_id, _| {
                settled_c.lock().unwrap().push(bot_id);
            })),
            on_error: None,
        });

        let progress_queued = Arc::new(Mutex::new(Vec::<usize>::new()));
        let progress_ticks = Arc::new(AtomicUsize::new(0));
        let pq_c = Arc::clone(&progress_queued);
        let pt_c = Arc::clone(&progress_ticks);
        let observed = proj
            .observe_run(
                "bot:a",
                Arc::new(move |q| {
                    pt_c.fetch_add(1, Ordering::SeqCst);
                    pq_c.lock().unwrap().push(q);
                }),
            )
            .await
            .unwrap();
        assert_eq!(observed.queued, 1);
        conv.context_reads.store(0, Ordering::SeqCst);

        current_entries.push(entry(3, USER_ENTRY_KIND, None, vec![json!({ "role": "user", "content": [{ "type": "text", "text": "Run background check" }], "timestamp": 2_000 })]));
        let mut docs_mid = HashMap::new();
        docs_mid.insert("pi.live".to_owned(), json!({ "run": { "taskId": 1, "inputs": [3] }, "generation": { "attempt": 1, "message": { "content": [{ "type": "text", "text": "Working…" }] } } }));
        docs_mid.insert("pi.inbox".to_owned(), json!({ "items": [{ "id": 10, "mode": "followUp", "content": [{ "type": "text", "text": "First queued" }] }, { "id": 11, "mode": "followUp", "content": [{ "type": "text", "text": "Second queued" }] }] }));
        conv.emit_frame(current_entries.clone(), docs_mid).await;

        current_entries.push(entry(4, ASSISTANT_ENTRY_KIND, None, vec![json!({ "role": "assistant", "stopReason": "stop", "timestamp": 2_500, "content": [{ "type": "text", "text": "All clear." }] })]));
        *state.lock().unwrap() = BotLiveSessionState::Idle;
        conv.emit_frame(current_entries, HashMap::new()).await;
        proj.notify_state("bot:a", BotLiveSessionState::Idle);
        wait_for(|| settled_runs.lock().unwrap().len() == 1, "onRunSettled").await;

        assert!(progress_ticks.load(Ordering::SeqCst) >= 2);
        assert!(progress_queued.lock().unwrap().contains(&2));
        assert_eq!(*settled_runs.lock().unwrap(), vec!["bot:a"]);

        // UI subscriber attaches afterwards (no pending connect card): projects deferred transcript once and skips context() reproject.
        let tape = Recorder::new();
        let ui = proj.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(ui.snapshot.clone());
        assert_eq!(conv.context_reads.load(Ordering::SeqCst), 0);
        let ui2 = proj.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
        assert_eq!(conv.context_reads.load(Ordering::SeqCst), 0);
        ui2.unsubscribe();
        assert_eq!(
            visible_text(Some(&ui.snapshot)),
            vec!["user:Earlier chat", "assistant:Earlier answer.", "user:Run background check", "assistant:All clear."]
        );
        ui.unsubscribe();
        observed.unsubscribe();
        conv.end_watch();
        proj.close(None).await;
    }
}
