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

/// The composer textbox, found the way TS does (`page.locator("textarea")`): by element, not by
/// accessible name. The Rune textbox is named by its placeholder, so `role("textbox", "Message")`
/// was a Rust-only assumption.
fn composer_input(app: &AppHarness) -> bool {
    app.h.by_key(COMPOSER_INPUT_KEY).is_some()
}

/// The composer's accessible name: its placeholder (`textarea[placeholder]`).
fn composer_placeholder(app: &AppHarness) -> String {
    app.h.by_key(COMPOSER_INPUT_KEY).and_then(|n| n.name().map(str::to_owned)).unwrap_or_default()
}

/// `toBeEditable()`: the composer takes clicks and is not disabled.
fn composer_editable(app: &AppHarness) -> bool {
    app.h
        .by_key(COMPOSER_INPUT_KEY)
        .is_some_and(|n| app.hittable(&n) && !app.has_state("textbox", n.name().unwrap_or_default(), "disabled"))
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
    app.wait_until("the composer", composer_input);
    assert_eq!(composer(&app), "Unsent draft stays off disk");
    assert!(regular_chats(&root).is_empty());
    for _ in 0..3 {
        app.click_button("New Agent");
        app.wait_until("the composer", composer_input);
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
    app.wait_until("the composer", composer_input);
    let ids: Vec<String> =
        regular_chats(&root).iter().filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
    assert_eq!(ids, vec![sent]);
}

/// ts: the sidebar + starts a draft in its workspace and reuses only an empty draft
#[test]
fn the_sidebar_plus_starts_a_draft_in_its_workspace_and_reuses_only_an_empty_draft() {
    let mut app = launched();
    let root = app.paths().user_data.clone();
    // `addWorkspace("Second workspace")`: created through workspaces:create, then read back.
    let mut created = String::new();
    app.h.update(|s, _| {
        created = aiden_desktop::workspaces::create(s, "Second workspace", None).expect("create the second workspace");
        s.reload_workspaces();
        s.sync();
    });
    let workspace_id = created;
    app.pump();
    let header_key = format!("ws-{workspace_id}-head");
    let plus_key = format!("ws-{workspace_id}-new");
    let draft_id = |app: &AppHarness| app.state().sidebar.open_chat.clone();

    // Expanding a workspace never starts a chat or replaces the open draft.
    let initial_draft = draft_rows(&app);
    assert_eq!(initial_draft.len(), 1, "{initial_draft:?}");
    let initial_draft = initial_draft[0].clone();
    app.click_button("Expand Second workspace");
    app.wait_until("the expanded workspace", |a| a.button("Collapse Second workspace").is_some());
    assert!(
        app.has_state("button", "Collapse Second workspace", "expanded"),
        "workspace header did not expose aria-expanded=true"
    );
    assert_eq!(draft_rows(&app), vec![initial_draft.clone()]);
    assert_eq!(draft_id(&app), Some(initial_draft.clone()));

    // Focus anywhere in the workspace row reveals its actions for keyboard navigation.
    app.h.rt.pointer_move(1.0, 1.0);
    app.pump();
    assert_eq!(app.h.focused().as_deref(), Some(format!("ws-{workspace_id}").as_str()));
    app.wait_until("the revealed +", |a| a.h.by_key(&plus_key).is_some_and(|n| n.info.opacity > 0.99));
    assert!(
        app.h.by_key(&plus_key).expect("New chat in Second workspace").info.opacity > 0.98,
        "the + is hidden while its row has focus"
    );
    app.h.focus(COMPOSER_INPUT_KEY);
    app.pump();
    app.wait_until("the hidden +", |a| a.h.by_key(&plus_key).is_some_and(|n| n.info.opacity <= 0.01));
    // The + remains keyboard reachable while it is hidden.
    app.h.focus(&plus_key);
    app.pump();
    app.wait_until("the focused + revealed", |a| a.h.by_key(&plus_key).is_some_and(|n| n.info.opacity > 0.99));
    assert!(
        app.h.by_key(&plus_key).expect("New chat in Second workspace").info.opacity > 0.98,
        "focusing the + does not reveal it"
    );
    app.press("Enter");
    app.wait_until("the new draft's composer", |a| {
        a.state().composer.edit.focused && a.h.focused().as_deref() == Some(COMPOSER_INPUT_KEY)
    });
    let second_draft = draft_rows(&app);
    assert_eq!(second_draft.len(), 1, "{second_draft:?}");
    assert_ne!(second_draft[0], initial_draft);
    let second_draft = second_draft[0].clone();
    assert_eq!(draft_row_title(&app, &second_draft), "New chat");
    assert_eq!(
        app.h.by_key(&format!("draft-{second_draft}")).and_then(|n| n.name().map(str::to_owned)).as_deref(),
        Some("New chat")
    );
    assert_eq!(draft_id(&app), Some(second_draft.clone()));

    // An empty draft is reused by every entry point instead of stacking drafts.
    app.h.hover(&header_key);
    app.pump();
    app.click_button("New chat in Second workspace");
    app.wait_until("the reused draft's composer", |a| {
        a.state().composer.edit.focused && a.h.focused().as_deref() == Some(COMPOSER_INPUT_KEY)
    });
    assert_eq!(draft_id(&app), Some(second_draft.clone()));
    app.click_button("New Agent");
    app.wait_until("the reused draft's composer", |a| {
        a.state().composer.edit.focused && a.h.focused().as_deref() == Some(COMPOSER_INPUT_KEY)
    });
    assert_eq!(draft_id(&app), Some(second_draft.clone()));
    assert_eq!(draft_rows(&app), vec![second_draft.clone()]);

    // A draft with text is never reused, and it is kept for the user to return to.
    app.fill(COMPOSER_INPUT_KEY, "Keep typing here");
    app.h.hover(&header_key);
    app.pump();
    app.click_button("New chat in Second workspace");
    app.wait_until("two draft rows", |a| draft_rows(a).len() == 2);
    assert_eq!(composer(&app), "");
    assert!(app.state().composer.edit.focused);
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
    assert_eq!(draft_row_title(&app, &second_draft), "New chat");
    let typed_row = format!("draft-{second_draft}");
    assert_eq!(app.h.by_key(&typed_row).and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("New chat"));
    let open_draft = draft_id(&app).expect("the newly opened draft row");
    assert_ne!(open_draft, second_draft, "the typed draft stayed open");
    assert!(draft_rows(&app).contains(&open_draft));
    assert!(app.h.by_key(&format!("draft-{open_draft}")).is_some());

    // Its row reopens it with the text intact; the empty draft left behind goes.
    app.h.click(&typed_row);
    app.wait_until("the typed draft reopened", |a| composer(a) == "Keep typing here");
    assert!(app.state().composer.edit.focused);
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
    assert_eq!(draft_id(&app), Some(second_draft.clone()));
    app.wait_until("the empty draft to go", |a| draft_rows(a).len() == 1);
    assert_eq!(draft_rows(&app), vec![second_draft.clone()]);
    assert!(regular_chats(&root).is_empty());

    // Sending from the revived draft saves it in its workspace and drops the row.
    app.fill(COMPOSER_INPUT_KEY, "Started from the sidebar plus");
    app.press("Enter");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chats = regular_chats(&root);
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].get("id").and_then(Value::as_str), Some(second_draft.as_str()));
    assert_eq!(chats[0].get("workspaceId").and_then(Value::as_str), Some(workspace_id.as_str()));
    assert_eq!(messages_with_role(&chats[0], "user"), vec!["Started from the sidebar plus"]);
    assert!(draft_rows(&app).is_empty(), "{:?}", draft_rows(&app));
    assert!(app.starting_with("button", "Started from the sidebar plus").is_some());
}

/// A draft row's title from the sidebar snapshot (`data-draft-chat` row text).
fn draft_row_title(app: &AppHarness, id: &str) -> String {
    app.state().sidebar.chats.iter().find(|c| c.id == id).map(|c| c.title.clone()).expect("a draft row")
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
        app.wait_until("an editable composer", composer_editable);
        assert!(!app.has_text_containing("no longer available"));
        assert!(!composer_placeholder(&app).contains("no longer available"), "{}", composer_placeholder(&app));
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
