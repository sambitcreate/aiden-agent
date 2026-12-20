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

/// Settings → About → Crash capture: a failure keeps the question open; success closes it and the
/// row says capture is on.
#[test]
fn crash_capture_turns_on_only_after_the_answer_and_a_failure_keeps_the_question() {
    use aiden_feature_settings::DiagnosticsStatusView;
    use aiden_feature_settings::about::{CRASH_DIALOG_KEY, CRASH_ENABLE_KEY, copy};
    use aiden_feature_settings::fake::FakeToast;
    let mut host = FakeSettingsHost::new(SettingsSection::About);
    host.diagnostics = Some(DiagnosticsStatusView {
        retained_bytes: 0,
        file_count: 0,
        oldest_at: None,
        sink_failed: false,
        dropped_writes: 0,
        quarantined_chats: 0,
        crash_capture_active: false,
        crash_dump_count: 1,
    });
    host.crash_capture_answer = Err("disk full".to_owned());
    let mut h = crate::mount_shell(host);
    let open =
        |h: &aiden_rune_test::Harness<FakeSettingsHost>| h.by_role("alertdialog", copy::CRASH_DIALOG_TITLE).is_some();
    h.focus(CRASH_ENABLE_KEY);
    h.press("Enter");
    h.settle();
    assert!(open(&h));
    h.click(&format!("{CRASH_DIALOG_KEY}-cancel"));
    h.settle();
    assert!(!open(&h));
    assert_eq!((h.state().crash_capture_requests, h.focused().as_deref()), (0, Some(CRASH_ENABLE_KEY)));

    h.click(CRASH_ENABLE_KEY);
    h.settle();
    h.click(&format!("{CRASH_DIALOG_KEY}-confirm"));
    h.settle();
    assert!(open(&h), "the person can try again");
    assert_eq!(h.state().crash_capture_requests, 1);
    assert_eq!(h.state().toasts, [FakeToast::Error("Aiden could not enable local crash capture.".to_owned())]);
    assert_eq!(
        h.by_key(&format!("{CRASH_DIALOG_KEY}-confirm")).and_then(|n| n.name().map(str::to_owned)).as_deref(),
        Some(copy::CRASH_DIALOG_CONFIRM)
    );
    assert!(!states(&h, &format!("{CRASH_DIALOG_KEY}-confirm")).iter().any(|state| state == "disabled"));

    // Closing after failure returns focus to the still-enabled row button.
    h.click(&format!("{CRASH_DIALOG_KEY}-cancel"));
    h.settle();
    assert!(!open(&h));
    assert_eq!(h.focused().as_deref(), Some(CRASH_ENABLE_KEY));
    assert_eq!(h.by_key(CRASH_ENABLE_KEY).and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("Enable…"));
    assert!(!states(&h, CRASH_ENABLE_KEY).iter().any(|state| state == "disabled"));

    h.update(|s, _| s.crash_capture_answer = Ok(()));
    h.click(CRASH_ENABLE_KEY);
    h.settle();
    assert!(open(&h));
    h.click(&format!("{CRASH_DIALOG_KEY}-confirm"));
    h.settle();
    assert!(!open(&h));
    assert_eq!(h.state().crash_capture_requests, 2);
    assert_eq!(
        h.state().toasts.last(),
        Some(&FakeToast::Success("Diagnostic mode is active until Aiden restarts.".to_owned()))
    );
    let button = h.by_key(CRASH_ENABLE_KEY).expect("the crash capture button");
    assert_eq!(button.name(), Some("Active until restart"));
    assert!(states(&h, CRASH_ENABLE_KEY).iter().any(|state| state == "disabled"));
    assert!(
        h.elements()
            .iter()
            .any(|e| { e.text.as_deref() == Some("Active until Aiden restarts. 1 local crash dump retained.") })
    );

    // A host without local diagnostics hides the Crash capture controls.
    let unsupported = crate::mount_shell(FakeSettingsHost::new(SettingsSection::About));
    assert!(unsupported.by_key(CRASH_ENABLE_KEY).is_none());
}
