//! port-of: renderer/main/bots/bot-wake-ups.test.tsx

use std::collections::HashSet;
use std::rc::Rc;

use aiden_feature_bots_pages::wake_ups::{
    BotWakeUpRoutine, bot_chat_wake_up_row, bot_routines_with_wake_ups_list, bot_self_wake_ups_switch, bot_wake_up_when,
};
use rune::{Cx, El};

use super::{all_text, has_role_name, kit, mount_with, role_names, states};

const NOW: i64 = 1_793_196_000_000;
const FIRE_AT: i64 = NOW + 2 * 3_600_000;

fn wake_up_routine(id: &str, prompt: &str, enabled: bool, pending_fire_count: usize) -> BotWakeUpRoutine {
    BotWakeUpRoutine {
        id: id.to_owned(),
        bot_id: "bot-1".to_owned(),
        name: "Wake-up".to_owned(),
        prompt: prompt.to_owned(),
        label: "Once".to_owned(),
        enabled,
        next_run_at: if enabled { Some(FIRE_AT) } else { None },
        pending_fire_count,
        is_wake_up: true,
        fire_at: Some(FIRE_AT),
    }
}

struct ChatWakeState {
    still_waiting: bool,
    cancelled: bool,
    deleted: Vec<String>,
}

fn chat_view(s: &ChatWakeState, _: &mut Cx<ChatWakeState>) -> El {
    let (p, t, _) = kit();
    bot_chat_wake_up_row(
        "wake-1",
        FIRE_AT,
        NOW,
        s.still_waiting,
        s.cancelled,
        Rc::new(|st: &mut ChatWakeState, id: String| {
            st.deleted.push(id);
            st.cancelled = true;
            st.still_waiting = false;
        }),
        &p,
        &t,
    )
}

/// ts: the chat shows a waiting wake-up as one line, and Cancel deletes that wake-up
#[test]
fn the_chat_shows_a_waiting_wake_up_as_one_line_and_cancel_deletes_that_wake_up() {
    let when = bot_wake_up_when(FIRE_AT, NOW);
    let mut h = mount_with(ChatWakeState { still_waiting: true, cancelled: false, deleted: Vec::new() }, chat_view);
    assert!(has_role_name(&h, "button", &format!("Cancel wake-up {when}")));
    h.click("chat-wakeup-cancel-wake-1");
    h.settle();
    assert_eq!(h.state().deleted, vec!["wake-1"]);
    assert!(all_text(&h).contains(&format!("Wake-up {when} (cancelled)")));
    assert!(!has_role_name(&h, "button", &format!("Cancel wake-up {when}")));
}

/// ts: a wake-up that already fired or was cancelled elsewhere has no Cancel in the chat
#[test]
fn a_wake_up_that_already_fired_or_was_cancelled_elsewhere_has_no_cancel_in_the_chat() {
    let when = bot_wake_up_when(FIRE_AT, NOW);
    let h = mount_with(ChatWakeState { still_waiting: false, cancelled: false, deleted: Vec::new() }, chat_view);
    assert!(all_text(&h).contains(&format!("Wake-up {when}")));
    assert!(!has_role_name(&h, "button", &format!("Cancel wake-up {when}")));
}

struct ListState {
    routines: Vec<BotWakeUpRoutine>,
    cancelled: HashSet<String>,
    deleted: Vec<String>,
    edited: Vec<String>,
}

fn list_view(s: &ListState, _: &mut Cx<ListState>) -> El {
    let (p, t, _) = kit();
    bot_routines_with_wake_ups_list(
        &s.routines,
        NOW,
        &s.cancelled,
        Rc::new(|st: &mut ListState, id: String| st.edited.push(id)),
        Rc::new(|st: &mut ListState, id: String| {
            st.deleted.push(id.clone());
            st.cancelled.insert(id);
        }),
        &p,
        &t,
    )
}

/// ts: the Routines tab lists a wake-up with its note and when, and Cancel removes it without opening the editor
#[test]
fn the_routines_tab_lists_a_wake_up_with_its_note_and_when_and_cancel_removes_it_without_opening_the_editor() {
    let when = bot_wake_up_when(FIRE_AT, NOW);
    let daily = BotWakeUpRoutine {
        id: "r-daily".to_owned(),
        bot_id: "bot-1".to_owned(),
        name: "Morning brief".to_owned(),
        prompt: "Brief me.".to_owned(),
        label: "Every day at 8:00 AM".to_owned(),
        enabled: true,
        next_run_at: Some(FIRE_AT),
        pending_fire_count: 0,
        is_wake_up: false,
        fire_at: None,
    };
    let mut h = mount_with(
        ListState {
            routines: vec![daily, wake_up_routine("wake-1", "Ask whether the flight got rebooked.", true, 0)],
            cancelled: HashSet::new(),
            deleted: Vec::new(),
            edited: Vec::new(),
        },
        list_view,
    );
    let txt = all_text(&h);
    assert!(txt.contains("Ask whether the flight got rebooked."));
    assert!(txt.contains(&when));
    assert!(has_role_name(&h, "button", "Morning brief"));

    h.click("wakeup-cancel-wake-1");
    h.settle();
    assert_eq!(h.state().deleted, vec!["wake-1"]);
    assert!(!all_text(&h).contains("Ask whether the flight got rebooked."));
    assert!(h.state().edited.is_empty());
}

/// ts: a wake-up turned off before it fired can still be cancelled from the Routines tab, but not one mid-fire
#[test]
fn a_wake_up_turned_off_before_it_fired_can_still_be_cancelled_from_the_routines_tab_but_not_one_mid_fire() {
    let mut h = mount_with(
        ListState {
            routines: vec![
                wake_up_routine("wake-off", "Turned off early.", false, 0),
                wake_up_routine("wake-firing", "Firing now.", false, 1),
            ],
            cancelled: HashSet::new(),
            deleted: Vec::new(),
            edited: Vec::new(),
        },
        list_view,
    );
    assert!(all_text(&h).contains("Firing now."));
    let cancels: Vec<_> = role_names(&h, "button").into_iter().filter(|n| n == "Cancel").collect();
    assert_eq!(cancels.len(), 1);
    h.click("wakeup-cancel-wake-off");
    h.settle();
    assert_eq!(h.state().deleted, vec!["wake-off"]);
}

struct SwitchState {
    enabled: bool,
    updates: Vec<bool>,
}

fn switch_view(s: &SwitchState, _: &mut Cx<SwitchState>) -> El {
    let (p, t, _) = kit();
    bot_self_wake_ups_switch(
        s.enabled,
        Rc::new(|st: &mut SwitchState, next: bool| {
            st.enabled = next;
            st.updates.push(next);
        }),
        &p,
        &t,
    )
}

/// ts: the Advanced tab's daily check-ins switch, on by default, turns the Bot's own wake-ups off at once
#[test]
fn the_advanced_tabs_daily_check_ins_switch_on_by_default_turns_the_bots_own_wake_ups_off_at_once() {
    let mut h = mount_with(SwitchState { enabled: true, updates: Vec::new() }, switch_view);
    assert!(states(&h, "switch", "Daily check-ins on unfinished work").iter().any(|s| s == "checked"));
    h.click("bot-self-wakeups-switch");
    h.settle();
    assert_eq!(h.state().updates, vec![false]);
    assert!(!states(&h, "switch", "Daily check-ins on unfinished work").iter().any(|s| s == "checked"));
}
