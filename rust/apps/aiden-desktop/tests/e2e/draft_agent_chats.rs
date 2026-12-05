//! port-of: tests/e2e/draft-agent-chats.spec.ts
//!
//! Partial: legacy-chat migration, unreadable history, late receipts and the New chat in…
//! picker flows are excluded in the desktop ledger shard with their milestones.

use std::path::Path;

use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_json::Value;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// `regularChats(root)`: saved chats outside Bots and the assistant, with their messages.
fn regular_chats(root: &Path) -> Vec<Value> {
    let Some(index) = aiden_e2e::read_optional_json(&root.join("chats").join("index.json")) else { return Vec::new() };
    index
        .as_array()
        .into_iter()
        .flatten()
        .filter(|chat| {
            chat.get("botId").is_none() && chat.get("workspaceId").and_then(Value::as_str) != Some("assistant")
        })
        .filter_map(|chat| chat.get("id").and_then(Value::as_str))
        .map(|id| aiden_e2e::read_json(&root.join("chats").join(format!("{id}.json"))))
        .collect()
}

fn draft_rows(app: &AppHarness) -> Vec<String> {
    app.state().sidebar.chats.iter().filter(|c| c.draft).map(|c| c.id.clone()).collect()
}

fn composer(app: &AppHarness) -> String {
    app.state().composer.edit.text.clone()
}

fn messages_with_role<'a>(chat: &'a Value, role: &str) -> Vec<&'a str> {
    chat.get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some(role))
        .filter_map(|m| m.get("content").and_then(Value::as_str))
        .collect()
}

/// ts: abandoned drafts never persist; first send creates exactly one conversation and survives promotion
#[test]
fn abandoned_drafts_never_persist_first_send_creates_exactly_one_conversation_and_survives_promotion() {
    let mut app = launched();
    let root = app.paths().user_data.clone();
    assert!(regular_chats(&root).is_empty());
    app.fill(COMPOSER_INPUT_KEY, "Unsent draft stays off disk");
    app.click_button("Settings");
    assert!(regular_chats(&root).is_empty());
    // Leaving keeps the unsent text in this session only, never on disk.
    app.click_button("Back to app");
    app.wait_until("the composer", |a| a.role("textbox", "Message").is_some());
    assert_eq!(composer(&app), "Unsent draft stays off disk");
    assert!(regular_chats(&root).is_empty());
    for _ in 0..3 {
        app.click_button("New Agent");
        app.wait_until("the composer", |a| a.role("textbox", "Message").is_some());
    }
    // The typed draft is kept; repeated New Agent reuses one empty draft.
    assert_eq!(draft_rows(&app).len(), 2, "{:?}", draft_rows(&app));
    assert!(regular_chats(&root).is_empty());
    app.send("First persisted draft message");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chats = regular_chats(&root);
    assert_eq!(chats.len(), 1);
    assert!(!messages_with_role(&chats[0], "assistant").is_empty());
    assert_eq!(messages_with_role(&chats[0], "user"), vec!["First persisted draft message"]);
    let sent = chats[0].get("id").and_then(Value::as_str).expect("id").to_owned();
    app.click_button("New Agent");
    app.fill(COMPOSER_INPUT_KEY, "Another abandoned draft");

    let mut app = app.relaunch();
    app.wait_until("the composer", |a| a.role("textbox", "Message").is_some());
    let ids: Vec<String> =
        regular_chats(&root).iter().filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
    assert_eq!(ids, vec![sent]);
}

/// ts: Back from Settings reopens an empty new agent instead of a missing chat
#[test]
fn back_from_settings_reopens_an_empty_new_agent_instead_of_a_missing_chat() {
    let mut app = launched();
    let root = app.paths().user_data.clone();
    let rows = draft_rows(&app);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let draft_id = rows[0].clone();
    for _ in 0..2 {
        app.click_button("Settings");
        app.click_button("Back to app");
        app.wait_until("an editable composer", |a| {
            a.role("textbox", "Message")
                .is_some_and(|n| !a.has_state("textbox", "Message", "disabled") && a.hittable(&n))
        });
        assert!(!app.has_text_containing("no longer available"));
        // The same blank agent comes back, still renderer-only.
        assert_eq!(draft_rows(&app), vec![draft_id.clone()]);
        assert!(regular_chats(&root).is_empty());
    }
    app.send("Sent after a trip to Settings");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let ids: Vec<String> =
        regular_chats(&root).iter().filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
    assert_eq!(ids, vec![draft_id]);
}
