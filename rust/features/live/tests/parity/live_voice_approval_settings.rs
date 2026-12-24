//! port-of: renderer/components/settings/live-voice-approval-settings.test.tsx

use aiden_feature_live::settings_fields::{live_voice_approval_field, live_voice_phrase_list};
use aiden_rune_test::Harness;
use aiden_ui::components::settings::DisclosureOpenState;
use rune::{Cx, El, col};

use crate::{click_key, has_text, is_checked, test_look};

struct App {
    enabled: bool,
    fold: DisclosureOpenState,
    saved: Vec<bool>,
}

fn view(s: &App, _cx: &mut Cx<App>) -> El {
    let (p, t) = test_look();
    let save = |s: &mut App, next| {
        s.enabled = next;
        s.saved.push(next);
    };
    col().child(live_voice_approval_field(s.enabled, false, save, &p, &t)).child(live_voice_phrase_list(
        s.fold,
        |s: &mut App| &mut s.fold,
        &p,
        &t,
    ))
}

fn mount() -> Harness<App> {
    let app = App { enabled: true, fold: DisclosureOpenState::default(), saved: Vec::new() };
    Harness::mount(app, view, (800.0, 1200.0), true)
}

/// ts: the switch is on by default, names the languages and lists what to say in each
#[test]
fn the_switch_is_on_by_default_names_the_languages_and_lists_what_to_say_in_each() {
    let mut h = mount();
    assert!(is_checked(&h, "live-voice-approval-switch"));
    assert!(has_text(
        &h,
        "Works in English, Spanish, French, German, Portuguese, Italian, Hindi, Bengali, Japanese, Korean and Chinese."
    ));
    assert!(has_text(&h, "Allow and deny phrases in 11 languages"));
    click_key(&mut h, "live-voice-phrases-toggle");
    assert!(has_text(&h, "Hindi"));
    assert!(has_text(&h, "“अनुमति दो”"));
    assert!(has_text(&h, "Spanish"));
    assert!(has_text(&h, "Allow once: “permitir”"));
    assert!(has_text(&h, "Deny: “denegar”"));
}

/// rust-only: turning it off saves the setting
#[test]
fn turning_it_off_saves_the_setting() {
    let mut h = mount();
    click_key(&mut h, "live-voice-approval-switch");
    assert_eq!(h.state().saved, vec![false]);
}
