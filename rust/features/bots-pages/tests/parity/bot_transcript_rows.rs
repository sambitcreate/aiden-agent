//! port-of: renderer/main/bots/bot-transcript-rows.test.ts

use aiden_feature_bots_pages::activity_steps::{
    BotRecapStepStatus, BotToolPhase, BotToolResultStatus, BotTranscriptToolCall,
};
use aiden_feature_bots_pages::transcript_rows::{
    BotChatActivityLevel, BotQueuedMessage, BotQueuedMode, BotTranscriptRow, BotTranscriptRowOptions,
    bot_transcript_rows,
};
use aiden_feature_bots_pages::turns::{
    BotFileOperation, BotHandoffKind, BotHandoffOutcome, BotMessageKind, BotMessageStatusEntryData,
    BotMessageStatusOutcome, BotNoticeKind, BotPeerDirection, BotPeerMessageKind, BotTranscriptEntry,
};
use aiden_shared::mcp_apps::McpBotAppCall;

fn user(id: &str, text: &str) -> BotTranscriptEntry {
    BotTranscriptEntry::User { id: id.to_owned(), text: text.to_owned(), image_count: 0, at: None }
}

fn user_at(id: &str, text: &str, at: i64) -> BotTranscriptEntry {
    BotTranscriptEntry::User { id: id.to_owned(), text: text.to_owned(), image_count: 0, at: Some(at) }
}

fn step(id: &str, text: &str) -> BotTranscriptEntry {
    BotTranscriptEntry::Assistant {
        id: id.to_owned(),
        text: text.to_owned(),
        tool_calls: vec![BotTranscriptToolCall {
            id: format!("{id}-call"),
            name: "web_search".to_owned(),
            kind: BotToolPhase::Searching,
            label: "Searched the web".to_owned(),
            detail: None,
            app: None,
        }],
        stop_reason: Some("toolUse".to_owned()),
        at: None,
    }
}

fn answer(id: &str, text: &str) -> BotTranscriptEntry {
    BotTranscriptEntry::Assistant {
        id: id.to_owned(),
        text: text.to_owned(),
        tool_calls: Vec::new(),
        stop_reason: Some("stop".to_owned()),
        at: None,
    }
}

fn answer_at(id: &str, text: &str, at: i64) -> BotTranscriptEntry {
    BotTranscriptEntry::Assistant {
        id: id.to_owned(),
        text: text.to_owned(),
        tool_calls: Vec::new(),
        stop_reason: Some("stop".to_owned()),
        at: Some(at),
    }
}

fn result(id: &str, status: BotToolResultStatus, at: Option<i64>) -> BotTranscriptEntry {
    BotTranscriptEntry::ToolResult {
        id: id.to_owned(),
        tool_call_id: format!("{id}-call"),
        tool_name: "web_search".to_owned(),
        is_error: status != BotToolResultStatus::Ok,
        status,
        at,
    }
}

fn failed(id: &str, retry_text: Option<&str>) -> BotTranscriptEntry {
    BotTranscriptEntry::FailedTurn {
        id: id.to_owned(),
        retry_text: retry_text.map(str::to_owned),
        error_message: None,
        at: None,
    }
}

fn kinds(rows: &[BotTranscriptRow]) -> Vec<&'static str> {
    rows.iter().map(BotTranscriptRow::kind_name).collect()
}

fn opts(running: bool, level: BotChatActivityLevel) -> BotTranscriptRowOptions {
    BotTranscriptRowOptions { running, level, queued: Vec::new() }
}

/// ts: peer messages remain quiet exchange navigation and never become a person's request bubble
#[test]
fn peer_messages_remain_quiet_exchange_navigation_and_never_become_a_persons_request_bubble() {
    let rows = bot_transcript_rows(
        &[BotTranscriptEntry::Peer {
            id: "peer1".to_owned(),
            exchange_id: "exchange1".to_owned(),
            direction: BotPeerDirection::Received,
            peer_bot_id: "bot_other".to_owned(),
            peer_name: "Researcher".to_owned(),
            message_kind: BotPeerMessageKind::Request,
            at: Some(10),
        }],
        None,
        &opts(false, BotChatActivityLevel::Quiet),
    );
    assert_eq!(rows.len(), 1);
    match &rows[0] {
        BotTranscriptRow::Peer { exchange_id, peer_name, .. } => {
            assert_eq!(exchange_id, "exchange1");
            assert_eq!(peer_name, "Researcher");
        }
        other => panic!("expected peer row, got {other:?}"),
    }
}

/// ts: narration written alongside tool calls is a bubble, and tool steps never become rows
#[test]
fn narration_written_alongside_tool_calls_is_a_bubble_and_tool_steps_never_become_rows() {
    let rows = bot_transcript_rows(
        &[
            user("u1", "Find flights"),
            step("a1", "On it, I'll check the airlines."),
            result("a1", BotToolResultStatus::Ok, None),
            step("a2", ""),
            result("a2", BotToolResultStatus::Ok, None),
            answer("a3", "The cheapest is TAP on Friday."),
        ],
        None,
        &opts(false, BotChatActivityLevel::Quiet),
    );
    let summary: Vec<String> = rows
        .iter()
        .map(|r| match r {
            BotTranscriptRow::Assistant { text, .. } => format!("assistant:{text}"),
            other => other.kind_name().to_owned(),
        })
        .collect();
    assert_eq!(
        summary,
        vec!["user", "assistant:On it, I'll check the airlines.", "assistant:The cheapest is TAP on Friday."]
    );
}

/// ts: a running reply streams as a bubble, and nothing is shown before it has words
#[test]
fn a_running_reply_streams_as_a_bubble_and_nothing_is_shown_before_it_has_words() {
    let rows = bot_transcript_rows(
        &[user("u1", "Plan dinner")],
        Some("Looking at recipes"),
        &opts(true, BotChatActivityLevel::Quiet),
    );
    assert_eq!(
        rows.last().unwrap(),
        &BotTranscriptRow::Assistant {
            id: "partial".to_owned(),
            text: "Looking at recipes".to_owned(),
            streaming: true
        }
    );
    assert_eq!(
        kinds(&bot_transcript_rows(&[user("u1", "Hi")], None, &opts(true, BotChatActivityLevel::Quiet))),
        vec!["user"]
    );
}

/// ts: Quiet adds no recap to a turn whose steps all worked; Summary puts one recap of the turn right above its answer
#[test]
fn quiet_adds_no_recap_to_a_turn_whose_steps_all_worked_summary_puts_one_recap_of_the_turn_right_above_its_answer() {
    let entries = vec![
        user_at("u1", "Find flights", 1_000),
        step("a1", ""),
        result("a1", BotToolResultStatus::Ok, Some(4_000)),
        BotTranscriptEntry::File {
            id: "f1".to_owned(),
            path: "trips.md".to_owned(),
            operation: BotFileOperation::Written,
            at: None,
        },
        answer_at("a2", "TAP on Friday.", 19_000),
    ];
    assert!(!kinds(&bot_transcript_rows(&entries, None, &opts(false, BotChatActivityLevel::Quiet))).contains(&"recap"));
    let rows = bot_transcript_rows(&entries, None, &opts(false, BotChatActivityLevel::Summary));
    assert_eq!(kinds(&rows), vec!["user", "file", "recap", "assistant"]);
    match rows.iter().find(|r| matches!(r, BotTranscriptRow::Recap { .. })).unwrap() {
        BotTranscriptRow::Recap { live, duration_ms, steps, .. } => {
            assert!(!*live);
            assert_eq!(*duration_ms, 18_000);
            assert_eq!(
                steps.iter().map(|s| (s.kind, s.status)).collect::<Vec<_>>(),
                vec![(BotToolPhase::Searching, BotRecapStepStatus::Ok)]
            );
        }
        _ => unreachable!(),
    }
}

/// ts: with tool activity off, a finished turn still shows its line when a step was blocked or failed, and only then
#[test]
fn with_tool_activity_off_a_finished_turn_still_shows_its_line_when_a_step_was_blocked_or_failed_and_only_then() {
    let blocked_result = result("a1", BotToolResultStatus::Blocked, None);
    let blocked = bot_transcript_rows(
        &[user("u1", "Send it"), step("a1", ""), blocked_result.clone(), answer("a2", "I couldn't send it.")],
        None,
        &opts(false, BotChatActivityLevel::Quiet),
    );
    let recap = blocked.iter().find(|r| matches!(r, BotTranscriptRow::Recap { .. })).unwrap();
    if let BotTranscriptRow::Recap { steps, .. } = recap {
        assert_eq!(steps.iter().map(|s| s.status).collect::<Vec<_>>(), vec![BotRecapStepStatus::Blocked]);
    }
    let unanswered = bot_transcript_rows(
        &[user("u1", "go"), step("a1", ""), answer("a2", "Done.")],
        None,
        &opts(false, BotChatActivityLevel::Quiet),
    );
    assert!(unanswered.iter().any(|r| matches!(r, BotTranscriptRow::Recap { .. })));

    let running = bot_transcript_rows(
        &[user("u1", "go"), step("a1", ""), blocked_result],
        None,
        &opts(true, BotChatActivityLevel::Quiet),
    );
    assert!(!kinds(&running).contains(&"recap"));

    let stopped = bot_transcript_rows(
        &[user("u1", "go"), step("a1", ""), result("a1", BotToolResultStatus::Stopped, None)],
        None,
        &opts(false, BotChatActivityLevel::Quiet),
    );
    assert!(!kinds(&stopped).contains(&"recap"));
}

/// ts: while running, Summary shows no recap yet and Detailed shows a live one at the end
#[test]
fn while_running_summary_shows_no_recap_yet_and_detailed_shows_a_live_one_at_the_end() {
    let entries = vec![user("u1", "Plan dinner"), step("a1", "")];
    assert!(
        !kinds(&bot_transcript_rows(&entries, None, &opts(true, BotChatActivityLevel::Summary))).contains(&"recap")
    );
    let rows = bot_transcript_rows(&entries, None, &opts(true, BotChatActivityLevel::Detailed));
    match rows.last().unwrap() {
        BotTranscriptRow::Recap { live, steps, .. } => {
            assert!(*live);
            assert_eq!(steps.iter().map(|s| s.status).collect::<Vec<_>>(), vec![BotRecapStepStatus::Running]);
        }
        other => panic!("expected recap, got {other:?}"),
    }
}

/// ts: a call with no result in a finished turn counts as failed
#[test]
fn a_call_with_no_result_in_a_finished_turn_counts_as_failed() {
    let rows = bot_transcript_rows(
        &[user("u1", "go"), step("a1", ""), answer("a2", "Done.")],
        None,
        &opts(false, BotChatActivityLevel::Summary),
    );
    match rows.iter().find(|r| matches!(r, BotTranscriptRow::Recap { .. })).unwrap() {
        BotTranscriptRow::Recap { steps, .. } => {
            assert_eq!(steps.iter().map(|s| s.status).collect::<Vec<_>>(), vec![BotRecapStepStatus::Failed]);
        }
        _ => unreachable!(),
    }
}

/// ts: Stop during a tool run: the step reads as stopped and the turn ends with a stopped line
#[test]
fn stop_during_a_tool_run_the_step_reads_as_stopped_and_the_turn_ends_with_a_stopped_line() {
    let stopped_result = result("a1", BotToolResultStatus::Stopped, None);
    let rows = bot_transcript_rows(
        &[user("u1", "go"), step("a1", ""), stopped_result.clone()],
        None,
        &opts(false, BotChatActivityLevel::Summary),
    );
    match rows.iter().find(|r| matches!(r, BotTranscriptRow::Recap { .. })).unwrap() {
        BotTranscriptRow::Recap { steps, .. } => {
            assert_eq!(steps.iter().map(|s| s.status).collect::<Vec<_>>(), vec![BotRecapStepStatus::Stopped]);
        }
        _ => unreachable!(),
    }
    assert_eq!(rows.last().unwrap().kind_name(), "stopped");

    let quiet_rows = bot_transcript_rows(
        &[user("u1", "go"), step("a1", ""), stopped_result.clone()],
        None,
        &opts(false, BotChatActivityLevel::Quiet),
    );
    assert_eq!(quiet_rows.last().unwrap().kind_name(), "stopped");

    let restarted = bot_transcript_rows(
        &[
            user("u1", "go"),
            step("a1", ""),
            stopped_result,
            BotTranscriptEntry::Notice { id: "n1".to_owned(), notice: BotNoticeKind::Interrupted, at: None },
        ],
        None,
        &opts(false, BotChatActivityLevel::Quiet),
    );
    assert!(!kinds(&restarted).contains(&"stopped"));
}

/// ts: an unfinished call in a reply the person stopped is stopped, not failed
#[test]
fn an_unfinished_call_in_a_reply_the_person_stopped_is_stopped_not_failed() {
    let aborted = BotTranscriptEntry::Assistant {
        id: "a1".to_owned(),
        text: String::new(),
        tool_calls: vec![BotTranscriptToolCall {
            id: "a1-call".to_owned(),
            name: "run_command".to_owned(),
            kind: BotToolPhase::Command,
            label: "Ran a command".to_owned(),
            detail: None,
            app: None,
        }],
        stop_reason: Some("aborted".to_owned()),
        at: None,
    };
    let rows = bot_transcript_rows(&[user("u1", "go"), aborted], None, &opts(false, BotChatActivityLevel::Summary));
    match rows.iter().find(|r| matches!(r, BotTranscriptRow::Recap { .. })).unwrap() {
        BotTranscriptRow::Recap { steps, .. } => {
            assert_eq!(steps.iter().map(|s| s.status).collect::<Vec<_>>(), vec![BotRecapStepStatus::Stopped]);
        }
        _ => unreachable!(),
    }
    assert_eq!(rows.last().unwrap().kind_name(), "stopped");
}

/// ts: a reply that carries on after a restart's stop marker and finishes never reads as stopped
#[test]
fn a_reply_that_carries_on_after_a_restarts_stop_marker_and_finishes_never_reads_as_stopped() {
    let interrupted_result = result("a1", BotToolResultStatus::Stopped, None);
    let resumed = bot_transcript_rows(
        &[user("u1", "go"), step("a1", ""), interrupted_result, answer("a2", "Recovered.")],
        None,
        &opts(false, BotChatActivityLevel::Summary),
    );
    assert!(!kinds(&resumed).contains(&"stopped"));
    match resumed.iter().find(|r| matches!(r, BotTranscriptRow::Recap { .. })).unwrap() {
        BotTranscriptRow::Recap { steps, .. } => {
            assert_eq!(steps.iter().map(|s| s.status).collect::<Vec<_>>(), vec![BotRecapStepStatus::Stopped]);
        }
        _ => unreachable!(),
    }

    let partial_call = BotTranscriptEntry::Assistant {
        id: "a1".to_owned(),
        text: "Once upon".to_owned(),
        tool_calls: vec![BotTranscriptToolCall {
            id: "a1-call".to_owned(),
            name: "run_command".to_owned(),
            kind: BotToolPhase::Command,
            label: "Ran a command".to_owned(),
            detail: None,
            app: None,
        }],
        stop_reason: Some("aborted".to_owned()),
        at: None,
    };
    let retried = bot_transcript_rows(
        &[user("u1", "Story"), partial_call, answer("a2", "Recovered.")],
        None,
        &opts(false, BotChatActivityLevel::Summary),
    );
    assert!(!kinds(&retried).contains(&"stopped"));
    match retried.iter().find(|r| matches!(r, BotTranscriptRow::Recap { .. })).unwrap() {
        BotTranscriptRow::Recap { steps, .. } => {
            assert_eq!(steps.iter().map(|s| s.status).collect::<Vec<_>>(), vec![BotRecapStepStatus::Stopped]);
        }
        _ => unreachable!(),
    }
}

/// ts: a reply the person stopped ends with a stopped line; an interrupted one does not
#[test]
fn a_reply_the_person_stopped_ends_with_a_stopped_line_an_interrupted_one_does_not() {
    let aborted = BotTranscriptEntry::Assistant {
        id: "a1".to_owned(),
        text: "Once upon".to_owned(),
        tool_calls: Vec::new(),
        stop_reason: Some("aborted".to_owned()),
        at: None,
    };
    assert_eq!(
        kinds(&bot_transcript_rows(
            &[user("u1", "Story"), aborted.clone()],
            None,
            &opts(false, BotChatActivityLevel::Quiet)
        )),
        vec!["user", "assistant", "stopped"]
    );
    let interrupted = bot_transcript_rows(
        &[
            user("u1", "Story"),
            aborted,
            BotTranscriptEntry::Notice { id: "n1".to_owned(), notice: BotNoticeKind::Interrupted, at: None },
        ],
        None,
        &opts(false, BotChatActivityLevel::Quiet),
    );
    assert_eq!(kinds(&interrupted), vec!["user", "assistant", "notice"]);
}

/// ts: only the newest failed turn offers Retry, and never while the Bot is working
#[test]
fn only_the_newest_failed_turn_offers_retry_and_never_while_the_bot_is_working() {
    let history = vec![user("u1", "Plan dinner"), failed("a1:failed", Some("Plan dinner"))];
    let latest = bot_transcript_rows(&history, None, &opts(false, BotChatActivityLevel::Quiet));
    assert_eq!(
        latest.last().unwrap(),
        &BotTranscriptRow::Failed {
            id: "a1:failed".to_owned(),
            retry_text: Some("Plan dinner".to_owned()),
            error_message: None,
        }
    );

    let mut older_entries = history.clone();
    older_entries.push(user("u2", "Never mind"));
    older_entries.push(answer("a2", "Okay."));
    let older = bot_transcript_rows(&older_entries, None, &opts(false, BotChatActivityLevel::Quiet));
    assert_eq!(
        older.iter().find(|r| matches!(r, BotTranscriptRow::Failed { .. })).unwrap(),
        &BotTranscriptRow::Failed { id: "a1:failed".to_owned(), retry_text: None, error_message: None }
    );

    let busy = bot_transcript_rows(&history, None, &opts(true, BotChatActivityLevel::Quiet));
    match busy.iter().find(|r| matches!(r, BotTranscriptRow::Failed { .. })).unwrap() {
        BotTranscriptRow::Failed { retry_text, .. } => assert_eq!(retry_text, &None),
        _ => unreachable!(),
    }

    let routine = bot_transcript_rows(&[failed("r1:failed", None)], None, &opts(false, BotChatActivityLevel::Quiet));
    match &routine[0] {
        BotTranscriptRow::Failed { retry_text, .. } => assert_eq!(retry_text, &None),
        _ => unreachable!(),
    }
}

/// ts: a paused reply keeps what it wrote as a bubble
#[test]
fn a_paused_reply_keeps_what_it_wrote_as_a_bubble() {
    let rows = bot_transcript_rows(
        &[user("u1", "Summarize")],
        Some("Here is what I have so far"),
        &opts(false, BotChatActivityLevel::Quiet),
    );
    assert_eq!(
        rows.last().unwrap(),
        &BotTranscriptRow::Assistant {
            id: "partial".to_owned(),
            text: "Here is what I have so far".to_owned(),
            streaming: false,
        }
    );
}

/// ts: a queued follow-up is a faded row at the end, and a steer is a normal bubble right away
#[test]
fn a_queued_follow_up_is_a_faded_row_at_the_end_and_a_steer_is_a_normal_bubble_right_away() {
    let rows = bot_transcript_rows(
        &[user("u1", "Plan dinner")],
        None,
        &BotTranscriptRowOptions {
            running: true,
            level: BotChatActivityLevel::Quiet,
            queued: vec![
                BotQueuedMessage {
                    submission_id: "7".to_owned(),
                    mode: BotQueuedMode::Steer,
                    text: "Make it vegetarian".to_owned(),
                    image_count: 0,
                },
                BotQueuedMessage {
                    submission_id: "8".to_owned(),
                    mode: BotQueuedMode::FollowUp,
                    text: String::new(),
                    image_count: 2,
                },
                BotQueuedMessage {
                    submission_id: "9".to_owned(),
                    mode: BotQueuedMode::FollowUp,
                    text: String::new(),
                    image_count: 0,
                },
            ],
        },
    );
    assert_eq!(
        &rows[1..],
        &[
            BotTranscriptRow::User { id: "queued:7".to_owned(), text: "Make it vegetarian".to_owned() },
            BotTranscriptRow::Queued {
                id: "queued:8".to_owned(),
                submission_id: "8".to_owned(),
                text: "2 photos".to_owned(),
            },
        ]
    );
}

/// ts: a steer placed after the round's tool results keeps the step ok and reads in order
#[test]
fn a_steer_placed_after_the_rounds_tool_results_keeps_the_step_ok_and_reads_in_order() {
    let entries = vec![
        user_at("u1", "Find flights", 1_000),
        step("a1", ""),
        result("a1", BotToolResultStatus::Ok, Some(4_000)),
        user("u2", "Make it cheap"),
        answer_at("a2", "TAP on Friday.", 9_000),
    ];
    let rows = bot_transcript_rows(&entries, None, &opts(false, BotChatActivityLevel::Summary));
    let summary: Vec<String> = rows
        .iter()
        .map(|r| match r {
            BotTranscriptRow::User { text, .. } => format!("user:{text}"),
            other => other.kind_name().to_owned(),
        })
        .collect();
    assert_eq!(summary, vec!["user:Find flights", "recap", "user:Make it cheap", "assistant"]);
    match rows.iter().find(|r| matches!(r, BotTranscriptRow::Recap { .. })).unwrap() {
        BotTranscriptRow::Recap { steps, .. } => {
            assert_eq!(
                steps.iter().map(|s| (s.kind, s.status)).collect::<Vec<_>>(),
                vec![(BotToolPhase::Searching, BotRecapStepStatus::Ok)]
            );
        }
        _ => unreachable!(),
    }
}

/// ts: a new message after a reply stopped mid tool call starts its own turn; the stopped line stays with the first
#[test]
fn a_new_message_after_a_reply_stopped_mid_tool_call_starts_its_own_turn_the_stopped_line_stays_with_the_first() {
    let aborted = BotTranscriptEntry::Assistant {
        id: "a1".to_owned(),
        text: String::new(),
        tool_calls: vec![BotTranscriptToolCall {
            id: "a1-call".to_owned(),
            name: "web_search".to_owned(),
            kind: BotToolPhase::Searching,
            label: "Searched the web".to_owned(),
            detail: None,
            app: None,
        }],
        stop_reason: Some("aborted".to_owned()),
        at: Some(2_000),
    };
    let entries = vec![
        user_at("u1", "Find flights", 1_000),
        aborted,
        user_at("u2", "Never mind, hotels", 3_600_000),
        answer_at("a3", "Hotel X.", 3_601_000),
    ];
    let rows = bot_transcript_rows(&entries, None, &opts(false, BotChatActivityLevel::Summary));
    let summary: Vec<String> = rows
        .iter()
        .map(|r| match r {
            BotTranscriptRow::User { text, .. } => format!("user:{text}"),
            other => other.kind_name().to_owned(),
        })
        .collect();
    assert_eq!(summary, vec!["user:Find flights", "recap", "stopped", "user:Never mind, hotels", "assistant"]);
    match rows.iter().find(|r| matches!(r, BotTranscriptRow::Recap { .. })).unwrap() {
        BotTranscriptRow::Recap { duration_ms, steps, .. } => {
            assert_eq!(*duration_ms, 1_000);
            assert_eq!(steps.iter().map(|s| s.status).collect::<Vec<_>>(), vec![BotRecapStepStatus::Stopped]);
        }
        _ => unreachable!(),
    }
}

/// ts: a new message after a finished tool starts a new turn with its own recap
#[test]
fn a_new_message_after_a_finished_tool_starts_a_new_turn_with_its_own_recap() {
    let entries = vec![
        user("u1", "Find flights"),
        step("a1", ""),
        result("a1", BotToolResultStatus::Ok, None),
        answer("a2", "TAP."),
        user("u2", "And hotels"),
        answer("a3", "Hotel X."),
    ];
    let rows = bot_transcript_rows(&entries, None, &opts(false, BotChatActivityLevel::Summary));
    assert_eq!(kinds(&rows), vec!["user", "recap", "assistant", "user", "assistant"]);
}

/// ts: the person's answer to a hand-off is their own row, with the note below, and the card itself never reads as a step
#[test]
fn the_persons_answer_to_a_hand_off_is_their_own_row_with_the_note_below_and_the_card_itself_never_reads_as_a_step() {
    let entries = vec![
        user("u1", "Move the savings"),
        BotTranscriptEntry::Assistant {
            id: "a1".to_owned(),
            text: "I need you for one step.".to_owned(),
            tool_calls: vec![BotTranscriptToolCall {
                id: "h1".to_owned(),
                name: "hand_off".to_owned(),
                kind: BotToolPhase::Waiting,
                label: "Handed you a step".to_owned(),
                detail: None,
                app: None,
            }],
            stop_reason: Some("toolUse".to_owned()),
            at: None,
        },
        BotTranscriptEntry::HandoffResult {
            id: "handoff:h1".to_owned(),
            kind: BotHandoffKind::Action,
            outcome: BotHandoffOutcome::Done,
            action: "Enter the 2FA code".to_owned(),
            note: Some("It said verified.".to_owned()),
            origin: None,
            at: None,
        },
        BotTranscriptEntry::Assistant {
            id: "a2".to_owned(),
            text: String::new(),
            tool_calls: vec![BotTranscriptToolCall {
                id: "s1".to_owned(),
                name: "sign_in".to_owned(),
                kind: BotToolPhase::Waiting,
                label: "Handed you a step".to_owned(),
                detail: None,
                app: None,
            }],
            stop_reason: Some("toolUse".to_owned()),
            at: None,
        },
        BotTranscriptEntry::HandoffResult {
            id: "handoff:s1".to_owned(),
            kind: BotHandoffKind::SignIn,
            outcome: BotHandoffOutcome::Done,
            action: "Sign in to github.com".to_owned(),
            note: None,
            origin: Some("https://github.com".to_owned()),
            at: None,
        },
        BotTranscriptEntry::Assistant {
            id: "a3".to_owned(),
            text: String::new(),
            tool_calls: vec![BotTranscriptToolCall {
                id: "h2".to_owned(),
                name: "hand_off".to_owned(),
                kind: BotToolPhase::Waiting,
                label: "Handed you a step".to_owned(),
                detail: None,
                app: None,
            }],
            stop_reason: Some("toolUse".to_owned()),
            at: None,
        },
        BotTranscriptEntry::HandoffResult {
            id: "handoff:h2".to_owned(),
            kind: BotHandoffKind::Action,
            outcome: BotHandoffOutcome::Skipped,
            action: "Pay the invoice".to_owned(),
            note: None,
            origin: None,
            at: None,
        },
        answer("a4", "All set, I left the invoice for you."),
    ];
    for level in [BotChatActivityLevel::Quiet, BotChatActivityLevel::Summary, BotChatActivityLevel::Detailed] {
        let rows = bot_transcript_rows(&entries, None, &opts(false, level));
        let summary: Vec<String> = rows
            .iter()
            .map(|r| match r {
                BotTranscriptRow::HandoffResult { outcome, signed_in, text, .. } => {
                    let o = if *outcome == BotHandoffOutcome::Done { "done" } else { "skipped" };
                    format!("{o}{}: {text}", if *signed_in { " signed in" } else { "" })
                }
                other => other.kind_name().to_owned(),
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                "user",
                "assistant",
                "done: You did this: Enter the 2FA code",
                "done signed in: You signed in to github.com",
                "skipped: You skipped this: Pay the invoice",
                "assistant",
            ]
        );
        match rows.iter().find(|r| matches!(r, BotTranscriptRow::HandoffResult { .. })).unwrap() {
            BotTranscriptRow::HandoffResult { note, .. } => assert_eq!(note.as_deref(), Some("It said verified.")),
            _ => unreachable!(),
        }
    }
}

/// ts: Bot message rows start separate turns and preserve display-only saved answers
#[test]
fn bot_message_rows_start_separate_turns_and_preserve_display_only_saved_answers() {
    let rows = bot_transcript_rows(
        &[
            user("u", "First"),
            step("a", ""),
            BotTranscriptEntry::BotMessage {
                id: "b".to_owned(),
                kind: BotMessageKind::Reply,
                bot_id: "c".to_owned(),
                bot_name: "COS".to_owned(),
                text: "Saved reply".to_owned(),
                at: None,
            },
            step("b-step", ""),
            answer("done", "Done"),
            BotTranscriptEntry::BotMessageStatus {
                id: "s".to_owned(),
                data: BotMessageStatusEntryData {
                    delivery_id: "d".to_owned(),
                    bot_id: "c".to_owned(),
                    bot_name: "COS".to_owned(),
                    outcome: BotMessageStatusOutcome::RepliedWhilePaused,
                    wait_id: None,
                    summary: None,
                    text: Some("Read me".to_owned()),
                },
                at: None,
            },
        ],
        None,
        &opts(false, BotChatActivityLevel::Summary),
    );
    assert_eq!(rows.iter().filter(|r| matches!(r, BotTranscriptRow::Recap { .. })).count(), 2);
    assert!(rows.iter().any(|r| matches!(r, BotTranscriptRow::BotMessage { label, bot_name, .. } if label == "COS replied" && bot_name == "COS")));
    assert!(
        rows.iter().any(|r| matches!(r, BotTranscriptRow::BotMessageStatus { text: Some(t), .. } if t == "Read me"))
    );
}

/// rust-only: v0.74's `bot-transcript-rows.test.ts:580`, a turn's finished calls get one apps row above its answer at every activity level, with each call's window
#[test]
fn a_turns_finished_calls_get_one_apps_row_above_its_answer_at_every_activity_level_with_each_calls_window() {
    let call = |id: &str, at: i64, call_id: &str| BotTranscriptEntry::Assistant {
        id: id.to_owned(),
        text: String::new(),
        tool_calls: vec![BotTranscriptToolCall {
            id: call_id.to_owned(),
            name: "weather__forecast".to_owned(),
            kind: BotToolPhase::App,
            label: "Used Weather".to_owned(),
            detail: None,
            app: None,
        }],
        stop_reason: Some("toolUse".to_owned()),
        at: Some(at),
    };
    let done = |id: &str, call_id: &str, ok: bool| BotTranscriptEntry::ToolResult {
        id: id.to_owned(),
        tool_call_id: call_id.to_owned(),
        tool_name: "weather__forecast".to_owned(),
        is_error: !ok,
        status: if ok { BotToolResultStatus::Ok } else { BotToolResultStatus::Failed },
        at: None,
    };
    let entries = vec![
        user_at("u1", "Weather?", 100),
        call("a1", 110, "call_0"),
        done("r1", "call_0", true),
        answer_at("a2", "Sunny.", 130),
        user_at("u2", "Again?", 200),
        // The provider reused the id; this call failed, so it has no app.
        call("a3", 210, "call_0"),
        done("r3", "call_0", false),
        answer_at("a4", "Sorry.", 230),
    ];
    for level in [BotChatActivityLevel::Quiet, BotChatActivityLevel::Summary, BotChatActivityLevel::Detailed] {
        let rows = bot_transcript_rows(&entries, None, &opts(false, level));
        let apps: Vec<usize> = (0..rows.len()).filter(|i| rows[*i].kind_name() == "mcp_apps").collect();
        assert_eq!(apps.len(), 1, "{level:?}");
        let calls = vec![McpBotAppCall { id: "call_0".to_owned(), since: Some(110), until: Some(210) }];
        assert_eq!(rows[apps[0]], BotTranscriptRow::McpApps { id: "u1:apps".to_owned(), calls });
        assert!(
            matches!(&rows[apps[0] + 1], BotTranscriptRow::Assistant { id, .. } if id == "a2"),
            "{level:?}: {rows:?}"
        );
    }
}
