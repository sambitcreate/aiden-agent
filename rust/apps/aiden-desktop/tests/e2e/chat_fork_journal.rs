//! Rust-only e2e (no TS spec): a fork keeps the source chat's Pi journal through the cut.
//!
//! `piCompactionSessionStore.forkChat` through the real fork button: the copied journal carries
//! the source's frozen chat head (`aiden.chat-head-state.v1`) and its tool results, so the fork's
//! first turn states byte-identical system prompt bytes (reusing the provider's prompt cache)
//! instead of re-heading from the live state.

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_fake_provider::CapturedRequest;
use aiden_json::{Value, json};

const PROMPT: &str = "Remember what our release branch is called.";
const FACT: &str = "The release branch in this project is called stable.";
const FORK_PROMPT: &str = "Which branch do we release from?";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _tx| {
        s.services.settings.set(&json!({ "memoryEnabled": true })).expect("memory setting");
        s.reload_settings();
    });
    app.pump();
    app
}

/// `lastUserText(request)`: the prompt the fake provider saw, skipping hidden host messages.
fn last_user_text(request: &CapturedRequest) -> Option<String> {
    let messages = request.body.get("messages").and_then(Value::as_array)?;
    let text = |content: &Value| match content {
        Value::String(s) => s.to_string(),
        Value::Array(parts) => {
            parts.iter().map(|part| part.get("text").and_then(Value::as_str).unwrap_or("")).collect::<String>()
        }
        other => aiden_json::to_string(other),
    };
    let carrier = |body: &str| {
        body.contains("<state_update>") || body.contains("<turn_note>") || body.contains("<volatile_memory>")
    };
    messages
        .iter()
        .rev()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(|m| m.get("content").map(text).unwrap_or_default())
        .find(|body| !carrier(body))
}

/// The completions whose latest visible prompt is `prompt`.
fn turn_requests(app: &AppHarness, prompt: &str) -> Vec<CapturedRequest> {
    app.provider
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.url.ends_with("/chat/completions"))
        .filter(|request| last_user_text(request).as_deref() == Some(prompt))
        .collect()
}

/// The head system message's text: exactly the bytes the provider receives as system.
fn head_text(request: &CapturedRequest) -> String {
    let messages = request.body.get("messages").and_then(Value::as_array).expect("messages");
    let head = messages.first().expect("the transcript head");
    assert_eq!(head.get("role").and_then(Value::as_str), Some("system"), "the head is the system message");
    match head.get("content") {
        Some(Value::String(text)) => text.to_string(),
        other => panic!("a string system head, got {other:?}"),
    }
}

/// Every message text in order.
fn message_texts(request: &CapturedRequest) -> Vec<(String, String)> {
    let messages = request.body.get("messages").and_then(Value::as_array).expect("messages");
    messages
        .iter()
        .map(|message| {
            let role = message.get("role").and_then(Value::as_str).unwrap_or_default().to_owned();
            let text = match message.get("content") {
                Some(Value::String(text)) => text.to_string(),
                Some(Value::Array(parts)) => {
                    parts.iter().map(|part| part.get("text").and_then(Value::as_str).unwrap_or("")).collect::<String>()
                }
                _ => String::new(),
            };
            (role, text)
        })
        .collect()
}

/// The branch's frozen head entry (`aiden.chat-head-state.v1`).
fn head_entry(branch: &[Value]) -> Value {
    branch
        .iter()
        .find(|entry| {
            entry.get("type").and_then(Value::as_str) == Some("custom")
                && entry.get("customType").and_then(Value::as_str) == Some("aiden.chat-head-state.v1")
        })
        .cloned()
        .expect("the journal's frozen head")
}

#[test]
fn a_forks_first_turn_reuses_the_sources_frozen_head_and_journal() {
    let mut app = launched();

    // One turn records the head and then approves a memory fact: the head cannot know it.
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: PROMPT.to_owned(),
            calls: vec![ScriptedCall {
                name: "remember_fact".to_owned(),
                arguments: json!({ "fact": FACT, "alwaysOn": true }).as_object().cloned().expect("object"),
            }],
            final_text: "Saved. I'll remember the release branch is stable.".to_owned(),
        })
        .expect("scenario");
    app.send(PROMPT);
    app.wait_until("the memory approval card", |a| a.button("Allow once").is_some());
    app.click_button("Allow once");
    app.wait_until("the saved reply", |a| a.has_text_containing("remember the release branch is stable."));
    app.wait_until("the tool scenario to finish", |_a| scenario.state().completed);
    assert!(scenario.state().error.is_none());

    let source_id = app.state().open_chat_id().map(str::to_owned).expect("the source chat");
    let source_requests = turn_requests(&app, PROMPT);
    assert!(!source_requests.is_empty(), "turn one reached the provider");
    let source_head = head_text(&source_requests[0]);
    assert!(!source_head.contains(FACT), "the head was built before the fact existed: {source_head}");
    let source_head_entry =
        head_entry(&app.state().services.sessions.branch_values(&source_id).expect("source journal"));

    // Fork after the settled reply: the fork's journal is the source's through the cut.
    let fork_buttons: Vec<_> = app.all("button").into_iter().filter(|n| n.name() == Some("Fork from here")).collect();
    assert!(!fork_buttons.is_empty(), "Fork from here button should exist");
    let fork_key = fork_buttons[0].info.key.clone().expect("Fork from here key");
    app.h.focus(&fork_key);
    app.h.press("Space");
    app.pump();
    app.wait_until("the fork opens", |a| a.state().open_chat_id().is_some_and(|id| id != source_id));
    let fork_id = app.state().open_chat_id().map(str::to_owned).expect("the fork chat");

    // The fork's first turn states the copied head's bytes, not the live state's.
    app.send(FORK_PROMPT);
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let fork_requests = turn_requests(&app, FORK_PROMPT);
    assert_eq!(fork_requests.len(), 1, "one completion for the fork's first turn");
    assert_eq!(head_text(&fork_requests[0]), source_head, "the fork reuses the frozen head byte for byte");
    assert!(!head_text(&fork_requests[0]).contains(FACT), "the copied head still knows no fact");

    // The fact reaches the fork's model as the update right after its prompt.
    let texts = message_texts(&fork_requests[0]);
    let prompt_at = texts.iter().position(|(_, text)| text.contains(FORK_PROMPT)).expect("the fork prompt");
    let update = texts
        .iter()
        .skip(prompt_at + 1)
        .find(|(_, text)| text.contains("<state_update>"))
        .map(|(_, text)| text.clone())
        .expect("a state update after the fork prompt");
    assert!(update.contains("Added facts:"), "{update}");
    assert!(update.contains(FACT), "{update}");

    // The fork's journal: the source's one head (not re-headed) and its inherited tool result.
    let fork_branch = app.state().services.sessions.branch_values(&fork_id).expect("the fork journal");
    let heads = fork_branch
        .iter()
        .filter(|entry| entry.get("customType").and_then(Value::as_str) == Some("aiden.chat-head-state.v1"))
        .count();
    assert_eq!(heads, 1, "the copied head is reused, never journaled again");
    // Pi's `importBranch` keeps each entry's id, parent and payload and lets storage stamp a fresh
    // timestamp, so everything but the timestamp is the source's entry.
    let without_timestamp = |entry: &Value| {
        let mut entry = entry.as_object().cloned().expect("an entry object");
        entry.remove("timestamp");
        entry
    };
    let fork_head = head_entry(&fork_branch);
    assert_eq!(without_timestamp(&fork_head), without_timestamp(&source_head_entry), "the head entry is copied");
    let stamp = |entry: &Value| entry.get("timestamp").and_then(Value::as_f64).expect("a timestamp");
    assert!(stamp(&fork_head) >= stamp(&source_head_entry), "the import stamps its own time");
    assert!(
        fork_branch.iter().any(|entry| {
            entry.get("message").and_then(|m| m.get("role")).and_then(Value::as_str) == Some("toolResult")
        }),
        "the fork's journal carries the source's tool result, which a visible-history rebuild cannot"
    );
}
