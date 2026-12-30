//! port-of: renderer/components/settings/quick-chat-settings.test.tsx

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::quick_chat::{self, GROUP_KEY, KEEP_OPEN_KEY, MODE_KEY};
use aiden_json::{Object, json};
use aiden_rune_test::Harness;
use aiden_settings_core::{AppSettings, SettingsSection};
use rune::{Cx, El, col};

use crate::{states, text_under};

fn mount_quick_chat_settings(stored: Object) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
    host.settings = Some(AppSettings::from_object(&stored));
    host.stored = Some(stored);
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(quick_chat::section(s, &look))
    }
    let mut h = Harness::mount(host, view, (900.0, 600.0), false);
    // The card is closed until someone opens it (quick-chat-settings.tsx:78).
    assert!(h.by_key(MODE_KEY).is_none());
    assert!(h.click(GROUP_KEY));
    h.settle();
    h
}

/// The card's summary, by its button's name.
fn says(h: &Harness<FakeSettingsHost>, summary: &str) {
    assert!(h.by_role("button", &format!("Quick Chat {summary}")).is_some(), "the card says {summary}");
}

/// ts: QuickChatSettings defaults to Temporary and pinned mini-modal, and persists Switch toggles
#[test]
fn quick_chat_settings_defaults_to_temporary_and_pinned_mini_modal_and_persists_switch_toggles() {
    let mut h = mount_quick_chat_settings(Object::new());

    let mode_trigger = h.by_role("combobox", "Default Quick Chat mode").expect("mode combobox");
    assert!(
        text_under(&h, &mode_trigger).contains("Temporary"),
        "default mode should display Temporary, got: {}",
        text_under(&h, &mode_trigger)
    );

    let blur_switch =
        h.by_role("switch", "Keep mini-modal open when clicking outside").expect("keep open on blur switch");
    assert!(states(&h, KEEP_OPEN_KEY).iter().any(|s| s == "checked"), "switch defaults to checked");
    assert!(!states(&h, KEEP_OPEN_KEY).iter().any(|s| s == "disabled"), "switch is enabled once settings load");

    says(&h, "Temporary · Stays open");
    assert!(h.click(blur_switch.key()));
    says(&h, "Temporary · Hides on click outside");

    let saves = &h.state().settings_saves;
    assert_eq!(saves.len(), 1, "expected one settings:set call");
    assert_eq!(saves[0], json!({ "quickChatKeepOpenOnBlur": false }));
    assert!(!states(&h, KEEP_OPEN_KEY).iter().any(|s| s == "checked"), "switch unchecks after toggle");
    assert!(h.by_key(MODE_KEY).is_some());
}

/// ts: QuickChatSettings reflects stored quickChatDefaultPersistence and quickChatKeepOpenOnBlur values
#[test]
fn quick_chat_settings_reflects_stored_quick_chat_default_persistence_and_keep_open_on_blur_values() {
    let mut stored = Object::new();
    stored.insert("quickChatDefaultPersistence", "lastWorkspace".into());
    stored.insert("quickChatKeepOpenOnBlur", false.into());
    let h = mount_quick_chat_settings(stored);

    let mode_trigger = h.by_role("combobox", "Default Quick Chat mode").expect("mode combobox");
    assert!(
        text_under(&h, &mode_trigger).contains("Last used workspace"),
        "stored lastWorkspace should display Last used workspace, got: {}",
        text_under(&h, &mode_trigger)
    );
    let _blur_switch =
        h.by_role("switch", "Keep mini-modal open when clicking outside").expect("keep open on blur switch");
    assert!(!states(&h, KEEP_OPEN_KEY).iter().any(|s| s == "checked"), "stored false keeps switch unchecked");
    says(&h, "Last used workspace · Hides on click outside");
}

/// Rust-only: Quick Chat's own `SettingsSaveBanner`, which its React suite leaves to the app.
#[test]
fn a_quick_chat_change_that_does_not_save_waits_in_its_banner_for_retry() {
    let mut h = mount_quick_chat_settings(Object::new());
    h.update(|s, _| s.fail_settings_save = true);
    assert!(h.click(KEEP_OPEN_KEY));
    h.settle();
    assert!(crate::has_text(&h, "Couldn’t change whether Quick Chat stays open when clicking outside. disk full"));
    h.update(|s, _| s.fail_settings_save = false);
    let retry = h.by_role("button", "Retry").expect("Retry");
    assert!(h.click(retry.key()));
    h.settle();
    assert_eq!(h.state().settings_saves, [json!({ "quickChatKeepOpenOnBlur": false })]);
    assert!(h.by_role("button", "Retry").is_none());
}
