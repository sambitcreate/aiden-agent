//! port-of: renderer/components/settings/live-chat-access-settings.test.tsx

use aiden_feature_live::settings_fields::live_chat_access_field;
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{click_key, is_checked, test_look};

struct App {
    /// What the settings file holds; the switch waits for it.
    checked: bool,
    saves: bool,
    asked: Vec<bool>,
}

fn view(s: &App, _cx: &mut Cx<App>) -> El {
    let (p, t) = test_look();
    let save = |s: &mut App, next| {
        s.asked.push(next);
        if s.saves {
            s.checked = next;
        }
    };
    live_chat_access_field(s.checked, false, save, &p, &t)
}

fn mount(checked: bool, saves: bool) -> Harness<App> {
    Harness::mount(App { checked, saves, asked: Vec::new() }, view, (800.0, 400.0), true)
}

/// ts: Live may use chats by default, and turning it off saves the switch
#[test]
fn live_may_use_chats_by_default_and_turning_it_off_saves_the_switch() {
    let mut h = mount(true, true);
    assert!(is_checked(&h, "live-chat-access-switch"));
    click_key(&mut h, "live-chat-access-switch");
    assert!(!is_checked(&h, "live-chat-access-switch"));
    assert_eq!(h.state().asked, vec![false]);
}

/// ts: a saved choice to keep Live out of chats shows as off
#[test]
fn a_saved_choice_to_keep_live_out_of_chats_shows_as_off() {
    let h = mount(false, true);
    assert!(!is_checked(&h, "live-chat-access-switch"));
}

/// Rust-only: `useSettingsSave({ optimistic: false })`. Access never looks given before it is saved.
#[test]
fn a_permission_that_does_not_save_keeps_showing_the_saved_choice() {
    let mut h = mount(false, false);
    click_key(&mut h, "live-chat-access-switch");
    assert_eq!(h.state().asked, vec![true]);
    assert!(!is_checked(&h, "live-chat-access-switch"));
}
