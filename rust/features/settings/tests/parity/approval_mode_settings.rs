//! port-of: renderer/components/settings/approval-mode-settings.test.tsx

use aiden_core::Platform;
use aiden_feature_settings::approvals::{CHILD_CHATS_KEY, GOT_IT_KEY, MODE_GROUP_KEY, NOTE_KEY};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use serde_json::json;

use crate::{a11y_node, checked_in, has_text, mount_approvals, radios_in};

fn host(settings: serde_json::Value) -> FakeSettingsHost {
    let value = aiden_json::Value::from(settings);
    FakeSettingsHost::new(SettingsSection::Approvals).with_settings(&value)
}

fn saves(h: &Harness<FakeSettingsHost>) -> Vec<serde_json::Value> {
    h.state().settings_saves.iter().map(|v| serde_json::to_value(v).expect("json")).collect()
}

fn radio(mode: &str) -> String {
    format!("{MODE_GROUP_KEY}-{mode}")
}

/// Text under the node keyed `key` (its own and its descendants' text runs).
fn text_within(h: &Harness<FakeSettingsHost>, key: &str) -> String {
    let Some(node) = h.by_key(key) else { return String::new() };
    let [x, y, w, hgt] = node.info.rect;
    h.elements()
        .into_iter()
        .filter(|e| {
            let [ex, ey, ew, eh] = e.rect;
            ex >= x && ey >= y && ex + ew <= x + w + 0.5 && ey + eh <= y + hgt + 0.5
        })
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join(" ")
}

/// ts: a fresh install with a usable model is on Auto, and choosing Ask saves it
#[test]
fn a_fresh_install_with_a_usable_model_is_on_auto_and_choosing_ask_saves_it() {
    let mut h = mount_approvals(host(json!({ "approvalModeOrigin": "fresh" })));
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Auto"));
    assert_eq!(radios_in(&h, MODE_GROUP_KEY), ["Auto", "Ask", "Never ask"]);
    assert!(has_text(&h, "A model approves routine actions and asks you about the rest."));
    assert!(h.click(&radio("ask")));
    h.settle();
    assert_eq!(saves(&h), [json!({ "approvalMode": "ask" })]);
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Ask"));
}

/// ts: with no usable model Auto is hidden and the mode reads Ask
#[test]
fn with_no_usable_model_auto_is_hidden_and_the_mode_reads_ask() {
    let mut host = host(json!({ "approvalMode": "auto" }));
    host.usable = Some(false);
    let h = mount_approvals(host);
    assert_eq!(radios_in(&h, MODE_GROUP_KEY), ["Ask", "Never ask"]);
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Ask"));
    assert!(has_text(&h, "Auto appears once a model is connected in Providers."));
}

/// ts: a failed save puts the mode back
#[test]
fn a_failed_save_puts_the_mode_back() {
    let mut host = host(json!({ "approvalMode": "ask" }));
    host.fail_settings_save = true;
    let mut h = mount_approvals(host);
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Ask"));
    assert!(h.click(&radio("never")));
    h.settle();
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Ask"));
    assert_eq!(h.state().errors(), ["Couldn't change approvals."]);
}

/// ts: on Linux the modes and What changed name the computer, not a Mac
#[test]
fn on_linux_the_modes_and_what_changed_name_the_computer_not_a_mac() {
    let mut host = host(json!({ "approvalMode": "ask", "approvalModeOrigin": "upgrade" }));
    host.platform = Platform::Linux;
    let h = mount_approvals(host);
    assert!(text_within(&h, MODE_GROUP_KEY).contains("Runs commands on your computer"));
    assert!(h.by_role("note", "What changed").is_some());
    assert!(text_within(&h, NOTE_KEY).contains("one mode for this computer"));
    let mac = regex_free_word(&crate::texts(&h).join(" "), "Mac");
    assert!(!mac, "no text names a Mac");
}

/// `\bMac\b` without a regex dependency.
fn regex_free_word(haystack: &str, word: &str) -> bool {
    haystack.split(|c: char| !c.is_alphanumeric()).any(|w| w == word)
}

/// ts: an upgraded install sees What changed once; Got it hides it for good
#[test]
fn an_upgraded_install_sees_what_changed_once_got_it_hides_it_for_good() {
    let mut h = mount_approvals(host(json!({ "approvalMode": "ask", "approvalModeOrigin": "upgrade" })));
    assert!(a11y_node(&h, NOTE_KEY).is_some());
    assert!(text_within(&h, NOTE_KEY).contains("You're on Ask, so Aiden asks as before"));
    assert!(h.click(GOT_IT_KEY));
    h.settle();
    assert_eq!(saves(&h), [json!({ "approvalChangesSeen": true })]);
    assert!(h.by_role("note", "What changed").is_none());

    let h = mount_approvals(host(json!({ "approvalModeOrigin": "fresh" })));
    assert!(h.by_role("note", "What changed").is_none());
}

/// ts: the Approval model setting says the actions it reviews are sent to that model
#[test]
fn the_approval_model_setting_says_the_actions_it_reviews_are_sent_to_that_model() {
    let h = mount_approvals(host(json!({ "approvalModeOrigin": "fresh" })));
    assert!(
        crate::texts(&h).iter().any(|t| t.contains(
            "Each action it reviews is sent to this model, with typed text, passwords and card details left out."
        )),
        "Approval model description must disclose what is sent"
    );
}

/// ts: Chats can start other chats is on by default under Advanced, saves childChats, and is absent where the desktop can't run it
#[test]
fn chats_can_start_other_chats_is_on_by_default_under_advanced_saves_child_chats_and_is_absent_where_the_desktop_cant_run_it()
 {
    let mut h = mount_approvals(host(json!({ "approvalMode": "ask" })));
    assert!(h.by_role("switch", "Chats can start other chats").is_some(), "switch present on macOS");
    let before = crate::states(&h, CHILD_CHATS_KEY);
    assert!(!before.iter().any(|s| s == "disabled"));
    assert!(before.iter().any(|s| s == "checked"));
    assert!(h.click(CHILD_CHATS_KEY));
    h.settle();
    assert_eq!(saves(&h), [json!({ "childChats": false })]);
    assert!(!crate::states(&h, CHILD_CHATS_KEY).iter().any(|s| s == "checked"));

    let mut linux_host = host(json!({ "approvalMode": "ask", "childChats": false }));
    linux_host.platform = Platform::Linux;
    let h_linux = mount_approvals(linux_host);
    assert!(h_linux.by_role("switch", "Chats can start other chats").is_some());
    assert!(!crate::states(&h_linux, CHILD_CHATS_KEY).iter().any(|s| s == "checked"));

    let mut other_host = host(json!({ "approvalMode": "ask" }));
    other_host.platform = Platform::Other;
    let h_other = mount_approvals(other_host);
    assert!(h_other.by_role("switch", "Chats can start other chats").is_none());
}
