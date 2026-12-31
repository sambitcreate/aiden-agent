//! port-of: renderer/components/settings/appearance-settings.test.tsx

use aiden_feature_settings::appearance::{self, MODE_GROUP_KEY, THEME_GROUP_KEY, tile_swatch_key};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_keymap::CommandId;
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use aiden_theme::{AppearanceConfig, AppearanceMode, PRESETS, Scheme};

use crate::{checked_in, mount_appearance, states};

fn mount() -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
    host.appearance = Some(AppearanceConfig { mode: AppearanceMode::System, ..AppearanceConfig::default() });
    let h = mount_appearance(host);
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("System"));
    h
}

fn radio_key(mode: &str) -> String {
    format!("{MODE_GROUP_KEY}-{mode}")
}

/// The host finishes (or fails) the oldest running native change.
fn finish(h: &mut Harness<FakeSettingsHost>, result: Result<(), String>) {
    h.update(|s, _| appearance::theme_source_finished(s, result));
    h.settle();
}

/// WCAG relative luminance of an `#rrggbb` colour.
fn luminance(hex: &str) -> f64 {
    let channel = |i: usize| {
        let v = f64::from(u8::from_str_radix(&hex[i..i + 2], 16).expect("hex")) / 255.0;
        if v <= 0.039_28 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5)
}

/// Each drawn tile swatch's preset and how bright it is (the swatch's key names the scheme it fills with).
fn tile_brightness(h: &Harness<FakeSettingsHost>) -> Vec<(&'static str, f64)> {
    PRESETS
        .iter()
        .map(|preset| {
            let scheme = [Scheme::Light, Scheme::Dark]
                .into_iter()
                .find(|s| h.by_key(&tile_swatch_key(preset.id, *s)).is_some())
                .expect("every tile draws a swatch");
            (preset.label, luminance(preset.palette(scheme).canvas))
        })
        .collect()
}

/// ts: arrowing through theme modes keeps focus on the radios while each change is pending, and the last one wins
#[test]
fn arrowing_through_theme_modes_keeps_focus_on_the_radios_while_each_change_is_pending_and_the_last_one_wins() {
    let mut h = mount();
    h.focus(&radio_key("system"));
    h.press("ArrowRight");
    h.settle();
    assert_eq!(h.state().theme_requests.len(), 1);
    assert!(h.focused().is_some_and(|k| k.ends_with(&radio_key("light"))));
    assert!(!states(&h, &radio_key("light")).iter().any(|s| s == "disabled"));
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Light"));

    // The next arrow still moves while Light is pending, and supersedes it.
    h.press("ArrowRight");
    h.settle();
    assert!(h.focused().is_some_and(|k| k.ends_with(&radio_key("dark"))));
    assert!(!states(&h, &radio_key("dark")).iter().any(|s| s == "disabled"));
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Dark"));

    // Let every native change land, including the superseded Light putting the system back before Dark runs.
    while appearance::mode_change_running(h.state()) {
        finish(&mut h, Ok(()));
    }
    assert_eq!(h.state().theme_requests.last(), Some(&AppearanceMode::Dark));
    assert_eq!(h.state().theme_requests, [AppearanceMode::Light, AppearanceMode::System, AppearanceMode::Dark]);
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Dark"));
    assert!(h.focused().is_some_and(|k| k.ends_with(&radio_key("dark"))));
}

/// ts: a theme mode the system refuses puts the previous mode back
#[test]
fn a_theme_mode_the_system_refuses_puts_the_previous_mode_back() {
    let mut h = mount();
    assert!(h.click(&radio_key("dark")));
    h.settle();
    assert_eq!(h.state().theme_requests.len(), 1);
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Dark"));
    finish(&mut h, Err("The system refused the theme.".to_owned()));
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("System"));
    assert!(!states(&h, &radio_key("dark")).iter().any(|s| s == "disabled"));
}

/// ts: every theme tile previews the light or dark look the chosen mode gives it
#[test]
fn every_theme_tile_previews_the_light_or_dark_look_the_chosen_mode_gives_it() {
    let mut h = mount();
    assert_eq!(
        h.all_by_role("radio").iter().filter(|n| n.key().contains(&format!("{THEME_GROUP_KEY}-"))).count(),
        PRESETS.len()
    );
    // System on a computer in light mode: every tile, Graphite, Dusk and Midnight included, shows its light look.
    for (name, l) in tile_brightness(&h) {
        assert!(l > 0.5, "{name} should preview light");
    }

    assert!(h.click(&radio_key("dark")));
    h.settle();
    assert_eq!(h.state().theme_requests.len(), 1);
    // The tiles follow the choice at once, before the system confirms it.
    for (name, l) in tile_brightness(&h) {
        assert!(l < 0.1, "{name} should preview dark");
    }
    finish(&mut h, Ok(()));
    for (name, l) in tile_brightness(&h) {
        assert!(l < 0.1, "{name} should stay dark");
    }

    assert!(h.click(&radio_key("light")));
    h.settle();
    assert_eq!(h.state().theme_requests.len(), 2);
    finish(&mut h, Ok(()));
    for (name, l) in tile_brightness(&h) {
        assert!(l > 0.5, "{name} should preview light again");
    }
}

/// ts: unmounting while the debounce is still scheduled flushes the pending appearance save once
#[test]
fn leaving_the_page_while_the_debounce_is_still_scheduled_flushes_the_pending_save_once() {
    let mut h = crate::mount_shell(FakeSettingsHost::new(SettingsSection::Appearance));
    assert!(h.click(&radio_key_of(THEME_GROUP_KEY, "slate")));
    h.settle();
    assert!(h.state().appearance_saves.is_empty(), "the save waits for the quiet period");

    h.update(|s, tx| aiden_feature_settings::shell::open_section(s, SettingsSection::Memory, tx));
    h.settle();
    assert_eq!(h.state().appearance_saves.len(), 1);
    h.update(|s, _| {
        s.now += appearance::SAVE_DEBOUNCE_MS;
        appearance::tick(s);
    });
    assert_eq!(h.state().appearance_saves.len(), 1, "leaving must not write the same edit twice");
}

/// A save that failed belongs to its page: leaving forgets it, and no later page tries it again or
/// says that something still waits (which refuses appearance changes from the chat).
#[test]
fn a_failed_save_ends_with_the_page() {
    let mut h = crate::mount_shell(FakeSettingsHost::new(SettingsSection::Appearance));
    h.update(|s, _| s.fail_appearance_save = Some("The disk is full.".to_owned()));
    assert!(h.click(&radio_key_of(THEME_GROUP_KEY, "slate")));
    h.update(|s, _| {
        s.now += appearance::SAVE_DEBOUNCE_MS;
        appearance::tick(s);
    });
    let ui = &h.state().ui.appearance;
    assert!(ui.save_error.is_some() && ui.pending_save.is_some(), "the page offers Retry");

    // The disk has room again; only Retry may write the edit now.
    h.update(|s, _| s.fail_appearance_save = None);
    for section in [SettingsSection::Memory, SettingsSection::Appearance, SettingsSection::Memory] {
        h.update(|s, tx| aiden_feature_settings::shell::open_section(s, section, tx));
        h.settle();
    }
    let ui = &h.state().ui.appearance;
    assert_eq!((&ui.save_error, &ui.pending_save), (&None, &None));
    assert!(h.state().appearance_saves.is_empty());
}

/// A `RadioGroup` calls `onValueChange` on a change only: the card already chosen changes and saves
/// nothing.
#[test]
fn pressing_the_choice_already_made_saves_nothing() {
    let mut h = mount();
    for group in [MODE_GROUP_KEY, appearance::THEME_GROUP_KEY, appearance::WIDTH_GROUP_KEY] {
        let name = checked_in(&h, group).unwrap_or_else(|| panic!("{group} shows a choice"));
        let card = h.by_role("radio", &name).expect("the chosen card");
        h.click_node(&card);
        h.settle();
    }
    h.update(|s, _| appearance::flush(s));
    assert!(h.state().theme_requests.is_empty());
    assert!(h.state().appearance_saves.is_empty());
}

fn radio_key_of(group: &str, value: &str) -> String {
    format!("{group}-{value}")
}

/// ts: secondary chat tuning and Quick Chat fold into SettingsDisclosure cards with live summaries
/// (appearance-settings.test.tsx:177)
#[test]
fn secondary_chat_tuning_and_quick_chat_fold_into_settings_disclosure_cards_with_live_summaries() {
    use aiden_feature_settings::appearance::{
        CHAT_DETAILS_KEY, COLLAPSE_KEY, CONTEXT_USAGE_KEY, SYSTEM_TITLE_BAR_KEY, TOOL_ACTIVITY_KEY, WINDOW_GROUP_KEY,
        WORK_DETAILS_KEY,
    };
    use aiden_feature_settings::quick_chat;
    let mut h = mount();
    let says = |h: &Harness<FakeSettingsHost>, summary: &str| {
        let cards: Vec<_> = h.all_by_role("button").iter().filter_map(|b| b.name().map(str::to_owned)).collect();
        assert!(cards.iter().any(|name| name == summary), "no card says {summary}: {cards:?}");
    };
    says(&h, "Chat details On completion · Tool activity off · Context usage shown");
    assert!(h.by_key(WORK_DETAILS_KEY).is_some(), "the main chat settings stay outside the card");
    for key in [COLLAPSE_KEY, TOOL_ACTIVITY_KEY, CONTEXT_USAGE_KEY, quick_chat::MODE_KEY] {
        assert!(h.by_key(key).is_none(), "{key} is in a closed card");
    }
    says(&h, "Quick Chat Temporary · Stays open");
    assert!(h.by_key(WINDOW_GROUP_KEY).is_none(), "Window is for Linux");

    // The keyboard opens a card and keeps the focus on it; the summary follows each change.
    h.focus(CHAT_DETAILS_KEY);
    h.press("Enter");
    h.settle();
    assert!(h.focused().is_some_and(|key| key.ends_with(CHAT_DETAILS_KEY)));
    assert!(h.click(TOOL_ACTIVITY_KEY));
    assert!(h.click(CONTEXT_USAGE_KEY));
    h.settle();
    says(&h, "Chat details On completion · Tool activity on · Context usage hidden");
    h.focus(CHAT_DETAILS_KEY);
    h.press(" ");
    h.settle();
    assert!(h.by_key(TOOL_ACTIVITY_KEY).is_none());
    says(&h, "Chat details On completion · Tool activity on · Context usage hidden");

    let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
    host.platform = aiden_core::Platform::Linux;
    host.appearance = Some(AppearanceConfig::default());
    let mut h = crate::mount_shell(host);
    h.settle();
    says(&h, "Window System title bar");
    assert!(h.by_key(SYSTEM_TITLE_BAR_KEY).is_none());
    h.focus(WINDOW_GROUP_KEY);
    h.press("Enter");
    h.settle();
    h.focus(SYSTEM_TITLE_BAR_KEY);
    h.press(" ");
    h.settle();
    says(&h, "Window Aiden title bar");
}

/// ts: Send behavior while busy shows the active submit and alternate busy-send shortcuts
#[test]
fn send_while_busy_names_the_persons_own_keys() {
    let shown = |keys: &[(CommandId, Option<&str>)]| {
        let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
        host.binding_overrides = keys.iter().map(|&(id, key)| (id, key.map(str::to_owned))).collect();
        let mut h = mount_appearance(host);
        let about = h.by_role("button", "About send behavior while busy").expect("the hint");
        h.click_node(&about);
        h.settle();
        h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>()
    };
    let own = shown(&[
        (CommandId::ComposerSubmit, Some("Command+Return")),
        (CommandId::ComposerSubmitAlternate, Some("Command+Shift+Return")),
    ]);
    for words in [
        "⌘↩ and the Send button use this default while a response runs.",
        "⌘⇧↩ uses the other action. Steer accepts text only.",
    ] {
        assert!(own.iter().any(|text| text == words), "{words}: {own:?}");
    }
    // Without a key, only the button is named (appearance-settings.tsx:725-742).
    let none = shown(&[(CommandId::ComposerSubmit, None), (CommandId::ComposerSubmitAlternate, None)]);
    assert!(!none.iter().any(|text| text.contains('↩')), "{none:?}");
}
