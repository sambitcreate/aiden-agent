//! port-of: renderer/lib/ghostty-terminal/surface.test.ts

use aiden_core::Platform;
use aiden_terminal::{
    CellPoint, KeyPress, TerminalLinkRange, VtScreen, is_terminal_copy_shortcut, is_terminal_host_reserved_shortcut,
    is_terminal_link_activatable, is_terminal_link_pointer_gesture, is_terminal_paste_shortcut,
    terminal_link_at_position, terminal_selection_autoscroll_rows,
};

/// ts: macOS Command chords stay with the host instead of reaching the PTY
#[test]
fn command_chords_stay_with_the_host() {
    assert!(is_terminal_host_reserved_shortcut(&KeyPress { key: "k", meta: true, ..KeyPress::default() }));
    assert!(!is_terminal_host_reserved_shortcut(&KeyPress { key: "k", ctrl: true, ..KeyPress::default() }));
}

/// ts: terminal link affordances honor the host navigation predicate
#[test]
fn link_affordances_honor_the_host_navigation_predicate() {
    let can_activate = |text: &str| {
        text.starts_with("https://")
            || text.starts_with("http://")
            || [".htm", ".html", ".pdf"].iter().any(|end| text.ends_with(end))
    };
    assert!(is_terminal_link_activatable("https://example.com", can_activate));
    assert!(is_terminal_link_activatable("docs/guide.pdf", can_activate));
    assert!(!is_terminal_link_activatable("renderer/main.ts:12", can_activate));
}

/// ts: dragging past the edge speeds up with distance and stops inside the terminal
#[test]
fn dragging_past_the_edge_speeds_up_with_distance() {
    for (y, rows) in [(100.0, 0), (301.0, 1), (49.0, -1), (350.0, 15), (0.0, -15), (900.0, 15)] {
        assert_eq!(terminal_selection_autoscroll_rows(y, 50.0, 300.0), rows, "{y}");
    }
}

/// ts: a link containing wide characters resolves whole from either half of a wide cell
#[test]
fn a_link_with_wide_characters_resolves_from_either_half() {
    let url = "https://example.com/界面/docs";
    let mut vt = VtScreen::new(60, 4);
    vt.write_bytes(format!("see {url} now").as_bytes(), 0);
    let rows = vt.visible_rows();
    let start = "see ".len();
    let first_wide = start + "https://example.com/".len();
    for col in [start, first_wide, first_wide + 1] {
        assert_eq!(terminal_link_at_position(&rows, 0, col, |_| true).map(|l| l.text).as_deref(), Some(url));
    }
    let end = first_wide + 4 + "/docs".len() - 1;
    assert_eq!(
        terminal_link_at_position(&rows, 0, start, |_| true).map(|l| l.range),
        Some(TerminalLinkRange { start: CellPoint { row: 0, col: start }, end: CellPoint { row: 0, col: end } })
    );
    assert_eq!(terminal_link_at_position(&rows, 0, end + 2, |_| true), None);
}

/// ts: a link ending in a wide character covers both of its cells
#[test]
fn a_link_ending_in_a_wide_character_covers_both_cells() {
    let url = "https://example.com/界";
    let mut vt = VtScreen::new(60, 4);
    vt.write_bytes(url.as_bytes(), 0);
    let rows = vt.visible_rows();
    let last = "https://example.com/".len() + 1;
    assert_eq!(terminal_link_at_position(&rows, 0, 0, |_| true).map(|l| l.range.end.col), Some(last));
    assert_eq!(terminal_link_at_position(&rows, 0, last, |_| true).map(|l| l.text).as_deref(), Some(url));
}

/// ts: isMacPlatform and terminal shortcuts read navigator.userAgentData.platform
#[test]
fn terminal_shortcuts_follow_the_platform() {
    let press = |key, meta, ctrl, shift| KeyPress { key, meta, ctrl, shift, alt: false };
    let mac = Platform::MacOs;
    assert!(is_terminal_copy_shortcut(&press("c", true, false, false), mac));
    assert!(!is_terminal_copy_shortcut(&press("c", false, true, false), mac));
    assert!(is_terminal_paste_shortcut(&press("v", true, false, false), mac));
    assert!(!is_terminal_paste_shortcut(&press("Insert", false, false, true), mac));
    assert!(is_terminal_link_pointer_gesture(true, true, false));
    assert!(!is_terminal_link_pointer_gesture(true, false, true));
    assert!(!is_terminal_link_pointer_gesture(true, true, true));

    let linux = Platform::Linux;
    assert!(is_terminal_copy_shortcut(&press("c", false, true, false), linux));
    assert!(is_terminal_paste_shortcut(&press("v", false, true, true), linux));
    assert!(!is_terminal_paste_shortcut(&press("v", false, true, false), linux), "the shell keeps Ctrl+V");
    assert!(is_terminal_paste_shortcut(&press("Insert", false, false, true), linux));
    assert!(is_terminal_link_pointer_gesture(false, false, true));
    assert!(!is_terminal_link_pointer_gesture(false, true, true));
}

/// rust-only: a drag selects whole wide characters in either direction, words and rows resolve
/// around a point, and settling offers the action only over text.
#[test]
fn drag_selection_covers_wide_characters_words_and_rows() {
    let mut vt = VtScreen::new(20, 4);
    vt.write_bytes("ab 界c\r\nnext".as_bytes(), 0);
    let head = vt.viewport_point(4, 0);
    vt.select_between(head, vt.viewport_point(0, 0));
    assert_eq!(vt.selection_text(), "ab 界");
    assert!(!vt.selection_action_visible());
    vt.settle_selection();
    assert!(vt.selection_action_visible());
    let word = vt.word_at(vt.viewport_point(1, 1));
    vt.select_between(word.start, word.end);
    assert_eq!(vt.selection_text(), "next");
    let row = vt.row_at(vt.viewport_point(0, 0));
    vt.select_between(row.start, row.end);
    assert_eq!(vt.selection_text(), "ab 界c");
    vt.select_between(vt.viewport_point(10, 3), vt.viewport_point(12, 3));
    vt.settle_selection();
    assert!(!vt.selection_action_visible());
}
