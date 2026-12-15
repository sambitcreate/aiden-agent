//! port-of: renderer/components/settings/live-chat-access-settings.test.tsx

use aiden_feature_live::settings::{LiveChatAccessSettings, live_chat_access_settings_view};
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{click_key, is_checked, test_look};

struct App {
    settings: LiveChatAccessSettings,
    saved: Vec<bool>,
}

fn view(s: &App, _cx: &mut Cx<App>) -> El {
    let (p, t) = test_look();
    live_chat_access_settings_view(
        &s.settings,
        |s: &mut App| &mut s.settings,
        |s: &mut App, next| s.saved.push(next),
        &p,
        &t,
    )
}

fn mount(checked: bool) -> Harness<App> {
    Harness::mount(
        App { settings: LiveChatAccessSettings { checked, disabled: false }, saved: Vec::new() },
        view,
        (800.0, 400.0),
        true,
    )
}

/// ts: Live may use chats by default, and turning it off saves the switch
#[test]
fn live_may_use_chats_by_default_and_turning_it_off_saves_the_switch() {
    let mut h = mount(true);
    assert!(is_checked(&h, "live-chat-access-switch"));
    click_key(&mut h, "live-chat-access-switch");
    assert!(!is_checked(&h, "live-chat-access-switch"));
    assert_eq!(h.state().saved, vec![false]);
    assert!(!h.state().settings.checked);
}

/// ts: a saved choice to keep Live out of chats shows as off
#[test]
fn a_saved_choice_to_keep_live_out_of_chats_shows_as_off() {
    let h = mount(false);
    assert!(!is_checked(&h, "live-chat-access-switch"));
}
