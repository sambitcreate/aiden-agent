//! port-of: renderer/components/usage-data.test.tsx

use aiden_feature_settings::UsageDataStatus;
use aiden_feature_settings::about::USAGE_SWITCH_KEY;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;

use crate::{has_text, mount_about, states};

const SWITCH: &str = "Share anonymous usage and crash data";

fn status(enabled: bool, env_disabled: bool) -> UsageDataStatus {
    UsageDataStatus { enabled, env_disabled, has_key: true, notice_pending: false }
}

fn checked(h: &Harness<FakeSettingsHost>) -> bool {
    states(h, USAGE_SWITCH_KEY).iter().any(|s| s == "checked")
}

fn host(status: UsageDataStatus) -> FakeSettingsHost {
    let mut host = FakeSettingsHost::new(SettingsSection::About);
    host.usage = Some(status);
    host
}

/// ts: the Settings switch shows the saved choice and turns usage data off
#[test]
fn the_settings_switch_shows_the_saved_choice_and_turns_usage_data_off() {
    let mut h = mount_about(host(status(true, false)));
    assert!(h.by_role("switch", SWITCH).is_some());
    assert!(checked(&h));
    assert!(h.click(USAGE_SWITCH_KEY));
    h.settle();
    assert_eq!(h.state().usage_calls, [false]);
    assert!(!checked(&h));
}

/// ts: a failed save puts the switch back and says so once
#[test]
fn a_failed_save_puts_the_switch_back_and_says_so_once() {
    let mut host = host(status(true, false));
    host.fail_usage_save = true;
    let mut h = mount_about(host);
    assert!(h.click(USAGE_SWITCH_KEY));
    h.settle();
    assert!(checked(&h));
    assert_eq!(h.state().errors(), ["Aiden could not save the usage data setting."]);
}

/// ts: an environment opt-out shows the switch off and locked, naming both variables
#[test]
fn an_environment_opt_out_shows_the_switch_off_and_locked_naming_both_variables() {
    let mut h = mount_about(host(status(true, true)));
    assert!(!checked(&h));
    assert!(states(&h, USAGE_SWITCH_KEY).iter().any(|s| s == "disabled"));
    assert!(has_text(&h, "Turned off by your environment (DO_NOT_TRACK or AIDEN_ANALYTICS)"));
    h.click(USAGE_SWITCH_KEY);
    h.settle();
    assert!(h.state().usage_calls.is_empty());
}
