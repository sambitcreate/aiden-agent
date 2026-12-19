//! port-of: renderer/lib/reveal-in-list.test.ts
//!
//! The scroll itself is Rune's `Tx::scroll_into_view_in`; these cases check what it does to a real
//! list of the app, the message history above the composer.

use aiden_composer_core::history::composer_history_from_messages;
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{COMPOSER_INPUT_KEY, HISTORY_LIST_KEY, WorkspaceEntry, history_option_key};
use aiden_protocol::ChatMessage;
use aiden_rune_test::Harness;

use super::mount;

/// Twelve past prompts, far more than the history list shows at once.
fn open_history() -> Harness<FakeComposerHost> {
    let messages: Vec<ChatMessage> = (0..12)
        .map(|index| {
            aiden_json::from_value(aiden_json::json!({
                "id": format!("u{index}"),
                "role": "user",
                "content": format!("Prompt {index}"),
                "createdAt": 1_700_000_000_000_i64 + index * 1_000,
            }))
            .unwrap()
        })
        .collect();
    let mut host = FakeComposerHost::new().with_workspaces(vec![WorkspaceEntry::new("ws", "README", 1)], Some("ws"));
    host.snap.has_messages = true;
    host.history_entries = composer_history_from_messages(&messages, None);
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h.press("ArrowUp");
    h.settle();
    h
}

/// Where the list's content sits; it moves up as the list scrolls down.
fn content_top(h: &Harness<FakeComposerHost>) -> f32 {
    row(h, 0).0
}

/// A row's top and bottom.
fn row(h: &Harness<FakeComposerHost>, index: usize) -> (f32, f32) {
    let rect = h.by_key(&history_option_key(&format!("u{index}"))).unwrap().info.rect;
    (rect[1], rect[1] + rect[3])
}

/// ts: a row already in view doesn't scroll the list
#[test]
fn a_row_already_in_view_doesnt_scroll_the_list() {
    let mut h = open_history();
    let before = content_top(&h);
    h.press("ArrowUp"); // Prompt 10, just above the newest, is already on screen.
    h.settle();
    assert_eq!(h.state().draft(), "Prompt 10");
    assert!((content_top(&h) - before).abs() < 0.5, "{before} -> {}", content_top(&h));
}

/// ts: a row above or below the view scrolls just enough, keeping the scroll padding clear
#[test]
fn a_row_above_or_below_the_view_scrolls_just_enough() {
    let mut h = open_history();
    let top = h.by_key(HISTORY_LIST_KEY).unwrap().info.rect[1];
    let bottom = top + 240.0;
    // Above: step up until a press scrolls the list; that row then starts at the view's top edge.
    let mut above = 11;
    let start = content_top(&h);
    while (content_top(&h) - start).abs() < 0.5 {
        assert!(above > 0, "the list never scrolled");
        above -= 1;
        h.press("ArrowUp");
        h.settle();
    }
    let edge = row(&h, above).0;
    assert!(edge >= top - 0.5 && edge < top + 12.0, "row {above} starts at {edge}, the view at {top}");

    // On to the first row: never past the top.
    while above > 0 {
        above -= 1;
        h.press("ArrowUp");
        h.settle();
    }
    let first = content_top(&h);
    assert!(first >= top - 0.5 && first < top + 12.0, "the first row starts at {first}, the view at {top}");

    // Below: the first row that needs a scroll ends at the view's bottom edge.
    let start = content_top(&h);
    let mut below = 0;
    while (content_top(&h) - start).abs() < 0.5 {
        below += 1;
        assert!(below < 12, "the list never scrolled back");
        h.press("ArrowDown");
        h.settle();
    }
    let edge = row(&h, below).1;
    assert!(edge <= bottom + 1.5 && edge > bottom - 12.0, "row {below} ends at {edge}, the view at {bottom}");
}
