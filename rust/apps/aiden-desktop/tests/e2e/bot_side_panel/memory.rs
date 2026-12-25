//! port-of: renderer/main/bots/bot-memory-page.test.tsx
//!
//! A memory deleted in the panel reaches its own Bot's file: when Undo ends, and when another Bot opens.

use aiden_e2e::AppHarness;

use super::{BOT_ID, create_bot, open_panel, planner, remember};

fn saved(app: &AppHarness, bot_id: &str) -> Vec<String> {
    let view = app.state().services.bots.runtime.memory.view(bot_id).unwrap();
    view.user.entries.into_iter().map(|entry| entry.text).collect()
}

/// Deletes Planner's only memory in the panel. It leaves the list at once.
fn delete_the_memory(app: &mut AppHarness) {
    remember(app, "Prefers short answers.");
    open_panel(app);
    app.click_key("bot-overview-memory");
    app.wait_until("the entry", |a| a.has_text("Prefers short answers."));
    let entry = app.state().services.bots.runtime.memory.view(BOT_ID).unwrap().user.entries.remove(0);
    app.click_key(&format!("mem-del-{}", entry.id));
    app.wait_until("Undo", |a| a.button("Undo").is_some() && !a.has_text("Prefers short answers."));
    assert_eq!(saved(app, BOT_ID), ["Prefers short answers."], "Undo is still offered");
}

/// rust-only: the delete goes out when the toast closes (`bot-memory-page.tsx:354-366`).
#[test]
fn a_deleted_memory_can_be_undone_for_six_seconds() {
    let mut app = planner();
    delete_the_memory(&mut app);
    app.click_button("Undo");
    app.wait_until("the entry again", |a| a.has_text("Prefers short answers."));
    app.advance_clock(7_000);
    app.pump();
    assert_eq!(saved(&app, BOT_ID), ["Prefers short answers."]);

    let entry = app.state().services.bots.runtime.memory.view(BOT_ID).unwrap().user.entries.remove(0);
    app.click_key(&format!("mem-del-{}", entry.id));
    app.wait_until("Undo", |a| a.button("Undo").is_some());
    app.advance_clock(7_000);
    app.wait_until("the delete", |a| a.button("Undo").is_none() && saved(a, BOT_ID).is_empty());
}

/// rust-only: leaving the page sends every delete still waiting (`bot-memory-page.tsx:368-376`).
#[test]
fn a_memory_deleted_before_another_bot_opens_leaves_its_own_bot() {
    let mut app = planner();
    create_bot(&app, "bot-reader", "Reader");
    let memory = &app.state().services.bots.runtime.memory;
    let add = [aiden_bots::memory::BotMemoryOperation::Add { content: "Likes long books.".to_owned() }];
    memory.apply("bot-reader", aiden_bots::memory::BotMemoryTarget::User, &add, &Default::default()).expect("memory");
    delete_the_memory(&mut app);

    app.wait_until("Reader listed", |a| a.starting_with("button", "Reader").is_some());
    app.click_starting("button", "Reader");
    app.wait_until("Reader's chat", |a| a.role("textbox", "Message Reader").is_some());
    app.wait_until("Planner's delete", |a| saved(a, BOT_ID).is_empty());
    app.wait_until("Reader's own memory", |a| a.has_text("Likes long books."));
    assert!(app.button("Undo").is_none(), "Planner's Undo never shows under Reader");
    assert_eq!(saved(&app, "bot-reader"), ["Likes long books."]);
}
