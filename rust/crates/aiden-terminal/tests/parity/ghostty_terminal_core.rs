//! port-of: renderer/lib/ghostty-terminal/core.test.ts

use aiden_terminal::{KeyPress, VtScreen, is_terminal_report};

fn screen() -> VtScreen {
    VtScreen::new(20, 4)
}

fn cell_text(vt: &VtScreen, col: usize) -> String {
    vt.live_visible_rows()[0].cell_text(col)
}

/// ts: ghosttyCellText converts oversized grapheme clusters without spread limits
#[test]
fn cell_text_converts_oversized_grapheme_clusters() {
    const GRAPHEME_LENGTH: usize = 130_000;
    let mut vt = screen();
    vt.write_bytes(format!("a{}", "\u{301}".repeat(GRAPHEME_LENGTH - 1)).as_bytes(), 0);
    let text = cell_text(&vt, 0);
    assert_eq!(text.chars().count(), GRAPHEME_LENGTH);
    assert!(text.starts_with("a\u{301}"));
    assert!(text.ends_with('\u{301}'));
    assert_eq!(vt.visible_cursor(), Some((1, 0)), "the whole cluster takes one cell");
}

/// ts: ghosttyCellText converts small clusters including astral codepoints
#[test]
fn cell_text_converts_small_clusters_including_astral_codepoints() {
    let mut vt = screen();
    vt.write_bytes("\u{1F642}\u{20E3}".as_bytes(), 0);
    assert_eq!(cell_text(&vt, 0).chars().collect::<Vec<_>>(), ['\u{1F642}', '\u{20E3}']);
    assert_eq!(vt.visible_text(), "\u{1F642}\u{20E3}");
}

/// ts: ghosttyCellText returns an empty string for empty cells
#[test]
fn cell_text_returns_an_empty_string_for_empty_cells() {
    let mut vt = screen();
    vt.write_bytes("界".as_bytes(), 0);
    assert_eq!(cell_text(&vt, 1), "", "the right half of a wide character");
    assert_eq!(cell_text(&vt, 500), "", "past the row");
}

/// rust-only: marks stay with their character when cells shift, and go when it is overwritten.
#[test]
fn combining_marks_follow_their_cell() {
    let mut vt = screen();
    vt.write_bytes("abe\u{301}x".as_bytes(), 0);
    vt.write_bytes(b"\x1b[1;1H\x1b[2@", 0);
    assert_eq!(vt.visible_text(), "  abe\u{301}x");
    vt.write_bytes(b"\x1b[1;1H\x1b[3P", 0);
    assert_eq!(vt.visible_text(), "be\u{301}x");
    vt.write_bytes(b"\x1b[1;2Ho", 0);
    assert_eq!(vt.visible_text(), "box");
}

/// ts: ED3 clears saved scrollback before the visible page is reset
#[test]
fn ed3_clears_saved_scrollback() {
    let mut vt = screen();
    let lines: String = (0..12).map(|i| format!("line {i}\r\n")).collect();
    vt.write_bytes(lines.as_bytes(), 0);
    vt.write_bytes(b"\x1b]133;A\x07", 0);
    let before = vt.scrollbar_state();
    assert!(before.total > before.len);
    vt.write_bytes(b"\x1b[3J\x1b[2J\x1b[H", 0);
    let after = vt.scrollbar_state();
    assert_eq!(after.total, after.len);
    assert!(vt.prompt_marks().iter().all(|m| m.abs_row < after.total), "marks keep naming rows that exist");
}

/// ts: synchronized output follows the program's brackets and can be ended by the host
#[test]
fn synchronized_output_follows_brackets_and_the_host() {
    let mut vt = screen();
    assert!(!vt.is_synchronized_output());
    vt.write_bytes(b"\x1b[?2026h", 0);
    assert!(vt.is_synchronized_output());
    vt.write_bytes(b"\x1b[?2026l", 0);
    assert!(!vt.is_synchronized_output());
    vt.write_bytes(b"\x1b[?2026h", 0);
    vt.end_synchronized_output();
    assert!(!vt.is_synchronized_output());
}

/// ts: a write reports the open group closing even when the same chunk opens another
#[test]
fn a_write_reports_the_open_group_closing() {
    let mut vt = screen();
    vt.write_bytes(b"\x1b[?2026h", 0);
    assert!(vt.write_reporting_sync_end(b"one\x1b[?2026l two\x1b[?2026h three", 0));
    assert!(vt.is_synchronized_output());
    assert!(vt.live_visible_rows()[0].text().contains("one two three"));
}

/// ts: a write inside an open group that never closes it reports nothing
#[test]
fn a_write_inside_an_open_group_reports_nothing() {
    let mut vt = screen();
    vt.write_bytes(b"\x1b[?2026h", 0);
    assert!(!vt.write_reporting_sync_end(b"\x1b[1mstill open", 0));
    assert!(vt.is_synchronized_output());
}

/// ts: a grid resize ends an open synchronized group
#[test]
fn a_grid_resize_ends_an_open_synchronized_group() {
    let mut vt = screen();
    vt.write_bytes(b"\x1b[?2026hdrawn", 0);
    assert!(vt.is_synchronized_output());
    vt.resize(30, 6);
    assert!(!vt.is_synchronized_output());
    assert_eq!(vt.visible_rows().len(), 6);
    assert_eq!(vt.visible_text(), "drawn");
}

/// ts: select all reports the live range and keeps the selected text
#[test]
fn select_all_reports_the_live_range() {
    let mut vt = screen();
    assert_eq!(vt.selection(), None);
    vt.write_bytes(b"alpha\r\nbeta", 0);
    let range = vt.select_all();
    assert!(range.is_some());
    assert_eq!(vt.selection(), range);
    assert_eq!(vt.selection_text(), "alpha\nbeta");
    vt.clear_selection();
    assert_eq!(vt.selection(), None);
}

/// ts: the terminal's own replies to startup queries read as reports, and no key it encodes does
#[test]
fn replies_read_as_reports_and_no_key_does() {
    let mut vt = VtScreen::new(80, 24);
    let queries = [
        "\x1b[c",
        "\x1b[>c",
        "\x1b[=c",
        "\x1b[5n",
        "\x1b[6n",
        "\x1b[?6n",
        "\x1b[?2004$p",
        "\x1b[4$p",
        "\x1b[?u",
        "\x1b[14t",
        "\x1b[16t",
        "\x1b[18t",
        "\x1b]10;?\x07",
        "\x1b]11;?\x1b\\",
        "\x1b]4;1;?\x07",
        "\x1b[>q",
        "\x1bP$qm\x1b\\",
        "\x1bP+q544e\x1b\\",
    ];
    let mut all = Vec::new();
    let mut answered = Vec::new();
    for query in queries {
        vt.write_bytes(query.as_bytes(), 0);
        let reply = vt.take_responses();
        assert!(reply.is_empty() || is_terminal_report(&reply), "reply to {query:?}: {reply:?}");
        if !reply.is_empty() {
            answered.push(query);
        }
        all.extend(reply);
    }
    for query in ["\x1b[c", "\x1b[6n", "\x1b[?u", "\x1b[?2004$p"] {
        assert!(answered.contains(&query), "no reply to {query:?}");
    }
    assert!(is_terminal_report(&all));

    let mut keys: Vec<String> = ('a'..='z').chain('0'..='9').map(String::from).collect();
    keys.extend((1..=12).map(|n| format!("F{n}")));
    keys.extend(
        [
            "ArrowUp",
            "ArrowDown",
            "ArrowLeft",
            "ArrowRight",
            "Home",
            "End",
            "PageUp",
            "PageDown",
            "Insert",
            "Delete",
            "Enter",
            "Tab",
            "Backspace",
            "Escape",
            " ",
            "-",
            "=",
            "[",
            ";",
            "/",
        ]
        .map(str::to_owned),
    );
    for mode in ["", "\x1b[?1h", "\x1b[>1u", "\x1b[>31u"] {
        vt.write_bytes(mode.as_bytes(), 0);
        let mut encoded_keys = 0;
        for key in &keys {
            for mods in 0..8u8 {
                let encoded = vt.encode_key(&KeyPress {
                    key,
                    shift: mods & 1 != 0,
                    ctrl: mods & 2 != 0,
                    alt: mods & 4 != 0,
                    meta: false,
                });
                encoded_keys += usize::from(!encoded.is_empty());
                assert!(!is_terminal_report(&encoded), "{mode:?} {key} mods {mods}: {encoded:?}");
            }
        }
        assert!(encoded_keys > keys.len(), "{mode:?} encoded {encoded_keys} keys");
        vt.write_bytes(if mode == "\x1b[?1h" { b"\x1b[?1l" } else { b"\x1b[<u" }, 0);
        assert_eq!(vt.kitty_keyboard_flags(), 0);
    }
}

/// rust-only: the exact bytes programs read, in the xterm and kitty forms.
#[test]
fn keys_encode_as_xterm_and_kitty_expect() {
    let mut vt = VtScreen::new(80, 24);
    let press = |key| KeyPress { key, ..KeyPress::default() };
    let check = |vt: &VtScreen, key: KeyPress<'_>, want: &str| {
        assert_eq!(String::from_utf8(vt.encode_key(&key)).expect("utf-8"), want, "{key:?}");
    };
    check(&vt, press("ArrowUp"), "\x1b[A");
    check(&vt, KeyPress { ctrl: true, ..press("ArrowRight") }, "\x1b[1;5C");
    check(&vt, KeyPress { shift: true, ..press("Tab") }, "\x1b[Z");
    check(&vt, press("F1"), "\x1bOP");
    check(&vt, press("F3"), "\x1bOR");
    check(&vt, KeyPress { shift: true, ..press("F3") }, "\x1b[13;2~");
    check(&vt, press("Insert"), "\x1b[2~");
    check(&vt, KeyPress { ctrl: true, ..press("c") }, "\x03");
    check(&vt, KeyPress { alt: true, ..press("b") }, "\x1bb");
    vt.write_bytes(b"\x1b[?1h", 0);
    check(&vt, press("ArrowUp"), "\x1bOA");
    vt.write_bytes(b"\x1b[?1l\x1b[>1u", 0);
    check(&vt, press("a"), "a");
    check(&vt, press("Enter"), "\r");
    check(&vt, press("Escape"), "\x1b[27u");
    check(&vt, KeyPress { ctrl: true, ..press("c") }, "\x1b[99;5u");
    vt.write_bytes(b"\x1b[>31u\x1b[?u", 0);
    assert_eq!(vt.take_responses(), b"\x1b[?29u", "event types are not claimed");
    check(&vt, press("a"), "\x1b[97;;97u");
    check(&vt, KeyPress { shift: true, ..press("A") }, "\x1b[97:65;2;65u");
    vt.write_bytes(b"\x1b[<2u", 0);
    check(&vt, press("Escape"), "\x1b");
}

/// rust-only: a flush on Ctrl+C can leave the ESC of a cut sequence in front of the echoed `^C`.
#[test]
fn a_sequence_cut_off_by_ctrl_c_does_not_hide_what_follows() {
    for cut in ["\x1b^C", "\x1b]0;half a title", "\x1bPhalf"] {
        let mut vt = VtScreen::new(40, 4);
        vt.write_bytes(format!("{cut}\r\n\x1b[H\x1b[2Jready> ").as_bytes(), 0);
        assert_eq!(vt.visible_text().trim(), "ready>", "after {cut:?}");
        vt.write_bytes(format!("{cut}\x18\x1b[2J\x1b[Hagain").as_bytes(), 0);
        assert_eq!(vt.visible_text().trim(), "again", "after {cut:?} and a cancel");
    }
}
