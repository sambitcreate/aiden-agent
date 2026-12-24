//! rust-only: what a reply leaves behind when the app goes away. A quit lets its queued work finish
//! (`before-quit` → `flushPostTurnSettlement` and the coalesced chat index,
//! main/shutdown-budgets.ts, #1165), and a launch recovers the HTML visuals an interrupted turn had
//! staged (main/index.ts:3653). The app is really dropped and launched again over the same profile.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aiden_chat_orchestration::PostTurnSettlementTaskOptions;
use aiden_chats::generative_ui_store::{ChatHtmlArtifact, StageHtmlInput};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, read_json};
use aiden_json::{Value, json};

#[test]
fn quitting_finishes_queued_work_and_writes_the_last_reply_to_the_chat_index() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.send("Write the release notes");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("the turn settles", |a| a.state().turns.live.is_empty());
    let chat_id = app.state().open_chat_id().expect("the chat is open").to_owned();

    let done = Arc::new(OnceLock::new());
    let ran = Arc::clone(&done);
    app.state().services.post_turn_settlement.enqueue(
        chat_id.as_str(),
        "test-slow-work",
        Arc::new(move || {
            let ran = Arc::clone(&ran);
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                ran.set(()).map_err(|()| "it ran twice".to_owned())
            })
        }),
        PostTurnSettlementTaskOptions::default(),
    );
    // The last write before the quit is one the store may still hold back from the index.
    let reply = json!({ "role": "assistant", "content": "One more note.", "createdAt": 4_000_000_000_000.0 });
    let saved =
        app.state().services.chats.append_message(&chat_id, &reply, Default::default()).expect("save the reply");
    let revision = saved.get("summaryRevision").and_then(Value::as_str).expect("a revision").to_owned();

    let id = chat_id.clone();
    let app = app.relaunch_with(|profile| {
        assert_eq!(done.get(), Some(&()), "the quit waited for the queued work");
        let index = read_json(&profile.paths.user_data.join("chats").join("index.json"));
        let row = index.as_array().into_iter().flatten().find(|row| row.get("id").and_then(Value::as_str) == Some(&id));
        let row = row.unwrap_or_else(|| panic!("the chat is listed: {index:?}"));
        assert_eq!(row.get("summaryRevision").and_then(Value::as_str), Some(revision.as_str()));
    });
    assert!(app.state().sidebar.chats.iter().any(|row| row.id == chat_id));
}

#[test]
fn a_page_an_interrupted_turn_staged_is_a_reply_after_the_next_launch() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.send("Show my weekly total");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("the turn settles", |a| a.state().turns.live.is_empty());
    let chat_id = app.state().open_chat_id().expect("the chat is open").to_owned();
    // `render_artifact` staged a page, and the app went away before the turn saved its reply.
    let html = "<p>Weekly total</p>";
    let artifact = ChatHtmlArtifact {
        id: "page-1".to_owned(),
        title: "Weekly total".to_owned(),
        mime_type: "text/html".to_owned(),
        size: html.len() as u64,
        media_id: "media-1".to_owned(),
    };
    let page = StageHtmlInput { chat_id: &chat_id, generation_id: "gen-9", model: Some("fake-model"), artifact, html };
    app.state().services.extensions.generative_ui_artifacts().stage(page).expect("stage the page");

    let mut app = app.relaunch_after_crash(|_| {});
    let pages = Arc::clone(app.state().services.extensions.generative_ui_artifacts());
    assert!(!pages.has_pending(&chat_id).unwrap(), "nothing is left to recover");
    let chat = app.state().services.chats.get(&chat_id).unwrap().expect("the chat");
    let last = chat.get("messages").and_then(Value::as_array).and_then(|all| all.last()).expect("a message");
    assert_eq!(last.get("role").and_then(Value::as_str), Some("assistant"));
    let shown = last.get("htmlArtifacts").and_then(Value::as_array).and_then(|all| all.first());
    let shown = shown.unwrap_or_else(|| panic!("the reply holds the page: {last:?}"));
    assert_eq!(shown.get("mediaId").and_then(Value::as_str), Some("media-1"));

    // The chat goes on: it is not left asking the person to delete it.
    let id = chat_id.clone();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &id, tx));
    app.wait_until("the chat is open", |a| a.state().open_chat_id() == Some(chat_id.as_str()));
    let before = app.provider.requests().len();
    app.send("And last week?");
    app.wait_until("the next message is sent", |a| a.provider.requests().len() > before);
}
