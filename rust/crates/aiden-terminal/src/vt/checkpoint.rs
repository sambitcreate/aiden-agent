//! A screen written back out as terminal bytes.
//!
//! The PTY helper keeps a [`VtScreen`] for each shell. When a window attaches it sends
//! [`VtScreen::checkpoint`], and a new screen of the same size that reads those bytes shows the
//! same text, styles, links, prompt marks, modes and cursor. A sequence the shell had only half
//! written is included, so the bytes that follow the checkpoint finish it.
//!
//! Terminal bytes, not a private format: an updated app reads a checkpoint from the older helper
//! it adopts.

use super::{CellStyle, ParserState, SavedMainScreen, VtScreen, char_width};
use crate::cell::{Cell, CellColor, CellFlags, ScreenLine, WIDE_CONTINUATION};
use crate::marks::{PromptMark, PromptMarkKind};

/// Writes cells with as few style and link changes as possible.
struct Writer {
    out: Vec<u8>,
    style: CellStyle,
    link: Option<String>,
}

impl Writer {
    fn new() -> Self {
        Self { out: Vec::new(), style: CellStyle::default(), link: None }
    }

    fn text(&mut self, text: &str) {
        self.out.extend_from_slice(text.as_bytes());
    }

    fn style(&mut self, style: CellStyle) {
        if self.style != style {
            self.style = style;
            self.text(&sgr(style));
        }
    }

    fn link(&mut self, uri: Option<&str>) {
        if self.link.as_deref() != uri {
            self.link = uri.map(str::to_owned);
            self.text(&format!("\x1b]8;;{}\x1b\\", uri.unwrap_or_default()));
        }
    }

    /// Back to plain text, so what follows does not depend on what came before.
    fn plain(&mut self) {
        self.style(CellStyle::default());
        self.link(None);
    }

    fn move_to(&mut self, row: u16, col: u16) {
        self.text(&format!("\x1b[{};{}H", row + 1, col + 1));
    }

    /// Columns `start..end` of `line`, then spaces up to `end` if the line is shorter. `marks`
    /// are the prompt marks of this line, by column.
    fn cells(&mut self, line: &ScreenLine, start: usize, end: usize, marks: &[PromptMark]) {
        let mut marks = marks.iter().peekable();
        for (col, cell) in line.rendered_cells().enumerate().take(end).skip(start) {
            while let Some(mark) = marks.next_if(|mark| usize::from(mark.col) <= col) {
                self.mark(mark.kind);
            }
            let next_continues = line.cells.get(col + 1).is_some_and(|next| next.ch == WIDE_CONTINUATION);
            if cell.ch == WIDE_CONTINUATION
                && col.checked_sub(1).and_then(|c| line.cells.get(c)).is_some_and(|head| char_width(head.ch) == 2)
            {
                continue;
            }
            // Half of a wide character that lost its other half shows as a space.
            let halved = cell.ch == WIDE_CONTINUATION || (char_width(cell.ch) == 2 && !next_continues);
            self.style(cell.style);
            self.link(line.hyperlink_at(col));
            let mut buf = [0; 4];
            self.text(if halved { " " } else { cell.ch.encode_utf8(&mut buf) });
            if let Some(combining) = line.marks_at(col) {
                self.text(combining);
            }
        }
        let padding = end.saturating_sub(line.cells.len().max(start));
        if padding > 0 {
            self.plain();
            self.text(&" ".repeat(padding));
        }
        for mark in marks {
            self.text(&format!("\x1b[{}G", mark.col + 1));
            self.mark(mark.kind);
        }
    }

    fn mark(&mut self, kind: PromptMarkKind) {
        let code = match kind {
            PromptMarkKind::PromptStart => "A".to_owned(),
            PromptMarkKind::CommandStart => "B".to_owned(),
            PromptMarkKind::OutputStart => "C".to_owned(),
            PromptMarkKind::CommandEnd { exit_code: None } => "D".to_owned(),
            PromptMarkKind::CommandEnd { exit_code: Some(code) } => format!("D;{code}"),
        };
        self.text(&format!("\x1b]133;{code}\x07"));
    }

    /// Whole lines from the cursor down, one per row. Returns where each line starts in the
    /// output. `last` is whether nothing follows the final line.
    fn lines<'a>(
        &mut self,
        lines: impl Iterator<Item = &'a ScreenLine>,
        cols: usize,
        first_row: usize,
        marks: &[PromptMark],
        after_wrap: &mut bool,
        last: bool,
    ) -> Vec<usize> {
        let mut starts = Vec::new();
        let mut lines = lines.enumerate().peekable();
        while let Some((index, line)) = lines.next() {
            starts.push(self.out.len());
            let row = first_row + index;
            let from = marks.partition_point(|mark| mark.abs_row < row);
            let to = marks.partition_point(|mark| mark.abs_row <= row);
            // The line before wrapped into this one, which happens at this line's first character.
            let mut end = content_end(line).max(usize::from(*after_wrap));
            if line.wrapped {
                end = end.max(cols).max(line.cells.len());
            }
            self.cells(line, 0, end, marks.get(from..to).unwrap_or_default());
            self.plain();
            *after_wrap = line.wrapped;
            if !line.wrapped && (!last || lines.peek().is_some()) {
                self.text("\r\n");
            }
        }
        starts
    }

    /// The cursor, and the wrap it owes if it sits past a full line.
    fn cursor(&mut self, grid: &[ScreenLine], row: u16, col: u16, pending_wrap: bool) {
        let line = grid.get(usize::from(row)).filter(|_| pending_wrap);
        let Some(line) = line else {
            self.move_to(row, col);
            return;
        };
        // Only a character written to the last column leaves a wrap pending: write it again.
        let end = usize::from(col) + 1;
        let wide = line.cells.get(usize::from(col)).is_some_and(|cell| cell.ch == WIDE_CONTINUATION);
        let start = if wide { col.saturating_sub(1) } else { col };
        self.move_to(row, start);
        self.cells(line, usize::from(start), end, &[]);
        self.plain();
    }

    fn scroll_region(&mut self, top: u16, bottom: u16, rows: u16) {
        if top != 0 || bottom + 1 != rows {
            self.text(&format!("\x1b[{};{}r", top + 1, bottom + 1));
        }
    }

    fn kitty_flags(&mut self, flags: &[u8]) {
        for flag in flags {
            self.text(&format!("\x1b[>{flag}u"));
        }
    }

    /// The sequence the shell has started and not finished.
    fn partial_sequence(&mut self, parser: &ParserState, utf8_pending: &[u8]) {
        match parser {
            ParserState::Ground => self.out.extend_from_slice(utf8_pending),
            ParserState::Escape => self.text("\x1b"),
            ParserState::EscapeIntermediate => self.text("\x1b("),
            ParserState::CsiEntry { prefix, params, subs, current, next_is_sub, intermediate } => {
                self.text("\x1b[");
                self.out.extend((*prefix != 0).then_some(*prefix));
                for (index, param) in params.iter().enumerate() {
                    if index > 0 {
                        self.text(if subs.get(index).copied().unwrap_or(false) { ":" } else { ";" });
                    }
                    self.text(&param.to_string());
                }
                if !params.is_empty() {
                    self.text(if *next_is_sub { ":" } else { ";" });
                }
                if let Some(current) = current {
                    self.text(&current.to_string());
                }
                self.out.extend(*intermediate);
            }
            ParserState::Osc { buf, esc_seen } => {
                self.text("\x1b]");
                self.out.extend_from_slice(buf);
                self.out.extend(esc_seen.then_some(0x1b));
            }
            ParserState::StringConsume { esc_seen } => {
                self.text("\x1bP");
                self.out.extend(esc_seen.then_some(0x1b));
            }
        }
    }
}

/// One past the last column that shows anything.
fn content_end(line: &ScreenLine) -> usize {
    let blank = Cell::default();
    let text = line.cells.iter().rposition(|cell| *cell != blank).map_or(0, |col| col + 1);
    let background = line.backgrounds().last().map_or(0, |span| usize::from(span.end));
    let link = line.hyperlinks().last().map_or(0, |(_, end, _)| usize::from(*end));
    text.max(background).max(link).min(line.cells.len())
}

fn push_color(codes: &mut Vec<String>, color: CellColor, base: u16) {
    match color {
        CellColor::Default => {}
        CellColor::Ansi(n) if n < 8 => codes.push((base + u16::from(n)).to_string()),
        // Bright colours sit 60 above the plain ones.
        CellColor::Ansi(n) => codes.push((base + 60 + u16::from(n) - 8).to_string()),
        CellColor::Indexed(n) => codes.push(format!("{};5;{n}", base + 8)),
        CellColor::Rgb(r, g, b) => codes.push(format!("{};2;{r};{g};{b}", base + 8)),
    }
}

/// The SGR sequence that sets exactly `style`.
fn sgr(style: CellStyle) -> String {
    let mut codes = vec!["0".to_owned()];
    for (flag, code) in [
        (CellFlags::BOLD, "1"),
        (CellFlags::DIM, "2"),
        (CellFlags::ITALIC, "3"),
        (CellFlags::UNDERLINE, "4"),
        (CellFlags::INVERSE, "7"),
        (CellFlags::STRIKETHROUGH, "9"),
    ] {
        if style.flags.contains(flag) {
            codes.push(code.to_owned());
        }
    }
    push_color(&mut codes, style.fg, 30);
    push_color(&mut codes, style.bg, 40);
    format!("\x1b[{}m", codes.join(";"))
}

impl VtScreen {
    /// The bytes that rebuild this screen on a new one of the same size. The oldest scrollback is
    /// left out once it would take more than `max_scrollback_bytes`. What belongs to a view (the
    /// scroll position, the selection) and an open synchronized redraw are not included.
    pub fn checkpoint(&self, max_scrollback_bytes: usize) -> Vec<u8> {
        let cols = usize::from(self.cols);
        let main = self.saved_main.as_ref().map_or(&self.grid, |saved| &saved.grid);
        // A program can move up before it writes a mark, so they are not always in screen order.
        let mut marks = self.prompt_marks.clone();
        marks.sort_by_key(|mark| (mark.abs_row, mark.col));
        let mut after_wrap = false;

        let mut writer = Writer::new();
        let starts = writer.lines(self.scrollback.iter(), cols, 0, &marks, &mut after_wrap, false);
        let size = writer.out.len();
        if size > max_scrollback_bytes {
            // Every line starts plain, so the output can be cut at any of them.
            let cut = starts.iter().copied().find(|start| size - start <= max_scrollback_bytes).unwrap_or(size);
            writer.out.drain(..cut);
        }
        writer.lines(main.iter(), cols, self.scrollback.len(), &marks, &mut after_wrap, true);

        if let Some(SavedMainScreen { grid, cursor_col, cursor_row, scroll_top, scroll_bottom, pending_wrap }) =
            &self.saved_main
        {
            writer.scroll_region(*scroll_top, *scroll_bottom, self.rows);
            writer.cursor(grid, *cursor_row, *cursor_col, *pending_wrap);
            writer.kitty_flags(&self.kitty_flags_other);
            writer.text("\x1b[?1049h");
            writer.lines(self.grid.iter(), cols, 0, &[], &mut false, true);
        }
        writer.scroll_region(self.scroll_top, self.scroll_bottom, self.rows);
        if let Some((col, row, style)) = self.saved_cursor {
            writer.move_to(row, col);
            writer.style(style);
            writer.text("\x1b7");
            writer.plain();
        }
        writer.cursor(&self.grid, self.cursor_row, self.cursor_col, self.pending_wrap);
        writer.kitty_flags(&self.kitty_flags);
        for (changed, sequence) in [
            (!self.cursor_visible, "\x1b[?25l"),
            (!self.cursor_blinking, "\x1b[?12l"),
            (self.application_cursor, "\x1b[?1h"),
            (self.bracketed_paste, "\x1b[?2004h"),
            (self.mouse_mode_1000, "\x1b[?1000h"),
            (self.mouse_mode_1002, "\x1b[?1002h"),
            (self.mouse_mode_1003, "\x1b[?1003h"),
            (self.mouse_mode_sgr, "\x1b[?1006h"),
        ] {
            if changed {
                writer.text(sequence);
            }
        }
        writer.style(self.style);
        writer.link(self.active_hyperlink.as_deref());
        writer.partial_sequence(&self.parser, &self.utf8_pending);
        writer.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: usize = usize::MAX;

    fn screen(cols: u16, rows: u16, bytes: &[u8]) -> VtScreen {
        let mut vt = VtScreen::new(cols, rows);
        vt.write_bytes(bytes, 0);
        vt
    }

    fn rebuilt(from: &VtScreen) -> VtScreen {
        let mut vt = VtScreen::new(from.cols, from.rows);
        vt.write_bytes(&from.checkpoint(ALL), 0);
        assert!(vt.take_responses().is_empty(), "a checkpoint must not make the terminal answer");
        vt
    }

    /// Everything a program or a person could tell two screens apart by.
    fn assert_same(left: &VtScreen, right: &VtScreen, context: &str) {
        let rows = |lines: &[ScreenLine]| lines.iter().map(ScreenLine::text).collect::<Vec<_>>();
        assert_eq!(rows(&left.grid), rows(&right.grid), "grid text: {context}");
        assert_eq!(left.grid, right.grid, "grid: {context}");
        assert_eq!(left.scrollback, right.scrollback, "scrollback: {context}");
        assert_eq!(
            left.saved_main.as_ref().map(|s| (&s.grid, s.cursor_col, s.cursor_row, s.pending_wrap)),
            right.saved_main.as_ref().map(|s| (&s.grid, s.cursor_col, s.cursor_row, s.pending_wrap)),
            "main screen: {context}"
        );
        assert_eq!(
            left.saved_main.as_ref().map(|s| (s.scroll_top, s.scroll_bottom)),
            right.saved_main.as_ref().map(|s| (s.scroll_top, s.scroll_bottom)),
            "main scroll region: {context}"
        );
        assert_eq!(
            (left.cursor_col, left.cursor_row, left.pending_wrap, left.saved_cursor),
            (right.cursor_col, right.cursor_row, right.pending_wrap, right.saved_cursor),
            "cursor: {context}"
        );
        assert_eq!(
            (left.scroll_top, left.scroll_bottom, left.style, &left.active_hyperlink),
            (right.scroll_top, right.scroll_bottom, right.style, &right.active_hyperlink),
            "region and style: {context}"
        );
        assert_eq!(
            (left.cursor_visible, left.cursor_blinking, left.application_cursor, left.bracketed_paste),
            (right.cursor_visible, right.cursor_blinking, right.application_cursor, right.bracketed_paste),
            "modes: {context}"
        );
        assert_eq!(
            (left.mouse_mode_1000, left.mouse_mode_1002, left.mouse_mode_1003, left.mouse_mode_sgr),
            (right.mouse_mode_1000, right.mouse_mode_1002, right.mouse_mode_1003, right.mouse_mode_sgr),
            "mouse modes: {context}"
        );
        assert_eq!(
            (&left.kitty_flags, &left.kitty_flags_other),
            (&right.kitty_flags, &right.kitty_flags_other),
            "kitty flags: {context}"
        );
        assert_eq!(left.prompt_marks, right.prompt_marks, "prompt marks: {context}");
    }

    fn assert_round_trip(bytes: &[u8]) {
        let vt = screen(24, 5, bytes);
        assert_same(&rebuilt(&vt), &vt, &format!("{:?}", String::from_utf8_lossy(bytes)));
    }

    #[test]
    fn a_checkpoint_keeps_text_styles_and_scrollback() {
        assert_round_trip(b"");
        assert_round_trip(b"one\r\ntwo\r\n\r\nfour\r\nfive\r\nsix\r\nseven");
        assert_round_trip(b"\x1b[1;3;4;31mred\x1b[0m \x1b[2;7;9;38;5;200;48;2;1;2;3mall\x1b[m x\x1b[92;103mbright");
        assert_round_trip("wide 漢字 and e\u{301} marks ".repeat(4).as_bytes());
        assert_round_trip(b"\x1b]8;;https://example.test\x1b\\link\x1b]8;;\x1b\\ after\r\n\x1b[44m\x1b[Kpainted");
    }

    #[test]
    fn a_checkpoint_keeps_where_lines_wrapped() {
        assert_round_trip("a line that is much longer than the screen is wide, twice".as_bytes());
        // Exactly full: the wrap is still owed.
        assert_round_trip(b"abcdefghijklmnopqrstuvwx");
        assert_round_trip("abcdefghijklmnopqrstuv漢".as_bytes());
        // A wide character that did not fit moves down and leaves a space.
        assert_round_trip("abcdefghijklmnopqrstuvw漢 next".as_bytes());
    }

    #[test]
    fn a_checkpoint_keeps_a_full_screen_program_and_the_screen_under_it() {
        assert_round_trip(
            b"$ vim\r\nold\x1b[>1u\x1b[?1049h\x1b[>5u\x1b[2;4r\x1b[3;7Hbody\x1b[?25l\x1b[?1h\x1b[?1002h\x1b[?1006h\x1b[?2004h",
        );
        let mut vt = rebuilt(&screen(24, 5, b"$ vim\r\nold\x1b[?1049hfull screen"));
        vt.write_bytes(b"\x1b[?1049l", 0);
        assert_eq!(vt.visible_text(), "$ vim\nold");
    }

    #[test]
    fn a_checkpoint_keeps_the_saved_cursor_and_scroll_region() {
        assert_round_trip(b"\x1b[2;4r\x1b[3;5H\x1b[33m\x1b7\x1b[0;35m\x1b[4;9Hx\x1b[?12l");
    }

    #[test]
    fn a_checkpoint_keeps_prompt_marks() {
        assert_round_trip(
            b"\x1b]133;A\x07$ \x1b]133;B\x07false\r\n\x1b]133;C\x07\x1b]133;D;1\x07\x1b]133;A\x07$ \x1b]133;B\x07",
        );
    }

    #[test]
    fn a_checkpoint_taken_inside_a_sequence_lets_the_rest_finish_it() {
        let whole =
            "\x1b[1;38:2::10:20:30mhi\x1b]8;;https://a.test/\u{e9}\x1b\\link\x1b]8;;\x07\x1b[?25l\x1b(B\x1b[2 q\
                     \x1bPignored\x1b\\\u{1f600} é\x1b[>4;2m\x1b[4:3mcurly"
                .as_bytes();
        let expected = screen(24, 5, whole);
        for split in 0..=whole.len() {
            let mut vt = rebuilt(&screen(24, 5, &whole[..split]));
            vt.write_bytes(&whole[split..], 0);
            assert_same(&vt, &expected, &format!("split at byte {split}"));
        }
    }

    #[test]
    fn a_checkpoint_drops_the_oldest_scrollback_first() {
        let mut vt = VtScreen::new(24, 5);
        for line in 0..200 {
            vt.write_bytes(format!("line {line}\r\n").as_bytes(), 0);
        }
        let mut short = VtScreen::new(24, 5);
        short.write_bytes(&vt.checkpoint(100), 0);
        assert_eq!(short.visible_text(), vt.visible_text());
        assert!(short.scrollback.len() < 12, "{} lines kept", short.scrollback.len());
        assert_eq!(short.scrollback.back().map(ScreenLine::text), vt.scrollback.back().map(ScreenLine::text));
    }

    /// Random programs: whatever a screen went through, its checkpoint rebuilds it.
    #[test]
    fn a_checkpoint_rebuilds_a_screen_after_any_output() {
        const PIECES: &[&str] = &[
            "word ",
            "漢字",
            "e\u{301}",
            "\r\n",
            "\n",
            "\r",
            "\t",
            "\u{8}",
            "a long run of plain text ",
            "\x1b[1m",
            "\x1b[31;44m",
            "\x1b[38;5;99m",
            "\x1b[0m",
            "\x1b[7;9m",
            "\x1b[K",
            "\x1b[1K",
            "\x1b[2K",
            "\x1b[J",
            "\x1b[1J",
            "\x1b[2J",
            "\x1b[H",
            "\x1b[3;9H",
            "\x1b[5;24H",
            "\x1b[A",
            "\x1b[2C",
            "\x1b[2;4r",
            "\x1b[r",
            "\x1b[L",
            "\x1b[M",
            "\x1b[3@",
            "\x1b[2P",
            "\x1b[4X",
            "\x1b[S",
            "\x1b[T",
            "\x1bM",
            "\x1b7",
            "\x1b8",
            "\x1b[?1049h",
            "\x1b[?1049l",
            "\x1b[?25l",
            "\x1b[?25h",
            "\x1b[>1u",
            "\x1b[<u",
            "\x1b]8;;https://a.test\x07",
            "\x1b]8;;\x07",
        ];
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state >> 33).unwrap()
        };
        for _ in 0..600 {
            let program: String = (0..next() % 60).map(|_| PIECES[next() % PIECES.len()]).collect();
            let vt = screen(24, 5, program.as_bytes());
            let copy = rebuilt(&vt);
            let shown = |vt: &VtScreen| -> Vec<Vec<crate::cell::RenderedCell>> {
                let lines = vt.scrollback.iter().chain(&vt.grid);
                lines.map(|line| line.rendered_cells().collect()).collect()
            };
            // A halved wide character is redrawn as a space, so compare what is left of it as one.
            let whole = |rows: Vec<Vec<crate::cell::RenderedCell>>| -> Vec<Vec<_>> {
                rows.into_iter()
                    .map(|row| {
                        (0..row.len())
                            .map(|col| {
                                let mut cell = row[col];
                                let halved = if cell.ch == WIDE_CONTINUATION {
                                    col == 0 || char_width(row[col - 1].ch) != 2
                                } else {
                                    char_width(cell.ch) == 2
                                        && row.get(col + 1).is_none_or(|c| c.ch != WIDE_CONTINUATION)
                                };
                                if halved {
                                    cell.ch = ' ';
                                }
                                cell
                            })
                            .collect()
                    })
                    .collect()
            };
            assert_eq!(whole(shown(&copy)), whole(shown(&vt)), "{program:?}");
            assert_eq!(
                (copy.cursor_row, copy.cursor_col, copy.pending_wrap, copy.style, copy.is_alternate_screen()),
                (vt.cursor_row, vt.cursor_col, vt.pending_wrap, vt.style, vt.is_alternate_screen()),
                "{program:?}"
            );
        }
    }
}
