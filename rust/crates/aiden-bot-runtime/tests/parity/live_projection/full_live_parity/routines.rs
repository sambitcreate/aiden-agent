//! port-of: main/services/bot-runtime/live-projection.test.ts
//!
//! The routines that run beside a chat, and what each did (v0.75.0, #1204).

use aiden_bot_runtime::bot_session_service::{BOT_NOTICE_ENTRY_KIND, BotActiveRoutine};
use aiden_bot_runtime::live_projection::{BotLastTurnEnd, bot_last_turn_end};
use aiden_bots::scheduled_routines::BotRoutineReport;

use super::*;

const AT: i64 = 1_700_000_000_000;

fn notice(id: u64, change: Value) -> EntryRecord {
    let mut data = json!({
        "notice": "routine_report", "effectId": "routine-report:run-1", "routineId": "r-1",
        "routineName": "Morning brief", "runId": "run-1", "text": "All checks\npassed.",
        "unverifiedTools": ["gmail_send"], "at": AT,
    });
    data.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
    entry(id, BOT_NOTICE_ENTRY_KIND, Some(data), vec![])
}

fn report() -> BotRoutineReport {
    BotRoutineReport {
        routine_id: "r-1".to_owned(),
        routine_name: "Morning brief".to_owned(),
        run_id: "run-1".to_owned(),
        text: "All checks\npassed.".to_owned(),
        truncated: false,
        unverified_tools: vec!["gmail_send".to_owned()],
        at: AT,
    }
}

fn running(id: &str) -> BotActiveRoutine {
    BotActiveRoutine {
        routine_id: id.to_owned(),
        name: "Morning brief".to_owned(),
        submission_id: "sub-1".to_owned(),
        request_id: "routine:r-1:1".to_owned(),
        started_at: 1_000,
    }
}

fn shown(tape: &Recorder) -> Vec<BotActiveRoutine> {
    tape.view().unwrap().active_routines
}

fn quiet_harness() -> LiveHarness {
    LiveHarness::new(ScriptedModels::messages(Vec::new()), vec!["bot:a"], None, |_| {}, |_, _| {})
}

/// main: projectBotTranscript projects routine_report notices and setActiveRoutines emits live updates
#[tokio::test]
async fn a_report_is_an_entry_and_the_routines_that_run_reach_the_open_chat() {
    let projected = project_bot_transcript_full(&[notice(1, json!({}))], None);
    assert_eq!(projected, [LiveTranscriptEntry::RoutineReport { id: "1".to_owned(), report: report() }]);

    let live = quiet_harness();
    let tape = Recorder::new();
    let subscription = live.projection.subscribe("bot:a", tape.sink()).await.unwrap();
    tape.start(subscription.snapshot.clone());
    assert!(subscription.snapshot.active_routines.is_empty());

    live.projection.set_active_routines("bot:a", &[running("r-1")]);
    wait_for(|| shown(&tape) == [running("r-1")], "the routine that runs").await;
    let told = tape.events().len();
    live.projection.set_active_routines("bot:a", &[running("r-1")]);
    live.projection.set_active_routines("bot:a", &[]);
    wait_for(|| shown(&tape).is_empty(), "no routine").await;
    assert_eq!(tape.events().len(), told + 1, "the same list again is no event");
    drop(subscription);
    live.close().await;
}

/// rust-only: `deps.activeRoutines` of main: a chat that opens while a routine runs shows it
#[tokio::test]
async fn a_chat_that_opens_later_shows_the_routines_that_run() {
    let live = quiet_harness();
    live.projection.set_active_routines("bot:a", &[running("r-1"), running("r-2")]);
    live.projection.set_active_routines("bot:b", &[running("r-3")]);
    let subscription = live.projection.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
    assert_eq!(subscription.snapshot.active_routines, [running("r-1"), running("r-2")]);
    drop(subscription);
    live.close().await;
}

/// rust-only: `botRecentReplyTimes`, `botTranscriptPreview` and OUTLIVES_SILENT_TURN of main have no test for a report
#[test]
fn a_report_counts_as_a_reply_and_outlives_a_silent_turn() {
    let said = |id: u64, role: &str, text: &str| {
        let kind = if role == "user" { USER_ENTRY_KIND } else { ASSISTANT_ENTRY_KIND };
        let mut message = json!({ "role": role, "content": [{ "type": "text", "text": text }], "timestamp": 1_000 });
        if role == "assistant" {
            message["stopReason"] = json!("stop");
        }
        entry(id, kind, None, vec![message])
    };
    let chat = [said(1, "user", "Hi"), said(2, "assistant", "Hello"), notice(3, json!({}))];
    let entries = project_bot_transcript_full(&chat, None);
    let mut checkpoint = create_bot_transcript_checkpoint();
    for shown in 1..=chat.len() {
        project_bot_transcript_full(&chat[..shown], Some(&mut checkpoint));
    }
    assert_eq!(project_bot_transcript_full(&chat, Some(&mut checkpoint)), entries, "read as it grows");
    assert_eq!(bot_last_reply_at(&entries), Some(AT));
    assert_eq!(bot_recent_reply_times(&entries, None), [AT, 1_000]);
    let preview = bot_transcript_preview(&entries).unwrap();
    assert_eq!((preview.text.as_str(), preview.at), ("Morning brief: All checks passed.", Some(AT)));

    // A reply that says nothing hides itself, and not what a routine said meanwhile.
    let quiet = [
        entry(1, BOT_NOTICE_ENTRY_KIND, Some(json!({ "notice": "routine", "label": "Wake-up" })), vec![]),
        said(2, "user", "Anything new?"),
        notice(3, json!({})),
        said(4, "assistant", "[SILENT]"),
    ];
    let entries = project_bot_transcript_full(&quiet, None);
    assert!(matches!(entries.as_slice(), [LiveTranscriptEntry::RoutineReport { .. }]), "{entries:?}");

    // A saved notice without a part of it shows nothing.
    for missing in ["routineId", "routineName", "runId", "text", "at"] {
        let broken = notice(1, json!({ missing: null }));
        assert_eq!(project_bot_transcript_full(&[broken], None), [], "{missing}");
    }
}

/// rust-only: in main a report after a failed turn takes away Retry and the failed face
#[test]
fn a_report_says_nothing_of_how_the_chats_own_turn_ended() {
    let failed = LiveTranscriptEntry::FailedTurn {
        id: "2:failed".to_owned(),
        error_message: Some("Overloaded".to_owned()),
        retry_text: Some("Hi".to_owned()),
        at: Some(2_000),
    };
    let entries = [failed.clone(), LiveTranscriptEntry::RoutineReport { id: "3".to_owned(), report: report() }];
    assert_eq!(bot_retryable_failed_turn(&entries), Some(&failed));
    assert_eq!(bot_last_turn_end(&entries), Some(BotLastTurnEnd::Failed));
}
