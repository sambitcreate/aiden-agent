//! port-of: renderer/components/usage-data.test.tsx

use aiden_feature_onboarding::fake::{FakeCall, FakeOnboardingHost, snapshot};
use aiden_feature_onboarding::machine;
use aiden_feature_onboarding::view::{NEXT_KEY, USAGE_ROW_KEY, USAGE_SWITCH_KEY};
use aiden_feature_onboarding::{OnboardingHost, UsageDataView};
use aiden_rune_test::Harness;
use aiden_settings_core::onboarding::SatisfiedStep;

use crate::{mount, states, texts};

fn status(enabled: bool, has_key: bool, notice_pending: bool) -> UsageDataView {
    UsageDataView { enabled, env_disabled: false, has_key, notice_pending }
}

/// Onboarding opened on its last step, as an incomplete install with a profile and provider.
fn at_last_step(usage: Option<UsageDataView>) -> Harness<FakeOnboardingHost> {
    let mut host = FakeOnboardingHost::new();
    machine::loaded(&mut host, Ok(snapshot(SatisfiedStep::Provider, Some("openai"), true, true)));
    host.usage = usage;
    mount(host)
}

fn checked(h: &Harness<FakeOnboardingHost>) -> bool {
    states(h, USAGE_SWITCH_KEY).iter().any(|s| s == "checked")
}

/// ts: onboarding shows the row on, and turning it off saves the choice
#[test]
fn onboarding_shows_the_row_on_and_turning_it_off_saves_the_choice() {
    let mut h = at_last_step(Some(status(true, false, false)));
    let row = h.by_role("group", "Share anonymous usage and crash data").expect("usage row");
    assert!(row.key().ends_with(USAGE_ROW_KEY));
    assert!(texts(&h).iter().any(|t| t.contains("Never includes your chats, files or keys.")));
    assert!(h.by_role("switch", "Share anonymous usage and crash data").is_some());
    assert!(checked(&h));
    assert!(h.click(USAGE_SWITCH_KEY));
    h.settle();
    assert_eq!(h.state().calls_matching(|c| matches!(c, FakeCall::UsageEnabled(_))), [&FakeCall::UsageEnabled(false)]);
}

fn finish_case(usage: Option<UsageDataView>, displayed: bool) {
    let mut h = at_last_step(usage);
    let finish = h.by_role("button", "Start using Aiden").expect("finish button");
    assert!(finish.key().ends_with(NEXT_KEY));
    assert_eq!(checked(&h), displayed);
    h.click_node(&finish);
    h.settle();
    assert_eq!(h.state().calls_matching(|c| matches!(c, FakeCall::Outcome(..))).len(), 1);
    let marks = h.state().calls_matching(|c| matches!(c, FakeCall::MarkNoticeShown)).len();
    assert_eq!(marks, usize::from(displayed));
    assert!(!h.state().onboarding_ui().open);
}

/// ts: finishing onboarding with usage data ${label} acknowledges only a displayed on switch
/// (label: "loaded on")
#[test]
fn finishing_onboarding_with_usage_data_loaded_on_acknowledges_only_a_displayed_on_switch() {
    finish_case(Some(status(true, true, true)), true);
}

/// ts: finishing onboarding with usage data ${label} acknowledges only a displayed on switch
/// (label: "still loading")
#[test]
fn finishing_onboarding_with_usage_data_still_loading_acknowledges_only_a_displayed_on_switch() {
    finish_case(None, false);
}

/// ts: finishing onboarding with usage data ${label} acknowledges only a displayed on switch
/// (label: "failed read": the host reports no status after a failed read)
#[test]
fn finishing_onboarding_with_usage_data_failed_read_acknowledges_only_a_displayed_on_switch() {
    finish_case(None, false);
}

/// ts: finishing onboarding with usage data ${label} acknowledges only a displayed on switch
/// (label: "saved off")
#[test]
fn finishing_onboarding_with_usage_data_saved_off_acknowledges_only_a_displayed_on_switch() {
    finish_case(Some(status(false, true, false)), false);
}
