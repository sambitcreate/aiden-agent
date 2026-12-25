//! port-of: renderer/main/bots/bot-advanced.test.tsx
//!
//! The Bot's name in the panel's header: Settings holds a new one until Save, the other views save it.

use super::{BOT_ID, is_open, open_panel, planner, wait_for_focus};

/// ts: Escape in the name leaves it as it was, with nothing to save
#[test]
fn escape_in_the_name_leaves_it_as_it_was_with_nothing_to_save() {
    let mut app = planner();
    app.click_button("Planner settings");
    app.wait_until("Settings", |a| a.role("tabpanel", "Settings").is_some());
    app.click_button("Rename Planner");
    wait_for_focus(&mut app, "bot-panel-name-input");
    app.press("mod+a");
    app.type_text("Ada");
    app.wait_until("something to save", |a| a.role("region", "Unsaved changes").is_some());
    app.press("Escape");
    app.wait_until("the name as it was", |a| a.button("Rename Planner").is_some());
    assert!(app.role("region", "Unsaved changes").is_none());
    assert!(is_open(&app), "Escape closed the edit, not the panel");
    let bot = app.state().services.bots.get_bot(BOT_ID).unwrap().unwrap();
    assert_eq!(bot.name, "Planner");
}

/// rust-only: on Activity and Library the name saves as soon as the person is done with it
/// (`bot-panel-header.tsx` `commit`).
#[test]
fn a_name_changed_outside_settings_is_saved_at_once() {
    let mut app = planner();
    open_panel(&mut app);
    app.click_button("Rename Planner");
    wait_for_focus(&mut app, "bot-panel-name-input");
    app.press("mod+a");
    app.type_text("Ada");
    app.press("Enter");
    app.wait_until("the new name", |a| a.button("Rename Ada").is_some());
    assert_eq!(app.state().services.bots.get_bot(BOT_ID).unwrap().unwrap().name, "Ada");
}
