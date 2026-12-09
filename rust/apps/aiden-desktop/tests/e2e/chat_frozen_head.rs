//! Rust-only e2e (no TS spec): the frozen chat head.
//!
//! `main/services/chat-frozen-state.ts` through the real app: a memory write mid-chat must not
//! rewrite the system prompt. The next turn's head is byte-identical to the first's, and the fact
//! reaches the model as an `<state_update>` right after the next prompt, journaled the way
//! Electron reads it back (`aiden.chat-head-state.v1`, `aiden-state-update`).

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_fake_provider::CapturedRequest;
use aiden_json::{Value, json};

const FIRST_PROMPT: &str = "Memory freeze test: remember that our release branch is called stable.";
const SECOND_PROMPT: &str = "What did you just save?";
const FACT: &str = "The release branch in this project is called stable.";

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

/// The custom entry types in a journal branch.
fn entry_types(branch: &[Value], kind: &str) -> Vec<String> {
    branch
        .iter()
        .filter(|entry| entry.get("type").and_then(Value::as_str) == Some(kind))
        .filter_map(|entry| entry.get("customType").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

#[test]
fn a_memory_write_mid_chat_leaves_the_system_prompt_and_arrives_as_a_state_update() {
    let mut app = launched();

    // Turn one approves a real memory fact through the tool the product ships.
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: FIRST_PROMPT.to_owned(),
            calls: vec![ScriptedCall {
                name: "remember_fact".to_owned(),
                arguments: json!({ "fact": FACT, "alwaysOn": true }).as_object().cloned().expect("object"),
            }],
            final_text: "Saved. I'll remember the release branch is stable.".to_owned(),
        })
        .expect("scenario");
    app.send(FIRST_PROMPT);
    app.wait_until("the memory approval card", |a| a.button("Allow once").is_some());
    app.click_button("Allow once");
    app.wait_until("the saved reply", |a| a.has_text_containing("remember the release branch is stable."));
    app.wait_until("the tool scenario to finish", |_a| scenario.state().completed);
    assert!(scenario.state().error.is_none());

    let first = turn_requests(&app, FIRST_PROMPT);
    assert!(!first.is_empty(), "turn one reached the provider");
    let first_head = head_text(&first[0]);
    assert!(!first_head.contains(FACT), "the first head was built before the fact existed: {first_head}");
    for request in &first {
        assert!(
            message_texts(request).iter().all(|(_, text)| !text.contains("<state_update>")),
            "the first turn records a head and sends no update"
        );
    }

    // Turn two: the person just keeps talking. The fact is in memory now.
    app.send(SECOND_PROMPT);
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let second = turn_requests(&app, SECOND_PROMPT);
    assert_eq!(second.len(), 1, "one completion for the second turn");
    assert_eq!(head_text(&second[0]), first_head, "a memory write must not rewrite the head");

    // The fact reaches the model as the update right after the second prompt.
    let texts = message_texts(&second[0]);
    let prompt_at =
        texts.iter().position(|(_, text)| text.contains(SECOND_PROMPT)).expect("the second prompt in the transcript");
    let update = texts
        .iter()
        .skip(prompt_at + 1)
        .find(|(_, text)| text.contains("<state_update>"))
        .map(|(_, text)| text.clone())
        .expect("a state update after the second prompt");
    assert!(update.contains("Added facts:"), "{update}");
    assert!(update.contains("- [memory:"), "{update}");
    assert!(update.contains(FACT), "{update}");
    assert!(!head_text(&second[0]).contains(FACT), "system never restates the fact: {}", head_text(&second[0]));

    // The journal Electron reads back: one head (with the first prompt) and one update.
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("an open chat");
    let branch = app.state().services.sessions.branch_values(&chat_id).expect("the journal branch");
    let heads = entry_types(&branch, "custom")
        .into_iter()
        .filter(|custom_type| custom_type == "aiden.chat-head-state.v1")
        .count();
    assert_eq!(heads, 1, "the frozen head is journaled once, with the first prompt");
    let update_messages: Vec<Value> = branch
        .iter()
        .filter(|entry| entry.get("type").and_then(Value::as_str) == Some("message"))
        .filter(|entry| {
            entry.get("message").and_then(|m| m.get("role")).and_then(Value::as_str) == Some("custom")
                && entry.get("message").and_then(|m| m.get("customType")).and_then(Value::as_str)
                    == Some("aiden-state-update")
        })
        .cloned()
        .collect();
    assert_eq!(update_messages.len(), 1, "the update is journaled once");
    let journaled = update_messages[0]
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .expect("the update text");
    assert!(journaled.contains("Added facts:"), "{journaled}");
    assert!(journaled.contains(FACT), "{journaled}");

    // The head entry records the state the first head was built from: the empty always-on block.
    let head_entry = branch
        .iter()
        .find(|entry| {
            entry.get("type").and_then(Value::as_str) == Some("custom")
                && entry.get("customType").and_then(Value::as_str) == Some("aiden.chat-head-state.v1")
        })
        .expect("the head entry");
    let recorded =
        head_entry.get("data").and_then(|d| d.get("state")).and_then(|s| s.get("memory")).and_then(Value::as_array);
    assert!(
        recorded.is_some_and(Vec::is_empty),
        "the head records no fact: it was built before the write ({recorded:?})"
    );
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

#[test]
fn a_checkout_mid_chat_leaves_the_system_prompt_and_arrives_as_a_state_update() {
    let mut app = launched();
    let folder = app.workspace_dir().to_path_buf();
    git(&folder, &["init", "-b", "main"]);
    git(&folder, &["commit", "--allow-empty", "-m", "Fixture"]);

    // Turn one states the branch the folder is on, and the journal freezes it with the head.
    const FIRST: &str = "Branch freeze test: which branch are we on?";
    const SECOND: &str = "And now?";
    app.send(FIRST);
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let first = turn_requests(&app, FIRST);
    assert_eq!(first.len(), 1, "one completion for the first turn");
    let first_head = head_text(&first[0]);
    assert!(
        first_head.contains("It is a git repository on branch `main`."),
        "the head states the folder's branch: {first_head}"
    );

    // A checkout between turns: system keeps the head's bytes, and the model is told after the
    // next prompt.
    git(&folder, &["checkout", "-b", "feature/frozen"]);
    // NOTE R-git: the prompt reads the branch through the app's `gitInfo` display cache, which
    // stays fresh for one second (`DEFAULT_CACHE_TTL_MS` in git.ts; a checkout outside Aiden
    // changes no routing file in its identity signature). The fake clock only moves 16 ms per
    // frame, so let the second the user would take pass before the next prompt.
    app.advance_clock(1_000);
    app.send(SECOND);
    app.wait_until("the second reply", |a| turn_requests(a, SECOND).len() == 1 && a.state().turns.live.is_empty());
    let second = turn_requests(&app, SECOND);
    assert_eq!(head_text(&second[0]), first_head, "a checkout must not rewrite the head");
    let texts = message_texts(&second[0]);
    let prompt_at = texts.iter().position(|(_, text)| text.contains(SECOND)).expect("the second prompt");
    let update = texts
        .iter()
        .skip(prompt_at + 1)
        .find(|(_, text)| text.contains("<state_update>"))
        .map(|(_, text)| text.clone())
        .expect("a state update after the second prompt");
    assert!(update.contains("Git branch: `feature/frozen`."), "{update}");

    // The journal Electron reads back keeps the head's branch and announces the new one.
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("an open chat");
    let branch = app.state().services.sessions.branch_values(&chat_id).expect("the journal branch");
    let head_branch = branch
        .iter()
        .find(|entry| entry.get("customType").and_then(Value::as_str) == Some("aiden.chat-head-state.v1"))
        .and_then(|entry| entry.get("data")?.get("state")?.get("branch")?.as_str().map(str::to_owned));
    assert_eq!(head_branch.as_deref(), Some("main"));
    let announced = branch
        .iter()
        .filter_map(|entry| entry.get("message"))
        .find(|message| message.get("customType").and_then(Value::as_str) == Some("aiden-state-update"))
        .and_then(|message| message.get("details")?.get("state")?.get("branch")?.as_str().map(str::to_owned));
    assert_eq!(announced.as_deref(), Some("feature/frozen"));
}
