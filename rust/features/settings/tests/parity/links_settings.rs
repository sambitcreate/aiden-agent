//! port-of: renderer/components/settings/links-settings.test.tsx
//!
//! The link choice as Preferences shows it ("Open chat links in"), which is where it is saved. The
//! rest of the file is ported in `features/browser/tests/parity/links_settings.rs`.

use aiden_feature_settings::appearance::BROWSER_LINK_OPENING_KEY;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;

use crate::{has_text, mount_shell};

/// Picks "System browser", the row under the chosen one, from the keyboard.
pub fn choose_system_browser(h: &mut Harness<FakeSettingsHost>) {
    h.focus(BROWSER_LINK_OPENING_KEY);
    h.press("Enter");
    h.settle();
    assert!(h.by_role("option", "System browser").is_some());
    h.press("ArrowDown");
    h.press("Enter");
    h.settle();
}

/// ts: a failed save restores the previous choice and offers Retry and Dismiss in SettingsSaveBanner
#[test]
fn a_failed_save_restores_the_previous_choice_and_offers_retry_and_dismiss_in_the_pages_banner() {
    let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
    host.browser_link_opening = Some("browser");
    host.fail_link_save = Some("disk full".to_owned());
    let mut h = mount_shell(host);
    h.settle();
    choose_system_browser(&mut h);
    let said = "Could not save Open chat links in. disk full";
    assert_eq!(h.state().browser_link_opening, Some("browser"));
    assert!(has_text(&h, said));
    assert!(h.state().errors().is_empty(), "no toast");

    assert!(h.click("appearance-status-dismiss"));
    h.settle();
    assert!(!has_text(&h, said));

    choose_system_browser(&mut h);
    h.update(|s, _| s.fail_link_save = None);
    assert!(h.click("appearance-status-retry"));
    h.settle();
    assert!(!has_text(&h, said));
    assert_eq!(h.state().browser_link_opening, Some("external"));
}
