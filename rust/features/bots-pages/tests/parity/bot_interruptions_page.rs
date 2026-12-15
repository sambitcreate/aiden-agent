//! port-of: renderer/main/bots/bot-interruptions-page.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::interruptions_page::{
    BotInterruptions, BotInterruptionsEdits, BotQuietHours, bot_interruptions_fields,
};
use aiden_rune_test::Harness;
use rune::{Cx, El};

use super::{all_text, field, has_role_name, kit, mount_with, states};

struct State {
    value: BotInterruptions,
    edits: BotInterruptionsEdits,
    saved: Vec<BotInterruptions>,
}

impl State {
    fn new(value: BotInterruptions) -> Self {
        let edits = BotInterruptionsEdits::from_value(&value);
        Self { value, edits, saved: Vec::new() }
    }
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, _) = kit();
    bot_interruptions_fields(
        &s.value,
        &s.edits,
        |st: &mut State| &mut st.edits,
        Rc::new(|st: &mut State, next: BotInterruptions| {
            st.value = next.clone();
            st.saved.push(next);
        }),
        &p,
        &t,
    )
}

fn field_value<S>(h: &Harness<S>, key: &str) -> String {
    field(h, key, "value").unwrap_or_default()
}

/// ts: shows quiet hours on, 10 PM to 7 AM, and 5 a day by default
#[test]
fn shows_quiet_hours_on_10_pm_to_7_am_and_5_a_day_by_default() {
    let h = mount_with(State::new(BotInterruptions::default()), view);
    assert!(states(&h, "switch", "Quiet hours").iter().any(|s| s == "checked"));
    assert!(has_role_name(&h, "textbox", "Quiet from"));
    assert!(has_role_name(&h, "textbox", "Quiet until"));
    assert_eq!(field_value(&h, "bot-quiet-from"), "22:00");
    assert_eq!(field_value(&h, "bot-quiet-until"), "07:00");
    assert!(has_role_name(&h, "status", "Notifications a day"));
    assert!(all_text(&h).contains('5'), "the limit shows 5");
    assert_eq!(all_text(&h).matches('5').count(), 1, "only the limit reads 5");
}

/// ts: turning quiet hours off saves enabled false and hides the times
#[test]
fn turning_quiet_hours_off_saves_enabled_false_and_hides_the_times() {
    let mut h = mount_with(State::new(BotInterruptions::default()), view);
    h.click("bot-quiet-hours-switch");
    h.settle();
    assert!(!h.state().saved.last().unwrap().quiet_hours.enabled);
    assert!(!has_role_name(&h, "textbox", "Quiet from"));
    assert!(!has_role_name(&h, "textbox", "Quiet until"));
}

/// ts: the limit stepper stays within 0 and 20
#[test]
fn the_limit_stepper_stays_within_0_and_20() {
    let initial = BotInterruptions { daily_limit: 1, ..Default::default() };
    let mut h = mount_with(State::new(initial), view);
    h.click("bot-notif-fewer");
    h.settle();
    assert_eq!(h.state().saved.last().unwrap().daily_limit, 0);
    assert!(states(&h, "button", "Fewer notifications").iter().any(|s| s == "disabled"));
    assert!(all_text(&h).split_whitespace().any(|w| w == "0"));

    let top = BotInterruptions { daily_limit: 20, ..Default::default() };
    let mut h2 = mount_with(State::new(top), view);
    assert!(states(&h2, "button", "More notifications").iter().any(|s| s == "disabled"));
    h2.click("bot-notif-fewer");
    h2.settle();
    assert_eq!(h2.state().saved.last().unwrap().daily_limit, 19);
}

/// ts: changing a time saves the new window
#[test]
fn changing_a_time_saves_the_new_window() {
    let mut h = mount_with(State::new(BotInterruptions::default()), view);
    h.focus("bot-quiet-from");
    h.press("Meta+a");
    h.press("Backspace");
    h.type_text("21:30");
    h.settle();
    assert_eq!(
        h.state().saved.last().unwrap().quiet_hours,
        BotQuietHours { enabled: true, start: "21:30".to_owned(), end: "07:00".to_owned() }
    );
    // An incomplete time is not saved.
    let saved = h.state().saved.len();
    h.press("Backspace");
    h.settle();
    assert_eq!(h.state().saved.len(), saved, "an invalid time value saves nothing");
}

// Silence unused import warning while documenting the default helper.
#[allow(dead_code)]
fn _defaults() -> BotInterruptions {
    BotInterruptions::default().with_quiet_start("22:00")
}
