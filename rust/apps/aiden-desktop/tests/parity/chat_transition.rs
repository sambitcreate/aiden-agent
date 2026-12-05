//! port-of: renderer/main/chat-transition.test.tsx
//!
//! Partial: the cases about what a person sees when moving between chats are ported against the
//! real app through the in-process harness. React cache, remount and effect-ordering internals,
//! Remote, the Agent Slider, side questions, compaction and desktop handoff cases are excluded in
//! the desktop ledger shard with their milestones.

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn chat_files(app: &AppHarness) -> usize {
    std::fs::read_dir(app.paths().user_data.join("chats"))
        .map(|dir| {
            dir.filter_map(Result::ok)
                .filter(|e| e.file_name().to_str().is_some_and(|n| n.ends_with(".json") && n != "index.json"))
                .count()
        })
        .unwrap_or(0)
}

fn composer_text(app: &AppHarness) -> String {
    app.state().composer.edit.text.clone()
}

/// ts: switching chats keeps the routed ChatPane mounted and shows the new chat
#[test]
fn switching_chats_keeps_the_routed_chat_pane_mounted_and_shows_the_new_chat() {
    let mut app = launched();
    app.send("First chat prompt");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let first = app.state().open_chat_id().map(str::to_owned).expect("the first chat opened");
    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| {
        a.state().open_chat_id().is_none() && a.state().transcript.messages.is_empty()
    });
    app.send("Second chat prompt");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let second = app.state().open_chat_id().map(str::to_owned).expect("the second chat opened");
    assert_ne!(first, second);

    app.click_key(&format!("chat-{first}"));
    app.wait_until("the first chat", |a| a.state().open_chat_id() == Some(first.as_str()));
    assert!(app.has_text("First chat prompt"));
    let transcript = &app.state().transcript;
    assert_eq!(transcript.chat_id, first);
    let shown = format!("{:?}", transcript.messages);
    assert!(shown.contains("First chat prompt") && !shown.contains("Second chat prompt"), "{shown}");
    app.click_key(&format!("chat-{second}"));
    app.wait_until("the second chat", |a| a.state().open_chat_id() == Some(second.as_str()));
}

/// ts: every ordinary new-agent entry opens a draft without eager creation
#[test]
fn every_ordinary_new_agent_entry_opens_a_draft_without_eager_creation() {
    let mut app = launched();
    app.send("A sent conversation");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let before = chat_files(&app);

    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| a.state().open_chat_id().is_none());
    app.press("Cmd+N");
    app.pump();
    assert!(app.state().open_chat_id().is_none());
    assert_eq!(chat_files(&app), before, "opening a draft created a conversation");
}

/// ts: composer stays keyed so drafts and attachments do not leak between chats
#[test]
fn composer_stays_keyed_so_drafts_and_attachments_do_not_leak_between_chats() {
    let mut app = launched();
    app.send("Keep this chat");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "Unsent words for the first chat");
    assert_eq!(composer_text(&app), "Unsent words for the first chat");

    app.click_button("New Agent");
    app.wait_until("an empty draft", |a| a.state().open_chat_id().is_none());
    assert_eq!(composer_text(&app), "", "the first chat's draft leaked into the new one");
    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "Words for the new draft");

    app.press("Cmd+[");
    app.wait_until("the first chat again", |a| a.state().open_chat_id().is_some());
    assert_eq!(composer_text(&app), "Unsent words for the first chat");
    app.press("Cmd+]");
    app.wait_until("the draft again", |a| a.state().open_chat_id().is_none());
    assert_eq!(composer_text(&app), "Words for the new draft");
}
