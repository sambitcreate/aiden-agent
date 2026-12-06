//! port-of: renderer/components/usage-data.test.tsx

use aiden_feature_settings::UsageDataStatus;
use aiden_feature_settings::about::{USAGE_SWITCH_KEY, WHATS_SENT_CLOSE_KEY, WHATS_SENT_VIEW_KEY};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;

use crate::{has_text, mount_about, mount_shell, states, text_under};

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

/// ts: What's sent lists the real events and their allowed values
#[test]
fn whats_sent_lists_the_real_events_and_their_allowed_values() {
    let mut h = mount_shell(host(status(true, false)));
    assert!(h.by_role("button", "View").is_some());
    assert!(h.click(WHATS_SENT_VIEW_KEY));
    h.settle();
    let sheet = h.by_role("dialog", "What’s sent").expect("the What’s sent sheet");
    let sheet_text = text_under(&h, &sheet);
    let region = |name: &str| {
        let node = h.by_role("region", name).unwrap_or_else(|| panic!("region {name}"));
        assert!(node.info.path.starts_with(&format!("{}/", sheet.info.path)), "{name} sits inside the sheet");
        text_under(&h, &node)
    };
    let events = region("Events");
    assert!(events.contains("app_opened"), "{events}");
    assert!(events.contains("launch_kind: one of cold, after_update, after_crash"), "{events}");
    assert!(events.contains("web_search_used"), "{events}");
    let crashes = region("Crash and error reports");
    assert!(crashes.contains("app_crashed"), "{crashes}");
    assert!(!crashes.contains("app_opened"), "events are not listed as crash reports: {crashes}");
    let every = region("With every event");
    assert!(every.contains("app_version"), "{every}");
    assert!(sheet_text.contains("Never sent: chats, prompts, replies"), "{sheet_text}");
}

/// rust-only (`UsageDataSheet` over the shared `Dialog`, `confirmHidden`): View opens the live
/// registry sheet over Settings → About; its only action is a filled Close; Escape, Close, and
/// an outside press each dismiss it, leave Settings on About, return focus to View, and trigger
/// no host saves.
#[test]
fn about_whats_sent_sheet_uses_shared_dialog_and_dismisses_cleanly() {
    let mut h = mount_shell(host(status(true, false)));
    assert!(h.click(WHATS_SENT_VIEW_KEY));
    h.settle();
    let sheet = h.by_role("dialog", "What’s sent").expect("the What’s sent sheet");
    let in_sheet = |path: &str| path.starts_with(&format!("{}/", sheet.info.path));
    // `confirmHidden`: one footer action, the filled "Close" (no icon-only close).
    let buttons: Vec<_> = h.all_by_role("button").into_iter().filter(|b| in_sheet(&b.info.path)).collect();
    assert_eq!(buttons.len(), 1, "{:?}", buttons.iter().map(|b| b.key().to_owned()).collect::<Vec<_>>());
    assert!(buttons[0].key().ends_with(WHATS_SENT_CLOSE_KEY));
    assert_eq!(buttons[0].name(), Some("Close"));
    assert!(h.state().usage_calls.is_empty(), "showing the sheet saves nothing");
    // Radix moves focus into the open dialog (its only tabbable, Close).
    assert!(
        h.focused().is_some_and(|k| k.ends_with(WHATS_SENT_CLOSE_KEY)),
        "focus moves into the sheet: {:?}",
        h.focused()
    );

    // Escape closes the sheet and returns focus to View.
    h.press("Escape");
    h.settle();
    assert!(h.by_role("dialog", "What’s sent").is_none(), "Escape closes the sheet");
    assert!(h.focused().is_some_and(|k| k.ends_with(WHATS_SENT_VIEW_KEY)), "focus returns to View: {:?}", h.focused());

    // Close button closes the sheet and returns focus to View.
    assert!(h.click(WHATS_SENT_VIEW_KEY));
    h.settle();
    assert!(h.click(WHATS_SENT_CLOSE_KEY));
    h.settle();
    assert!(h.by_role("dialog", "What’s sent").is_none(), "Close closes the sheet");
    assert!(h.focused().is_some_and(|k| k.ends_with(WHATS_SENT_VIEW_KEY)), "focus returns to View: {:?}", h.focused());

    // Outside press closes the sheet too; no saves occurred.
    assert!(h.click(WHATS_SENT_VIEW_KEY));
    h.settle();
    let card = h.by_role("dialog", "What’s sent").expect("the sheet again");
    let (cx, _) = card.center();
    h.click_at(cx, 4.0);
    h.settle();
    assert!(h.by_role("dialog", "What’s sent").is_none(), "an outside press closes the sheet");
    assert!(h.state().usage_calls.is_empty());
}
