//! port-of: tests/e2e/usage-data.spec.ts

use std::path::{Path, PathBuf};

use aiden_e2e::{AppHarness, Options, read_json};
use aiden_json::Value;

/// `USAGE_SWITCH`.
const USAGE_SWITCH: &str = "Share anonymous usage and crash data";

/// `storedUsageDataEnabled`: the raw `analytics.enabled` in a settings file. Only a missing file
/// is "pending" (undefined); a broken file and a directory are read errors.
fn stored_usage_data_enabled(path: &Path) -> Result<Option<bool>, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let value = aiden_json::parse(&text).map_err(|error| error.to_string())?;
            Ok(value.get("analytics").and_then(|analytics| analytics.get("enabled")).and_then(Value::as_bool))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// `openDiagnosticsSettings`: Settings → Storage & About → About.
fn open_diagnostics_settings(app: &mut AppHarness) {
    app.click_button("Settings");
    click_settings_nav(app, "Storage & About");
    app.wait_until("About tab", |a| a.role("tab", "About").is_some());
    app.click_role("tab", "About");
    app.wait_until("the Usage data group", |a| a.role("switch", USAGE_SWITCH).is_some());
}

/// Clicks a Settings nav destination, first scrolling the nav as Playwright does when the list is
/// taller than the window (About sits near the foot once every ported page is listed).
fn click_settings_nav(app: &mut AppHarness, name: &str) {
    app.h.settle();
    if app.button(name).is_some_and(|node| !app.hittable(&node)) {
        app.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button(name);
}

fn settings_file(app: &AppHarness) -> PathBuf {
    app.paths().user_data.join("settings.json")
}

/// ts: fresh consent-file polling treats only a missing file as pending
#[test]
fn fresh_consent_file_polling_treats_only_a_missing_file_as_pending() {
    let root = aiden_testkit::TempRoot::new();
    let settings_file = root.path().join("out").join("settings.json");
    std::fs::create_dir_all(settings_file.parent().unwrap()).unwrap();
    assert_eq!(stored_usage_data_enabled(&settings_file), Ok(None), "a missing file is pending");

    std::fs::write(&settings_file, r#"{"analytics":{"enabled":false}}"#).unwrap();
    assert_eq!(stored_usage_data_enabled(&settings_file), Ok(Some(false)));

    std::fs::write(&settings_file, "{broken").unwrap();
    let broken = stored_usage_data_enabled(&settings_file);
    assert!(broken.is_err(), "broken JSON is an error, not pending: {broken:?}");

    let directory = root.path().join("settings-directory");
    std::fs::create_dir_all(&directory).unwrap();
    let unreadable = stored_usage_data_enabled(&directory);
    assert!(unreadable.is_err(), "a directory is a read error, not pending: {unreadable:?}");
}

/// ts: is on in onboarding, and turning it off in Settings survives relaunch
#[test]
fn is_on_in_onboarding_and_turning_it_off_in_settings_survives_relaunch() {
    let mut app = AppHarness::launch(Options::default().empty());
    app.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden").is_some());
    app.wait_until("the usage-data switch", |a| a.role("switch", USAGE_SWITCH).is_some());
    assert!(app.has_state("switch", USAGE_SWITCH, "checked"), "usage data starts on in onboarding");
    // The row's "What’s sent" link opens the live registry sheet over setup.
    app.click_button("What’s sent");
    app.wait_until("the What’s sent sheet", |a| a.role("dialog", "What’s sent").is_some());
    assert!(app.has_text("app_opened"), "the sheet lists the registry's events");
    app.click_button("Close");
    app.wait_until("the What’s sent sheet to close", |a| a.role("dialog", "What’s sent").is_none());

    app.fill("onboarding-name", aiden_e2e::E2E_PROFILE_NAME);
    app.click_starting("button", "Continue");
    app.wait_until("heading \"Connect your AI\"", |a| a.role("heading", "Connect your AI").is_some());
    app.connect_onboarding_lm_studio();

    app.click_button("Start using Aiden");
    app.wait_until("the setup dialog to close", |a| a.role("dialog", "Set up Aiden").is_none());
    // A new install answered the question in onboarding, so the upgrade notice never appears.
    assert!(app.role("region", "Aiden now shares anonymous usage data").is_none());

    open_diagnostics_settings(&mut app);
    assert!(app.has_state("switch", USAGE_SWITCH, "checked"), "the About switch reads the consent");
    app.click_role("switch", USAGE_SWITCH);
    assert!(!app.has_state("switch", USAGE_SWITCH, "checked"));
    app.wait_until("the consent file", |a| stored_usage_data_enabled(&settings_file(a)) == Ok(Some(false)));
    let stored = read_json(&settings_file(&app));
    assert_eq!(stored.get("analytics").and_then(|a| a.get("enabled")).and_then(Value::as_bool), Some(false));

    let mut app = app.relaunch();
    open_diagnostics_settings(&mut app);
    assert!(!app.has_state("switch", USAGE_SWITCH, "checked"), "off survives relaunch");
}
