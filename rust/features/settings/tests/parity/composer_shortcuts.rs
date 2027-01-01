//! port-of: renderer/components/keyboard-shortcuts-dialog.test.tsx
//!
//! Settings, Keyboard shortcuts: the message box's own keys.

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::shortcuts::{COMPOSER_GROUP_KEY, REPLACE_KEY, copy, record_key};
use aiden_keymap::CommandId;
use aiden_settings_core::SettingsSection;

use crate::shortcut_settings::text_under;
use crate::{has_text, mount_shortcuts};

/// ts: Settings shows Composer shortcuts as editable rows, records bare Return, and offers one-click Replace on conflict
#[test]
fn composer_keys_are_editable_rows_that_record_a_bare_return_and_offer_replace() {
    let mut h = mount_shortcuts(FakeSettingsHost::new(SettingsSection::Shortcut));
    assert!(h.by_role("heading", copy::COMPOSER).is_some());
    let group = text_under(&h, COMPOSER_GROUP_KEY);
    for title in ["Send message", "Insert new line", "Alternate busy send"] {
        assert!(group.contains(title), "{title}: {group}");
    }
    assert!(!group.contains("Focus composer") && !has_text(&h, "Send / new line"));

    // A press of Return on the recorder is the new key, not another press of the button.
    let enter = || rune::KeyEvent { key: rune::Key::Enter, mods: rune::Mods::default() };
    let recorder = record_key(CommandId::ComposerNewline);
    assert!(h.click(&recorder));
    h.settle();
    assert!(has_text(&h, copy::COMPOSER_RECORDING_HINT) && !has_text(&h, copy::RECORDING_HINT));
    h.focus(&recorder);
    h.rt.key(enter());
    h.settle();
    assert!(has_text(&h, "↩ is already used by Send message."));
    assert!(h.click(REPLACE_KEY));
    h.settle();
    assert_eq!(h.state().effective_binding(CommandId::ComposerNewline).as_deref(), Some("Return"));
    assert_eq!(h.state().effective_binding(CommandId::ComposerSubmit), None);
    assert!(h.by_role("switch", "Enable Send message").is_some());

    // Any other command still needs a modifier, so Return there records nothing.
    let changes = h.state().shortcut_mutations.len();
    let recorder = record_key(CommandId::ChatSearch);
    assert!(h.click(&recorder));
    h.settle();
    assert!(has_text(&h, copy::RECORDING_HINT));
    h.focus(&recorder);
    h.rt.key(enter());
    h.settle();
    assert_eq!(h.state().shortcut_mutations.len(), changes);
    assert!(h.by_role("button", "Recording shortcut for Search chats").is_some());
}
