//! port-of: renderer/main/bots/bot-routines.test.tsx

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use aiden_feature_bots_pages::ActionCallback;
use aiden_feature_bots_pages::panel_fields::{PanelLook, PanelSelect};
use aiden_feature_bots_pages::panel_overview::BotOverviewRoutines;
use aiden_feature_bots_pages::routines::{
    BotRoutineSchedule, BotRoutinesAction, BotRoutinesHandlers, BotRoutinesProps, BotScheduledRoutine,
    DAILY_CHECKIN_NAME, RoutineEditorDraft, RoutineEditorEdits, RoutineEditorProps, bot_routine_editor_dialog,
    bot_routines_view,
};
use aiden_feature_bots_pages::wake_ups::BotWakeUpRoutine;
use rune::{Cx, El, col};

use super::{all_text, has_role_name, kit, mount_with, states};

fn sample_routine(id: &str, name: &str, schedule: BotRoutineSchedule, label: &str) -> BotScheduledRoutine {
    BotScheduledRoutine {
        id: id.to_owned(),
        bot_id: "bot-1".to_owned(),
        name: name.to_owned(),
        prompt: "Plan this week's meals.".to_owned(),
        schedule: Some(schedule),
        timezone: "UTC".to_owned(),
        label: label.to_owned(),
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

struct State {
    routines: Option<Vec<BotScheduledRoutine>>,
    wake_ups: Vec<BotWakeUpRoutine>,
    editor: Option<RoutineEditorDraft>,
    edits: RoutineEditorEdits,
    select: PanelSelect,
    created: Vec<(String, String, BotRoutineSchedule)>,
    updated: Vec<(String, i64, Option<bool>, Option<String>)>,
    deleted: Vec<(String, i64)>,
    reject_create_reason: Option<String>,
    reject_toggle: bool,
    retry_routines: Option<Vec<BotScheduledRoutine>>,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, m) = kit();
    let act: ActionCallback<State, BotRoutinesAction> =
        Rc::new(|st: &mut State, action: BotRoutinesAction| match action {
            BotRoutinesAction::OpenAdd => st.editor = Some(RoutineEditorDraft::blank("UTC", "2026-10-30")),
            BotRoutinesAction::OpenDailyCheckIn => {
                st.editor = Some(RoutineEditorDraft::daily_checkin("UTC", "2026-10-30"))
            }
            BotRoutinesAction::OpenEdit(id) => {
                if let Some(r) = st.routines.as_ref().and_then(|l| l.iter().find(|r| r.id == id)) {
                    st.editor = Some(RoutineEditorDraft::from_existing(r, "2026-10-30"));
                }
            }
            BotRoutinesAction::CancelEditor => st.editor = None,
            BotRoutinesAction::Save => {
                let Some(ed) = st.editor.clone() else { return };
                let sched = match ed.validate() {
                    Ok(sc) => sc,
                    Err(msg) => {
                        if let Some(cur) = st.editor.as_mut() {
                            cur.error = Some(msg.to_owned());
                        }
                        return;
                    }
                };
                if let Some(reason) = &st.reject_create_reason {
                    if let Some(cur) = st.editor.as_mut() {
                        cur.error = Some(reason.clone());
                    }
                    return;
                }
                let label = ed.preview_label().unwrap_or_default();
                if let Some(id) = ed.editing_id {
                    st.updated.push((id.clone(), ed.expected_updated_at.unwrap_or(0), None, Some(ed.name.clone())));
                    if let Some(list) = st.routines.as_mut()
                        && let Some(r) = list.iter_mut().find(|r| r.id == id)
                    {
                        r.name = ed.name;
                        r.prompt = ed.prompt;
                        r.schedule = Some(sched);
                        r.label = label;
                    }
                } else {
                    st.created.push((ed.name.clone(), ed.prompt.clone(), sched.clone()));
                    let next_id = format!("task-{}", st.routines.as_ref().map_or(1, |l| l.len() + 1));
                    let new_r = sample_routine(&next_id, &ed.name, sched, &label);
                    st.routines.get_or_insert_with(Vec::new).push(new_r);
                }
                st.editor = None;
            }
            BotRoutinesAction::Delete(id) => {
                let exp = st.editor.as_ref().and_then(|e| e.expected_updated_at).unwrap_or(0);
                st.deleted.push((id.clone(), exp));
                if let Some(list) = st.routines.as_mut() {
                    list.retain(|r| r.id != id);
                }
                st.editor = None;
            }
            BotRoutinesAction::ToggleEnabled { id, enabled } => {
                if st.reject_toggle {
                    // Roll back to saved state (stays unchanged).
                    return;
                }
                if let Some(list) = st.routines.as_mut()
                    && let Some(r) = list.iter_mut().find(|r| r.id == id)
                {
                    st.updated.push((id, r.updated_at, Some(enabled), None));
                    r.enabled = enabled;
                    r.updated_at += 1;
                }
            }
            BotRoutinesAction::Stop(_) | BotRoutinesAction::FixWithAiden(_) => {}
            BotRoutinesAction::RetryLoad => {
                if let Some(list) = st.retry_routines.take() {
                    st.routines = Some(list);
                }
            }
        });
    let list = list(s.routines.as_deref(), &s.wake_ups, &HashSet::new(), act.clone());
    let editor = s.editor.as_ref().map(|draft| {
        let props = RoutineEditorProps {
            bot_name: "Planner",
            draft,
            edits: (&s.edits, |st: &mut State| &mut st.edits),
            select: (&s.select, |st: &mut State| &mut st.select),
            busy: false,
            opener: None,
            viewport: (900.0, 900.0),
            on_action: act,
            on_change: Rc::new(|_, _| {}),
        };
        bot_routine_editor_dialog(&props, PanelLook { m: &m, p: &p, t: &t })
    });
    col().child(list).children(editor)
}

fn list<S: 'static>(
    routines: Option<&[BotScheduledRoutine]>,
    wake_ups: &[BotWakeUpRoutine],
    fixing: &HashSet<String>,
    on_action: ActionCallback<S, BotRoutinesAction>,
) -> El {
    let (p, t, _) = kit();
    let (running, toggling) = (HashMap::new(), HashMap::new());
    let routines = routines.map_or(BotOverviewRoutines::Failed, |routines| BotOverviewRoutines::Ready {
        routines,
        wake_ups,
        toggling: &toggling,
    });
    let props =
        BotRoutinesProps { bot_name: "Planner", routines, fixing, running: &running, now: 0, to_local: &|ms| ms };
    let handlers =
        BotRoutinesHandlers { on_action, on_model: Rc::new(|_, _| {}), on_cancel_wake_up: Rc::new(|_, _| {}) };
    bot_routines_view(&props, &handlers, &p, &t)
}

fn default_weekly() -> BotScheduledRoutine {
    sample_routine(
        "task-1",
        "Weekly meal prep",
        BotRoutineSchedule::Weekly { days: vec![0], time: "08:41".to_owned() },
        "Every Sunday at 8:41 AM",
    )
}

fn make_state(routines: Option<Vec<BotScheduledRoutine>>) -> State {
    State {
        routines,
        wake_ups: Vec::new(),
        editor: None,
        edits: RoutineEditorEdits::default(),
        select: PanelSelect::default(),
        created: Vec::new(),
        updated: Vec::new(),
        deleted: Vec::new(),
        reject_create_reason: None,
        reject_toggle: false,
        retry_routines: None,
    }
}

/// ts: routines show the label the host gives them
#[test]
fn routines_show_the_label_the_host_gives_them() {
    let h = mount_with(make_state(Some(vec![default_weekly()])), view);
    let txt = all_text(&h);
    assert!(txt.contains("Weekly meal prep"));
    assert!(txt.contains("Every Sunday at 8:41 AM"));
}

/// ts: routines show pending recovery and overdue fires
#[test]
fn routines_show_pending_recovery_and_overdue_fires() {
    let mut r1 = default_weekly();
    r1.pending_fire_count = 1;
    let mut r2 = sample_routine(
        "task-2",
        "Morning brief",
        BotRoutineSchedule::Daily { time: "09:00".to_owned() },
        "Every day at 9:00 AM",
    );
    r2.overdue_since = Some(1_000);
    let h = mount_with(make_state(Some(vec![r1, r2])), view);
    let txt = all_text(&h);
    assert!(txt.contains("Finishing an earlier run"));
    assert!(txt.contains("Overdue since"));
}

/// ts: Add routine builds a weekly schedule from the picked days and time
#[test]
fn add_routine_builds_a_weekly_schedule_from_the_picked_days_and_time() {
    let mut h = mount_with(make_state(Some(vec![])), view);
    h.click("bot-routines-add");
    h.settle();
    h.update(|s, _| {
        let ed = s.editor.as_mut().unwrap();
        ed.name = "Weekly meal prep".to_owned();
        ed.kind = "weekly".to_owned();
        ed.toggle_day(1); // off Monday
        ed.toggle_day(0); // on Sunday
        ed.time = "08:41".to_owned();
        ed.prompt = "Plan this week's meals.".to_owned();
    });
    h.settle();
    assert!(all_text(&h).contains("Every Sunday at 8:41 AM"));
    h.click("re-save");
    h.settle();
    assert_eq!(h.state().created.len(), 1);
    assert_eq!(h.state().created[0].0, "Weekly meal prep");
    assert_eq!(h.state().created[0].2, BotRoutineSchedule::Weekly { days: vec![0], time: "08:41".to_owned() });
}

/// ts: a saved routine can be edited and deleted from its editor
#[test]
fn a_saved_routine_can_be_edited_and_deleted_from_its_editor() {
    let mut h = mount_with(make_state(Some(vec![default_weekly()])), view);
    h.click("routine-btn-task-1");
    h.settle();
    assert!(has_role_name(&h, "dialog", "Edit routine"));
    h.click("re-delete");
    h.settle();
    assert_eq!(h.state().deleted, vec![("task-1".to_owned(), 10)]);
}

/// ts: editing a routine starts from its saved name, schedule, and message, and saves the change
#[test]
fn editing_a_routine_starts_from_its_saved_name_schedule_and_message_and_saves_the_change() {
    let r2 = sample_routine(
        "task-2",
        "Morning brief",
        BotRoutineSchedule::Daily { time: "07:30".to_owned() },
        "Every day at 7:30 AM",
    );
    let mut h = mount_with(make_state(Some(vec![default_weekly(), r2])), view);
    h.click("bot-routines-add");
    h.settle();
    h.click("re-cancel");
    h.settle();

    h.click("routine-btn-task-1");
    h.settle();
    {
        let ed = h.state().editor.as_ref().unwrap();
        assert_eq!(ed.name, "Weekly meal prep");
        assert_eq!(ed.prompt, "Plan this week's meals.");
        assert_eq!(ed.kind, "weekly");
        assert_eq!(ed.days, vec![0]);
        assert_eq!(ed.time, "08:41");
    }
    h.update(|s, _| s.editor.as_mut().unwrap().name = "Sunday meal prep".to_owned());
    h.click("re-save");
    h.settle();
    assert_eq!(h.state().updated.len(), 1);
    assert_eq!(h.state().updated[0].3.as_deref(), Some("Sunday meal prep"));

    h.click("routine-btn-task-2");
    h.settle();
    assert_eq!(h.state().editor.as_ref().unwrap().name, "Morning brief");
    assert_eq!(h.state().editor.as_ref().unwrap().kind, "daily");
}

/// ts: an incomplete routine is not saved and says what is missing
#[test]
fn an_incomplete_routine_is_not_saved_and_says_what_is_missing() {
    let mut h = mount_with(make_state(Some(vec![])), view);
    h.click("bot-routines-add");
    h.settle();
    h.click("re-save");
    h.settle();
    assert!(all_text(&h).contains("Give the routine a name."));

    h.update(|s, _| s.editor.as_mut().unwrap().name = "Weekly".to_owned());
    h.click("re-save");
    h.settle();
    assert!(all_text(&h).contains("Tell the Bot what to do."));

    h.update(|s, _| {
        let ed = s.editor.as_mut().unwrap();
        ed.prompt = "Check in.".to_owned();
        ed.kind = "weekly".to_owned();
        ed.toggle_day(1);
    });
    h.click("re-save");
    h.settle();
    assert!(all_text(&h).contains("Choose at least one day."));

    h.update(|s, _| {
        let ed = s.editor.as_mut().unwrap();
        ed.toggle_day(2);
        ed.time.clear();
    });
    h.click("re-save");
    h.settle();
    assert!(all_text(&h).contains("Choose a time."));
    assert!(h.state().created.is_empty());
}

/// ts: a time the host refuses keeps the editor open with its reason
#[test]
fn a_time_the_host_refuses_keeps_the_editor_open_with_its_reason() {
    let mut st = make_state(Some(vec![]));
    st.reject_create_reason = Some("Pick a time in the future for this routine.".to_owned());
    let mut h = mount_with(st, view);
    h.click("bot-routines-add");
    h.settle();
    h.update(|s, _| {
        let ed = s.editor.as_mut().unwrap();
        ed.name = "Reminder".to_owned();
        ed.kind = "once".to_owned();
        ed.prompt = "Remind me.".to_owned();
    });
    h.click("re-save");
    h.settle();
    assert!(all_text(&h).contains("Pick a time in the future for this routine."));
    assert!(has_role_name(&h, "dialog", "Add routine"));
}

/// ts: with no routines, Try a daily check-in opens a prefilled editor and creates nothing until Save
#[test]
fn with_no_routines_try_a_daily_check_in_opens_a_prefilled_editor_and_creates_nothing_until_save() {
    let mut h = mount_with(make_state(Some(vec![])), view);
    assert!(all_text(&h).contains("Try a daily check-in"));
    h.click("bot-routines-try-checkin");
    h.settle();
    assert!(has_role_name(&h, "dialog", "Add routine"));
    assert_eq!(h.state().editor.as_ref().unwrap().name, DAILY_CHECKIN_NAME);
    assert!(
        h.state().editor.as_ref().unwrap().prompt.starts_with("Check in briefly. Using what you remember about me")
    );
    assert_eq!(h.state().editor.as_ref().unwrap().time, "09:00");
    assert!(h.state().created.is_empty());

    h.click("re-cancel");
    h.settle();
    assert!(h.state().created.is_empty());

    h.click("bot-routines-try-checkin");
    h.settle();
    h.click("re-save");
    h.settle();
    assert_eq!(h.state().created.len(), 1);
    assert_eq!(h.state().created[0].0, "Daily check-in");
    assert_eq!(h.state().created[0].2, BotRoutineSchedule::Daily { time: "09:00".to_owned() });
}

/// ts: the daily check-in suggestion is offered only while a Bot has no routines
#[test]
fn the_daily_check_in_suggestion_is_offered_only_while_a_bot_has_no_routines() {
    let h = mount_with(make_state(Some(vec![default_weekly()])), view);
    assert!(!all_text(&h).contains("Try a daily check-in"));
}

/// ts: routines that fail to load say so instead of claiming there are none
#[test]
fn routines_that_fail_to_load_say_so_instead_of_claiming_there_are_none() {
    let mut st = make_state(None);
    st.retry_routines = Some(vec![default_weekly()]);
    let mut h = mount_with(st, view);
    let txt = all_text(&h);
    assert!(txt.contains("Aiden couldn’t load Planner’s routines."));
    assert!(!txt.contains("No routines yet"));

    h.click("bot-routines-retry");
    h.settle();
    assert!(all_text(&h).contains("Every Sunday at 8:41 AM"));
}

/// ts: a saved or deleted routine changes the list at once, without waiting for it to be read again
#[test]
fn a_saved_or_deleted_routine_changes_the_list_at_once_without_waiting_for_it_to_be_read_again() {
    let mut h = mount_with(make_state(Some(vec![default_weekly()])), view);
    h.click("bot-routines-add");
    h.settle();
    h.update(|s, _| {
        let ed = s.editor.as_mut().unwrap();
        ed.name = "Morning brief".to_owned();
        ed.prompt = "Brief me.".to_owned();
        ed.kind = "daily".to_owned();
    });
    h.click("re-save");
    h.settle();
    assert!(has_role_name(&h, "button", "Morning brief"));
    assert!(has_role_name(&h, "button", "Weekly meal prep"));

    h.click("routine-btn-task-1");
    h.settle();
    h.click("re-delete");
    h.settle();
    assert!(!has_role_name(&h, "button", "Weekly meal prep"));
    assert!(has_role_name(&h, "button", "Morning brief"));
}

/// ts: toggling a routine's inline switch updates enabled optimistically
#[test]
fn toggling_a_routines_inline_switch_updates_enabled_optimistically() {
    let mut h = mount_with(make_state(Some(vec![default_weekly()])), view);
    assert!(states(&h, "switch", "Enable Weekly meal prep").iter().any(|s| s == "checked"));
    h.click("routine-switch-task-1");
    h.settle();
    assert_eq!(h.state().updated, vec![("task-1".to_owned(), 10, Some(false), None)]);
    assert!(!states(&h, "switch", "Enable Weekly meal prep").iter().any(|s| s == "checked"));
}

/// ts: a failed inline routine toggle rolls back to its saved state
#[test]
fn a_failed_inline_routine_toggle_rolls_back_to_its_saved_state() {
    let mut st = make_state(Some(vec![default_weekly()]));
    st.reject_toggle = true;
    let mut h = mount_with(st, view);
    assert!(states(&h, "switch", "Enable Weekly meal prep").iter().any(|s| s == "checked"));
    h.click("routine-switch-task-1");
    h.settle();
    assert!(states(&h, "switch", "Enable Weekly meal prep").iter().any(|s| s == "checked"));
}

/// rust-only: a weekday, monthly or unreadable schedule made elsewhere is listed and opens with what it has
#[test]
fn every_kind_of_saved_schedule_opens_in_the_editor() {
    let weekdays = BotRoutineSchedule::Weekdays { time: "07:30".to_owned() };
    let monthly = BotRoutineSchedule::Monthly { day: 12, time: "18:00".to_owned() };
    let mut broken = sample_routine("task-3", "Old brief", weekdays.clone(), "Needs attention");
    broken.schedule = None;
    let routines = vec![
        sample_routine("task-1", "Workday brief", weekdays.clone(), "Weekdays at 7:30 AM"),
        sample_routine("task-2", "Rent", monthly.clone(), "Day 12 of each month at 6:00 PM"),
        broken,
    ];
    let mut h = mount_with(make_state(Some(routines)), view);
    for (task, schedule) in [("task-1", weekdays), ("task-2", monthly)] {
        h.click(&format!("routine-btn-{task}"));
        h.settle();
        assert_eq!(h.state().editor.as_ref().unwrap().schedule(), Ok(schedule));
        assert_eq!(all_text(&h).contains("Day of the month"), task == "task-2");
        h.click("re-cancel");
        h.settle();
    }
    assert!(all_text(&h).contains("Needs attention"));
    h.click("routine-btn-task-3");
    h.settle();
    assert_eq!(h.state().editor.as_ref().unwrap().name, "Old brief");
}

/// rust-only: a monthly routine needs a day every month has (main offers 1 to 28 in a list)
#[test]
fn a_monthly_routine_needs_a_day_from_1_to_28() {
    let mut draft = RoutineEditorDraft::blank("UTC", "2026-10-30");
    "monthly".clone_into(&mut draft.kind);
    for (typed, right) in [("0", false), ("1", true), ("28", true), ("29", false), ("", false), ("first", false)] {
        typed.clone_into(&mut draft.month_day);
        assert_eq!(draft.schedule().is_ok(), right, "{typed:?}");
    }
}

/// rust-only: the editor turns typed approved reads into a list, shows a saved one, and refuses an
/// action that is not only a read (`bot-routine-editor.tsx:192-197`)
#[test]
fn approved_reads_are_a_list_of_actions_that_only_read() {
    let mut routine = default_weekly();
    routine.approved_read_actions = vec!["gmail_fetch_emails".to_owned(), "calendar_list_events".to_owned()];
    let mut draft = RoutineEditorDraft::from_existing(&routine, "2026-10-30");
    assert_eq!(draft.approved_reads, "gmail_fetch_emails, calendar_list_events");
    assert_eq!(draft.approved_read_actions(), Ok(routine.approved_read_actions));

    " gmail_fetch_emails ,, imcp:mail_search\n".clone_into(&mut draft.approved_reads);
    assert_eq!(draft.approved_read_actions(), Ok(vec!["gmail_fetch_emails".to_owned(), "imcp:mail_search".to_owned()]));
    "gmail_send_email".clone_into(&mut draft.approved_reads);
    assert!(draft.approved_read_actions().is_err_and(|error| error.contains("\"gmail_send_email\"")));
    draft.approved_reads.clear();
    assert_eq!(draft.approved_read_actions(), Ok(Vec::new()));
}

#[derive(Default)]
struct Failed {
    routine: Vec<BotScheduledRoutine>,
    fixing: HashSet<String>,
    asked: Vec<String>,
}

fn failed_view(s: &Failed, _: &mut Cx<Failed>) -> El {
    let act: ActionCallback<Failed, BotRoutinesAction> = Rc::new(|st: &mut Failed, action: BotRoutinesAction| {
        if let BotRoutinesAction::FixWithAiden(id) = action {
            st.fixing.insert(id.clone());
            st.asked.push(id);
        }
    });
    list(Some(&s.routine), &[], &s.fixing, act)
}

/// rust-only: main lists wake-ups with the routines, so a Bot that has only a wake-up is past its first suggestion
#[test]
fn a_bot_with_only_a_wake_up_is_not_offered_a_first_routine() {
    let wake_up = BotWakeUpRoutine {
        id: "wake-1".to_owned(),
        bot_id: "bot-1".to_owned(),
        name: "Wake-up".to_owned(),
        prompt: "Ask about the flight.".to_owned(),
        enabled: true,
        next_run_at: Some(1_000),
        pending_fire_count: 0,
        last_result: None,
        last_error: None,
        updated_at: 1,
        order: 0,
    };
    let mut h = mount_with(State { wake_ups: vec![wake_up], ..make_state(Some(vec![])) }, view);
    assert!(!all_text(&h).contains("Try a daily check-in"));
    assert!(has_role_name(&h, "button", "Add routine"));
    h.update(|s, _| s.wake_ups.clear());
    h.settle();
    assert!(all_text(&h).contains("Try a daily check-in"));
}

/// main: failing routines and wake-ups show lastError and Fix with Aiden sends one repair prompt while in flight
#[test]
fn only_a_failed_routine_offers_fix_with_aiden_and_asks_once() {
    let mut failed = default_weekly();
    failed.last_error = Some("The menu site did not answer".to_owned());
    let mut fine = default_weekly();
    fine.id = "task-2".to_owned();
    fine.name = "Morning brief".to_owned();
    fine.last_result = Some("success".to_owned());
    let mut h = mount_with(Failed { routine: vec![failed, fine], ..Failed::default() }, failed_view);
    assert!(all_text(&h).contains("The menu site did not answer"));
    assert!(!has_role_name(&h, "button", "Fix Morning brief with Aiden"));
    for _ in 0..2 {
        h.click("routine-fix-task-1");
        h.settle();
    }
    assert_eq!(h.state().asked, ["task-1"]);
}
