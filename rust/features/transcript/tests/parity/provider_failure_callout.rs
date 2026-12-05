//! port-of: renderer/components/provider-failure-callout.test.tsx

use aiden_feature_transcript::FailureActions;
use aiden_shared::provider_failure::ProviderFailureAction;
use serde_json::{Value, json};

use crate::support::{H, host, mount, nodes, press};

fn failed(id: &str, category: &str) -> Value {
    json!({ "id": id, "role": "assistant", "content": "", "createdAt": 2,
            "providerFailure": { "version": 1, "category": category, "attempts": 1, "retryExhausted": false } })
}

fn user(id: &str) -> Value {
    json!({ "id": id, "role": "user", "content": "Do the thing", "createdAt": 1 })
}

fn render(messages: Value, actions: Option<FailureActions>) -> H {
    let mut h = host(messages);
    h.snapshot.failure_actions = actions;
    mount(h)
}

/// Buttons inside each alert card, top to bottom.
fn buttons_per_alert(h: &H) -> Vec<usize> {
    let alerts: Vec<[f32; 4]> = h.all_by_role("alert").iter().map(|n| n.info.rect).collect();
    alerts
        .iter()
        .map(|a| {
            h.all_by_role("button")
                .iter()
                .filter(|b| {
                    let r = b.info.rect;
                    r[1] >= a[1] && r[1] + r[3] <= a[1] + a[3] + 0.5
                })
                .count()
        })
        .collect()
}

/// ts: a ${category} failure offers ${label} on the latest failed reply
#[test]
fn each_failure_category_offers_its_action_on_the_latest_failed_reply() {
    for (category, label, action) in [
        ("network", "Try again", ProviderFailureAction::TryAgain),
        ("timeout", "Try again", ProviderFailureAction::TryAgain),
        ("authentication", "Open Providers", ProviderFailureAction::OpenProviders),
        ("quota", "Open Providers", ProviderFailureAction::OpenProviders),
        ("output_limit", "Continue", ProviderFailureAction::Continue),
        ("context_window", "Compact and try again", ProviderFailureAction::Compact),
    ] {
        let mut h = render(
            json!([user("user-1"), failed("reply-1", category)]),
            Some(FailureActions { message_id: "reply-1".into(), busy: false, switch_model: true }),
        );
        press(&mut h, label);
        press(&mut h, "Switch model");
        assert_eq!(h.state().failure_actions, vec![("reply-1".to_owned(), action)], "{category}");
        assert_eq!(h.state().switched, 1, "{category}");
    }
}

/// ts: an older failure card and a card without actions show no buttons
#[test]
fn older_cards_and_cards_without_actions_show_no_buttons() {
    let h = render(
        json!([user("user-1"), failed("reply-old", "network"), user("user-2"), failed("reply-new", "network")]),
        Some(FailureActions { message_id: "reply-new".into(), busy: false, switch_model: false }),
    );
    assert_eq!(buttons_per_alert(&h), vec![0, 1]);
    let h = render(json!([user("user-1"), failed("reply-1", "network")]), None);
    assert_eq!(buttons_per_alert(&h), vec![0]);
}

/// ts: buttons wait while an action runs
#[test]
fn buttons_wait_while_an_action_runs() {
    let mut h = render(
        json!([user("user-1"), failed("reply-1", "network")]),
        Some(FailureActions { message_id: "reply-1".into(), busy: true, switch_model: true }),
    );
    let try_again = nodes(&h).into_iter().find(|(r, n, _)| r == "button" && n == "Try again").expect("Try again");
    assert!(try_again.2.iter().any(|s| s == "disabled"));
    press(&mut h, "Try again");
    assert!(h.state().failure_actions.is_empty(), "a busy card must not run another action");
}
