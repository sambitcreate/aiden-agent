//! port-of: renderer/components/settings/about-settings.test.tsx

use aiden_core::Platform;
use aiden_feature_settings::about::ONBOARDING_KEY;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_settings_core::SettingsSection;
use aiden_updater::{
    AppUpdateErrorKind, AppUpdateRestartRefusal, AppUpdateRestartResult, AppUpdateSnapshot, UpdateCapabilities,
    software_update_description, update_restart_error,
};

use crate::{mount_about, states};

/// ts: the About onboarding action stays text-only until it is opening
#[test]
fn the_about_onboarding_action_stays_text_only_until_it_is_opening() {
    // Behavioural form of the source grep: the button reads Show onboarding with no icon at
    // rest, and Opening… (disabled) while onboarding opens.
    let h = mount_about(FakeSettingsHost::new(SettingsSection::About));
    let button = h.by_key(ONBOARDING_KEY).expect("onboarding button");
    assert_eq!(button.name(), Some("Show onboarding"));
    assert!(!states(&h, ONBOARDING_KEY).iter().any(|s| s == "disabled"));

    let mut host = FakeSettingsHost::new(SettingsSection::About);
    host.ui.about.showing_onboarding = true;
    let h = mount_about(host);
    assert_eq!(h.by_key(ONBOARDING_KEY).and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("Opening…"));
}

fn caps(platform: Platform, app_updates: bool, app_update_needs_password: bool) -> UpdateCapabilities {
    UpdateCapabilities { platform, app_updates, app_update_needs_password }
}

/// ts: Software update text follows the install: Mac, updatable Linux, password-prompt Linux, or manual
#[test]
fn software_update_text_follows_the_install_mac_updatable_linux_password_prompt_linux_or_manual() {
    let ready = AppUpdateSnapshot::Ready { version: "0.67.0".to_owned() };
    let idle = AppUpdateSnapshot::Idle { version: None };
    let mac = caps(Platform::MacOs, true, false);
    let app_image = caps(Platform::Linux, true, false);
    let linux_package = caps(Platform::Linux, true, true);
    let manual_linux = caps(Platform::Linux, false, false);

    assert!(software_update_description(&idle, &mac).contains("signed updates"));
    // Linux updates are checked against the feed digest, never described as signed.
    for linux in [app_image, linux_package] {
        let text = software_update_description(&idle, &linux);
        assert!(!text.contains("signed") && !text.contains("AppImage"), "{text}");
        assert!(
            !software_update_description(&AppUpdateSnapshot::Checking { version: None }, &linux).contains("signed")
        );
        let error = AppUpdateSnapshot::Error { version: None, error: AppUpdateErrorKind::CheckFailed };
        assert!(!software_update_description(&error, &linux).contains("signed"));
    }
    assert_eq!(
        software_update_description(&ready, &app_image),
        "Aiden Agent 0.67.0 is ready. Restart to finish installing it."
    );
    assert_eq!(
        software_update_description(&ready, &linux_package),
        "Aiden Agent 0.67.0 is ready. Update and restart asks for your password to install it."
    );
    assert!(software_update_description(&ready, &manual_linux).contains("package manager"));
    assert!(software_update_description(&idle, &caps(Platform::Other, false, false)).contains("GitHub Releases"));
}

/// ts: a closed password prompt and a failed package install get their own messages
#[test]
fn a_closed_password_prompt_and_a_failed_package_install_get_their_own_messages() {
    assert_eq!(update_restart_error(AppUpdateRestartResult::Accepted), None);
    let cancelled = update_restart_error(AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::InstallCancelled));
    let failed = update_restart_error(AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::InstallFailed));
    assert!(cancelled.unwrap_or_default().contains("password prompt was closed"));
    assert!(failed.unwrap_or_default().contains("couldn’t install"));
    assert_ne!(cancelled, failed);
}

/// Settings → About → Reset asks first, stays open while it runs and keeps a failure in view.
#[test]
fn reset_asks_first_and_shows_why_it_failed() {
    use aiden_feature_settings::about::{RESET_DIALOG_KEY, RESET_KEY, copy};
    let mut h = crate::mount_shell(FakeSettingsHost::new(SettingsSection::About));
    // Reset is the page's last group.
    h.focus(RESET_KEY);
    h.press("Enter");
    h.settle();
    assert!(h.by_role("alertdialog", copy::RESET_DIALOG_TITLE).is_some());
    assert_eq!(h.state().resets, 0, "nothing is cleared before the answer");
    h.click(&format!("{RESET_DIALOG_KEY}-cancel"));
    h.settle();
    assert!(h.by_role("alertdialog", copy::RESET_DIALOG_TITLE).is_none());
    assert_eq!((h.state().resets, h.focused().as_deref()), (0, Some(RESET_KEY)));

    h.update(|s, _| s.reset_answer = Err("Some setup data could not be cleared.".to_owned()));
    h.click(RESET_KEY);
    h.settle();
    h.click(&format!("{RESET_DIALOG_KEY}-confirm"));
    h.settle();
    assert_eq!(h.state().resets, 1);
    assert!(h.by_role("alert", "Some setup data could not be cleared.").is_some(), "the reason stays in the question");
    assert!(!h.state().ui.about.resetting);

    // Once the host takes it on, the question is busy until the app restarts.
    h.update(|s, _| s.reset_answer = Ok(true));
    h.click(&format!("{RESET_DIALOG_KEY}-confirm"));
    h.settle();
    assert_eq!(h.state().resets, 2);
    assert!(states(&h, &format!("{RESET_DIALOG_KEY}-confirm")).iter().any(|state| state == "disabled"));
    assert!(h.by_role("button", copy::RESETTING).is_some());
}
