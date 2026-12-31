//! port-of: renderer/main/bots/bot-panel.test.tsx
//!
//! The panel's Activity overview on its own; the running app is in the desktop's `bot_side_panel`.

use std::collections::HashMap;
use std::rc::Rc;

use aiden_bot_computers::shared::{BotComputerRunState, BotComputerStatus};
use aiden_feature_bots_pages::activity_log::{BotActivityReply, bot_activity_log};
use aiden_feature_bots_pages::activity_steps::{
    BotRecapStep, BotRecapStepStatus, BotToolPhase, BotToolResultStatus, BotTranscriptToolCall,
};
use aiden_feature_bots_pages::panel_overview::{
    BotOverviewAction, BotOverviewActivity, BotOverviewProps, BotOverviewRoutines, INITIAL_REPLIES, bot_memory_value,
    bot_open_work_value, bot_panel_overview, first_instruction_line,
};
use aiden_feature_bots_pages::routines::BotScheduledRoutine;
use aiden_feature_bots_pages::turns::BotTranscriptEntry;
use aiden_feature_bots_pages::wake_ups::BotWakeUpRoutine;
use aiden_rune_test::Harness;
use rune::{Cx, El, el};

use super::{all_text, has_role_name, kit, mount_with, role_names, states};

const DAY: i64 = 86_400_000;
const NOW: i64 = 20_000 * DAY + DAY / 2;

#[derive(Default)]
struct Panel {
    failed: bool,
    routines: Vec<BotScheduledRoutine>,
    wake_ups: Vec<BotWakeUpRoutine>,
    suggested_hidden: bool,
    replies: Vec<BotActivityReply>,
    unread: bool,
    show_all: bool,
    toggling: HashMap<String, bool>,
    computer: Option<BotComputerStatus>,
    /// The time in seconds, for a person who allows motion.
    clock: Option<f64>,
    asked: Vec<BotOverviewAction>,
}

/// Keeps what was asked, and hides what the app hides at once.
fn act(panel: &mut Panel, action: BotOverviewAction) {
    match &action {
        BotOverviewAction::HideSuggested => panel.suggested_hidden = true,
        BotOverviewAction::CancelWakeUp(id) => panel.wake_ups.retain(|wake_up| wake_up.id != *id),
        BotOverviewAction::RetryRoutines => panel.failed = false,
        BotOverviewAction::RetryActivity => panel.unread = false,
        BotOverviewAction::ShowAllActivity(all) => panel.show_all = *all,
        _ => {}
    }
    panel.asked.push(action);
}

fn view(panel: &Panel, _: &mut Cx<Panel>) -> El {
    let (p, t, _) = kit();
    let routines = if panel.failed {
        BotOverviewRoutines::Failed
    } else {
        BotOverviewRoutines::Ready { routines: &panel.routines, wake_ups: &panel.wake_ups, toggling: &panel.toggling }
    };
    let props = BotOverviewProps {
        bot_id: "bot-1",
        bot_name: "Planner",
        routines,
        suggested_hidden: panel.suggested_hidden,
        computer: panel.computer.as_ref(),
        avatar: el(),
        browser_shown: false,
        memory: Some(bot_memory_value(true, 2)),
        open_work: Some(bot_open_work_value(3)),
        instructions: first_instruction_line("\n  Plan trips.\nThen book them."),
        activity: if panel.unread { BotOverviewActivity::Failed } else { BotOverviewActivity::Ready(&panel.replies) },
        show_all_activity: panel.show_all,
        now: NOW,
        to_local: &|at| at,
        reduced_motion: panel.clock.is_none(),
        clock: panel.clock.unwrap_or_default(),
    };
    bot_panel_overview(props, Rc::new(act), &p, &t)
}

fn routine(id: &str, name: &str) -> BotScheduledRoutine {
    BotScheduledRoutine {
        id: id.to_owned(),
        bot_id: "bot-1".to_owned(),
        name: name.to_owned(),
        prompt: "Plan this week's meals.".to_owned(),
        schedule: None,
        timezone: "UTC".to_owned(),
        label: "Every Sunday at 8:41 AM".to_owned(),
        enabled: true,
        updated_at: 10,
        order: 0,
        pending_fire_count: 0,
        overdue_since: None,
        approved_read_actions: Vec::new(),
        last_result: None,
        last_error: None,
    }
}

fn wake_up(id: &str, prompt: &str, pending_fire_count: usize) -> BotWakeUpRoutine {
    BotWakeUpRoutine {
        id: id.to_owned(),
        bot_id: "bot-1".to_owned(),
        name: "Wake-up".to_owned(),
        prompt: prompt.to_owned(),
        enabled: false,
        next_run_at: Some(NOW + 3_600_000),
        pending_fire_count,
        last_result: None,
        last_error: None,
        updated_at: 1,
        order: 0,
    }
}

fn press(h: &mut Harness<Panel>, key: &str) {
    h.focus(key);
    h.click(key);
    h.settle();
}

/// ts: Activity offers Suggested Create a routine when empty and Hide dismisses it while keeping focus in panel
#[test]
fn activity_offers_suggested_create_a_routine_when_empty_and_hide_dismisses_it_while_keeping_focus_in_panel() {
    let mut h = mount_with(Panel::default(), view);
    assert!(has_role_name(&h, "button", "Create a routine"));
    press(&mut h, "bot-overview-create-routine");
    press(&mut h, "bot-overview-hide-suggested");
    assert_eq!(h.state().asked, [BotOverviewAction::CreateSuggested, BotOverviewAction::HideSuggested]);
    assert!(!has_role_name(&h, "button", "Create a routine"));
    assert_eq!(h.focused().as_deref(), Some("bot-overview-memory"));
}

/// rust-only: v0.74's `bot-panel.test.tsx:1266`:
/// ts: Activity shows an error when routines fail to load and recovers on Try again
#[test]
fn activity_shows_an_error_when_routines_fail_to_load_and_recovers_on_try_again() {
    let panel = Panel { failed: true, routines: vec![routine("task-1", "Weekly meal prep")], ..Panel::default() };
    let mut h = mount_with(panel, view);
    assert!(all_text(&h).contains("Couldn’t load routines."));
    assert!(h.by_label("Every Sunday at 8:41 AM").is_none() && !all_text(&h).contains("Every Sunday"));
    press(&mut h, "bot-overview-routines-retry");
    assert_eq!(h.state().asked, [BotOverviewAction::RetryRoutines]);
    assert!(all_text(&h).contains("Every Sunday at 8:41 AM"));
    assert_eq!(h.focused().as_deref(), Some("bot-overview-memory"));
}

/// rust-only: v0.74's `bot-panel.test.tsx:1322`:
/// ts: Activity hides Cancel on mid-fire wake-ups and returns focus to Add routine when cancelling
#[test]
fn activity_hides_cancel_on_mid_fire_wake_ups_and_returns_focus_to_add_routine_when_cancelling() {
    let wake_ups = vec![wake_up("wake-off", "Turned off early.", 0), wake_up("wake-firing", "Firing now.", 1)];
    let mut h = mount_with(Panel { wake_ups, ..Panel::default() }, view);
    assert!(all_text(&h).contains("Firing now."));
    assert!(h.by_key("bot-overview-wake-up-cancel-wake-firing").is_none());
    press(&mut h, "bot-overview-wake-up-cancel-wake-off");
    assert_eq!(h.state().asked, [BotOverviewAction::CancelWakeUp("wake-off".to_owned())]);
    assert!(!all_text(&h).contains("Turned off early."));
    assert_eq!(h.focused().as_deref(), Some("bot-overview-add-routine"));
}

/// rust-only: v0.74's `bot-panel.test.tsx:1511`:
/// ts: Activity falls back focus inside the panel when cancelling the last wake-up unmounts Add routine
#[test]
fn activity_falls_back_focus_inside_the_panel_when_cancelling_the_last_wake_up_unmounts_add_routine() {
    let wake_ups = vec![wake_up("wake-only", "Check flight status.", 0)];
    let mut h = mount_with(Panel { wake_ups, ..Panel::default() }, view);
    press(&mut h, "bot-overview-wake-up-cancel-wake-only");
    assert!(has_role_name(&h, "button", "Create a routine"));
    assert!(!has_role_name(&h, "button", "Add routine"));
    assert_eq!(h.focused().as_deref(), Some("bot-overview-memory"));
}

/// rust-only: a routine that is late or still finishing says so under its name (`BotRoutineRowSummary`),
/// and its name, switch, "All" and "Add routine" each ask for their own thing.
#[test]
fn a_routines_row_says_what_it_waits_for_and_opens_or_switches_it() {
    let late = BotScheduledRoutine { overdue_since: Some(NOW - DAY), ..routine("late", "Water the plants") };
    let busy = BotScheduledRoutine { pending_fire_count: 1, enabled: false, ..routine("busy", "Meal prep") };
    let mut h = mount_with(Panel { routines: vec![late, busy], ..Panel::default() }, view);
    let said = all_text(&h);
    assert!(said.contains("Overdue since ") && said.contains("Finishing an earlier run"), "{said}");
    assert!(states(&h, "switch", "Enable Water the plants").contains(&"checked".to_owned()));
    assert!(!states(&h, "switch", "Enable Meal prep").contains(&"checked".to_owned()));
    for key in ["routine-open-late", "routine-switch-busy", "all-routines", "add-routine"] {
        press(&mut h, &format!("bot-overview-{key}"));
    }
    assert_eq!(
        h.state().asked,
        [
            BotOverviewAction::EditRoutine("late".to_owned()),
            BotOverviewAction::ToggleRoutine { id: "busy".to_owned(), enabled: true },
            BotOverviewAction::OpenRoutines,
            BotOverviewAction::AddRoutine,
        ]
    );
}

/// rust-only: main lists routines and wake-ups together, by when each was made
/// (`scheduled-bot-routines.ts:1187`, `bot-panel-overview.tsx:287-289`).
#[test]
fn wake_ups_stand_among_the_routines_in_the_order_they_were_made() {
    let routines = vec![
        BotScheduledRoutine { order: 0, ..routine("first", "Morning plan") },
        BotScheduledRoutine { order: 2, ..routine("third", "Weekly review") },
    ];
    let wake_ups = vec![BotWakeUpRoutine { order: 1, ..wake_up("second", "Check the oven.", 0) }];
    let h = mount_with(Panel { routines, wake_ups, ..Panel::default() }, view);
    let said = all_text(&h);
    let at = |words: &str| said.find(words).unwrap_or_else(|| panic!("{words}: {said}"));
    assert!(at("Morning plan") < at("Check the oven.") && at("Check the oven.") < at("Weekly review"), "{said}");
}

/// rust-only: v0.74's `BotRoutineEnableSwitch` (`bot-routines.tsx:87-121`): the switch shows the choice at
/// once, and neither it nor the row can be pressed until it is saved.
#[test]
fn a_switch_being_saved_shows_the_choice_and_takes_no_other() {
    let mut h = mount_with(Panel { routines: vec![routine("task-1", "Meal prep")], ..Panel::default() }, view);
    assert!(states(&h, "switch", "Enable Meal prep").contains(&"checked".to_owned()));
    h.update(|panel, _| panel.toggling = HashMap::from([("task-1".to_owned(), false)]));
    h.settle();
    let state = states(&h, "switch", "Enable Meal prep");
    assert!(!state.contains(&"checked".to_owned()) && state.contains(&"disabled".to_owned()), "{state:?}");
    for key in ["bot-overview-routine-switch-task-1", "bot-overview-routine-open-task-1"] {
        h.click(key);
    }
    assert!(h.state().asked.is_empty());
}

/// rust-only: the mark on a computer that is starting moves (`ActivityMark`), unless motion is reduced.
#[test]
fn a_starting_computers_mark_moves_with_the_clock() {
    let computer: BotComputerStatus = serde_json::from_value(serde_json::json!({
        "botId": "bot-1", "vmName": "vm-1", "computerId": "bot-1", "computerName": "Planner’s computer",
        "shared": false, "state": "starting", "baseBuild": "1", "outdated": false, "controller": "bot",
    }))
    .expect("a computer");
    assert_eq!(computer.state, BotComputerRunState::Starting);
    let mark = |h: &Harness<Panel>| -> Vec<[f32; 4]> {
        let inside = |path: &str| path.contains("aiden-mark-");
        h.elements().iter().filter(|e| inside(&e.path)).map(|e| e.rect).collect()
    };
    let mut h = mount_with(Panel { computer: Some(computer), clock: Some(0.0), ..Panel::default() }, view);
    let before = mark(&h);
    assert!(!before.is_empty());
    h.update(|panel, _| panel.clock = Some(0.3));
    h.settle();
    assert_ne!(mark(&h), before);
    h.update(|panel, _| panel.clock = None);
    h.settle();
    let still = mark(&h);
    assert_eq!(still, before, "reduced motion holds its first pose");
}

/// rust-only: v0.74's `.agent-thinking-shimmer` (`styles.css:1631-1656`) crosses a step that still runs,
/// whole lines of it, and never under reduced motion.
#[test]
fn a_running_step_shimmers_across_its_words() {
    let step = |id: &str, status| BotRecapStep {
        id: id.to_owned(),
        kind: BotToolPhase::Reading,
        label: "Read 1 file".to_owned(),
        detail: Some("lists/of/the/week/ ".repeat(40)),
        app: None,
        status,
        count: None,
    };
    let steps = vec![step("done", BotRecapStepStatus::Ok), step("now", BotRecapStepStatus::Running)];
    let reply = BotActivityReply { id: "r1".into(), title: "Plan".into(), routine: false, at: Some(NOW), steps };
    let mut h = mount_with(Panel { replies: vec![reply], clock: Some(0.0), ..Panel::default() }, view);
    let rect = |h: &Harness<Panel>, key: &str| h.by_key(key).expect("the step").info.rect;
    let (row, veil) = (rect(&h, "bot-step-now"), rect(&h, "bot-step-now-shimmer"));
    assert!(row[3] > 40.0 && row[2] <= 800.0, "it still wraps: {row:?}");
    assert!((row[3] - 4.0 - veil[3]).abs() < 1.0 && veil[2] <= row[2], "{veil:?} over {row:?}");
    assert!(h.by_key("bot-step-done-shimmer").is_none());
    h.update(|panel, _| panel.clock = None);
    h.settle();
    assert!(h.by_key("bot-step-now-shimmer").is_none());
}

/// rust-only: the workspace rows (`bot-panel-overview.tsx`) carry their values and open their views.
#[test]
fn the_workspace_rows_say_what_is_there_and_open_it() {
    let mut h = mount_with(Panel::default(), view);
    let said = all_text(&h);
    for value in ["2 things", "Plan trips.", "Routines & watches"] {
        assert!(said.contains(value), "{value}: {said}");
    }
    assert!(!said.contains("Then book them."), "only the first line");
    for key in ["memory", "open-work", "routines-row", "instructions"] {
        press(&mut h, &format!("bot-overview-{key}"));
    }
    let open = [
        BotOverviewAction::OpenMemory,
        BotOverviewAction::OpenOpenWork,
        BotOverviewAction::OpenRoutines,
        BotOverviewAction::OpenInstructions,
    ];
    assert_eq!(h.state().asked, open);
    assert_eq!((bot_memory_value(false, 0).as_str(), bot_open_work_value(0).as_str()), ("Couldn’t be read", "None"));
}

/// rust-only: the first five replies show, and the rest on request (`INITIAL_REPLIES`,
/// `bot-panel-activity.tsx`).
#[test]
fn the_log_shows_five_replies_and_the_rest_on_request() {
    let reply = |at: usize| BotActivityReply {
        id: format!("r{at}"),
        title: format!("Request {at}"),
        routine: at == 0,
        at: Some(NOW),
        steps: vec![BotRecapStep {
            id: format!("s{at}"),
            kind: BotToolPhase::Reading,
            label: "Read 1 file".to_owned(),
            detail: Some("pantry.md".to_owned()),
            app: None,
            status: BotRecapStepStatus::Ok,
            count: None,
        }],
    };
    let mut h = mount_with(Panel { replies: (0..8).map(reply).collect(), ..Panel::default() }, view);
    let shown = |h: &Harness<Panel>| role_names(h, "region").iter().filter(|name| name.contains(" · Request ")).count();
    assert_eq!(shown(&h), INITIAL_REPLIES);
    assert!(all_text(&h).contains("Request 0 (routine)"));
    let step = |h: &Harness<Panel>, id: &str| h.by_key(&format!("bot-step-{id}")).expect("the step").info.rect;
    let one_line = step(&h, "s0")[3];
    assert!(has_role_name(&h, "button", "Show 3 more"));
    press(&mut h, "bot-activity-show-more");
    assert_eq!(shown(&h), 8);
    assert!(has_role_name(&h, "button", "Show less"));
    // A long line wraps in its card (`break-words`) instead of running out of it.
    super::edit(&mut h, |panel| panel.replies[0].steps[0].detail = Some("lists/of/the/week/ ".repeat(40)));
    h.settle();
    let wrapped = step(&h, "s0");
    assert!(wrapped[3] > one_line * 2.0 && wrapped[2] <= 800.0, "{wrapped:?} from {one_line}");
}

fn tool(id: &str, label: &str, detail: Option<&str>, kind: BotToolPhase) -> BotTranscriptToolCall {
    BotTranscriptToolCall {
        id: id.to_owned(),
        name: "tool".to_owned(),
        kind,
        label: label.to_owned(),
        detail: detail.map(str::to_owned),
        app: None,
    }
}

fn assistant(id: &str, text: &str, tool_calls: Vec<BotTranscriptToolCall>, at: i64) -> BotTranscriptEntry {
    let stop_reason = Some(if tool_calls.is_empty() { "stop" } else { "toolUse" }.to_owned());
    BotTranscriptEntry::Assistant { id: id.to_owned(), text: text.to_owned(), tool_calls, stop_reason, at: Some(at) }
}

fn answered(call: &str, status: BotToolResultStatus) -> BotTranscriptEntry {
    BotTranscriptEntry::ToolResult {
        id: format!("{call}:result"),
        tool_call_id: call.to_owned(),
        tool_name: "tool".to_owned(),
        is_error: status != BotToolResultStatus::Ok,
        status,
        at: None,
    }
}

/// ts: Activity lists every step newest reply first, names a routine run, and tells failed from blocked
#[test]
fn activity_lists_every_step_newest_reply_first_names_a_routine_run_and_tells_failed_from_blocked() {
    let entries = [
        BotTranscriptEntry::Routine {
            id: "r1".to_owned(),
            label: "Sunday plan".to_owned(),
            text: "Plan next week".to_owned(),
            at: Some(NOW - DAY),
        },
        assistant("a1", "", vec![tool("c1", "Read 1 file", Some("pantry.md"), BotToolPhase::Reading)], NOW - DAY),
        answered("c1", BotToolResultStatus::Ok),
        assistant("a2", "Planned.", Vec::new(), NOW - DAY),
        BotTranscriptEntry::User {
            id: "u1".to_owned(),
            text: "Plan dinners for this week".to_owned(),
            image_count: 0,
            at: Some(NOW),
        },
        assistant(
            "a3",
            "",
            vec![
                tool("c2", "Searched the web", Some("dairy-free dinners"), BotToolPhase::Searching),
                tool("c3", "Ran a command", None, BotToolPhase::Command),
                tool("c4", "Edited 1 file", Some("meal-plan.md"), BotToolPhase::Editing),
            ],
            NOW,
        ),
        answered("c2", BotToolResultStatus::Ok),
        answered("c3", BotToolResultStatus::Failed),
        answered("c4", BotToolResultStatus::Blocked),
        assistant("a4", "Here's your week.", Vec::new(), NOW),
    ];
    let h = mount_with(Panel { replies: bot_activity_log(&entries, false), ..Panel::default() }, view);
    let headings: Vec<String> = role_names(&h, "region").into_iter().filter(|name| name.contains(" · ")).collect();
    assert_eq!(headings.len(), 2, "{headings:?}");
    assert!(headings[0].starts_with("Today, ") && headings[0].ends_with(" · Plan dinners for this week"));
    assert!(headings[1].starts_with("Yesterday, ") && headings[1].ends_with(" · Sunday plan (routine)"));
    let said = all_text(&h);
    let mut from = 0;
    for step in ["dairy-free dinners", "Couldn’t run a command", "Blocked: edit a file", "meal-plan.md", "pantry.md"]
    {
        from += said[from..].find(step).unwrap_or_else(|| panic!("{step} in its place: {said}"));
    }
}

/// ts: Activity says when the conversation couldn't be read, and Try again reads it
#[test]
fn activity_says_when_the_conversation_couldnt_be_read_and_try_again_reads_it() {
    let mut h = mount_with(Panel { unread: true, ..Panel::default() }, view);
    assert!(all_text(&h).contains("Aiden couldn’t load Planner’s activity."));
    assert!(!all_text(&h).contains("No activity yet"), "a failure is not an empty log");
    press(&mut h, "bot-activity-retry");
    assert_eq!(h.state().asked, [BotOverviewAction::RetryActivity]);
    assert!(all_text(&h).contains("No activity yet"));
}
