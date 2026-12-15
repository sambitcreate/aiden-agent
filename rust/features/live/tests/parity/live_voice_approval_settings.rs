//! port-of: renderer/components/settings/live-voice-approval-settings.test.tsx

use aiden_feature_live::settings::{LiveVoiceApprovalSettings, live_voice_approval_settings_view};
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{click_key, has_text, is_checked, test_look};

struct App {
    settings: LiveVoiceApprovalSettings,
    saved: Vec<bool>,
}

fn view(s: &App, _cx: &mut Cx<App>) -> El {
    let (p, t) = test_look();
    live_voice_approval_settings_view(
        &s.settings,
        |s: &mut App| &mut s.settings,
        |s: &mut App, next| s.saved.push(next),
        &p,
        &t,
    )
}

fn mount(enabled: bool, phrases_open: bool) -> Harness<App> {
    Harness::mount(
        App { settings: LiveVoiceApprovalSettings { enabled, disabled: false, phrases_open }, saved: Vec::new() },
        view,
        (800.0, 900.0),
        true,
    )
}

/// ts: the switch is on by default, names the languages and lists what to say in each
#[test]
fn the_switch_is_on_by_default_names_the_languages_and_lists_what_to_say_in_each() {
    let mut h = mount(true, false);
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

/// ts: turning it off saves the setting and hides the phrase list
#[test]
fn turning_it_off_saves_the_setting_and_hides_the_phrase_list() {
    let mut h = mount(true, false);
    click_key(&mut h, "live-voice-approval-switch");
    assert_eq!(h.state().saved, vec![false]);
    assert!(!has_text(&h, "What to say"));
}
