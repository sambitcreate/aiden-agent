//! port-of: renderer/components/sidebar/chat-list-selection.test.tsx
//!
//! The sidebar's Recent list (chats only, no folders) over a fake host: real rows, the list's
//! roving keys, selection and the bulk bar, whose Delete confirms before it deletes.

use aiden_rune_test::Harness;
use aiden_shell::dialogs::DELETE_KEY;
use aiden_shell::fake::{Call, FakeShell};
use aiden_shell::sidebar::sync_rows;
use aiden_shell_core::sidebar::SidebarView;
use rune::Mods;

use crate::support::{a11y_node, cmd, focused_name, hold, list_tab_stops, mount, one_workspace, shift};

fn list(current: Option<&str>) -> Harness<FakeShell> {
    let mut s = one_workspace(&["Alpha", "Bravo", "Charlie", "Delta"]);
    s.ui.view = SidebarView::Recent;
    s.data.open_chat = current.map(str::to_owned);
    mount(s)
}

const IDS: [(&str, &str); 4] = [("c1", "Alpha"), ("c2", "Bravo"), ("c3", "Charlie"), ("c4", "Delta")];

fn key_of(title: &str) -> String {
    let id = IDS.iter().find(|(_, t)| *t == title).map(|(id, _)| *id).unwrap();
    format!("chat-{id}")
}

/// The titles of the rows that read as selected, in list order.
fn selected_titles(h: &Harness<FakeShell>) -> Vec<&'static str> {
    IDS.iter()
        .filter(|(id, _)| {
            a11y_node(h, &format!("chat-{id}"))
                .and_then(|n| n.get("description").and_then(|d| d.as_str()).map(|d| d.contains("Selected")))
                .unwrap_or(false)
        })
        .map(|(_, t)| *t)
        .collect()
}

/// A pointer click with `mods` held.
fn click_with(h: &mut Harness<FakeShell>, title: &str, mods: Mods) {
    hold(h, mods);
    assert!(h.click(&key_of(title)), "{title}");
    hold(h, Mods::default());
}

fn opened(h: &Harness<FakeShell>) -> Vec<String> {
    h.state().calls.iter().filter_map(|c| if let Call::Open(id) = c { Some(id.clone()) } else { None }).collect()
}

fn bar_shown(h: &Harness<FakeShell>) -> bool {
    h.by_role("group", "Selected chats").is_some()
}

fn status_text(h: &Harness<FakeShell>) -> Option<String> {
    h.by_key("selection-bar-count").and_then(|n| n.info.text)
}

/// ts: the chat list is one Tab stop: the open chat and its own ••• button
#[test]
fn the_list_is_one_tab_stop() {
    let mut h = list(Some("c3"));
    assert_eq!(list_tab_stops(&mut h), ["Charlie", "More for Charlie"]);
}

/// ts: ↑ ↓ Home and End move between chats without opening them
#[test]
fn arrows_move_without_opening() {
    let mut h = list(Some("c1"));
    h.focus("chat-c1");
    h.press("ArrowDown");
    assert_eq!(focused_name(&h).as_deref(), Some("Bravo"));
    h.press("End");
    assert_eq!(focused_name(&h).as_deref(), Some("Delta"));
    h.press("Home");
    assert_eq!(focused_name(&h).as_deref(), Some("Alpha"));
    assert!(opened(&h).is_empty());
}

/// ts: typing a title moves to that chat
#[test]
fn typing_a_title_moves_to_it() {
    let mut h = list(Some("c1"));
    h.focus("chat-c1");
    h.press("d");
    assert_eq!(focused_name(&h).as_deref(), Some("Delta"));
}

/// ts: a plain click and ↩ open the chat and select nothing
#[test]
fn a_plain_click_and_return_open_the_chat() {
    let mut h = list(None);
    click_with(&mut h, "Bravo", Mods::default());
    // ↩ is a keyboard press: it opens. (The web's ⌘↩ clicks too; Rune presses a button on a
    // plain ↩ only, and the ⌘ of a keyboard press never selects.)
    h.focus("chat-c3");
    h.press("Enter");
    assert_eq!(opened(&h), ["c2", "c3"]);
    assert!(selected_titles(&h).is_empty());
}

/// ts: ⌘-click toggles a chat without opening it, and two selected show the bar
#[test]
fn command_click_toggles_and_two_show_the_bar() {
    let mut h = list(None);
    click_with(&mut h, "Alpha", cmd());
    assert_eq!(selected_titles(&h), ["Alpha"]);
    assert!(!bar_shown(&h), "one chat is not a bulk selection");
    click_with(&mut h, "Charlie", cmd());
    assert_eq!(selected_titles(&h), ["Alpha", "Charlie"]);
    assert_eq!(status_text(&h).as_deref(), Some("2 selected"));
    assert_eq!(a11y_node(&h, "chat-c3").unwrap()["description"], "Selected");
    click_with(&mut h, "Alpha", cmd());
    assert_eq!(selected_titles(&h), ["Charlie"]);
    assert!(opened(&h).is_empty());
}

/// ts: Shift-click selects a range from the anchor, and a second range replaces the first
#[test]
fn shift_click_selects_a_range() {
    let mut h = list(None);
    click_with(&mut h, "Bravo", cmd());
    click_with(&mut h, "Delta", shift());
    assert_eq!(selected_titles(&h), ["Bravo", "Charlie", "Delta"]);
    click_with(&mut h, "Alpha", shift());
    assert_eq!(selected_titles(&h), ["Alpha", "Bravo"]);
}

/// ts: Shift+↓ extends the selection from the focused chat, and Escape clears it
#[test]
fn shift_down_extends_and_escape_clears() {
    let mut h = list(Some("c1"));
    h.focus("chat-c2");
    h.press("shift+ArrowDown");
    h.press("shift+ArrowDown");
    assert_eq!(focused_name(&h).as_deref(), Some("Delta"));
    assert_eq!(selected_titles(&h), ["Bravo", "Charlie", "Delta"]);
    h.press("shift+ArrowUp");
    assert_eq!(selected_titles(&h), ["Bravo", "Charlie"]);
    h.press("Escape");
    assert!(selected_titles(&h).is_empty());
    assert!(!bar_shown(&h));
}

fn bulk_delete(h: &mut Harness<FakeShell>) {
    assert!(h.click("selection-bar-delete"));
    h.settle();
    assert!(h.click(&format!("{DELETE_KEY}-confirm")));
    h.settle();
}

/// ts: the bar's Delete acts on every selected chat, and deleted chats leave the selection
#[test]
fn the_bars_delete_acts_on_every_selected_chat() {
    let mut h = list(None);
    click_with(&mut h, "Alpha", cmd());
    click_with(&mut h, "Charlie", shift());
    bulk_delete(&mut h);
    let mut deleted: Vec<String> =
        h.state().calls.iter().filter_map(|c| if let Call::Delete(id) = c { Some(id.clone()) } else { None }).collect();
    deleted.sort();
    assert_eq!(deleted, ["c1", "c2", "c3"]);
    assert!(selected_titles(&h).is_empty());
    assert!(!bar_shown(&h));
}

/// ts: when the focused chat is removed, focus moves to the chat that took its place
#[test]
fn a_removed_focused_chat_hands_focus_on() {
    let mut h = list(Some("c1"));
    h.focus("chat-c2");
    h.update(|s, tx| {
        s.data.chats.retain(|c| c.id != "c2");
        sync_rows(s, tx);
    });
    assert_eq!(focused_name(&h).as_deref(), Some("Charlie"));
}

/// ts: a delete that fails part way stops there, says how many went, and keeps the rest selected
#[test]
fn a_failing_delete_stops_and_keeps_the_rest_selected() {
    let mut h = list(None);
    h.update(|s, _| s.failing_deletes = vec![("c3".into(), "The disk is full.".into())]);
    click_with(&mut h, "Alpha", cmd());
    click_with(&mut h, "Delta", shift());
    bulk_delete(&mut h);
    let deleted: Vec<String> =
        h.state().calls.iter().filter_map(|c| if let Call::Delete(id) = c { Some(id.clone()) } else { None }).collect();
    assert_eq!(deleted, ["c1", "c2"], "nothing after the failure is tried");
    assert_eq!(h.state().ui.notice.as_deref(), Some("Deleted 2 of 4; The disk is full."));
    assert_eq!(selected_titles(&h), ["Charlie", "Delta"]);
    assert_eq!(status_text(&h).as_deref(), Some("2 selected"));
}
