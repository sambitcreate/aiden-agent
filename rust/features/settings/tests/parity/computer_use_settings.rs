//! port-of: renderer/components/settings/computer-use-settings.test.tsx

use aiden_computer_use::platform::{ComputerUsePermissions, ComputerUseState, ComputerUseStatus};
use aiden_feature_settings::computer_use::{
    ALWAYS_ALLOW_SWITCH_KEY, ENABLE_SWITCH_KEY, FORM_FILL_REMOVE_KEY, RESET_GRANTS_KEY,
};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_json::json;
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;

use crate::{has_text, mount_shell, states};

const ALWAYS_ALLOW_NAME: &str = "Always allow Computer Use in every chat";

fn cu_status(enabled: bool) -> ComputerUseStatus {
    ComputerUseStatus {
        enabled,
        beta: true,
        state: if enabled { ComputerUseState::Ready } else { ComputerUseState::Disabled },
        detail: if enabled { "Computer Use is ready.".to_owned() } else { "Computer Use is off.".to_owned() },
        ready: enabled,
        available: true,
        retryable: false,
        can_request_permissions: false,
        driver_version: None,
        permissions: ComputerUsePermissions { accessibility: Some(enabled), screen_recording: Some(enabled) },
    }
}

fn mount_cu(settings: aiden_json::Value, form_fill_state: &str) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::ComputerUse).with_settings(&settings);
    host.capabilities.computer_use = true;
    host.capabilities.ported = aiden_settings_core::SectionSet::ALL;
    let enabled = settings.get("computerUseEnabled").and_then(aiden_json::Value::as_bool).unwrap_or(false);
    host.computer_use_status = Some(Ok(cu_status(enabled)));
    host.form_fill_model_state = Some(form_fill_state.to_owned());
    let mut h = mount_shell(host);
    h.settle();
    h
}

/// ts: Always allow is off by default and turning it on saves the setting
#[test]
fn always_allow_is_off_by_default_and_turning_it_on_saves_the_setting() {
    let mut h = mount_cu(json!({ "computerUseEnabled": true }), "not-downloaded");
    let toggle = h.by_role("switch", ALWAYS_ALLOW_NAME).expect("Always allow switch");
    assert!(!states(&h, toggle.key()).iter().any(|s| s == "checked"));

    h.click(ALWAYS_ALLOW_SWITCH_KEY);
    assert_eq!(h.state().settings_saves, vec![json!({ "computerUseAlwaysAllow": true })]);
    assert!(states(&h, ALWAYS_ALLOW_SWITCH_KEY).iter().any(|s| s == "checked"));
}

/// ts: a saved Always allow shows as on and can be turned off
#[test]
fn a_saved_always_allow_shows_as_on_and_can_be_turned_off() {
    let mut h = mount_cu(json!({ "computerUseEnabled": true, "computerUseAlwaysAllow": true }), "not-downloaded");
    let toggle = h.by_role("switch", ALWAYS_ALLOW_NAME).expect("Always allow switch");
    assert!(states(&h, toggle.key()).iter().any(|s| s == "checked"));

    h.click(ALWAYS_ALLOW_SWITCH_KEY);
    assert_eq!(h.state().settings_saves, vec![json!({ "computerUseAlwaysAllow": false })]);
    assert!(!states(&h, ALWAYS_ALLOW_SWITCH_KEY).iter().any(|s| s == "checked"));
}

/// ts: Always allow and resetting chat permissions are hidden while the beta is off
#[test]
fn always_allow_and_resetting_chat_permissions_are_hidden_while_the_beta_is_off() {
    let h = mount_cu(json!({ "computerUseEnabled": false, "computerUseAlwaysAllow": true }), "not-downloaded");
    assert!(h.by_role("switch", "Enable Computer Use beta").is_some());
    assert!(has_text(&h, "Off"));
    assert!(h.by_role("switch", ALWAYS_ALLOW_NAME).is_none());
    assert!(h.by_role("button", "Reset").is_none());
    assert!(h.by_key(ENABLE_SWITCH_KEY).is_some());
}

/// ts: resetting chat permissions clears grants and shows Always allow as off again
#[test]
fn resetting_chat_permissions_clears_grants_and_shows_always_allow_as_off_again() {
    let mut h = mount_cu(json!({ "computerUseEnabled": true, "computerUseAlwaysAllow": true }), "not-downloaded");
    assert!(states(&h, ALWAYS_ALLOW_SWITCH_KEY).iter().any(|s| s == "checked"));

    h.click(RESET_GRANTS_KEY);
    assert!(!states(&h, ALWAYS_ALLOW_SWITCH_KEY).iter().any(|s| s == "checked"));
    assert_eq!(h.state().computer_use_calls.iter().filter(|c| c.as_str() == "resetChatGrants").count(), 1);
    assert!(
        h.state().settings.as_ref().is_some_and(|s| {
            s.extra.get("computerUseAlwaysAllow").and_then(aiden_json::Value::as_bool) != Some(true)
        })
    );
}

/// ts: the form fill row appears only when there is a downloaded model to remove
#[test]
fn the_form_fill_row_appears_only_when_there_is_a_downloaded_model_to_remove() {
    let h = mount_cu(json!({ "computerUseEnabled": true }), "not-downloaded");
    assert!(h.by_role("switch", ALWAYS_ALLOW_NAME).is_some());
    assert!(!has_text(&h, "Form fill specialist"));
    assert!(h.by_role("button", "Remove model").is_none());

    let mut h2 = mount_cu(json!({ "computerUseEnabled": true }), "ready");
    assert!(h2.by_role("button", "Remove model").is_some());
    h2.click(FORM_FILL_REMOVE_KEY);
    assert!(h2.by_role("button", "Remove model").is_none());
}

/// Rust-only: the helper takes seconds to answer. The page draws what is under way and one press
/// asks once.
#[test]
fn the_page_shows_what_the_helper_was_asked_until_it_answers() {
    let disabled = |h: &Harness<FakeSettingsHost>, role: &str, name: &str| {
        let node = h.by_role(role, name).unwrap_or_else(|| panic!("{role} {name}"));
        states(h, node.key()).iter().any(|s| s == "disabled")
    };
    let mut h = mount_cu(json!({ "computerUseEnabled": true }), "not-downloaded");
    let mut asking = cu_status(true);
    (asking.ready, asking.can_request_permissions, asking.state) = (false, true, ComputerUseState::PermissionRequired);
    h.update(|s, _| s.computer_use_status = Some(Ok(asking)));
    h.settle();

    h.update(|s, _| s.computer_use_held = Some(Vec::new()));
    let request = h.by_role("button", "Open Mac permissions").expect("the button").key().to_owned();
    h.click(&request);
    assert!(disabled(&h, "button", "Requesting…"));
    h.click(&request);
    assert_eq!(h.state().computer_use_calls, ["requestPermissions"]);
    h.update(|s, _| s.computer_use_let_go());
    h.settle();
    assert!(!disabled(&h, "button", "Open Mac permissions"));

    h.update(|s, _| s.computer_use_held = Some(Vec::new()));
    h.click(ENABLE_SWITCH_KEY);
    assert!(states(&h, ENABLE_SWITCH_KEY).iter().any(|s| s == "disabled"));
    h.update(|s, _| s.computer_use_let_go());
    h.settle();
    assert!(!states(&h, ENABLE_SWITCH_KEY).iter().any(|s| s == "disabled"));
    assert_eq!(h.state().computer_use_calls, ["requestPermissions", "setEnabled false"]);
}

#[test]
fn snap_computer_use_settings_surfaces() {
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    let Some(dir) = env.get("AIDEN_SNAP_DIR") else { return };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).expect("create snap dir");

    fn shell_view(s: &FakeSettingsHost, cx: &mut rune::Cx<FakeSettingsHost>) -> rune::El {
        aiden_feature_settings::view(s, cx)
    }

    for dark in [false, true] {
        let suffix = if dark { "dark" } else { "light" };
        let mount_themed = |settings: aiden_json::Value, status: ComputerUseStatus, form_fill_state: &str| {
            let mut host = FakeSettingsHost::new(SettingsSection::ComputerUse).with_settings(&settings);
            host.dark = dark;
            host.capabilities.computer_use = true;
            host.capabilities.ported = aiden_settings_core::SectionSet::ALL;
            host.computer_use_status = Some(Ok(status));
            host.form_fill_model_state = Some(form_fill_state.to_owned());
            let mut h = Harness::mount(host, shell_view, (1120.0, 820.0), dark);
            h.settle();
            h
        };

        // 1. Off state + Enable dialog
        let mut h = mount_themed(json!({ "computerUseEnabled": false }), cu_status(false), "not-downloaded");
        if let Some(shot) = h.snap() {
            shot.write_png(&dir.join(format!("settings-cu-off-{suffix}.png"))).expect("write png");
        }
        h.click(ENABLE_SWITCH_KEY);
        h.settle();
        if let Some(shot) = h.snap() {
            shot.write_png(&dir.join(format!("settings-cu-dialog-{suffix}.png"))).expect("write png");
        }

        // 2. Enabled + Ready + Form fill model on disk
        let mut h_on = mount_themed(json!({ "computerUseEnabled": true }), cu_status(true), "ready");
        if let Some(shot) = h_on.snap() {
            shot.write_png(&dir.join(format!("settings-cu-on-{suffix}.png"))).expect("write png");
        }

        // 3. Enabled + Permission needed
        let perm_needed = ComputerUseStatus {
            enabled: true,
            beta: true,
            state: ComputerUseState::PermissionRequired,
            detail: "Allow Screen Recording for Aiden in System Settings.".to_owned(),
            ready: false,
            available: true,
            retryable: true,
            can_request_permissions: true,
            driver_version: None,
            permissions: ComputerUsePermissions { accessibility: Some(true), screen_recording: Some(false) },
        };
        let mut h_perm = mount_themed(json!({ "computerUseEnabled": true }), perm_needed, "not-downloaded");
        if let Some(shot) = h_perm.snap() {
            shot.write_png(&dir.join(format!("settings-cu-perm-needed-{suffix}.png"))).expect("write png");
        }
    }
}
