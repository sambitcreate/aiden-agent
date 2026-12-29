//! port-of: renderer/main/bots/bot-advanced.test.tsx
//!
//! The Bot's name in the panel's header: Settings holds a new one until Save, the other views save it.

use aiden_e2e::AppHarness;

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

/// Types `name` over the one in the header.
fn type_name(app: &mut AppHarness, name: &str) {
    app.click_starting("button", "Rename ");
    wait_for_focus(app, "bot-panel-name-input");
    app.press("mod+a");
    app.type_text(name);
}

/// rust-only: a name saved from another view replaces one typed in Settings (`bot-workbench.tsx`
/// `onDraftNameRevert`).
#[test]
fn a_name_saved_on_activity_replaces_one_left_unsaved_in_settings() {
    let mut app = planner();
    app.click_button("Planner settings");
    app.wait_until("Settings", |a| a.role("tabpanel", "Settings").is_some());
    type_name(&mut app, "Foo");
    app.wait_until("something to save", |a| a.role("region", "Unsaved changes").is_some());
    app.click_key("bot-panel-activity-tab");
    app.wait_until("Activity", |a| a.role("tabpanel", "Activity").is_some());
    type_name(&mut app, "Bar");
    app.press("Enter");
    app.wait_until("the new name", |a| a.button("Rename Bar").is_some());
    app.click_key("bot-panel-advanced-tab");
    app.wait_until("Settings again", |a| a.role("tabpanel", "Settings").is_some());
    app.pump();
    assert!(app.button("Rename Bar").is_some(), "not the name typed before it");
    assert!(app.role("region", "Unsaved changes").is_none());
    assert_eq!(app.state().services.bots.get_bot(BOT_ID).unwrap().unwrap().name, "Bar");
}

/// rust-only: the name takes 80 characters, typed or pasted (`bot-panel-header.tsx` `maxLength`).
#[test]
fn a_name_longer_than_eighty_characters_is_cut_as_it_is_typed_and_pasted() {
    let mut app = planner();
    open_panel(&mut app);
    type_name(&mut app, &"a".repeat(90));
    let typed = |a: &AppHarness| a.state().bots_ui.side_panel.rename.edit.text.clone();
    assert_eq!(typed(&app), "a".repeat(80));
    app.press("mod+a");
    app.h.paste(&"b".repeat(200));
    app.pump();
    assert_eq!(typed(&app), "b".repeat(80));
    app.press("Enter");
    app.wait_until("the new name", |a| a.button(&format!("Rename {}", "b".repeat(80))).is_some());
    assert!(app.state().live_toasts().is_empty(), "nothing is refused");
    assert_eq!(app.state().services.bots.get_bot(BOT_ID).unwrap().unwrap().name, "b".repeat(80));
}
