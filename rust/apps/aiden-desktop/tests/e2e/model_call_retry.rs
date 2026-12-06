//! port-of: tests/e2e/model-call-retry.spec.ts

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_json::Value;

const PROMPT: &str = "Answer once the server recovers.";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn completions(app: &AppHarness) -> usize {
    app.provider
        .requests()
        .into_iter()
        .filter(|r| r.url == "/v1/chat/completions")
        .filter(|r| {
            let messages = r.body.get("messages").map(aiden_json::to_string).unwrap_or_default();
            messages.contains(PROMPT) && r.body.get("tools").and_then(Value::as_array).is_some_and(|t| !t.is_empty())
        })
        .count()
}

/// `/Trying again in \ds \((n) of 6\)/u`.
fn trying_again(app: &AppHarness, n: u32) -> bool {
    app.all("text").iter().filter_map(|node| node.name()).any(|name| {
        name.strip_prefix("Trying again in ").is_some_and(|rest| {
            let mut chars = rest.chars();
            chars.next().is_some_and(|c| c.is_ascii_digit()) && chars.as_str() == format!("s ({n} of 6)")
        })
    })
}

/// ts: a reply the provider fails with server errors counts down, tries again and answers
#[test]
fn a_reply_the_provider_fails_with_server_errors_counts_down_tries_again_and_answers() {
    let mut app = launched();
    app.provider.fail_completions(PROMPT, 2, 502).expect("scripted failures");
    app.send(PROMPT);

    // The first retry waits 2 seconds, the second 4.
    app.wait_until("the first countdown", |a| trying_again(a, 2));
    assert!(app.button("Stop generating").is_some());
    app.wait_until("the second countdown", |a| trying_again(a, 3));
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    assert!(!app.has_text_containing("Trying again"));
    assert!(app.button("Try again").is_none(), "a failure card showed");
    assert_eq!(completions(&app), 3);
}

/// ts: Stop during a retry wait ends the reply without another request
#[test]
fn stop_during_a_retry_wait_ends_the_reply_without_another_request() {
    let mut app = launched();
    app.provider.fail_completions(PROMPT, 6, 503).expect("scripted failures");
    app.send(PROMPT);
    app.wait_until("the first countdown", |a| trying_again(a, 2));
    app.click_button("Stop generating");
    app.wait_until("the reply to end", |a| a.state().turns.live.is_empty() && !a.has_text_containing("Trying again"));
    // `waitForTimeout(3_000)`: three real seconds, past the 2 s wait the stopped retry would
    // have slept on (the retry wait runs on tokio's clock, not the app's fake one).
    let retried = app.try_wait_until(3_000, &|a| completions(a) > 1);
    assert!(!retried, "a stopped retry sent another request");
    assert_eq!(completions(&app), 1);
}
