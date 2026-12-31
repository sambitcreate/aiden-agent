//! port-of: renderer/main/bots/bot-memory-page.test.tsx
//!
//! A memory deleted in the panel reaches its own Bot's file: when Undo ends, and when another Bot opens.

use aiden_bots::memory::{BotMemoryOperation, BotMemoryTarget};
use aiden_e2e::AppHarness;

use super::{BOT_ID, create_bot, open_panel, planner, remember};

fn saved(app: &AppHarness, bot_id: &str) -> Vec<String> {
    let view = app.state().services.bots.runtime.memory.view(bot_id).unwrap();
    view.user.entries.into_iter().map(|entry| entry.text).collect()
}

/// Delete is in the entry's menu (`bot-memory-page.tsx`, `DropdownMenu`).
fn press_delete(app: &mut AppHarness, entry: &str) {
    app.click_key(&format!("mem-more-{entry}"));
    app.click_key(&format!("mem-more-{entry}-list-delete"));
}

/// Deletes Planner's only memory in the panel. It leaves the list at once.
fn delete_the_memory(app: &mut AppHarness) {
    delete_the_memory_among(app, &[]);
}

fn delete_the_memory_among(app: &mut AppHarness, others: &[&str]) {
    remember(app, "Prefers short answers.");
    open_panel(app);
    app.click_key("bot-overview-memory");
    app.wait_until("the entry", |a| a.has_text("Prefers short answers."));
    let entry = entry_id(app, "Prefers short answers.");
    press_delete(app, &entry);
    app.wait_until("Undo", |a| a.button("Undo").is_some() && !a.has_text("Prefers short answers."));
    assert_eq!(saved(app, BOT_ID), [others, &["Prefers short answers."]].concat(), "Undo is still offered");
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
    press_delete(&mut app, &entry.id);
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
    let add = [BotMemoryOperation::Add { content: "Likes long books.".to_owned() }];
    memory.apply("bot-reader", BotMemoryTarget::User, &add, &Default::default()).expect("memory");
    delete_the_memory(&mut app);

    app.wait_until("Reader listed", |a| a.starting_with("button", "Reader").is_some());
    app.click_starting("button", "Reader");
    app.wait_until("Reader's chat", |a| a.role("textbox", "Message Reader").is_some());
    app.wait_until("Planner's delete", |a| saved(a, BOT_ID).is_empty());
    app.wait_until("Reader's own memory", |a| a.has_text("Likes long books."));
    assert!(app.state().live_toasts().is_empty(), "Planner's Undo went with its chat");
    app.wait_until("its toast gone", |a| a.button("Undo").is_none());
    assert_eq!(saved(&app, "bot-reader"), ["Likes long books."]);
}

/// `erase` (renderer/main/bots/bot-memory-page.tsx:404): the question stays until the answer is there.
#[test]
fn forget_all_keeps_its_question_open_until_it_is_done() {
    let mut app = planner();
    remember(&app, "Prefers short answers.");
    open_panel(&mut app);
    app.click_key("bot-overview-memory");
    app.wait_until("the entry", |a| a.has_text("Prefers short answers."));
    app.click_key("bot-memory-forget-all");
    app.wait_until("the question", |a| a.h.all_by_role("alertdialog").len() == 1);
    let confirm =
        app.h.all_by_role("button").into_iter().rfind(|b| b.name() == Some("Forget all")).expect("the button");
    app.h.click_node(&confirm);
    assert_eq!(app.h.all_by_role("alertdialog").len(), 1, "it waits for the answer");
    app.wait_until("the answer", |a| a.h.all_by_role("alertdialog").is_empty() && a.has_text("Memory cleared"));
    assert!(saved(&app, BOT_ID).is_empty());
}

fn entry_id(app: &AppHarness, words: &str) -> String {
    let entries = app.state().services.bots.runtime.memory.view(BOT_ID).unwrap().user.entries;
    entries.into_iter().find(|entry| entry.text == words).expect("the entry").id
}

/// rust-only: Undo is the toast's, so it works from any view of the panel (`bot-memory-page.tsx:354-366`).
#[test]
fn a_delete_waits_for_its_undo_while_the_person_looks_at_other_views() {
    let mut app = planner();
    delete_the_memory(&mut app);
    app.click_button("Back to Planner");
    app.wait_until("Activity", |a| a.role("tabpanel", "Activity").is_some());
    app.click_key("bot-panel-files-tab");
    // The closed panel is only out of sight (`workbench-panel.tsx:450-471`).
    app.click_button("Close Bot panel");
    for _ in 0..5 {
        app.pump();
    }
    assert_eq!(saved(&app, BOT_ID), ["Prefers short answers."], "looking elsewhere sends nothing");
    app.click_button("Undo");
    app.advance_clock(7_000);
    app.pump();
    assert_eq!(saved(&app, BOT_ID), ["Prefers short answers."]);
    app.click_button("Show panel");
    app.click_key("bot-panel-activity-tab");
    app.click_key("bot-overview-memory");
    app.wait_until("the entry again", |a| a.has_text("Prefers short answers."));
}

/// rust-only: each delete has a toast of its own (`useDeferredRemovals`, `bot-memory-page.tsx:314-383`).
#[test]
fn two_memories_deleted_one_after_the_other_keep_their_own_undo() {
    let mut app = planner();
    remember(&app, "Cooks on Sundays.");
    delete_the_memory_among(&mut app, &["Cooks on Sundays."]);
    let first = app.state().bots_ui.memory_page.pending_deletes[0].undo.expect("its toast");
    app.advance_clock(2_000);
    let second = entry_id(&app, "Cooks on Sundays.");
    press_delete(&mut app, &second);
    app.wait_until("both gone from the list", |a| !a.has_text("Cooks on Sundays."));
    assert_eq!(app.state().bots_ui.memory_page.pending_deletes.len(), 2);
    assert_eq!(saved(&app, BOT_ID).len(), 2, "both can still be undone");
    // The stack opens under the pointer, and the first delete's Undo with it.
    app.h.hover(&format!("toast-{}", first.0 + 1));
    app.pump();
    app.click_key(&format!("toast-{}-action", first.0));
    app.wait_until("the first again", |a| a.has_text("Prefers short answers."));
    app.h.hover_at(1.0, 1.0);
    app.advance_clock(7_000);
    app.wait_until("only the second is deleted", |a| saved(a, BOT_ID) == ["Prefers short answers."]);
    assert!(!app.has_text("Cooks on Sundays."));
}

/// rust-only: what the Bot removed first is gone, as asked (`bot-memory-page.tsx:338-339`).
#[test]
fn a_memory_the_bot_removed_meanwhile_is_no_failure() {
    let mut app = planner();
    delete_the_memory(&mut app);
    let remove = [BotMemoryOperation::Remove { match_text: "Prefers short answers.".to_owned() }];
    let memory = &app.state().services.bots.runtime.memory;
    memory.apply(BOT_ID, BotMemoryTarget::User, &remove, &Default::default()).expect("the Bot removes it");
    app.advance_clock(7_000);
    app.wait_until("the delete is answered", |a| a.state().bots_ui.memory_page.pending_deletes.is_empty());
    assert!(app.state().live_toasts().is_empty(), "nothing to report");
    assert!(saved(&app, BOT_ID).is_empty());
}

/// rust-only: main loses a delete whose Undo was still offered when the app quits.
#[test]
fn a_memory_deleted_just_before_quitting_stays_deleted() {
    let mut app = planner();
    delete_the_memory(&mut app);
    let app = app.relaunch();
    assert!(saved(&app, BOT_ID).is_empty());
}
