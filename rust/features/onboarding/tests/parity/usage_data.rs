//! port-of: renderer/components/usage-data.test.tsx

use aiden_feature_onboarding::fake::{FakeCall, FakeOnboardingHost, snapshot};
use aiden_feature_onboarding::machine;
use aiden_feature_onboarding::view::{
    CHECKING_KEY, NEXT_KEY, NOTICE_DISMISS_KEY, NOTICE_OK_KEY, NOTICE_TURN_OFF_KEY, USAGE_ROW_KEY,
    USAGE_SHEET_CLOSE_KEY, USAGE_SHEET_LINK_KEY, USAGE_SWITCH_KEY,
};
use aiden_feature_onboarding::{OnboardingHost, UsageDataView};
use aiden_rune_test::Harness;
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingSnapshot, OnboardingState, SatisfiedStep};

use crate::{mount, states};

fn status(enabled: bool, has_key: bool, notice_pending: bool) -> UsageDataView {
    UsageDataView { enabled, env_disabled: false, has_key, notice_pending }
}

/// Onboarding opened on Step 1 (`Identity & Theme`), where the usage-data row now lives (`#1047`).
fn at_first_step(usage: Option<UsageDataView>) -> Harness<FakeOnboardingHost> {
    let mut host = FakeOnboardingHost::new();
    host.usage = usage;
    machine::loaded(&mut host, Ok(snapshot(SatisfiedStep::None, None, false, false)));
    mount(host)
}

fn checked(h: &Harness<FakeOnboardingHost>) -> bool {
    states(h, USAGE_SWITCH_KEY).iter().any(|s| s == "checked")
}

/// ts: onboarding shows the row on, and turning it off saves the choice
#[test]
fn onboarding_shows_the_row_on_and_turning_it_off_saves_the_choice() {
    let mut h = at_first_step(Some(status(true, false, false)));
    let row = h.by_role("group", "Share anonymous usage and crash data").expect("usage row");
    assert!(row.key().ends_with(USAGE_ROW_KEY));
    // `within(row)`: the note and the switch belong to this row, not elsewhere in the step.
    let inside = |path: &str| path.starts_with(&format!("{}/", row.info.path));
    let row_text: String =
        h.elements().into_iter().filter(|e| inside(&e.path)).filter_map(|e| e.text).collect::<Vec<_>>().join(" ");
    assert!(row_text.contains("Never includes your chats, files or keys."), "{row_text}");
    let whats_sent = h.by_role("button", "What’s sent").expect("the row's What’s sent link");
    assert!(inside(&whats_sent.info.path), "the What’s sent link sits in the row");
    let switch = h.by_role("switch", "Share anonymous usage and crash data").expect("the row's switch");
    assert!(inside(&switch.info.path), "the switch sits in the row");
    assert!(checked(&h));
    assert!(h.click(USAGE_SWITCH_KEY));
    h.settle();
    assert_eq!(h.state().calls_matching(|c| matches!(c, FakeCall::UsageEnabled(_))), [&FakeCall::UsageEnabled(false)]);
}

/// rust-only (`UsageDataSheetLink layer="onboarding"` over the shared `Dialog`, `confirmHidden`):
/// the row's link opens the live registry sheet over setup; its only action is a filled Close;
/// Escape and Close each dismiss it, leave setup open and return focus to the link; showing it
/// saves nothing and answers nothing.
#[test]
fn the_rows_whats_sent_link_opens_the_registry_sheet_that_escape_and_close_dismiss() {
    let mut h = at_first_step(Some(status(true, false, false)));
    let calls_before = h.state().calls.len();
    assert!(h.click(USAGE_SHEET_LINK_KEY));
    h.settle();
    let sheet = h.by_role("dialog", "What’s sent").expect("the sheet");
    let in_sheet = |path: &str| path.starts_with(&format!("{}/", sheet.info.path));
    let region_text = |h: &Harness<FakeOnboardingHost>, name: &str| {
        let region = h.by_role("region", name).unwrap_or_else(|| panic!("region {name}"));
        assert!(in_sheet(&region.info.path), "{name} belongs to the sheet");
        h.elements()
            .into_iter()
            .filter(|e| e.path.starts_with(&format!("{}/", region.info.path)))
            .filter_map(|e| e.text)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let events = region_text(&h, "Events");
    assert!(events.contains("app_opened"), "{events}");
    assert!(events.contains("launch_kind: one of cold, after_update, after_crash"), "{events}");
    assert!(!events.contains("app_crashed"), "crashes have their own section: {events}");
    assert!(region_text(&h, "Crash and error reports").contains("app_crashed"));
    assert!(region_text(&h, "With every event").contains("app_version"));
    // `confirmHidden`: one footer action, the filled "Close" (no icon-only close).
    let buttons: Vec<_> = h.all_by_role("button").into_iter().filter(|b| in_sheet(&b.info.path)).collect();
    assert_eq!(buttons.len(), 1, "{:?}", buttons.iter().map(|b| b.key().to_owned()).collect::<Vec<_>>());
    assert!(buttons[0].key().ends_with(USAGE_SHEET_CLOSE_KEY));
    assert_eq!(buttons[0].name(), Some("Close"));
    assert_eq!(h.state().calls.len(), calls_before, "showing the sheet saves and answers nothing");

    h.press("Escape");
    h.settle();
    assert!(h.by_role("dialog", "What’s sent").is_none(), "Escape closes the sheet");
    assert!(h.state().onboarding_ui().open, "Escape on the sheet leaves setup open");
    assert!(
        h.focused().is_some_and(|k| k.ends_with(USAGE_SHEET_LINK_KEY)),
        "focus returns to the link: {:?}",
        h.focused()
    );

    assert!(h.click(USAGE_SHEET_LINK_KEY));
    h.settle();
    assert!(h.click(USAGE_SHEET_CLOSE_KEY));
    h.settle();
    assert!(h.by_role("dialog", "What’s sent").is_none(), "Close closes the sheet");
    assert!(h.state().onboarding_ui().open);
    assert!(
        h.focused().is_some_and(|k| k.ends_with(USAGE_SHEET_LINK_KEY)),
        "focus returns to the link: {:?}",
        h.focused()
    );

    // A press outside the card (Radix `onPointerDownOutside`) closes it too; setup stays.
    assert!(h.click(USAGE_SHEET_LINK_KEY));
    h.settle();
    let card = h.by_role("dialog", "What’s sent").expect("the sheet again");
    let (cx, _) = card.center();
    h.click_at(cx, 4.0);
    h.settle();
    assert!(h.by_role("dialog", "What’s sent").is_none(), "an outside press closes the sheet");
    assert!(h.state().onboarding_ui().open);
    assert_eq!(h.state().calls.len(), calls_before);
}

fn finish_case(usage: Option<UsageDataView>, displayed: bool) {
    let mut h = at_first_step(usage);
    assert_eq!(checked(&h), displayed);
    h.update(|s, tx| {
        s.ui.name = rune::TextEdit::new("Ada");
        machine::next(s, tx);
        machine::skip_provider(s, tx);
    });
    h.settle();
    let finish = h.by_role("button", "Start using Aiden").expect("finish button");
    assert!(finish.key().ends_with(NEXT_KEY));
    h.click_node(&finish);
    h.settle();
    assert_eq!(h.state().calls_matching(|c| matches!(c, FakeCall::Outcome(..))).len(), 1);
    let marks = h.state().calls_matching(|c| matches!(c, FakeCall::MarkNoticeShown)).len();
    assert_eq!(marks, usize::from(displayed));
    assert!(!h.state().onboarding_ui().open);
}

/// ts: resuming onboarding directly on Step 3 without displaying Step 1 does not acknowledge the usage notice
/// rust-only (`#1047`): resuming directly on Step 3 without displaying Step 1 never acknowledges
/// the usage-data notice.
#[test]
fn resuming_directly_on_step_3_without_displaying_step_1_does_not_acknowledge_usage_notice() {
    let mut host = FakeOnboardingHost::new();
    host.usage = Some(status(true, true, true));
    machine::loaded(&mut host, Ok(snapshot(SatisfiedStep::Provider, Some("openai"), true, true)));
    let mut h = mount(host);
    let finish = h.by_role("button", "Start using Aiden").expect("finish button");
    h.click_node(&finish);
    h.settle();
    assert_eq!(h.state().calls_matching(|c| matches!(c, FakeCall::Outcome(..))).len(), 1);
    assert_eq!(h.state().calls_matching(|c| matches!(c, FakeCall::MarkNoticeShown)).len(), 0);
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

const NOTICE_LABEL: &str = "Aiden now shares anonymous usage data";

fn snapshot_with_outcome(outcome: OnboardingOutcome) -> OnboardingSnapshot {
    OnboardingSnapshot {
        state: OnboardingState {
            outcome,
            last_satisfied_step: if outcome == OnboardingOutcome::Incomplete {
                SatisfiedStep::None
            } else {
                SatisfiedStep::Tour
            },
            selected_provider_id: None,
        },
        profile_ready: true,
        provider_ready: true,
    }
}

fn completed_host(usage: UsageDataView) -> FakeOnboardingHost {
    let mut host = FakeOnboardingHost::new();
    machine::loaded(&mut host, Ok(snapshot_with_outcome(OnboardingOutcome::Completed)));
    host.usage = Some(usage);
    host
}

fn notice_button_case(button_label: &str, button_key: &str, expected_choice: &str) {
    let mut h = mount(completed_host(status(true, true, true)));
    assert!(h.by_role("region", NOTICE_LABEL).is_some());
    assert!(h.by_role("button", button_label).is_some());
    assert!(h.click(button_key));
    h.settle();
    assert_eq!(
        h.state().calls_matching(|c| matches!(c, FakeCall::MarkNoticeChoice(_))),
        [&FakeCall::MarkNoticeChoice(expected_choice.to_owned())]
    );
    assert!(h.by_role("region", NOTICE_LABEL).is_none());
}

/// ts: the one-time notice records ${button} as "${choice}" and goes away
/// (button: "OK", choice: "ok")
#[test]
fn the_one_time_notice_records_ok_and_goes_away() {
    notice_button_case("OK", NOTICE_OK_KEY, "ok");
}

/// ts: the one-time notice records ${button} as "${choice}" and goes away
/// (button: "Turn off", choice: "turn-off")
#[test]
fn the_one_time_notice_records_turn_off_and_goes_away() {
    notice_button_case("Turn off", NOTICE_TURN_OFF_KEY, "turn-off");
}

/// ts: the one-time notice records ${button} as "${choice}" and goes away
/// (button: "Dismiss", choice: "ok")
#[test]
fn the_one_time_notice_records_dismiss_and_goes_away() {
    notice_button_case("Dismiss", NOTICE_DISMISS_KEY, "ok");
}

/// ts: changing the Settings switch while the notice is open closes it without answering it
#[test]
fn changing_the_settings_switch_while_the_notice_is_open_closes_it_without_answering_it() {
    let mut h = mount(completed_host(status(true, true, true)));
    assert!(h.by_role("region", NOTICE_LABEL).is_some());
    h.update(|s, _tx| {
        assert!(s.set_usage_data_enabled(false).is_ok());
    });
    h.settle();
    assert_eq!(h.state().calls_matching(|c| matches!(c, FakeCall::UsageEnabled(_))), [&FakeCall::UsageEnabled(false)]);
    assert!(h.by_role("region", NOTICE_LABEL).is_none());
    assert!(h.state().calls_matching(|c| matches!(c, FakeCall::MarkNoticeChoice(_))).is_empty());
}

/// ts: the notice stays hidden when main has nothing pending
#[test]
fn the_notice_stays_hidden_when_main_has_nothing_pending() {
    let h = mount(completed_host(status(true, true, false)));
    assert!(h.by_role("region", NOTICE_LABEL).is_none());
}

fn launch_notice_case(outcome: OnboardingOutcome) {
    let mut host = FakeOnboardingHost::new();
    machine::loaded(&mut host, Ok(snapshot_with_outcome(outcome)));
    host.usage = Some(status(true, true, true));
    let mut h = mount(host);
    assert!(h.by_role("region", NOTICE_LABEL).is_some());
    assert!(h.click(NOTICE_OK_KEY));
    h.settle();
    assert_eq!(
        h.state().calls_matching(|c| matches!(c, FakeCall::MarkNoticeChoice(_))),
        [&FakeCall::MarkNoticeChoice("ok".to_owned())]
    );
    assert!(h.by_role("region", NOTICE_LABEL).is_none());
}

/// ts: an install that already ${outcome === "completed" ? "finished" : "deferred"} onboarding gets the one-time notice on launch
/// (outcome: "completed")
#[test]
fn an_install_that_already_finished_onboarding_gets_the_one_time_notice_on_launch() {
    launch_notice_case(OnboardingOutcome::Completed);
}

/// ts: an install that already ${outcome === "completed" ? "finished" : "deferred"} onboarding gets the one-time notice on launch
/// (outcome: "deferred")
#[test]
fn an_install_that_already_deferred_onboarding_gets_the_one_time_notice_on_launch() {
    launch_notice_case(OnboardingOutcome::Deferred);
}

/// ts: a new install sees onboarding instead of the notice, and reopening onboarding hides it
#[test]
fn a_new_install_sees_onboarding_instead_of_the_notice_and_reopening_onboarding_hides_it() {
    let mut incomplete = FakeOnboardingHost::new();
    machine::loaded(&mut incomplete, Ok(snapshot_with_outcome(OnboardingOutcome::Incomplete)));
    incomplete.usage = Some(status(true, true, true));
    let h_new = mount(incomplete);
    assert!(h_new.by_role("region", NOTICE_LABEL).is_none());

    let mut h_done = mount(completed_host(status(true, true, true)));
    assert!(h_done.by_role("region", NOTICE_LABEL).is_some());
    h_done.update(|s, _tx| machine::reopen(s));
    h_done.settle();
    assert!(h_done.by_role("region", NOTICE_LABEL).is_none());
}

/// ts: waitForOnboardingActiveCheck waits for the initial main-process check before unblocking navigation
#[test]
fn wait_for_onboarding_active_check_waits_for_the_initial_main_process_check_before_unblocking_navigation() {
    let mut host = FakeOnboardingHost::new();
    host.ui.state_ready = false;
    host.ui.open = true;
    let mut h = mount(host);
    assert!(machine::is_checking(h.state()));
    assert!(machine::is_active(h.state()));
    assert!(h.by_key(CHECKING_KEY).is_some());

    h.update(|s, _tx| machine::loaded(s, Ok(snapshot_with_outcome(OnboardingOutcome::Completed))));
    h.settle();
    assert!(!machine::is_checking(h.state()));
    assert!(!machine::is_active(h.state()));
    assert!(h.by_key(CHECKING_KEY).is_none());
}
