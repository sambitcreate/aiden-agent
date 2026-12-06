//! Behavioral tests for cursor blink, links (including wide chars, wrapped lines, OSC 8),
//! find (next/prev/wrap/scroll/count), and OSC 133 prompt marks.

use aiden_terminal::{
    CellPoint, PromptMarkKind, TerminalFindState, TerminalLinkKind, TerminalLinkRange, VtScreen,
    is_terminal_link_activatable, is_terminal_link_pointer_gesture, should_blink_terminal_cursor,
    terminal_link_at_position, terminal_link_at_viewport_position,
};

#[test]
fn cursor_blink_respects_focus_mode_visibility_and_reduced_motion() {
    assert!(should_blink_terminal_cursor(true, true, true, false));
    assert!(!should_blink_terminal_cursor(false, true, true, false));
    assert!(!should_blink_terminal_cursor(true, false, true, false));
    assert!(!should_blink_terminal_cursor(true, true, false, false));
    assert!(!should_blink_terminal_cursor(true, true, true, true));

    let mut vt = VtScreen::new(40, 6);
    assert!(vt.is_cursor_blinking(), "default cursor blink is enabled like TS");
    // DECSCUSR steady block (CSI 2 SP q) disables blink.
    vt.write_bytes(b"\x1b[2 q", 0);
    assert!(!vt.is_cursor_blinking());
    // DECSCUSR blinking bar (CSI 5 SP q) re-enables blink.
    vt.write_bytes(b"\x1b[5 q", 0);
    assert!(vt.is_cursor_blinking());
    // DEC private mode 12 disables/enables blink.
    vt.write_bytes(b"\x1b[?12l", 0);
    assert!(!vt.is_cursor_blinking());
    vt.write_bytes(b"\x1b[?12h", 0);
    assert!(vt.is_cursor_blinking());
}

#[test]
fn terminal_link_affordances_honor_host_predicate() {
    let can_activate = |text: &str| {
        text.starts_with("http://") || text.starts_with("https://") || text.ends_with(".html") || text.ends_with(".pdf")
    };
    assert!(is_terminal_link_activatable("https://example.com", can_activate));
    assert!(is_terminal_link_activatable("docs/guide.pdf", can_activate));
    assert!(!is_terminal_link_activatable("renderer/main.ts:12", can_activate));
    assert!(is_terminal_link_pointer_gesture(true, true, false));
    assert!(!is_terminal_link_pointer_gesture(true, false, true));
    assert!(is_terminal_link_pointer_gesture(false, false, true));
    assert!(!is_terminal_link_pointer_gesture(false, true, false));
}

#[test]
fn link_containing_wide_chars_resolves_whole_from_either_half_of_wide_cell() {
    let url = "https://example.com/界面/docs";
    let mut vt = VtScreen::new(60, 4);
    vt.write_bytes(format!("see {url} now").as_bytes(), 0);
    let rows = vt.visible_rows();
    let start = "see ".len();
    let first_wide_col = start + "https://example.com/".len();
    for col in [start, first_wide_col, first_wide_col + 1] {
        let hit = terminal_link_at_position(&rows, 0, col, |_| true).expect("link hit");
        assert_eq!(hit.text, url);
        assert_eq!(hit.kind, TerminalLinkKind::Url);
    }
    let end_col = first_wide_col + 2 * 2 + "/docs".len() - 1;
    let hit = terminal_link_at_position(&rows, 0, start, |_| true).expect("link range");
    assert_eq!(
        hit.range,
        TerminalLinkRange { start: CellPoint { row: 0, col: start }, end: CellPoint { row: 0, col: end_col } }
    );
    assert!(terminal_link_at_position(&rows, 0, end_col + 2, |_| true).is_none());
}

#[test]
fn link_ending_in_wide_char_covers_both_cells() {
    let url = "https://example.com/界";
    let mut vt = VtScreen::new(60, 4);
    vt.write_bytes(url.as_bytes(), 0);
    let rows = vt.visible_rows();
    let last_col = "https://example.com/".len() + 1;
    let hit = terminal_link_at_position(&rows, 0, 0, |_| true).expect("link");
    assert_eq!(hit.range.end.col, last_col);
    assert_eq!(terminal_link_at_position(&rows, 0, last_col, |_| true).expect("trailing half").text, url);
}

#[test]
fn wrapped_url_and_osc8_hyperlink_resolve_across_cells() {
    let mut vt = VtScreen::new(24, 4);
    let url = "https://example.com/very/long/path/page";
    vt.write_bytes(url.as_bytes(), 0);
    let rows = vt.visible_rows();
    let hit = terminal_link_at_position(&rows, 1, 2, |_| true).expect("wrapped link");
    assert_eq!(hit.text, url);
    assert_eq!(hit.range.start, CellPoint { row: 0, col: 0 });
    assert_eq!(hit.range.end.row, 1);

    // Explicit OSC 8 hyperlink
    let mut vt2 = VtScreen::new(40, 4);
    vt2.write_bytes(b"click \x1b]8;;https://aiden.example/help\x07here\x1b]8;;\x07 now", 0);
    let rows2 = vt2.visible_rows();
    let hit2 = terminal_link_at_position(&rows2, 0, 7, |_| true).expect("osc8 link");
    assert_eq!(hit2.text, "https://aiden.example/help");
    assert_eq!(
        hit2.range,
        TerminalLinkRange { start: CellPoint { row: 0, col: 6 }, end: CellPoint { row: 0, col: 9 } }
    );
}

#[test]
fn find_searches_scrollback_and_visible_rows_with_next_prev_wrap_and_count() {
    let mut vt = VtScreen::new(40, 4);
    for i in 0..10 {
        vt.write_bytes(format!("line {i} alpha\r\n").as_bytes(), 0);
    }
    let mut find = TerminalFindState::default();
    find.open(&mut vt);
    find.set_query("ALPHA".to_owned(), &mut vt);
    assert_eq!(find.matches.len(), 10);
    assert_eq!(find.match_count_label(), "1 of 10");
    // Viewport scrolled up to show row 0 in scrollback.
    assert!(vt.viewport_offset() > 0);

    find.next(&mut vt);
    assert_eq!(find.match_count_label(), "2 of 10");
    find.prev(&mut vt);
    assert_eq!(find.match_count_label(), "1 of 10");
    // Prev from first wraps to last.
    find.prev(&mut vt);
    assert_eq!(find.match_count_label(), "10 of 10");

    find.set_query("not-present".to_owned(), &mut vt);
    assert_eq!(find.match_count_label(), "No results");
    assert!(find.active_match().is_none());

    find.close();
    assert!(!find.open);
    assert!(find.matches.is_empty());
}

#[test]
fn osc133_prompt_marks_record_and_navigate_between_prompts() {
    let mut vt = VtScreen::new(40, 4);
    // Emit 3 prompts separated by output lines so early prompts scroll into scrollback.
    vt.write_bytes(b"\x1b]133;A\x07$ \x1b]133;B\x07echo 1\r\n\x1b]133;C\x071\r\n\x1b]133;D;0\x07", 0);
    vt.write_bytes(b"pad1\r\npad2\r\npad3\r\n", 0);
    vt.write_bytes(b"\x1b]133;A\x07$ \x1b]133;B\x07false\r\n\x1b]133;C\x07\x1b]133;D;1\x07", 0);
    vt.write_bytes(b"pad4\r\npad5\r\npad6\r\n", 0);
    vt.write_bytes(b"\x1b]133;A\x07$ ", 0);

    let marks = vt.prompt_marks();
    let starts: Vec<usize> =
        marks.iter().filter(|m| m.kind == PromptMarkKind::PromptStart).map(|m| m.abs_row).collect();
    assert_eq!(starts.len(), 3);
    assert!(marks.iter().any(|m| m.kind == PromptMarkKind::CommandEnd { exit_code: Some(0) }));
    assert!(marks.iter().any(|m| m.kind == PromptMarkKind::CommandEnd { exit_code: Some(1) }));

    assert_eq!(vt.viewport_offset(), 0);
    assert!(vt.jump_to_prev_prompt());
    let after_first_jump = vt.viewport_offset();
    assert!(after_first_jump > 0);
    assert!(vt.jump_to_prev_prompt());
    assert!(vt.viewport_offset() > after_first_jump);
    assert!(vt.jump_to_next_prompt());
    assert_eq!(vt.viewport_offset(), after_first_jump);
}

/// rust-only (`surface.ts` `terminalLinkAtPositionWithRange`): only viewport rows are resolved, so
/// a wrapped link whose head scrolled above the viewport, or whose tail continues below it, never
/// activates as the truncated text a click would otherwise open.
#[test]
fn wrapped_links_cut_off_by_the_viewport_never_resolve() {
    let url = "https://example.com/very/long/path/page";
    // 24 columns, 4 rows: the URL wraps across two rows, and three more lines scroll its head
    // into scrollback, leaving its tail as the first visible row.
    let mut vt = VtScreen::new(24, 4);
    vt.write_bytes(url.as_bytes(), 0);
    vt.write_bytes(b"\r\na\r\nb\r\nc", 0);
    let rows = vt.visible_rows();
    // The head of the URL is in scrollback now: the first visible row continues it.
    assert!(vt.viewport_head_continues_above());
    assert!(
        terminal_link_at_viewport_position(&rows, vt.viewport_head_continues_above(), 0, 2, |_| true).is_none(),
        "a tail whose head is above the viewport must not open as a link"
    );
    // Without the viewport flag the same rows read as a complete (wrong) link.
    let wrong = terminal_link_at_position(&rows, 0, 2, |_| true).expect("truncated match");
    assert_ne!(wrong.text, url);

    // Scrolled up so the URL's head is the last visible row and its tail is below the viewport.
    let mut vt = VtScreen::new(24, 4);
    vt.write_bytes(b"1\r\n2\r\n3\r\n", 0);
    vt.write_bytes(url.as_bytes(), 0);
    vt.write_bytes(b"\r\nmore\r\nlines\r\nhere\r\nend", 0);
    // Scroll to the very top: rows "1", "2", "3" and the URL head.
    vt.scroll_lines(-(vt.scrollback_len() as isize));
    let rows = vt.visible_rows();
    let head_row = rows.iter().position(|l| l.cells.first().is_some_and(|c| c.ch == 'h')).expect("head visible");
    assert_eq!(head_row, rows.len() - 1, "the URL head is the last visible row");
    assert!(rows[head_row].wrapped);
    assert!(
        terminal_link_at_viewport_position(&rows, vt.viewport_head_continues_above(), head_row, 3, |_| true).is_none(),
        "a head whose tail is below the viewport must not open as a link"
    );

    // A whole wrapped URL inside the viewport still resolves.
    let mut vt = VtScreen::new(24, 4);
    vt.write_bytes(url.as_bytes(), 0);
    let rows = vt.visible_rows();
    let hit = terminal_link_at_viewport_position(&rows, vt.viewport_head_continues_above(), 1, 2, |_| true)
        .expect("whole wrapped link");
    assert_eq!(hit.text, url);
}
