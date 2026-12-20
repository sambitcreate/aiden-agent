//! The Apple Foundation Models card (`renderer/components/settings/providers-settings.tsx`,
//! `refreshFoundationModels` and the `foundationModels.data` conditions). Rust-only: no TS test
//! renders the card.

use aiden_feature_providers::fake::{FakeProvidersHost, FakeToast};
use aiden_feature_providers::foundation_models::{CARD_KEY, HINT_KEY, REFRESH_KEY};
use aiden_feature_providers::{
    FoundationModelsConnectionStatus, FoundationModelsState, ProvidersReply, ProvidersRequest, deliver,
};
use aiden_rune_test::Harness;

use super::{click, has_text, mount, states};

const CARD: &str = "Apple Foundation Models";
const REFRESH: &str = "Refresh Apple Foundation Models status";

fn status(state: &str, detail: &str) -> FoundationModelsConnectionStatus {
    FoundationModelsConnectionStatus { state: FoundationModelsState::from_name(state), detail: detail.to_owned() }
}

fn mac_host() -> FakeProvidersHost {
    let mut host = FakeProvidersHost::default();
    host.apple_foundation_models = true;
    host.chat_title_provider_id = Some("automatic".to_owned());
    host.ui.advanced_open = true;
    host
}

fn with_status(state: &str, detail: &str) -> Harness<FakeProvidersHost> {
    let mut host = mac_host();
    host.ui.foundation_models = Some(status(state, detail));
    mount(host)
}

fn answer(h: &mut Harness<FakeProvidersHost>, reply: Result<Option<FoundationModelsConnectionStatus>, String>) {
    h.update(|s, tx| s.respond(ProvidersReply::FoundationModels(reply), tx));
    h.settle();
}

fn forced_checks(h: &Harness<FakeProvidersHost>) -> usize {
    h.state().count(|r| matches!(r, ProvidersRequest::FoundationModelsStatus { force: true }))
}

fn is_busy(h: &Harness<FakeProvidersHost>, key: &str) -> bool {
    let suffix = format!("/{key}");
    let tree = h.rt.accessibility_tree();
    tree.nodes
        .iter()
        .find(|(_, n)| n.author_id().is_some_and(|a| a == key || a.ends_with(&suffix)))
        .is_some_and(|(_, n)| n.is_busy())
}

/// rust-only: the card says the connection is on this device, its state and why.
#[test]
fn the_card_shows_each_connection_state_with_its_detail() {
    for (state, badge) in [
        ("ready", "Ready"),
        ("model_preparing", "Preparing"),
        ("apple_intelligence_disabled", "Apple Intelligence off"),
        ("device_not_eligible", "Not supported"),
        ("unsupported_os", "Not supported"),
        ("helper_unavailable", "Unavailable"),
        ("unavailable", "Unavailable"),
        ("error", "Unavailable"),
        ("a_state_from_a_newer_helper", "Unavailable"),
    ] {
        let detail = format!("Why it is {state}.");
        let h = with_status(state, &detail);
        assert!(h.by_role("group", CARD).is_some(), "{state}: the card");
        assert!(has_text(&h, "On-device"), "{state}: the On-device badge");
        assert!(h.elements().iter().any(|e| e.text.as_deref() == Some(badge)), "{state}: {badge}");
        assert!(has_text(&h, &detail), "{state}: the detail");
    }
}

/// rust-only: without the capability there is no card, only the title choice's fallback row.
#[test]
fn a_host_without_the_capability_shows_no_card() {
    let mut host = mac_host();
    host.apple_foundation_models = false;
    host.ui.foundation_models = Some(status("ready", "Ready."));
    let h = mount(host);
    assert!(h.by_role("group", CARD).is_none());
    assert!(h.by_role("button", REFRESH).is_none());
    assert!(h.by_role("combobox", "Chat title provider").is_some());
}

/// rust-only: before the first answer a Mac shows neither the card nor the title choice, and
/// drawing the page never asks the helper.
#[test]
fn a_mac_waits_for_the_first_answer_and_drawing_never_asks() {
    let mut h = mount(mac_host());
    assert!(h.by_role("group", CARD).is_none());
    assert!(h.by_role("combobox", "Chat title provider").is_none());
    assert!(h.state().requests.is_empty(), "drawing the page sends nothing");

    h.update(|s, tx| deliver(s, 7, ProvidersReply::FoundationModels(Ok(Some(status("ready", "Ready.")))), tx));
    h.settle();
    assert!(h.by_role("group", CARD).is_some());
    assert!(h.by_role("combobox", "Chat title provider").is_some());
}

/// rust-only: Refresh forces one check at a time and shows its answer.
#[test]
fn refresh_forces_one_check_at_a_time_and_shows_the_answer() {
    let mut h = with_status("model_preparing", "The model is still preparing.");
    assert!(!is_busy(&h, CARD_KEY));
    assert!(!states(&h, REFRESH_KEY).iter().any(|s| s == "disabled"));
    click(&mut h, REFRESH_KEY);
    assert_eq!(forced_checks(&h), 1);
    assert!(is_busy(&h, CARD_KEY), "card is busy while refreshing");
    assert!(states(&h, REFRESH_KEY).iter().any(|s| s == "disabled"), "refresh button is disabled while refreshing");
    h.click(REFRESH_KEY);
    h.settle();
    assert_eq!(forced_checks(&h), 1, "a second press while it checks asks nothing");

    answer(&mut h, Ok(Some(status("ready", "Titles stay on this Mac."))));
    assert!(!is_busy(&h, CARD_KEY), "card clears busy after answer");
    assert!(!states(&h, REFRESH_KEY).iter().any(|s| s == "disabled"), "refresh button re-enables after answer");
    assert!(has_text(&h, "Titles stay on this Mac."));
    assert!(!has_text(&h, "The model is still preparing."));
    click(&mut h, REFRESH_KEY);
    assert_eq!(forced_checks(&h), 2, "the button works again");
}

/// rust-only: a failed refresh says so and keeps the last answer; a failed background check is
/// silent.
#[test]
fn a_failed_refresh_is_reported_and_keeps_the_last_answer() {
    let mut h = with_status("ready", "Titles stay on this Mac.");
    h.update(|s, tx| deliver(s, 99, ProvidersReply::FoundationModels(Err("background".to_owned())), tx));
    h.settle();
    assert!(h.state().toasts.is_empty(), "nobody asked for that check");

    click(&mut h, REFRESH_KEY);
    answer(&mut h, Err("The helper stopped.".to_owned()));
    assert_eq!(h.state().toasts, vec![FakeToast::Error("The helper stopped.".to_owned())]);
    assert!(has_text(&h, "Titles stay on this Mac."));
    click(&mut h, REFRESH_KEY);
    assert_eq!(forced_checks(&h), 2, "a failure does not leave the button stuck");
}

/// rust-only: the hint explains where the connection is used, and Escape closes it.
#[test]
fn the_hint_explains_the_connection_and_escape_closes_it() {
    let mut h = with_status("ready", "Titles stay on this Mac.");
    click(&mut h, HINT_KEY);
    assert!(has_text(&h, "It never appears in the chat model picker."));
    h.press("Escape");
    h.settle();
    assert!(!has_text(&h, "It never appears in the chat model picker."));
}
