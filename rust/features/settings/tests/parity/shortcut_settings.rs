//! port-of: renderer/components/settings/shortcut-settings.test.tsx

use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::shortcuts::{BUILT_IN_GROUP_KEY, copy, visible_built_in_keys};
use aiden_keymap::{BUILT_IN_KEYS, CommandCapability, v0_1_built_in_keys};
use aiden_settings_core::SettingsSection;

use crate::{a11y_node, has_text, mount_shortcuts, texts};

/// ts: 4c: without designLive none of them is listed
#[test]
fn _4c_without_design_live_none_of_them_is_listed() {
    let mut host = FakeSettingsHost::new(SettingsSection::Shortcut);
    host.capabilities_on = vec![CommandCapability::DesignMode];
    let h = mount_shortcuts(host);
    // The page lists commands (so the check below is not vacuous)…
    assert!(h.by_role("group", "Global shortcuts").is_some() || has_text(&h, "Global shortcuts"));
    // …but none of the Design Live ones.
    assert!(h.by_role("button", "Change shortcut for Find a frame").is_none());
    assert!(!has_text(&h, "Find a frame"));
    assert!(!has_text(&h, "Tidy up"));
    assert!(!has_text(&h, "Copy as image"));
}

#[test]
fn built_in_keys_group_renders_v0_1_keys_with_intro_and_chips() {
    let host = FakeSettingsHost::new(SettingsSection::Shortcut);
    let expected = v0_1_built_in_keys();
    assert_eq!(visible_built_in_keys(&host, "").len(), expected.len());

    let h = mount_shortcuts(host);
    assert!(h.by_role("heading", copy::BUILT_IN_KEYS).is_some());
    assert!(a11y_node(&h, BUILT_IN_GROUP_KEY).is_some());
    assert!(has_text(&h, "These can’t be changed. ⌘/ lists every key at once."));

    // Moving around + In a chat rows, including `also_keys` ("or").
    let all_texts = texts(&h);
    for entry in expected {
        assert!(all_texts.iter().any(|t| t == entry.title), "missing built-in title: {}", entry.title);
    }
    assert!(all_texts.iter().any(|t| t == "or"));
    assert!(all_texts.iter().any(|t| t == "⌘G"));
    assert!(all_texts.iter().any(|t| t == "⌘⇧G"));
    assert!(all_texts.iter().any(|t| t == "⌘L"));

    // Built-in keys are display-only: no buttons appear inside the Built-in keys group.
    assert!(h.all_by_role("button").is_empty());
}

#[test]
fn built_in_keys_respect_design_capabilities() {
    let mut mode_only = FakeSettingsHost::new(SettingsSection::Shortcut);
    mode_only.capabilities_on = vec![CommandCapability::DesignMode];
    let h_mode = mount_shortcuts(mode_only);
    assert!(has_text(&h_mode, "Select / Hand tool"));
    assert!(!has_text(&h_mode, "Tidy up"));
    assert!(!has_text(&h_mode, "Copy as image"));

    let mut live = FakeSettingsHost::new(SettingsSection::Shortcut);
    live.capabilities_on = vec![CommandCapability::DesignMode, CommandCapability::DesignLive];
    assert_eq!(visible_built_in_keys(&live, "").len(), BUILT_IN_KEYS.len());
    let h_live = mount_shortcuts(live);
    assert!(has_text(&h_live, "Tidy up"));
    assert!(has_text(&h_live, "Copy as image"));
    assert!(texts(&h_live).iter().any(|t| t == "⌘⇧C"));
    assert!(texts(&h_live).iter().any(|t| t == "⌘⌥⇧C"));
    assert!(h_live.all_by_role("button").is_empty());
}

#[test]
fn built_in_keys_search_filters_and_controls_empty_state() {
    // Matches a built-in title/chord even when no customizable command matches.
    let mut match_builtin = FakeSettingsHost::new(SettingsSection::Shortcut);
    match_builtin.ui.shortcut_search = rune::TextEdit::new("⌘G");
    let h_match = mount_shortcuts(match_builtin);
    assert!(h_match.by_role("heading", copy::BUILT_IN_KEYS).is_some());
    assert!(has_text(&h_match, "Next / previous match"));
    assert!(!has_text(&h_match, "Next / previous area"));
    assert!(!has_text(&h_match, "No shortcuts match"));

    // When neither customizable nor built-in keys match, the group hides and empty status shows.
    let mut no_match = FakeSettingsHost::new(SettingsSection::Shortcut);
    no_match.ui.shortcut_search = rune::TextEdit::new("zzzz");
    let h_empty = mount_shortcuts(no_match);
    assert!(h_empty.by_role("heading", copy::BUILT_IN_KEYS).is_none());
    assert!(has_text(&h_empty, "No shortcuts match “zzzz”."));
}
