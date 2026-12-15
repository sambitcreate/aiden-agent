//! port-of: main/services/bot-runtime/live-projection.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_input_entry::{BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND};
use aiden_bot_runtime::durable_harness::{ASSISTANT_ENTRY_KIND, EntryRecord, TOOL_RESULT_ENTRY_KIND};
use aiden_bot_runtime::live_projection::{
    BOT_LIVE_COLLAPSE_THRESHOLD, BotLiveEvent, BotLivePhase, BotLivePhaseInputs, BotToolResultStatus,
    BotTranscriptEntry, compute_bot_live_phase, create_bot_live_projection, filter_queued_person_ids,
    last_bot_reply_time, project_bot_transcript, recent_bot_reply_times,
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
