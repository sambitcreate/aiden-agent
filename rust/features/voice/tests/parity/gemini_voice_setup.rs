//! port-of: renderer/components/settings/gemini-voice-setup.test.tsx
//!
//! The TS file greps the dialog's source; here the dialog opens on the Voice page and is used. The
//! Providers page's half is in `aiden-feature-providers`.

use aiden_feature_voice::voice_settings::VoiceInputSettingsState;
use aiden_rune_test::Harness;

use crate::has_text;
use crate::voice_settings::{Host, choose, mount};

fn open(accessibility_paste: bool) -> Harness<Host> {
    let mut h = mount(VoiceInputSettingsState {
        google_has_key: true,
        accessibility_paste,
        ..VoiceInputSettingsState::default()
    });
    choose(&mut h, "voice-provider", "Online · Google Gemini");
    assert!(h.by_role("dialog", "Use Google Gemini for voice?").is_some());
    h
}

/// The checked radio's accessible name.
fn chosen(h: &Harness<Host>) -> Vec<String> {
    let checked = |key: &str| crate::is_checked(h, key);
    h.all_by_role("radio").iter().filter(|r| checked(r.key())).filter_map(|r| r.name().map(str::to_owned)).collect()
}

/// ts: Gemini setup offers accessible borderless radio cards and a concrete privacy disclosure
#[test]
fn gemini_setup_offers_accessible_borderless_radio_cards_and_a_concrete_privacy_disclosure() {
    let mut h = open(true);
    for disclosed in [
        "streams your recording to Google",
        "only after you approve a retry",
        "another Gemini charge",
        "Stored encrypted on this device",
        "existing chats keep their pinned model",
        "Accessibility is optional",
        "Gemini does not need Screen Recording",
    ] {
        assert!(has_text(&h, disclosed), "{disclosed}");
    }
    assert!(!has_text(&open(false), "Accessibility is optional"), "only where pasting needs it");

    assert!(h.by_role("radiogroup", "Gemini access").is_some());
    let cards = h.all_by_role("radio");
    let names: Vec<&str> = cards.iter().filter_map(|card| card.name()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names[0].starts_with("Transcription only") && names[1].starts_with("Models + transcription"), "{names:?}");
    // A key saved before scopes existed keeps its chat models.
    assert!(chosen(&h)[0].starts_with("Models + transcription"));
    let card = cards[0].clone();
    h.click_node(&card);
    h.settle();
    assert_eq!(chosen(&h).len(), 1);
    assert!(chosen(&h)[0].starts_with("Transcription only"), "{:?}", chosen(&h));
    assert_eq!(h.state().state.gemini_scope, "transcription_only");
}
