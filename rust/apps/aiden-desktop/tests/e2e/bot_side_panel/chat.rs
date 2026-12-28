//! port-of: renderer/main/bots/bot-panel.test.tsx
//!
//! The panel and the chat it belongs to: the header's name and menu, one conversation for both, and
//! going from one Bot to another.

use aiden_e2e::{AppHarness, ScriptedCall, ToolScenario};
use aiden_json::json;

use super::{BOT_ID, create_bot, in_panel, is_open, open_panel, planner, planner_who_wrote_groceries, wait_for_focus};

const READER: &str = "bot-reader";

fn open_reader(app: &mut AppHarness) {
    app.wait_until("Reader listed", |a| a.starting_with("button", "Reader").is_some());
    app.click_starting("button", "Reader");
    app.wait_until("Reader's chat", |a| a.role("textbox", "Message Reader").is_some());
}

/// Chooses `item` in the chat's ••• menu.
fn choose(app: &mut AppHarness, item: &str) {
    app.click_button("More for Planner");
    app.click_role("menuitem", item);
}

/// ts: the Bot's name opens the panel on its settings, and Pin to top in ••• pins the Bot
#[test]
fn the_bots_name_opens_the_panel_on_its_settings_and_pin_to_top_in_pins_the_bot() {
    let mut app = planner();
    app.click_button("Planner settings");
    app.wait_until("Settings", |a| is_open(a) && a.has_state("tab", "Settings", "selected"));
    assert!(!app.state().bots_ui.sidebar.is_pinned(BOT_ID));
    choose(&mut app, "Pin to top");
    app.wait_until("the pin", |a| a.state().bots_ui.sidebar.is_pinned(BOT_ID));
    choose(&mut app, "Unpin");
    app.wait_until("no pin", |a| !a.state().bots_ui.sidebar.is_pinned(BOT_ID));
}

/// ts: Delete Bot in the chat's ••• menu asks first and deletes nothing until confirmed
#[test]
fn delete_bot_in_the_chats_menu_asks_first_and_deletes_nothing_until_confirmed() {
    let mut app = planner();
    choose(&mut app, "Delete Bot");
    app.wait_until("the question", |a| a.role("alertdialog", "Delete Planner?").is_some());
    assert!(app.state().services.bots.get_bot(BOT_ID).unwrap().is_some(), "nothing is deleted yet");
    app.click_key("bot-delete-cancel");
    app.wait_until("no question", |a| a.role("alertdialog", "Delete Planner?").is_none());
    assert!(app.state().services.bots.get_bot(BOT_ID).unwrap().is_some());
    choose(&mut app, "Delete Bot");
    app.click_key("bot-delete-confirm");
    app.wait_until("the delete", |a| a.state().services.bots.get_bot(BOT_ID).unwrap().is_none());
}

/// rust-only: each Bot's settings are its own (`bot-chat-route.tsx:7`, `key={botId}`), and go with it.
#[test]
fn nothing_unsaved_of_a_deleted_bot_reaches_the_next_one() {
    let mut app = planner();
    create_bot(&app, READER, "Reader");
    app.click_button("Planner settings");
    app.wait_until("Settings", |a| a.role("tabpanel", "Settings").is_some());
    app.click_button("Rename Planner");
    wait_for_focus(&mut app, "bot-panel-name-input");
    app.press("mod+a");
    app.type_text("Ada");
    app.wait_until("something to save", |a| a.role("region", "Unsaved changes").is_some());
    app.press("Enter");
    choose(&mut app, "Delete Bot");
    app.click_key("bot-delete-confirm");
    app.wait_until("the delete", |a| a.state().services.bots.get_bot(BOT_ID).unwrap().is_none());

    open_reader(&mut app);
    app.wait_until("Reader's panel", is_open);
    app.wait_until("Settings", |a| a.role("tabpanel", "Settings").is_some());
    for _ in 0..5 {
        app.pump();
    }
    assert!(app.role("region", "Unsaved changes").is_none(), "nothing to save");
    assert!(app.button("Rename Reader").is_some() && app.button("Rename Ada").is_none());
    assert_eq!(app.state().services.bots.get_bot(READER).unwrap().expect("Reader").name, "Reader");
}

/// ts: a Bot's chat and its Activity tab share one live subscription, and closing the tab never stops the chat's
#[test]
fn a_bots_chat_and_its_activity_tab_share_one_live_subscription_and_closing_the_tab_never_stops_the_chats() {
    let mut app = planner();
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access");
    open_panel(&mut app);
    app.wait_until("an empty log", |a| a.has_text("No activity yet"));
    let ask = |app: &mut AppHarness, prompt: &str| {
        let done = format!("Done with: {prompt}");
        let aiden_json::Value::Object(arguments) = json!({ "action": "list" }) else { unreachable!("an object") };
        let calls = vec![ScriptedCall { name: "open_work".to_owned(), arguments }];
        let scenario = ToolScenario { prompt: prompt.to_owned(), calls, final_text: done.clone() };
        app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
        app.fill("bcp-composer", prompt);
        app.press("Enter");
        app.wait_until("the reply", |a| a.has_text(&done));
    };
    ask(&mut app, "What is on your list?");
    let logged =
        |a: &AppHarness| in_panel(a, "region").iter().any(|heading| heading.ends_with(" · What is on your list?"));
    app.wait_until("the same turn in the log", logged);
    app.click_button("Close Bot panel");
    assert!(!is_open(&app));
    ask(&mut app, "And now?");
}

/// ts: Activity shows every step even when the chat keeps its activity quiet
#[test]
fn activity_shows_every_step_even_when_the_chat_keeps_its_activity_quiet() {
    let mut app = planner_who_wrote_groceries();
    let steps = |a: &AppHarness| {
        let step = |key: &Option<String>| key.as_deref().is_some_and(|key| key.contains("bot-step-"));
        a.h.elements().into_iter().filter(|e| e.role == "listitem" && step(&e.key)).count()
    };
    assert_eq!(steps(&app), 0, "a Bot's chat starts out quiet");
    open_panel(&mut app);
    app.wait_until("the step on Activity", |a| steps(a) == 1);
    let row =
        |a: &AppHarness| a.h.elements().into_iter().filter_map(|e| e.text).find(|text| text.starts_with("Edited"));
    assert_eq!(row(&app).as_deref(), Some("Edited 1 file · groceries.md"));
}

/// ts: switching Bots never shows the old Bot's conversation, even for an old event or a slow answer
#[test]
fn switching_bots_never_shows_the_old_bots_conversation_even_for_an_old_event_or_a_slow_answer() {
    let mut app = planner_who_wrote_groceries();
    create_bot(&app, READER, "Reader");
    app.h.update(|s, _| s.open_bot_route(READER));
    let of_planner = |a: &AppHarness| {
        a.state().bots_ui.chat_pane.snapshot().is_some_and(|shown| shown.bot_id == BOT_ID)
            || a.has_text_containing("Plan dinners")
    };
    app.pump();
    assert!(!of_planner(&app), "not even in the first frame");
    // Planner's conversation goes on without the window.
    crate::bots_sidebar_panel::append_planner_transcript(&app, BOT_ID);
    app.wait_until("Reader's conversation", |a| {
        assert!(!of_planner(a));
        a.state().bots_ui.chat_pane.snapshot().is_some_and(|shown| shown.bot_id == READER)
    });
    for _ in 0..10 {
        app.pump();
        assert!(!of_planner(&app));
    }
}

/// ts: coming back to a Bot shows its last view at once, marked stale, until the fresh snapshot lands
#[test]
fn coming_back_to_a_bot_shows_its_last_view_at_once_marked_stale_until_the_fresh_snapshot_lands() {
    let mut app = planner_who_wrote_groceries();
    create_bot(&app, READER, "Reader");
    open_reader(&mut app);
    app.wait_until("Reader's conversation", |a| a.state().bots_ui.chat_pane.snapshot().is_some());
    assert!(!app.has_text_containing("Plan dinners"));
    app.h.update(|s, _| {
        s.open_bot_route(BOT_ID);
        let pane = &s.bots_ui.chat_pane;
        assert!(pane.snapshot().is_some_and(|shown| shown.bot_id == BOT_ID), "shown before it is read again");
        assert!(pane.live_stale);
    });
    app.wait_until("the fresh conversation", |a| !a.state().bots_ui.chat_pane.live_stale);
    assert!(app.has_text_containing("Plan dinners"));
}

/// ts: a file asked for in one Bot's chat is dropped when the chat moves to another Bot
#[test]
fn a_file_asked_for_in_one_bots_chat_is_dropped_when_the_chat_moves_to_another_bot() {
    let mut app = planner_who_wrote_groceries();
    create_bot(&app, READER, "Reader");
    app.click_button("Open groceries.md");
    open_reader(&mut app);
    app.wait_until("Reader's own Library", |a| {
        a.has_state("tab", "Library", "selected") && a.h.by_key("library-contents").is_none()
    });
    assert!(app.state().bots_ui.active_bot_id.as_deref() == Some(READER));
    for _ in 0..10 {
        app.pump();
        assert!(app.h.by_key("library-contents").is_none(), "Planner's file never opens here");
    }
}

/// ts: a page that is not a Bot chat keeps a file request, so it lands when that Bot's chat opens
#[test]
fn a_page_that_is_not_a_bot_chat_keeps_a_file_request_so_it_lands_when_that_bots_chat_opens() {
    let mut app = planner_who_wrote_groceries();
    app.click_button("Open groceries.md");
    app.click_button("Back to Aiden");
    app.wait_until("another page", |a| a.role("textbox", "Message Planner").is_none());
    assert!(!is_open(&app));
    app.h.update(|s, _| s.open_bot_route(BOT_ID));
    app.wait_until("the file", |a| a.h.by_key("library-contents").is_some());
    assert!(app.has_state("tab", "Library", "selected"));
}
