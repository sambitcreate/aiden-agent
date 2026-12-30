//! port-of: renderer/main/bots/bot-routines.test.tsx
//!
//! From `renderer/main/bots/{bot-status-line,bot-routines}.test.tsx` and `bot-transcript-rows.test.ts`
//! (v0.75.0, #1204): a Bot's routines run beside its chat, and the chat says which run and what each did.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use aiden_feature_bots_pages::ActionCallback;
use aiden_feature_bots_pages::chat_pane::{
    BotActiveRoutine, BotCard, BotChatEffect, BotChatPaneAction, BotChatPaneEdits, BotChatPaneState, BotLiveEvent,
    BotLiveEventKind, BotLiveSnapshot, BotPaneText, apply_bot_live_event, bot_chat_pane_view,
};
use aiden_feature_bots_pages::panel_overview::BotOverviewRoutines;
use aiden_feature_bots_pages::remote_bot_session::{RemoteBotSessionEntry, remote_bot_transcript_entry};
use aiden_feature_bots_pages::routines::{
    BotRoutineSchedule, BotRoutinesAction, BotRoutinesHandlers, BotRoutinesProps, BotScheduledRoutine,
    bot_routines_view,
};
use aiden_feature_bots_pages::transcript_rows::{
    BotChatActivityLevel, BotTranscriptRow, BotTranscriptRowOptions, bot_transcript_rows,
};
use aiden_feature_bots_pages::turns::{BotRoutineReportEntry, BotTranscriptEntry};
use aiden_rune_test::Harness;
use rune::{Cx, El, TextEdit};
use serde_json::json;

use super::{all_text, click_role, has_role_name, kit, mount_with, states};

struct Host {
    pane: BotChatPaneState,
    edits: BotChatPaneEdits,
    effects: Vec<BotChatEffect>,
}

fn view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t, _) = kit();
    let act: ActionCallback<Host, BotChatPaneAction> = Rc::new(|s: &mut Host, action| {
        let effects = s.pane.dispatch(action, &mut s.edits);
        s.effects.extend(effects);
    });
    let typed = Rc::new(|_: &mut Host, _: BotPaneText| {});
    bot_chat_pane_view(&s.pane, &s.edits, |s: &mut Host| &mut s.edits, act, typed, &p, &t)
}

fn mount(snapshot: BotLiveSnapshot) -> Harness<Host> {
    let mut pane = BotChatPaneState {
        bot_id: "bot-1".to_owned(),
        bot_name: "Ada".to_owned(),
        snapshot: Some(snapshot),
        now_ms: 1_000_000,
        ..Default::default()
    };
    pane.on_mount(1_000_000);
    let edits = BotChatPaneEdits { composer: TextEdit::new(String::new()), ..BotChatPaneEdits::default() };
    mount_with(Host { pane, edits, effects: Vec::new() }, view)
}

fn running(id: &str, name: &str) -> BotActiveRoutine {
    BotActiveRoutine {
        routine_id: id.to_owned(),
        name: name.to_owned(),
        submission_id: format!("sub-{id}"),
        started_at: 1_000,
    }
}

fn report(id: &str, text: &str, tools: &[&str]) -> BotTranscriptEntry {
    let report = BotRoutineReportEntry {
        routine_id: "r-1".to_owned(),
        routine_name: "Morning brief".to_owned(),
        run_id: "run-1".to_owned(),
        text: text.to_owned(),
        truncated: false,
        unverified_tools: tools.iter().map(|tool| (*tool).to_owned()).collect(),
        at: Some(5_000),
    };
    BotTranscriptEntry::RoutineReport { id: id.to_owned(), report }
}

/// main: BotActiveRoutinesLine renders active routines and invokes per-run Stop
#[test]
fn the_chat_lists_the_routines_that_run_and_stops_one() {
    let mut snapshot = BotLiveSnapshot::empty("bot-1");
    assert!(!has_role_name(&mount(snapshot.clone()), "status", "Running routines"));

    snapshot.active_routines = vec![running("r-1", "Morning brief"), running("r-2", "Inbox triage")];
    let mut h = mount(snapshot);
    assert!(has_role_name(&h, "status", "Running routines"));
    let text = all_text(&h);
    assert!(text.contains("Morning brief") && text.contains("Inbox triage"), "{text}");

    assert!(click_role(&mut h, "button", "Stop Morning brief"));
    let card = BotCard::RunningRoutine { routine_id: "r-1".to_owned() };
    let sent =
        BotChatEffect::AnswerCard { bot_id: "bot-1".to_owned(), card: card.clone(), decision: "stop".to_owned() };
    assert_eq!(h.state().effects, [sent]);
    assert!(all_text(&h).contains("Stopping…"));
    assert!(states(&h, "button", "Stop Morning brief").iter().any(|state| state == "disabled"));

    // The other one can still be stopped, and this one again when the first try failed.
    assert!(click_role(&mut h, "button", "Stop Inbox triage"));
    h.update(|s, _| s.pane.on_card_result(&card, Err("Aiden couldn’t stop that routine.".to_owned())));
    h.settle();
    assert!(click_role(&mut h, "button", "Stop Morning brief"));
    assert_eq!(h.state().effects.len(), 3);

    // It ended, and a later run of it has its own Stop.
    h.update(|s, _| {
        s.pane.on_card_result(&card, Ok("stopped".to_owned()));
        let snapshot = s.pane.snapshot.clone().unwrap();
        let mut event = BotLiveEvent {
            bot_id: "bot-1".to_owned(),
            epoch: snapshot.epoch.clone(),
            seq: snapshot.seq + 1,
            kind: BotLiveEventKind::ActiveRoutines(Vec::new()),
        };
        let ended = apply_bot_live_event(&snapshot, &event).unwrap();
        assert!(ended.active_routines.is_empty());
        event.seq += 1;
        event.kind = BotLiveEventKind::ActiveRoutines(vec![running("r-1", "Morning brief")]);
        s.pane.snapshot = apply_bot_live_event(&ended, &event);
    });
    h.settle();
    assert!(!states(&h, "button", "Stop Morning brief").iter().any(|state| state == "disabled"));
}

/// rust-only: the `routine_report` card of `bot-transcript-entries.tsx`, which main has no test for
#[test]
fn a_report_is_a_card_that_names_the_routine_and_the_tools_that_failed() {
    let mut snapshot = BotLiveSnapshot::empty("bot-1");
    snapshot.entries = vec![report("n1", "3 new alerts.", &["slack_post", "gmail_send"])];
    let mut h = mount(snapshot.clone());
    assert!(has_role_name(&h, "group", "Routine report: Morning brief"));
    let text = all_text(&h);
    for line in ["3 new alerts.", "Unverified claim: slack_post, gmail_send failed during this run."] {
        assert!(text.contains(line), "{line}: {text}");
    }
    assert!(click_role(&mut h, "button", "Routines"));
    let opened = BotChatEffect::OpenBotPanel { tab: "routines".to_owned(), bot_id: "bot-1".to_owned(), path: None };
    assert_eq!(h.state().effects, [opened]);

    snapshot.entries = vec![report("n1", "All quiet.", &[])];
    assert!(!all_text(&mount(snapshot)).contains("Unverified claim"));
}

/// main: routine_report entries map to routine_report rows with routine metadata
#[test]
fn a_report_makes_one_row_with_all_it_says() {
    let entry: BotTranscriptEntry = serde_json::from_value(json!({
        "id": "r1", "type": "routine_report", "routineId": "routine-1", "routineName": "Morning brief",
        "runId": "run-1", "text": "3 new alerts.", "truncated": true, "unverifiedTools": ["slack_post"], "at": 1_000,
    }))
    .unwrap();
    let options =
        BotTranscriptRowOptions { running: false, level: BotChatActivityLevel::Summary, ..Default::default() };
    let rows = bot_transcript_rows(&[entry], None, &options);
    let report = BotRoutineReportEntry {
        routine_id: "routine-1".to_owned(),
        routine_name: "Morning brief".to_owned(),
        run_id: "run-1".to_owned(),
        text: "3 new alerts.".to_owned(),
        truncated: true,
        unverified_tools: vec!["slack_post".to_owned()],
        at: Some(1_000),
    };
    assert_eq!(rows, [BotTranscriptRow::RoutineReport { id: "r1".to_owned(), report }]);
    assert_eq!(rows[0].kind_name(), "routine_report");
}

/// rust-only: main loses Retry and the failed face when a routine reports after a failed turn
#[test]
fn a_report_is_a_reply_and_leaves_the_failed_turn_before_it_to_be_retried() {
    let failed = BotTranscriptEntry::FailedTurn {
        id: "f1".to_owned(),
        retry_text: Some("Try the plan".to_owned()),
        error_message: None,
        at: Some(4_000),
    };
    let mut snapshot = BotLiveSnapshot::empty("bot-1");
    snapshot.entries = vec![failed, report("n1", "All quiet.", &[])];
    let h = mount(snapshot);
    assert_eq!(h.state().pane.bot_last_reply_at(), Some(5_000));
    assert_eq!(h.state().pane.last_turn_end(), Some("failed"));
    assert!(has_role_name(&h, "button", "Retry"), "{}", all_text(&h));
}

/// rust-only: a paired computer sends a report as a message, which this app shows as the card again
#[test]
fn a_report_from_a_paired_computer_is_the_card_again() {
    let of = |text: &str| {
        let sent = RemoteBotSessionEntry::Message {
            id: "n1".to_owned(),
            role: "assistant".to_owned(),
            text: text.to_owned(),
            label: Some("Morning brief".to_owned()),
            interrupted: false,
            created_at: Some("1970-01-01T00:00:05.000Z".to_owned()),
        };
        match remote_bot_transcript_entry(&sent) {
            Some(BotTranscriptEntry::RoutineReport { report, .. }) => report,
            other => panic!("{other:?}"),
        }
    };
    let claimed =
        of("Morning brief: 3 new alerts.\n\nUnverified claim: slack_post, gmail_send failed during this run.");
    assert_eq!(claimed.routine_name, "Morning brief");
    assert_eq!(claimed.text, "3 new alerts.");
    assert_eq!(claimed.unverified_tools, ["slack_post", "gmail_send"]);
    assert_eq!(claimed.at, Some(5_000));
    let plain = of("Morning brief: All quiet.\n\nNothing failed.");
    assert_eq!((plain.text.as_str(), plain.unverified_tools.len()), ("All quiet.\n\nNothing failed.", 0));
}

struct Panel {
    routines: Vec<BotScheduledRoutine>,
    running: HashMap<String, bool>,
    stopped: Vec<String>,
}

fn panel(s: &Panel, _: &mut Cx<Panel>) -> El {
    let (p, t, _) = kit();
    let act = Rc::new(|s: &mut Panel, action: BotRoutinesAction| {
        if let BotRoutinesAction::Stop(id) = action {
            s.running.insert(id.clone(), true);
            s.stopped.push(id);
        }
    });
    let toggling = HashMap::new();
    let props = BotRoutinesProps {
        bot_name: "Ada",
        routines: BotOverviewRoutines::Ready { routines: &s.routines, wake_ups: &[], toggling: &toggling },
        fixing: &HashSet::new(),
        running: &s.running,
        now: 0,
        to_local: &|ms| ms,
    };
    let handlers =
        BotRoutinesHandlers { on_action: act, on_model: Rc::new(|_, _| {}), on_cancel_wake_up: Rc::new(|_, _| {}) };
    bot_routines_view(&props, &handlers, &p, &t)
}

/// main: active routines show Running status and a per-run Stop button calling bots:routines:stop
#[test]
fn the_panel_says_running_and_stops_only_what_runs() {
    let routine = |id: &str, name: &str| BotScheduledRoutine {
        id: id.to_owned(),
        bot_id: "bot-1".to_owned(),
        name: name.to_owned(),
        prompt: "Check the inbox.".to_owned(),
        schedule: Some(BotRoutineSchedule::Daily { time: "09:00".to_owned() }),
        timezone: "UTC".to_owned(),
        label: "Every day at 9:00 AM".to_owned(),
        enabled: true,
        updated_at: 10,
        order: 0,
        pending_fire_count: 1,
        overdue_since: None,
        approved_read_actions: Vec::new(),
        last_result: None,
        last_error: None,
    };
    let state = Panel {
        routines: vec![routine("task-running", "Morning brief"), routine("task-idle", "Evening wrap")],
        running: HashMap::from([("task-running".to_owned(), false)]),
        stopped: Vec::new(),
    };
    let mut h = mount_with(state, panel);
    let text = all_text(&h);
    assert_eq!(text.matches("Running").count(), 1, "{text}");
    assert_eq!(text.matches("Finishing an earlier run").count(), 1, "the one that runs says so: {text}");
    assert!(!has_role_name(&h, "button", "Stop Evening wrap"));
    assert!(click_role(&mut h, "button", "Stop Morning brief"));
    assert_eq!(h.state().stopped, ["task-running"]);
    assert!(all_text(&h).contains("Stopping…"));
    assert!(states(&h, "button", "Stop Morning brief").iter().any(|state| state == "disabled"));
}
