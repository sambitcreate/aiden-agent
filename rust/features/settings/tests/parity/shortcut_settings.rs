//! port-of: renderer/components/settings/shortcut-settings.test.tsx

use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_keymap::CommandCapability;
use aiden_settings_core::SettingsSection;

use crate::{has_text, mount_shortcuts};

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
