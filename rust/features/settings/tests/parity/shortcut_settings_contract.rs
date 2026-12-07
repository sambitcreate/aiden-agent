//! port-of: renderer/lib/shortcut-settings-contract.test.ts

use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::shell::{BACK_KEY, nav_key};
use aiden_feature_settings::shortcuts::{copy, record_key};
use aiden_keymap::CommandId;
use aiden_settings_core::{SettingsPageId, SettingsSection};

use crate::{has_text, mount_shell, mount_shortcuts};

/// ts: moving focus away cancels the active shortcut recorder
#[test]
fn moving_focus_away_cancels_the_active_shortcut_recorder() {
    let mut h = mount_shortcuts(FakeSettingsHost::new(SettingsSection::Shortcut));
    let rec_key = record_key(CommandId::ComposerFocus);
    assert!(h.click(&rec_key));
    h.settle();
    h.focus(&rec_key);
    h.settle();
    assert!(h.by_role("button", "Recording shortcut for Focus composer").is_some());
    assert!(has_text(&h, copy::RECORDING_HINT));
    assert_eq!(h.state().shortcut_recording_calls, vec![true]);

    // Move focus away from the active recorder.
    h.update(|_, tx| tx.blur());
    h.settle();

    assert!(h.by_role("button", "Recording shortcut for Focus composer").is_none());
    assert!(h.by_role("button", "Change shortcut for Focus composer").is_some());
    assert!(!has_text(&h, copy::RECORDING_HINT));
    assert_eq!(h.state().shortcut_recording_calls, vec![true, false]);
}

/// ts: unmounting the settings page asks main to release recorder suspension
#[test]
fn unmounting_the_settings_page_asks_main_to_release_recorder_suspension() {
    // Switching away from Keyboard shortcuts to another Settings section releases suspension.
    let mut h = mount_shell(FakeSettingsHost::new(SettingsSection::Shortcut));
    let rec_key = record_key(CommandId::ComposerFocus);
    assert!(h.click(&rec_key));
    h.settle();
    assert_eq!(h.state().shortcut_recording_calls, vec![true]);

    assert!(h.click(&nav_key(SettingsPageId::Appearance)));
    h.settle();
    assert_eq!(h.state().ui.shortcut_editor.recording, None);
    assert_eq!(h.state().shortcut_recording_calls.last(), Some(&false));

    // Leaving Settings altogether via Back to app also releases suspension.
    let mut h2 = mount_shell(FakeSettingsHost::new(SettingsSection::Shortcut));
    assert!(h2.click(&rec_key));
    h2.settle();
    assert_eq!(h2.state().shortcut_recording_calls, vec![true]);

    assert!(h2.click(BACK_KEY));
    h2.settle();
    assert_eq!(h2.state().ui.shortcut_editor.recording, None);
    assert_eq!(h2.state().shortcut_recording_calls.last(), Some(&false));
}
