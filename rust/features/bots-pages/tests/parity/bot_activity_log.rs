//! port-of: renderer/main/bots/bot-activity-log.test.ts

use aiden_feature_bots_pages::activity_log::{BOT_ACTIVITY_TITLE_CHARS, bot_activity_log, format_bot_activity_when};
use aiden_feature_bots_pages::activity_steps::{
    BotRecapStep, BotRecapStepStatus, BotToolPhase, BotToolResultStatus, BotTranscriptToolCall,
};
use aiden_feature_bots_pages::turns::{
    BotHandoffKind, BotHandoffOutcome, BotMessageKind, BotNoticeKind, BotTranscriptEntry,
};

fn call(id: &str, name: &str, kind: BotToolPhase, label: &str, detail: Option<&str>) -> BotTranscriptToolCall {
    BotTranscriptToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        kind,
        label: label.to_owned(),
        detail: detail.map(str::to_owned),
        app: None,
    }
}

fn result(call_id: &str, status: BotToolResultStatus) -> BotTranscriptEntry {
    BotTranscriptEntry::ToolResult {
        id: format!("{call_id}:result"),
        tool_call_id: call_id.to_owned(),
        tool_name: "tool".to_owned(),
        is_error: status != BotToolResultStatus::Ok,
        status,
        at: None,
    }
}

fn working(id: &str, calls: Vec<BotTranscriptToolCall>, at: Option<i64>, stop_reason: &str) -> BotTranscriptEntry {
    BotTranscriptEntry::Assistant {
        id: id.to_owned(),
        text: String::new(),
        tool_calls: calls,
        stop_reason: Some(stop_reason.to_owned()),
        at,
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

fn message(id: &str, text: &str) -> BotTranscriptEntry {
    BotTranscriptEntry::User { id: id.to_owned(), text: text.to_owned(), image_count: 0, at: None }
}

fn sample_entries() -> Vec<BotTranscriptEntry> {
    vec![
        BotTranscriptEntry::Routine {
            id: "r1".to_owned(),
            label: "Sunday plan".to_owned(),
            text: "Plan next week".to_owned(),
            at: Some(100),
        },
        working(
            "a1",
            vec![call("c1", "read_file", BotToolPhase::Reading, "Read 1 file", Some("pantry.md"))],
            None,
            "toolUse",
        ),
        result("c1", BotToolResultStatus::Ok),
        answer("a2", "Planned."),
        BotTranscriptEntry::User {
            id: "u1".to_owned(),
            text: "Ask me nothing".to_owned(),
            image_count: 0,
            at: Some(150),
        },
        answer("a3", "Sure."),
        BotTranscriptEntry::User {
            id: "u2".to_owned(),
            text: "Plan dinners for this week".to_owned(),
            image_count: 0,
            at: Some(200),
        },
        working(
            "a4",
            vec![
                call("c2", "web_search", BotToolPhase::Searching, "Searched the web", Some("dairy-free dinners")),
                call("c3", "run_command", BotToolPhase::Command, "Ran a command", None),
            ],
            None,
            "toolUse",
        ),
        result("c2", BotToolResultStatus::Ok),
        result("c3", BotToolResultStatus::Failed),
        working(
            "a5",
            vec![call("c4", "edit_file", BotToolPhase::Editing, "Edited 1 file", Some("meal-plan.md"))],
            None,
            "toolUse",
        ),
        result("c4", BotToolResultStatus::Blocked),
        answer("a6", "Here's your week."),
    ]
}

/// ts: replies come newest first, each with its steps in the order they ran, and a reply with no steps is left out
#[test]
fn replies_come_newest_first_each_with_its_steps_in_the_order_they_ran_and_a_reply_with_no_steps_is_left_out() {
    let log = bot_activity_log(&sample_entries(), false);
    let titles: Vec<&str> = log.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(titles, vec!["Plan dinners for this week", "Sunday plan"]);
    let steps: Vec<(&str, Option<&str>, BotRecapStepStatus)> =
        log[0].steps.iter().map(|s| (s.label.as_str(), s.detail.as_deref(), s.status)).collect();
    assert_eq!(
        steps,
        vec![
            ("Searched the web", Some("dairy-free dinners"), BotRecapStepStatus::Ok),
            ("Ran a command", None, BotRecapStepStatus::Failed),
            ("Edited 1 file", Some("meal-plan.md"), BotRecapStepStatus::Blocked),
        ]
    );
    assert_eq!(log[0].at, Some(200));
}

/// ts: a routine run carries the routine's name, shortened like a message, or Routine when it has none
#[test]
fn a_routine_run_carries_the_routines_name_shortened_like_a_message_or_routine_when_it_has_none() {
    let entries = sample_entries();
    let log = bot_activity_log(&entries, false);
    let routine = log.iter().find(|r| r.routine).unwrap();
    assert_eq!(routine.title, "Sunday plan");
    assert_eq!(routine.steps[0].detail.as_deref(), Some("pantry.md"));

    let step = working("a1", vec![call("c1", "grep", BotToolPhase::Reading, "Read 1 file", None)], None, "toolUse");
    let long = bot_activity_log(
        &[
            BotTranscriptEntry::Routine {
                id: "r1".to_owned(),
                label: "Check ".repeat(30),
                text: "x".to_owned(),
                at: None,
            },
            step.clone(),
        ],
        false,
    );
    assert!(long[0].title.chars().count() <= BOT_ACTIVITY_TITLE_CHARS);
    assert!(long[0].title.ends_with('…'));

    let blank = bot_activity_log(
        &[
            BotTranscriptEntry::Routine { id: "r2".to_owned(), label: "  ".to_owned(), text: "x".to_owned(), at: None },
            step,
        ],
        false,
    );
    assert_eq!(blank[0].title, "Routine");
}

/// ts: a step still running reads as failed once the Bot stopped, but stays running in the live reply
#[test]
fn a_step_still_running_reads_as_failed_once_the_bot_stopped_but_stays_running_in_the_live_reply() {
    let mut unfinished = sample_entries()[..6].to_vec();
    unfinished.push(message("u3", "Next"));
    unfinished.push(working(
        "a7",
        vec![call("c5", "grep", BotToolPhase::Reading, "Read 1 file", None)],
        None,
        "toolUse",
    ));
    assert_eq!(bot_activity_log(&unfinished, true)[0].steps[0].status, BotRecapStepStatus::Running);
    assert_eq!(bot_activity_log(&unfinished, false)[0].steps[0].status, BotRecapStepStatus::Failed);

    let mut older = unfinished;
    older.push(message("u4", "Again"));
    let older_log = bot_activity_log(&older, true);
    let u3 = older_log.iter().find(|r| r.id == "u3").unwrap();
    assert_eq!(u3.steps[0].status, BotRecapStepStatus::Failed);
}

/// ts: a step the person stopped, or a restart cut short, reads as stopped, never as a failure
#[test]
fn a_step_the_person_stopped_or_a_restart_cut_short_reads_as_stopped_never_as_a_failure() {
    let stopped_by_result = bot_activity_log(
        &[
            message("u1", "Go"),
            working(
                "a1",
                vec![
                    call("c1", "grep", BotToolPhase::Reading, "Read 1 file", None),
                    call("c2", "grep", BotToolPhase::Searching, "Searched the web", None),
                ],
                None,
                "toolUse",
            ),
            result("c1", BotToolResultStatus::Stopped),
        ],
        false,
    );
    let statuses: Vec<BotRecapStepStatus> = stopped_by_result[0].steps.iter().map(|s| s.status).collect();
    assert_eq!(statuses, vec![BotRecapStepStatus::Stopped, BotRecapStepStatus::Stopped]);

    let aborted = bot_activity_log(
        &[
            message("u1", "Go"),
            working("a1", vec![call("c1", "grep", BotToolPhase::Reading, "Read 1 file", None)], None, "aborted"),
        ],
        false,
    );
    assert_eq!(aborted[0].steps[0].status, BotRecapStepStatus::Stopped);

    let restarted = bot_activity_log(
        &[
            message("u1", "Go"),
            working("a1", vec![call("c1", "grep", BotToolPhase::Reading, "Read 1 file", None)], None, "toolUse"),
            BotTranscriptEntry::Notice { id: "n1".to_owned(), notice: BotNoticeKind::Interrupted, at: None },
        ],
        false,
    );
    assert_eq!(restarted[0].steps[0].status, BotRecapStepStatus::Stopped);

    let failed = bot_activity_log(
        &[
            message("u1", "Go"),
            working("a1", vec![call("c1", "grep", BotToolPhase::Reading, "Read 1 file", None)], None, "toolUse"),
        ],
        false,
    );
    assert_eq!(failed[0].steps[0].status, BotRecapStepStatus::Failed);
}

/// ts: a question the Bot asked is not an action and does not appear as a step
#[test]
fn a_question_the_bot_asked_is_not_an_action_and_does_not_appear_as_a_step() {
    let log = bot_activity_log(
        &[
            message("u1", "Go"),
            working(
                "a1",
                vec![
                    call("c1", "ask_user_question", BotToolPhase::Waiting, "Asked you a question", None),
                    call("c2", "grep", BotToolPhase::Reading, "Read 1 file", None),
                ],
                None,
                "toolUse",
            ),
            result("c2", BotToolResultStatus::Ok),
        ],
        false,
    );
    let labels: Vec<&str> = log[0].steps.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(labels, vec!["Read 1 file"]);
}

/// ts: a step carries its call's detail and app as the transcript gave them, and none of the call's other fields
#[test]
fn a_step_carries_its_calls_detail_and_app_as_the_transcript_gave_them_and_none_of_the_calls_other_fields() {
    let log = bot_activity_log(
        &[
            message("u1", "Go"),
            working(
                "a1",
                vec![BotTranscriptToolCall {
                    id: "c1".to_owned(),
                    name: "mail_search".to_owned(),
                    kind: BotToolPhase::App,
                    label: "Used Mail".to_owned(),
                    detail: Some("invoices from May".to_owned()),
                    app: Some("Mail".to_owned()),
                }],
                None,
                "toolUse",
            ),
            result("c1", BotToolResultStatus::Ok),
        ],
        false,
    );
    assert_eq!(
        log[0].steps,
        vec![BotRecapStep {
            id: "c1".to_owned(),
            kind: BotToolPhase::App,
            label: "Used Mail".to_owned(),
            detail: Some("invoices from May".to_owned()),
            app: Some("Mail".to_owned()),
            status: BotRecapStepStatus::Ok,
            count: None,
        }]
    );
}

/// ts: a reply a restart closed is not live, even while the Bot runs again
#[test]
fn a_reply_a_restart_closed_is_not_live_even_while_the_bot_runs_again() {
    let log = bot_activity_log(
        &[
            message("u1", "Go"),
            working("a1", vec![call("c1", "grep", BotToolPhase::Reading, "Read 1 file", None)], None, "toolUse"),
            BotTranscriptEntry::Notice { id: "n1".to_owned(), notice: BotNoticeKind::Interrupted, at: None },
        ],
        true,
    );
    assert_eq!(log[0].steps[0].status, BotRecapStepStatus::Stopped);
}

/// ts: a long message makes a short title, and a photo-only message reads as Photo
#[test]
fn a_long_message_makes_a_short_title_and_a_photo_only_message_reads_as_photo() {
    let long = "word ".repeat(40);
    let log = bot_activity_log(
        &[
            message("u1", &long),
            working("a1", vec![call("c1", "grep", BotToolPhase::Reading, "Read 1 file", None)], None, "toolUse"),
            BotTranscriptEntry::User { id: "u2".to_owned(), text: String::new(), image_count: 1, at: None },
            working(
                "a2",
                vec![call("c2", "inspect_image", BotToolPhase::Photo, "Looked at your photo", None)],
                None,
                "toolUse",
            ),
        ],
        false,
    );
    assert_eq!(log[0].title, "Photo");
    assert!(log[1].title.chars().count() <= BOT_ACTIVITY_TITLE_CHARS);
    assert!(log[1].title.ends_with('…'));

    let huge = bot_activity_log(
        &[
            message("u3", &format!("{}Plan {}", " ".repeat(500), "x".repeat(2_000_000))),
            working("a3", vec![call("c3", "grep", BotToolPhase::Reading, "Read 1 file", None)], None, "toolUse"),
        ],
        false,
    );
    assert_eq!(huge[0].title.chars().count(), BOT_ACTIVITY_TITLE_CHARS);
    assert!(huge[0].title.starts_with("Plan x"));
    assert!(huge[0].title.ends_with('…'));

    let spaced = bot_activity_log(
        &[
            message("u4", &format!("Plan{}dinners", " ".repeat(400))),
            working("a4", vec![call("c4", "grep", BotToolPhase::Reading, "Read 1 file", None)], None, "toolUse"),
        ],
        false,
    );
    assert_eq!(spaced[0].title, "Plan…");
}

/// ts: a long transcript projects every reply once, in order
#[test]
fn a_long_transcript_projects_every_reply_once_in_order() {
    let mut entries = Vec::with_capacity(9_000);
    for index in 0..3_000 {
        entries.push(message(&format!("u{index}"), &format!("Message {index}")));
        entries.push(working(
            &format!("a{index}"),
            vec![call(&format!("c{index}"), "grep", BotToolPhase::Reading, "Read 1 file", None)],
            None,
            "toolUse",
        ));
        entries.push(result(&format!("c{index}"), BotToolResultStatus::Ok));
    }
    let log = bot_activity_log(&entries, false);
    assert_eq!(log.len(), 3_000);
    assert_eq!(log[0].title, "Message 2999");
    assert_eq!(log[2999].title, "Message 0");
    assert!(log.iter().all(|r| r.steps.len() == 1 && r.steps[0].status == BotRecapStepStatus::Ok));
}

/// ts: reply times read as today, yesterday, or a date, each with the time
#[test]
fn reply_times_read_as_today_yesterday_or_a_date_each_with_the_time() {
    // Oct 14, 2026 18:00 UTC
    let now = 1_792_000_800_000_i64;
    // Oct 14, 2026 09:05 UTC
    let today = now - (8 * 3_600 + 55 * 60) * 1_000;
    // Oct 13, 2026 23:00 UTC
    let yesterday = now - 19 * 3_600 * 1_000;
    // Oct 6, 2026 19:00 UTC
    let older = now - (8 * 86_400 - 3_600) * 1_000;

    assert!(format_bot_activity_when(Some(today), now).starts_with("Today, "));
    assert!(format_bot_activity_when(Some(yesterday), now).starts_with("Yesterday, "));
    assert!(format_bot_activity_when(Some(older), now).starts_with("Oct 6, "));
    assert_eq!(format_bot_activity_when(None, now), "Earlier");
}

/// ts: a hand-off is the person's step, not the Bot's: the reply after it is titled Hand-off and the card is no step
#[test]
fn a_hand_off_is_the_persons_step_not_the_bots_the_reply_after_it_is_titled_hand_off_and_the_card_is_no_step() {
    let log = bot_activity_log(
        &[
            message("u1", "Move the savings"),
            working(
                "a1",
                vec![
                    call("c1", "hand_off", BotToolPhase::Waiting, "Handed you a step", None),
                    call("c2", "grep", BotToolPhase::Reading, "Read 1 file", None),
                ],
                None,
                "toolUse",
            ),
            result("c2", BotToolResultStatus::Ok),
            BotTranscriptEntry::HandoffResult {
                id: "handoff:c1".to_owned(),
                kind: BotHandoffKind::Action,
                outcome: BotHandoffOutcome::Done,
                action: "Enter the 2FA code".to_owned(),
                note: None,
                origin: None,
                at: Some(300),
            },
            working(
                "a2",
                vec![call("c3", "web_search", BotToolPhase::Searching, "Searched the web", Some("transfer status"))],
                None,
                "toolUse",
            ),
            result("c3", BotToolResultStatus::Ok),
            answer("a3", "The transfer is through."),
        ],
        false,
    );
    let summary: Vec<(&str, Vec<String>)> = log
        .iter()
        .map(|r| (r.title.as_str(), r.steps.iter().map(|s| format!("{} {:?}", s.label, s.status)).collect()))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("Hand-off", vec!["Searched the web Ok".to_owned()]),
            ("Move the savings", vec!["Read 1 file Ok".to_owned()]),
        ]
    );
    assert_eq!(log[0].at, Some(300));
}

/// ts: a Bot reply turn is titled COS replied and owns its own steps
#[test]
fn a_bot_reply_turn_is_titled_cos_replied_and_owns_its_own_steps() {
    let log = bot_activity_log(
        &[
            message("u", "Before"),
            working("a", vec![call("old", "read_file", BotToolPhase::Reading, "Read", None)], None, "toolUse"),
            BotTranscriptEntry::BotMessage {
                id: "r".to_owned(),
                kind: BotMessageKind::Reply,
                bot_id: "c".to_owned(),
                bot_name: "COS".to_owned(),
                text: "Answer".to_owned(),
                at: None,
            },
            working("b", vec![call("new", "read_file", BotToolPhase::Reading, "Read", None)], None, "toolUse"),
        ],
        false,
    );
    let mapped: Vec<(&str, Vec<&str>)> =
        log.iter().map(|r| (r.title.as_str(), r.steps.iter().map(|s| s.id.as_str()).collect())).collect();
    assert_eq!(mapped, vec![("COS replied", vec!["new"]), ("Before", vec!["old"])]);
}
