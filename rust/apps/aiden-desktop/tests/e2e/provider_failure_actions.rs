//! port-of: tests/e2e/provider-failure-actions.spec.ts
//!
//! Partial: "a rejected sign-in's card opens Providers" needs the terminal outcome's
//! `providerFailure`, which `aiden-agent-runtime`'s harness does not classify before closing the
//! provider message yet (TS `pi-agent-runtime-harness.ts` does); excluded in the ledger shard.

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
    app.wait_until("the failure card", |a| a.button("Try again").is_some() && a.state().live.is_empty());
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
