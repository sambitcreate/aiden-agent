//! port-of: tests/e2e/usage-limit-wait.spec.ts

use std::fs;

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_json::{Object, Value, json};

const PROMPT: &str = "Answer once the rate limit clears.";

fn prompt_completions(app: &AppHarness) -> Vec<Value> {
    app.provider
        .requests()
        .into_iter()
        .filter(|r| r.url == "/v1/chat/completions")
        .map(|r| r.body)
        .filter(|body| {
            let has_tools = body.get("tools").and_then(Value::as_array).is_some_and(|t| !t.is_empty());
            let messages = body.get("messages").map(aiden_json::to_string).unwrap_or_default();
            has_tools && messages.contains(PROMPT)
        })
        .collect()
}

fn has_waiting_label(app: &AppHarness) -> bool {
    app.all("text")
        .iter()
        .filter_map(|n| n.name())
        .any(|name| name.starts_with("Waiting for ") && name.contains("’s usage limit · next try"))
}

/// ts: a reply the provider turns away at its rate limit waits with the same model, and Retry now sends it
#[test]
fn a_reply_the_provider_turns_away_at_its_rate_limit_waits_with_the_same_model_and_retry_now_sends_it() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    // An hour away: well inside the default six-hour longest wait, so the reply waits.
    app.provider.rate_limit_completions(PROMPT, 1, &[("retry-after", "3600")]).expect("script 429");

    app.send(PROMPT);
    app.wait_until("usage limit waiting row visible", has_waiting_label);
    assert_eq!(prompt_completions(&app).len(), 1);
    assert!(!app.has_text_containing("Rate limit reached for requests"));
    assert!(app.button("Stop generating").is_some());

    app.click_button("Retry now");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    assert!(!has_waiting_label(&app));

    let sent = prompt_completions(&app);
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[1].get("model").and_then(Value::as_str),
        sent[0].get("model").and_then(Value::as_str),
        "the retry keeps the model"
    );
}

/// ts: lowering the chat cap during a provider wait shows the spending refusal and sends no retry
#[test]
fn lowering_the_chat_cap_during_a_provider_wait_shows_the_spending_refusal_and_sends_no_retry() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    let seed = "Chat with prior spending";
    app.send(seed);
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();

    // Give the chat a balance from an earlier paid request.
    let chat_for_seed = chat_id.clone();
    let mut app = app.relaunch_with(move |profile| {
        let doc = serde_json::json!({
            "version": 1,
            "chats": { chat_for_seed: { "spentUsd": 1, "extraUsd": 0 } },
            "bots": {},
            "botLimits": {},
            "runs": {}
        });
        fs::write(profile.paths.user_data.join("spending.json"), serde_json::to_string(&doc).unwrap())
            .expect("write spending.json");
    });

    app.wait_until("seeded chat open", |a| a.has_text_containing(seed));
    app.provider.rate_limit_completions(PROMPT, 1, &[("retry-after", "3600")]).expect("script 429");

    app.send(PROMPT);
    app.wait_until("Retry now button visible", |a| a.button("Retry now").is_some());

    // Lower the chat spending cap to $1 while waiting.
    app.h.update(|s, _| {
        let mut patch = Object::new();
        patch.insert("spendingLimits", json!({ "chatUsd": 1.0 }));
        s.services.stores.patch_settings(patch).expect("update spendingLimits");
        s.reload_settings();
        s.sync();
    });

    app.click_button("Retry now");
    app.wait_until("spending refusal visible", |a| {
        a.has_text("This chat reached its $1.00 spending limit. Allow more to keep going.")
    });
    assert!(app.button("Allow $1.00 more").is_some());
    assert!(app.button("Try again").is_none());
    assert_eq!(prompt_completions(&app).len(), 1, "no retry request may be sent");
}
