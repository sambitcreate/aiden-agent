//! port-of: renderer/lib/roving-rows.test.tsx
//!
//! The sidebar's workspace group is the folder: its header (`Collapse Aiden`) with its own New
//! chat and ••• buttons, then its chats, each with a ••• button.

use aiden_rune_test::Harness;
use aiden_shell::fake::FakeShell;
use aiden_shell::roving::{RovingAction, RovingItem, RovingState};
use aiden_shell::sidebar::sync_rows;
use rune::{Key, KeyEvent, Mods};

use crate::support::{chat, focused, focused_name, list_tab_stops, mount, one_workspace, script_focus};

fn list(current: Option<usize>) -> Harness<FakeShell> {
    let mut s = one_workspace(&["Alpha", "Bravo", "Charlie"]);
    s.data.open_chat = current.map(|i| format!("c{i}"));
    mount(s)
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

/// ts: the list is one Tab stop on the open chat, with only that row's own buttons beside it
#[test]
fn the_list_is_one_tab_stop_on_the_open_chat() {
    let mut h = list(Some(2));
    assert_eq!(list_tab_stops(&mut h), names(&["Bravo", "More for Bravo"]));
}

/// ts: with no open chat the stop is the first row
#[test]
fn with_no_open_chat_the_stop_is_the_first_row() {
    let mut h = list(None);
    assert_eq!(list_tab_stops(&mut h), names(&["Collapse Aiden", "New chat in Aiden", "Actions for Aiden"]));
}

/// ts: ↓ and ↑ move between rows, Home and End jump to the ends, and the Tab stop follows
#[test]
fn arrows_move_and_home_end_jump() {
    let mut h = list(Some(1));
    h.focus("chat-c1");
    h.press("ArrowDown");
    assert_eq!(focused(&h).as_deref(), Some("chat-c2"));
    h.press("End");
    assert_eq!(focused(&h).as_deref(), Some("chat-c3"));
    h.press("ArrowDown");
    assert_eq!(focused(&h).as_deref(), Some("chat-c3"), "the last row stays put");
    h.press("Home");
    assert_eq!(focused(&h).as_deref(), Some("ws-w1"));
    h.press("ArrowUp");
    assert_eq!(focused(&h).as_deref(), Some("ws-w1"));
    h.press("ArrowDown");
    h.press("ArrowDown");
    // The stop follows focus while it stays in the list.
    assert_eq!(focused(&h).as_deref(), Some("chat-c2"));
    let stop = h.state().ui.roving.stop(&aiden_shell::sidebar::SidebarModel::of(h.state()).rows).map(str::to_owned);
    assert_eq!(stop.as_deref(), Some("chat-c2"));
}

/// ts: keys with a modifier, and keys on a row's other buttons, are left alone
#[test]
fn modifier_keys_and_other_buttons_are_left_alone() {
    let mut h = list(Some(1));
    h.focus("chat-c1");
    h.press("alt+ArrowDown");
    h.press("mod+ArrowDown");
    assert_eq!(focused(&h).as_deref(), Some("chat-c1"));
    h.focus("chat-c1-more");
    h.press("ArrowDown");
    assert_eq!(focused(&h).as_deref(), Some("chat-c1-more"));
}

/// ts: ← on a chat goes to its folder; ← and → close and open the folder
#[test]
fn left_goes_to_the_folder_and_left_right_close_and_open_it() {
    let mut h = list(Some(2));
    h.focus("chat-c2");
    h.press("ArrowLeft");
    assert_eq!(focused(&h).as_deref(), Some("ws-w1"));
    h.press("ArrowRight");
    assert!(h.state().ui.expanded.contains("w1"), "→ on an open folder does nothing");
    h.press("ArrowLeft");
    assert!(!h.state().ui.expanded.contains("w1"));
    assert!(h.by_key("chat-c2").is_none());
    h.press("ArrowRight");
    assert!(h.state().ui.expanded.contains("w1"));
    assert!(h.by_key("chat-c2").is_some());
}

/// ts: leaving the list brings its stop back to the open chat
#[test]
fn leaving_the_list_brings_the_stop_back() {
    let mut h = list(Some(1));
    h.focus("chat-c1");
    h.press("ArrowDown");
    h.press("ArrowDown");
    assert_eq!(focused(&h).as_deref(), Some("chat-c3"));
    h.focus("conversation");
    assert_eq!(list_tab_stops(&mut h), names(&["Alpha", "More for Alpha"]));
}

/// ts: rows that arrive later join the list without adding Tab stops
#[test]
fn rows_that_arrive_later_add_no_tab_stops() {
    let mut h = list(Some(1));
    h.update(|s, tx| {
        s.data.chats.push(chat("c4", "w1", "Delta", 1.0));
        sync_rows(s, tx);
    });
    assert_eq!(list_tab_stops(&mut h), names(&["Alpha", "More for Alpha"]));
    h.focus("conversation");
    h.update(|s, _| s.data.open_chat = Some("c4".into()));
    assert_eq!(list_tab_stops(&mut h), names(&["Delta", "More for Delta"]));
}

fn ev(key: Key) -> KeyEvent {
    KeyEvent { key, mods: Mods::default() }
}

/// ts: in a right-to-left layout → and ← swap: → goes back to the folder and closes it, ← opens it
#[test]
fn right_to_left_swaps_the_arrows() {
    let open = |expanded: bool| {
        let mut items = vec![RovingItem::new("folder", "Folder").expanded(expanded)];
        if expanded {
            for (k, t) in [("a", "Alpha"), ("b", "Bravo"), ("c", "Charlie")] {
                items.push(RovingItem::new(k, t).in_folder("folder").current(k == "b"));
            }
        }
        items
    };
    let mut r = RovingState::new();
    assert_eq!(r.key(&open(true), "b", &ev(Key::Right), true, 0.0), RovingAction::Focus("folder".into()));
    assert_eq!(r.key(&open(true), "folder", &ev(Key::Right), true, 0.0), RovingAction::Toggle("folder".into()));
    assert_eq!(r.key(&open(false), "folder", &ev(Key::Left), true, 0.0), RovingAction::Toggle("folder".into()));
}

/// ts: typing a title's first letters moves to it; the query clears after 500 ms
#[test]
fn typing_a_title_moves_to_it_and_the_query_clears() {
    let mut s = one_workspace(&["Alpha", "Bravo", "Charlie", "Écho", "Bravo two"]);
    s.ui.revealed.insert("w1".into());
    let mut h = mount(s);
    h.focus("chat-c1");
    h.press("b");
    assert_eq!(focused_name(&h).as_deref(), Some("Bravo"));
    // A longer query keeps the current match while it still fits, Space included.
    for k in ["r", "a", "v", "o", " ", "t"] {
        h.press(k);
    }
    assert_eq!(focused_name(&h).as_deref(), Some("Bravo two"));
    h.advance(520.0);
    // Accents and case are ignored.
    h.press("E");
    assert_eq!(focused_name(&h).as_deref(), Some("Écho"));
    h.advance(520.0);
    // The same letter again steps through the rows that start with it, wrapping round.
    h.press("b");
    assert_eq!(focused_name(&h).as_deref(), Some("Bravo two"));
    h.press("b");
    assert_eq!(focused_name(&h).as_deref(), Some("Bravo"));
    h.press("b");
    assert_eq!(focused_name(&h).as_deref(), Some("Bravo two"));
}

/// ts: after a click on a row, typed letters are left for the message box
#[test]
fn after_a_click_letters_are_left_for_the_message_box() {
    let mut h = list(Some(1));
    h.click("chat-c1");
    assert_eq!(focused(&h).as_deref(), Some("chat-c1"));
    h.press("c");
    assert_eq!(focused(&h).as_deref(), Some("chat-c1"));
    assert!(!h.state().ui.roving.typeahead_on());
    // Moving by keyboard hands typing to the list.
    h.press("ArrowDown");
    h.press("c");
    assert_eq!(focused(&h).as_deref(), Some("chat-c3"));
}

/// ts: focus that script moves to a row keeps the way the person last arrived
#[test]
fn script_focus_keeps_the_last_arrival() {
    let mut h = list(Some(1));
    h.click("chat-c1");
    // A dialog closing returns focus to another row: a mouse user's letters still go to the message box.
    script_focus(&mut h, "chat-c2");
    h.press("c");
    assert_eq!(focused(&h).as_deref(), Some("chat-c2"));
    // The keyboard brought focus here (Tab, F6).
    h.focus("conversation");
    h.focus("chat-c1");
    h.press("c");
    assert_eq!(focused_name(&h).as_deref(), Some("Charlie"));
}

/// ts: when the focused row goes, focus moves to the row in its place, or the one before when it was last
#[test]
fn when_the_focused_row_goes_focus_moves_on() {
    let mut h = list(Some(1));
    h.focus("chat-c2");
    let remove = |h: &mut Harness<FakeShell>, id: &'static str| {
        h.update(move |s, tx| {
            s.data.chats.retain(|c| c.id != id);
            sync_rows(s, tx);
        });
    };
    remove(&mut h, "c2");
    assert_eq!(focused(&h).as_deref(), Some("chat-c3"));
    remove(&mut h, "c3");
    assert_eq!(focused(&h).as_deref(), Some("chat-c1"));
    h.update(|s, _| s.data.open_chat = None);
    remove(&mut h, "c1");
    assert_eq!(focused(&h).as_deref(), Some("ws-w1"));
}
