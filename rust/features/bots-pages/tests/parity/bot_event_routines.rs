//! port-of: renderer/main/bots/bot-event-routines.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::event_routines::{
    BotEventRoutineAction, BotEventRoutineTrigger, BotEventRoutineView, BotWatchSource, BotWatchStatus,
    EventRoutineDraft, EventRoutineEditorEdits, EventRoutineKind, EventRoutineLink, EventRoutinesHandlers,
    EventRoutinesProps, WatchLineTone, bot_event_routines_view, bot_watch_status_line,
};
use aiden_feature_bots_pages::panel_fields::{PanelLook, PanelSelect};
use rune::{Cx, El};

use super::{all_text, has_role_name, kit, mount_with, states};

const NOW: i64 = 1_793_188_800_000;

struct State {
    routines: Vec<BotEventRoutineView>,
    draft: Option<EventRoutineDraft>,
    edits: EventRoutineEditorEdits,
    select: PanelSelect,
    shown_link: Option<EventRoutineLink>,
    webhook_link: Option<String>,
    created: Vec<BotEventRoutineTrigger>,
    updated: Vec<(BotEventRoutineTrigger, bool, Option<BotEventRoutineTrigger>)>,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, m) = kit();
    let props = EventRoutinesProps {
        bot_name: "Scout",
        routines: &s.routines,
        draft: s.draft.as_ref(),
        link: s.shown_link.as_ref(),
        saving: false,
        now: NOW,
        platform: Some("darwin"),
        edits: (&s.edits, |st: &mut State| &mut st.edits),
        select: (&s.select, |st: &mut State| &mut st.select),
    };
    let handlers = EventRoutinesHandlers {
        on_change: Rc::new(|_, _| {}),
        on_copy_link: Rc::new(|_, _| {}),
        on_model: Rc::new(|_, _| {}),
        on_action: Rc::new(|st: &mut State, action: BotEventRoutineAction| match action {
            BotEventRoutineAction::OpenAdd => st.draft = Some(EventRoutineDraft::default()),
            BotEventRoutineAction::OpenEdit(id) => {
                if let Some(r) = st.routines.iter().find(|r| r.id == id) {
                    st.draft = Some(EventRoutineDraft::from_existing(r));
                }
            }
            BotEventRoutineAction::ToggleApproveOwnerUrl(on) => {
                if let Some(d) = st.draft.as_mut() {
                    d.approve_owner_url = on;
                }
            }
            BotEventRoutineAction::ToggleEnabled { id, enabled } => {
                if let Some(r) = st.routines.iter_mut().find(|r| r.id == id) {
                    r.enabled = enabled;
                }
            }
            BotEventRoutineAction::RotateLink(routine_id) => {
                let url = Some("http://mac.local:4567/hooks/bot-routines/new".to_owned());
                st.shown_link = Some(EventRoutineLink { routine_id, url });
            }
            BotEventRoutineAction::Submit => {
                let Some(d) = st.draft.take() else { return };
                let trigger = d.build_trigger();
                if let Some(id) = d.editing_id {
                    let approve = d.approve_owner_url;
                    st.updated.push((trigger.clone(), approve, d.original_trigger.clone()));
                    if let Some(r) = st.routines.iter_mut().find(|r| r.id == id) {
                        r.name = d.name;
                        r.prompt = d.prompt;
                        let keep_proposed = matches!(
                            (&r.trigger, &trigger),
                            (
                                BotEventRoutineTrigger::Watch { source: BotWatchSource::Url { url: old }, agent_proposed: true, .. },
                                BotEventRoutineTrigger::Watch { source: BotWatchSource::Url { url: new }, .. }
                            ) if old == new && !approve
                        );
                        r.trigger = match trigger {
                            BotEventRoutineTrigger::Watch { source, every_minutes, .. } if keep_proposed => {
                                BotEventRoutineTrigger::Watch { source, every_minutes, agent_proposed: true }
                            }
                            other => other,
                        };
                    }
                } else {
                    st.created.push(trigger.clone());
                    let is_webhook = matches!(trigger, BotEventRoutineTrigger::Webhook);
                    let watch = matches!(trigger, BotEventRoutineTrigger::Watch { .. }).then(BotWatchStatus::default);
                    let id = format!("r{}", st.routines.len() + 1);
                    st.routines.push(BotEventRoutineView {
                        id: id.clone(),
                        bot_id: "bot-a".to_owned(),
                        name: d.name,
                        prompt: d.prompt,
                        trigger,
                        enabled: true,
                        watch,
                    });
                    if is_webhook {
                        st.shown_link = Some(EventRoutineLink { routine_id: id, url: st.webhook_link.clone() });
                    }
                }
            }
            BotEventRoutineAction::CancelEditor => st.draft = None,
            BotEventRoutineAction::Remove(id) => st.routines.retain(|routine| routine.id != id),
        }),
    };
    bot_event_routines_view(&props, &handlers, PanelLook { m: &m, p: &p, t: &t })
}

fn empty_state(link: Option<&str>) -> State {
    State {
        routines: Vec::new(),
        draft: None,
        edits: EventRoutineEditorEdits::default(),
        select: PanelSelect::default(),
        shown_link: None,
        webhook_link: link.map(str::to_owned),
        created: Vec::new(),
        updated: Vec::new(),
    }
}

/// ts: choosing a folder saves a file_change trigger and lists it with its label
#[test]
fn choosing_a_folder_saves_a_file_change_trigger_and_lists_it_with_its_label() {
    let mut h = mount_with(empty_state(Some("http://mac.local/hook")), view);
    h.click("er-open-add");
    h.settle();
    h.update(|s, _| {
        let d = s.draft.as_mut().unwrap();
        d.name = "Receipts".to_owned();
        d.prompt = "File new receipts.".to_owned();
        d.folder = "Inbox".to_owned();
    });
    h.settle();
    h.click("er-submit");
    h.settle();
    assert!(all_text(&h).contains("When files change in Inbox"));
    assert_eq!(
        h.state().created,
        vec![BotEventRoutineTrigger::FileChange { folder: "Inbox".to_owned(), pattern: None }]
    );
}

/// ts: a link routine shows its link once, with Copy; without Aiden On The Go it says how to turn it on
#[test]
fn a_link_routine_shows_its_link_once_with_copy_without_aiden_on_the_go_it_says_how_to_turn_it_on() {
    let mut h = mount_with(empty_state(None), view);
    h.click("er-open-add");
    h.settle();
    h.update(|s, _| {
        let d = s.draft.as_mut().unwrap();
        d.kind = EventRoutineKind::Webhook;
        d.name = "Orders".to_owned();
        d.prompt = "Summarize the order.".to_owned();
    });
    h.settle();
    h.click("er-submit");
    h.settle();
    assert!(all_text(&h).contains("Turn on remote access"));
    assert!(!has_role_name(&h, "button", "Copy link"));
}

/// ts: Add routine stays disabled until name, task and folder are filled
#[test]
fn add_routine_stays_disabled_until_name_task_and_folder_are_filled() {
    let mut h = mount_with(empty_state(None), view);
    h.click("er-open-add");
    h.settle();
    assert!(states(&h, "button", "Add routine").iter().any(|s| s == "disabled"));
    h.update(|s, _| {
        let d = s.draft.as_mut().unwrap();
        d.name = "x".to_owned();
        d.prompt = "y".to_owned();
    });
    h.settle();
    assert!(states(&h, "button", "Add routine").iter().any(|s| s == "disabled"));
}

/// ts: a link routine's link can be made again after it was lost
#[test]
fn a_link_routines_link_can_be_made_again_after_it_was_lost() {
    let mut h = mount_with(empty_state(None), view);
    h.click("er-open-add");
    h.settle();
    h.update(|s, _| {
        let d = s.draft.as_mut().unwrap();
        d.kind = EventRoutineKind::Webhook;
        d.name = "Orders".to_owned();
        d.prompt = "Summarize.".to_owned();
    });
    h.settle();
    h.click("er-submit");
    h.settle();
    h.click("er-rotate-r1");
    h.settle();
    assert!(has_role_name(&h, "button", "Copy link"));
}

/// ts: a watch saves its address and interval, and stays unsaved until the address is allowed
#[test]
fn a_watch_saves_its_address_and_interval_and_stays_unsaved_until_the_address_is_allowed() {
    let mut h = mount_with(empty_state(None), view);
    h.click("er-open-add");
    h.settle();
    h.update(|s, _| {
        let d = s.draft.as_mut().unwrap();
        d.kind = EventRoutineKind::Watch;
        d.name = "Status page".to_owned();
        d.prompt = "Tell me what changed.".to_owned();
        d.set_watch_url("http://status.example.com".to_owned());
    });
    h.settle();
    assert!(states(&h, "button", "Add routine").iter().any(|s| s == "disabled"));
    assert!(all_text(&h).contains("Use an https address"));

    h.update(|s, _| s.draft.as_mut().unwrap().set_watch_url("https://status.example.com/api".to_owned()));
    h.settle();
    assert!(!states(&h, "button", "Add routine").iter().any(|s| s == "disabled"));
    h.click("er-submit");
    h.settle();
    let txt = all_text(&h);
    assert!(txt.contains("Every hour, when https://status.example.com/api changes"), "got: {txt}");
    assert!(txt.contains("First check soon."));
}

/// ts: editing a watch keeps its kind and interval and can switch it to a script
#[test]
fn editing_a_watch_keeps_its_kind_and_interval_and_can_switch_it_to_a_script() {
    let mut st = empty_state(None);
    st.routines.push(BotEventRoutineView {
        id: "w1".to_owned(),
        bot_id: "bot-a".to_owned(),
        name: "Build".to_owned(),
        prompt: "Fix it.".to_owned(),
        enabled: true,
        trigger: BotEventRoutineTrigger::Watch {
            source: BotWatchSource::Url { url: "https://ci.example.com/".to_owned() },
            every_minutes: 45,
            agent_proposed: false,
        },
        watch: Some(BotWatchStatus {
            failures: 0,
            last_check_at: Some(NOW - 3 * 60_000),
            same_since: Some(NOW - 2 * 3_600_000),
            next_check_at: None,
            last_result: Some("no_change".to_owned()),
            last_error: None,
        }),
    });
    let mut h = mount_with(st, view);
    h.click("er-edit-w1");
    h.settle();
    h.update(|s, _| {
        let d = s.draft.as_mut().unwrap();
        assert_eq!(d.watch_url, "https://ci.example.com/");
        d.watch_is_script = true;
        d.watch_script = "scripts/ci.sh".to_owned();
    });
    h.settle();
    h.click("er-submit");
    h.settle();
    assert!(all_text(&h).contains("Every 45 min, when the output of scripts/ci.sh changes"));
    assert_eq!(
        h.state().updated[0].0,
        BotEventRoutineTrigger::Watch {
            source: BotWatchSource::Script { script: "scripts/ci.sh".to_owned() },
            every_minutes: 45,
            agent_proposed: false,
        }
    );
}

/// ts: a watch row says when it last checked, that nothing changed, or why it stopped
#[test]
fn a_watch_row_says_when_it_last_checked_that_nothing_changed_or_why_it_stopped() {
    let mut st = empty_state(None);
    st.routines.push(BotEventRoutineView {
        id: "w1".to_owned(),
        bot_id: "bot-a".to_owned(),
        name: "Status".to_owned(),
        prompt: "x".to_owned(),
        enabled: true,
        trigger: BotEventRoutineTrigger::Watch {
            source: BotWatchSource::Url { url: "https://status.example.com/".to_owned() },
            every_minutes: 15,
            agent_proposed: false,
        },
        watch: Some(BotWatchStatus {
            failures: 0,
            last_check_at: Some(NOW - 5 * 60_000),
            same_since: Some(NOW - 26 * 3_600_000),
            next_check_at: None,
            last_result: Some("no_change".to_owned()),
            last_error: None,
        }),
    });
    st.routines.push(BotEventRoutineView {
        id: "w2".to_owned(),
        bot_id: "bot-a".to_owned(),
        name: "Prices".to_owned(),
        prompt: "x".to_owned(),
        enabled: false,
        trigger: BotEventRoutineTrigger::Watch {
            source: BotWatchSource::Url { url: "https://shop.example.com/".to_owned() },
            every_minutes: 60,
            agent_proposed: false,
        },
        watch: Some(BotWatchStatus {
            failures: 3,
            last_check_at: Some(NOW - 60_000),
            same_since: None,
            next_check_at: None,
            last_result: Some("error".to_owned()),
            last_error: Some("shop.example.com answered 503.".to_owned()),
        }),
    });
    let h = mount_with(st, view);
    let txt = all_text(&h);
    assert!(txt.contains("Checked 5 minutes ago · No change since"), "got: {txt}");
    assert!(txt.contains(
        "Turned off after 3 failed checks in a row. shop.example.com answered 503. Turn it on to try again."
    ));
}

/// ts: a failing watch that is still on counts its failed checks
#[test]
fn a_failing_watch_that_is_still_on_counts_its_failed_checks() {
    let line = bot_watch_status_line(
        &BotWatchStatus {
            failures: 2,
            last_check_at: Some(NOW - 60_000),
            same_since: None,
            next_check_at: None,
            last_result: Some("error".to_owned()),
            last_error: Some("Aiden couldn't reach ci.example.com.".to_owned()),
        },
        true,
        "Scout",
        NOW,
    );
    assert_eq!(line.tone, WatchLineTone::Error);
    assert!(line.text.ends_with("(2 in a row): Aiden couldn't reach ci.example.com."));

    let changed = bot_watch_status_line(
        &BotWatchStatus {
            failures: 0,
            last_check_at: Some(NOW),
            same_since: None,
            next_check_at: None,
            last_result: Some("changed".to_owned()),
            last_error: None,
        },
        true,
        "Scout",
        NOW,
    );
    assert!(changed.text.ends_with("Changed, so Scout took a look"));
}

/// ts: an open profile shows a watch's background checks and its turning itself off without leaving the page
#[test]
fn an_open_profile_shows_a_watchs_background_checks_and_its_turning_itself_off_without_leaving_the_page() {
    let mut st = empty_state(None);
    st.routines.push(BotEventRoutineView {
        id: "w1".to_owned(),
        bot_id: "bot-a".to_owned(),
        name: "Status page".to_owned(),
        prompt: "Tell me what changed.".to_owned(),
        enabled: true,
        trigger: BotEventRoutineTrigger::Watch {
            source: BotWatchSource::Url { url: "https://status.example.com/".to_owned() },
            every_minutes: 15,
            agent_proposed: false,
        },
        watch: Some(BotWatchStatus { failures: 0, next_check_at: Some(NOW), ..Default::default() }),
    });
    let mut h = mount_with(st, view);
    assert!(all_text(&h).contains("First check soon."));
    assert!(states(&h, "switch", "Status page on").iter().any(|s| s == "checked"));

    h.update(|s, _| s.routines[0].enabled = false);
    h.update(|s, _| {
        s.routines[0].watch = Some(BotWatchStatus {
            failures: 3,
            last_result: Some("error".to_owned()),
            last_error: Some("status.example.com answered 503.".to_owned()),
            last_check_at: Some(NOW - 60_000),
            ..Default::default()
        });
    });
    h.settle();
    assert!(all_text(&h).contains("Turned off after 3 failed checks in a row. status.example.com answered 503."));
    assert!(!states(&h, "switch", "Status page on").iter().any(|s| s == "checked"));
}

/// ts: unapproved local URL watches surface an approval notice and require explicit opt-in to authorize an unchanged URL
#[test]
fn unapproved_local_url_watches_surface_an_approval_notice_and_require_explicit_opt_in_to_authorize_an_unchanged_url() {
    let mut st = empty_state(None);
    st.routines.push(BotEventRoutineView {
        id: "w-local".to_owned(),
        bot_id: "bot-a".to_owned(),
        name: "Local health".to_owned(),
        prompt: "Report outage.".to_owned(),
        enabled: true,
        trigger: BotEventRoutineTrigger::Watch {
            source: BotWatchSource::Url { url: "http://127.0.0.1:8080/health".to_owned() },
            every_minutes: 15,
            agent_proposed: true,
        },
        watch: Some(BotWatchStatus { failures: 0, next_check_at: Some(NOW), ..Default::default() }),
    });
    let mut h = mount_with(st, view);
    assert!(all_text(&h).contains("Needs your approval to check a local or private address. Edit to approve."));

    // Editing name without toggling approval does NOT approve the unchanged local URL.
    h.click("er-edit-w-local");
    h.settle();
    assert!(!states(&h, "switch", "Allow local or private network").iter().any(|s| s == "checked"));
    h.update(|s, _| s.draft.as_mut().unwrap().name = "Local health check".to_owned());
    h.click("er-submit");
    h.settle();
    assert!(!h.state().updated[0].1);
    assert!(all_text(&h).contains("Needs your approval to check a local or private address. Edit to approve."));

    // Changing the URL hides the switch; reverting back requires explicit opt-in again.
    h.click("er-edit-w-local");
    h.settle();
    h.click("er-approve-private-switch");
    h.settle();
    assert!(states(&h, "switch", "Allow local or private network").iter().any(|s| s == "checked"));
    h.update(|s, _| s.draft.as_mut().unwrap().set_watch_url("http://127.0.0.1:8080/other".to_owned()));
    h.settle();
    assert!(!has_role_name(&h, "switch", "Allow local or private network"));
    h.update(|s, _| s.draft.as_mut().unwrap().set_watch_url("http://127.0.0.1:8080/health".to_owned()));
    h.settle();
    assert!(!states(&h, "switch", "Allow local or private network").iter().any(|s| s == "checked"));

    // Explicitly enabling approval and saving approves the unchanged local URL.
    h.click("er-approve-private-switch");
    h.settle();
    h.click("er-submit");
    h.settle();
    assert!(h.state().updated[1].1);
    assert!(all_text(&h).contains("First check soon."));
}
