//! port-of: tests/e2e/provider-failure-actions.spec.ts

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// ts: a failed reply's Try again sends a visible follow-up that answers
#[test]
fn a_failed_replys_try_again_sends_a_visible_follow_up_that_answers() {
    let mut app = launched();
    let prompt = "Draft the changelog entry.";
    // An unrecognised client error: not retried, shown as a failure with Try again.
    app.provider.fail_completions(prompt, 1, 418).expect("scripted failure");
    app.send(prompt);
    app.wait_until("the failure card", |a| a.button("Try again").is_some() && a.state().turns.live.is_empty());
    // `[data-provider-failure]`: the alert holding Try again.
    let card = app
        .all("alert")
        .into_iter()
        .find(|card| app.within(&card.info.path, "button").iter().any(|b| b.name() == Some("Try again")))
        .expect("the failure card")
        .info
        .path;
    app.click_button("Try again");
    app.wait_until("the follow-up", |a| a.has_text("Try that again."));
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    // The answered failure is history now: its card keeps its text but no buttons.
    assert!(app.all("alert").iter().any(|a| a.info.path == card), "the failure card is gone");
    let buttons: Vec<_> = app.within(&card, "button").iter().filter_map(|b| b.name().map(str::to_owned)).collect();
    assert!(buttons.is_empty(), "the answered failure still offers {buttons:?}");
}

/// ts: a rejected sign-in's card opens Providers
#[test]
fn a_rejected_sign_ins_card_opens_providers() {
    let mut app = launched();
    let prompt = "Check my calendar.";
    app.provider.fail_completions(prompt, 1, 401).expect("scripted failure");
    app.send(prompt);
    app.wait_until("the authentication failure card", |a| {
        a.button("Open Providers").is_some() && a.state().turns.live.is_empty()
    });
    assert!(
        app.all("alert")
            .into_iter()
            .any(|card| app.within(&card.info.path, "button").iter().any(|b| b.name() == Some("Open Providers"))),
        "the authentication failure alert card should hold Open Providers"
    );
    // `[data-provider-failure="authentication"]`: the card is the saved reply's classified failure.
    let category = app
        .state()
        .transcript
        .messages
        .last()
        .and_then(|m| m.provider_failure.as_ref())
        .and_then(|f| f.get("category"))
        .and_then(aiden_json::Value::as_str)
        .map(str::to_owned);
    assert_eq!(category.as_deref(), Some("authentication"));
    app.click_button("Open Providers");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
}
