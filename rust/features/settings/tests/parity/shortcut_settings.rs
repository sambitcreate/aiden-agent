//! port-of: renderer/components/settings/shortcut-settings.test.tsx

use aiden_feature_settings::ShortcutMutation;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::shortcuts::{
    BUILT_IN_GROUP_KEY, copy, finish_mutation, record_key, switch_key, visible_built_in_keys,
};
use aiden_keymap::{BUILT_IN_KEYS, CommandCapability, CommandId, v0_1_built_in_keys};
use aiden_settings_core::SettingsSection;

use crate::{a11y_node, has_text, mount_shortcuts, states, texts};

/// The text drawn inside the element keyed `key` (the recorder's `textContent`).
pub(crate) fn text_under<S>(h: &aiden_rune_test::Harness<S>, key: &str) -> String {
    let node = h.by_key(key).expect("element");
    let prefix = format!("{}/", node.info.path);
    h.elements().into_iter().filter(|e| e.path.starts_with(&prefix)).filter_map(|e| e.text).collect::<Vec<_>>().join("")
}

/// Records `mods`+`key` on `id`'s recorder.
fn record(h: &mut aiden_rune_test::Harness<FakeSettingsHost>, id: CommandId, key: &str, mods: rune::Mods) {
    let rec_key = record_key(id);
    assert!(h.click(&rec_key));
    h.settle();
    h.focus(&rec_key);
    h.rt.key(rune::KeyEvent { key: rune::Key::Text(key.to_owned()), mods });
    h.settle();
}

#[test]
fn a_conflicting_chord_is_refused_and_can_replace_the_owner_then_reset() {
    let mut h = mount_shortcuts(FakeSettingsHost::new(SettingsSection::Shortcut));
    let owner = aiden_feature_settings::SettingsHost::effective_binding(h.state(), CommandId::ChatNew)
        .expect("New chat has a default chord");
    assert_eq!(owner, "Command+N");
    // ⌘N on Search chats collides with New chat (listed before it, so the message names it).
    record(&mut h, CommandId::ChatSearch, "n", rune::Mods { cmd: true, logo: true, ..rune::Mods::default() });
    assert!(has_text(&h, copy::NOT_CHANGED));
    assert!(has_text(&h, "⌘N is already used by New chat."));
    // The alert says it; main no longer toasts it too (v0.74 `shortcut-settings.tsx:334-376`).
    assert!(h.state().errors().is_empty());
    assert!(has_text(&h, "⌘N is already used by New chat."));
    assert!(h.by_role("button", "Recording shortcut for Search chats").is_none(), "recording ended");
    assert!(h.by_role("button", "Reset shortcut for Search chats").is_none(), "nothing was overridden");

    assert!(h.click(aiden_feature_settings::shortcuts::REPLACE_KEY));
    h.settle();
    let state = h.state();
    assert_eq!(
        aiden_feature_settings::SettingsHost::effective_binding(state, CommandId::ChatSearch).as_deref(),
        Some("Command+N")
    );
    assert_eq!(aiden_feature_settings::SettingsHost::effective_binding(state, CommandId::ChatNew), None);
    assert!(!has_text(&h, copy::NOT_CHANGED));
    assert!(h.by_role("switch", "Enable New chat").is_some());

    // Reset puts Search chats back on its default and drops the Reset button.
    let reset = aiden_feature_settings::shortcuts::reset_key(CommandId::ChatSearch);
    assert_eq!(h.by_role("button", "Reset shortcut for Search chats").map(|b| b.key().to_owned()), Some(reset.clone()));
    assert!(h.click(&reset));
    h.settle();
    assert_eq!(
        h.state().shortcut_mutations.last(),
        Some(&ShortcutMutation::Reset { command_id: CommandId::ChatSearch })
    );
    assert!(h.by_key(&reset).is_none());
    assert_eq!(
        aiden_feature_settings::SettingsHost::effective_binding(h.state(), CommandId::ChatSearch).as_deref(),
        Some("Command+Shift+F")
    );
    assert!(matches!(
        h.state().toasts.last(),
        Some(aiden_feature_settings::fake::FakeToast::Success(m)) if m == copy::UPDATED
    ));
}

/// rust-only: shortcut-settings.tsx:148-153: the row says why the system refused its shortcut
#[test]
fn a_refused_global_shortcut_says_why_on_its_row() {
    use aiden_feature_settings::GlobalShortcutState as State;
    const WHY: &str = "⇧⌘Space is unavailable. Another app may be using it.";
    let mut host = FakeSettingsHost::new(SettingsSection::Shortcut);
    host.global_states = vec![
        (CommandId::QuickChatToggle, State::Unavailable(Some(WHY.into()))),
        (CommandId::AssistantOpen, State::Active),
    ];
    let h = mount_shortcuts(host);
    assert!(h.by_role("alert", WHY).is_some());
    assert!(has_text(&h, copy::GLOBAL_UNAVAILABLE) && has_text(&h, copy::GLOBAL_ACTIVE));
}

#[test]
fn a_command_without_any_chord_cannot_be_enabled_and_tab_or_escape_cancel_recording() {
    let mut h = mount_shortcuts(FakeSettingsHost::new(SettingsSection::Shortcut));
    // `providers.manage` has no default chord: its Enable switch is disabled (`canEnable`).
    let manage = switch_key(CommandId::ProviderManage);
    assert!(states(&h, &manage).iter().any(|s| s == "disabled"));
    assert!(!states(&h, &switch_key(CommandId::ComposerFocus)).iter().any(|s| s == "disabled"));

    let rec_key = record_key(CommandId::ComposerFocus);
    assert!(h.click(&rec_key));
    h.settle();
    assert!(has_text(&h, copy::RECORDING_HINT));
    h.focus(&rec_key);
    h.rt.key(rune::KeyEvent { key: rune::Key::Tab, mods: rune::Mods::default() });
    h.settle();
    assert!(h.by_role("button", "Recording shortcut for Focus composer").is_none());
    assert!(!has_text(&h, copy::RECORDING_HINT));

    assert!(h.click(&rec_key));
    h.settle();
    h.focus(&rec_key);
    h.rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() });
    h.settle();
    assert!(h.by_role("button", "Change shortcut for Focus composer").is_some());
    assert!(h.state().shortcut_mutations.is_empty());
}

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
    for entry in &expected {
        assert!(all_texts.iter().any(|t| t == entry.title), "missing built-in title: {}", entry.title);
    }
    assert!(all_texts.iter().any(|t| t == "or"));
    assert!(all_texts.iter().any(|t| t == "⌘G"));
    assert!(all_texts.iter().any(|t| t == "⌘⇧G"));
    assert!(all_texts.iter().any(|t| t == "⌘L"));

    // Built-in keys are display-only: no Change shortcut buttons exist for built-in entries.
    for entry in expected {
        assert!(h.by_role("button", &format!("Change shortcut for {}", entry.title)).is_none());
    }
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
    assert!(h_live.by_role("button", "Change shortcut for Tidy up").is_none());
    assert!(h_live.by_role("button", "Change shortcut for Copy as image").is_none());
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

/// ts: a switch stays enabled and focused while its save runs; a second press then is ignored
#[test]
fn a_switch_stays_enabled_and_focused_while_its_save_runs_a_second_press_then_is_ignored() {
    let mut host = FakeSettingsHost::new(SettingsSection::Shortcut);
    host.hold_shortcut_saves = true;
    let mut h = mount_shortcuts(host);
    let focus_sw = switch_key(CommandId::ComposerFocus);
    let open_sw = switch_key(CommandId::AssistantOpen);
    assert!(h.by_role("switch", "Disable Focus composer").is_some());
    h.focus(&focus_sw);
    assert!(h.click(&focus_sw));
    h.settle();
    assert_eq!(h.state().shortcut_mutations.len(), 1);
    assert!(!states(&h, &focus_sw).iter().any(|s| s == "disabled"));
    assert!(h.focused().is_some_and(|k| k.ends_with(&focus_sw)));
    assert!(!states(&h, &open_sw).iter().any(|s| s == "disabled"));
    // Second presses while saving are ignored. A Rune click also focuses what it presses (a
    // jsdom `fireEvent.click` does not), so the other row is pressed first and the toggle last,
    // leaving focus where TS has it for the check after the save.
    assert!(h.click(&open_sw));
    assert!(h.click(&focus_sw));
    h.settle();
    assert_eq!(h.state().shortcut_mutations.len(), 1);

    h.update(|s, _tx| {
        let m = s.shortcut_mutations[0].clone();
        s.apply_shortcut_mutation(&m);
        finish_mutation(s, Ok(()));
    });
    h.settle();
    assert!(!states(&h, &focus_sw).iter().any(|s| s == "checked"));
    assert!(h.by_role("switch", "Enable Focus composer").is_some());
    assert!(h.focused().is_some_and(|k| k.ends_with(&focus_sw)));
    assert_eq!(
        h.state().shortcut_mutations,
        [ShortcutMutation::SetDisabled { command_id: CommandId::ComposerFocus, disabled: true }]
    );
}

/// ts: a failed save leaves the switch as it was and says why
#[test]
fn a_failed_save_leaves_the_switch_as_it_was_and_says_why() {
    let mut host = FakeSettingsHost::new(SettingsSection::Shortcut);
    host.hold_shortcut_saves = true;
    let mut h = mount_shortcuts(host);
    let focus_sw = switch_key(CommandId::ComposerFocus);
    assert!(h.click(&focus_sw));
    h.settle();
    assert_eq!(h.state().shortcut_mutations.len(), 1);

    h.update(|s, _tx| finish_mutation(s, Err("The shortcut could not be registered.".to_owned())));
    h.settle();
    assert!(has_text(&h, "The shortcut could not be registered."));
    assert!(states(&h, &focus_sw).iter().any(|s| s == "checked"));
    assert!(!states(&h, &focus_sw).iter().any(|s| s == "disabled"));
}

/// ts: recording a shortcut keeps the recorder enabled and focused while it saves
#[test]
fn recording_a_shortcut_keeps_the_recorder_enabled_and_focused_while_it_saves() {
    let mut host = FakeSettingsHost::new(SettingsSection::Shortcut);
    host.hold_shortcut_saves = true;
    let mut h = mount_shortcuts(host);
    let rec_key = record_key(CommandId::ComposerFocus);
    assert!(h.by_role("button", "Change shortcut for Focus composer").is_some());
    let before = text_under(&h, &rec_key);
    assert!(!before.is_empty());
    assert!(h.click(&rec_key));
    h.settle();
    assert!(h.by_role("button", "Recording shortcut for Focus composer").is_some());
    h.focus(&rec_key);
    h.rt.key(rune::KeyEvent {
        key: rune::Key::Text("k".to_owned()),
        mods: rune::Mods { cmd: true, ctrl: true, shift: true, alt: false, ..rune::Mods::default() },
    });
    h.settle();
    assert_eq!(h.state().shortcut_mutations.len(), 1);
    assert!(!states(&h, &rec_key).iter().any(|s| s == "disabled"));
    assert!(h.focused().is_some_and(|k| k.ends_with(&rec_key)));
    assert!(matches!(
        &h.state().shortcut_mutations[0],
        ShortcutMutation::SetBinding { command_id: CommandId::ComposerFocus, binding: Some(_) }
    ));

    h.update(|s, _tx| {
        let m = s.shortcut_mutations[0].clone();
        s.apply_shortcut_mutation(&m);
        finish_mutation(s, Ok(()));
    });
    h.settle();
    assert!(h.by_role("button", "Change shortcut for Focus composer").is_some());
    assert_ne!(text_under(&h, &rec_key), before, "the recorder shows the new shortcut");
    assert!(h.focused().is_some_and(|k| k.ends_with(&rec_key)));
}

/// ts: 4c: with designLive, Find a frame is rebindable and Tidy up and Copy as image are read-only built-in keys
#[test]
fn _4c_with_design_live_find_a_frame_is_rebindable_and_tidy_up_and_copy_as_image_are_read_only_built_in_keys() {
    let mut host = FakeSettingsHost::new(SettingsSection::Shortcut);
    host.capabilities_on = vec![CommandCapability::DesignMode, CommandCapability::DesignLive];
    let h = mount_shortcuts(host);
    assert!(h.by_role("button", "Change shortcut for Find a frame").is_some());
    assert!(h.by_role("heading", "Built-in keys").is_some());
    assert!(has_text(&h, "Tidy up"));
    assert!(has_text(&h, "Copy as image"));
    assert!(h.by_role("button", "Change shortcut for Tidy up").is_none(), "they can't be changed");
    assert!(h.by_role("button", "Change shortcut for Copy as image").is_none(), "they can't be changed");
}

/// ts: a failed shortcut update renders one dismissible inline alert without firing a duplicate toast
#[test]
fn a_failed_shortcut_update_renders_one_dismissible_inline_alert_without_firing_a_duplicate_toast() {
    let mut host = FakeSettingsHost::new(SettingsSection::Shortcut);
    host.hold_shortcut_saves = true;
    let mut h = mount_shortcuts(host);
    assert!(h.click(&switch_key(CommandId::ComposerFocus)));
    h.update(|s, _tx| finish_mutation(s, Err("The shortcut could not be registered.".to_owned())));
    h.settle();

    assert_eq!(h.all_by_role("alert").len(), 1);
    assert!(has_text(&h, "The shortcut could not be registered."));
    assert!(h.state().errors().is_empty(), "the alert must not also toast");
    let dismiss = h.by_role("button", "Dismiss error").expect("Dismiss error");
    assert!(h.click(dismiss.key()));
    h.settle();
    assert!(h.all_by_role("alert").is_empty());
}
