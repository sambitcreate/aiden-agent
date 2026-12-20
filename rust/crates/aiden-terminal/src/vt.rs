//! Pure safe Rust VT100/xterm parser, screen grid, scrollback, DEC 2026 synchronized output,
//! mouse tracking, and selection (`renderer/lib/ghostty-terminal/{core,surface}.ts`).

use std::collections::VecDeque;
use std::sync::Arc;

use crate::context::TerminalContextSelection;
use crate::marks::{PromptMark, PromptMarkKind, parse_osc_133};

/// Minimum terminal columns (`main/services/terminal.ts`).
pub const MIN_COLS: u16 = 20;
/// Maximum terminal columns (`main/services/terminal.ts`).
pub const MAX_COLS: u16 = 500;
/// Minimum terminal rows (`main/services/terminal.ts`).
pub const MIN_ROWS: u16 = 4;
/// Maximum terminal rows (`main/services/terminal.ts`).
pub const MAX_ROWS: u16 = 300;
/// Maximum lines kept in scrollback history (`terminal-history.ts`).
pub const MAX_SCROLLBACK_LINES: usize = 5_000;
/// Timeout after which an unterminated DEC 2026 synchronized redraw flushes (`surface.ts:44`).
pub const SYNCHRONIZED_OUTPUT_TIMEOUT_MS: i64 = 500;
/// Half a cursor blink cycle in milliseconds (`surface.ts:42`).
pub const CURSOR_BLINK_MS: i64 = 500;
/// The cell right of a wide (two-column) character: it holds no character of its own.
pub const WIDE_CONTINUATION: char = '\u{0}';
/// Most CSI parameters kept per sequence; the rest are dropped (no unbounded growth).
const MAX_CSI_PARAMS: usize = 32;
/// Most bytes of combining marks one cell keeps, so output cannot grow a single cell forever.
const MAX_CLUSTER_BYTES: usize = 1024 * 1024;
/// Most keyboard-flag levels a program can push (`CSI > flags u`); the oldest goes first.
const MAX_KITTY_STACK: usize = 8;
/// Kitty keyboard flags this terminal honours: disambiguate (1), alternate keys (4), report all
/// keys (8) and associated text (16). Event types (2) are left out: only presses arrive here.
const SUPPORTED_KITTY_FLAGS: u8 = 0b1_1101;
/// Maximum bytes buffered for one OSC sequence (OSC 8 URIs / OSC 133 marks).
const MAX_OSC_BYTES: usize = 4_096;

/// Returns `true` when the terminal cursor should actively blink (`shouldBlinkTerminalCursor`,
/// `surface.ts:148`). Unfocused terminals and reduced-motion readers get a steady cursor.
pub fn should_blink_terminal_cursor(
    focused: bool,
    cursor_blinking: bool,
    cursor_visible: bool,
    reduced_motion: bool,
) -> bool {
    focused && cursor_blinking && cursor_visible && !reduced_motion
}

/// Columns a character occupies on the grid: 0 for combining marks and zero-width format
/// characters, 2 for East Asian wide/fullwidth characters and emoji, else 1.
pub fn char_width(ch: char) -> usize {
    let c = ch as u32;
    if c < 0x300 {
        return 1;
    }
    const ZERO: &[(u32, u32)] = &[
        (0x0300, 0x036F),
        (0x0483, 0x0489),
        (0x0591, 0x05BD),
        (0x0610, 0x061A),
        (0x064B, 0x065F),
        (0x0E31, 0x0E31),
        (0x0E34, 0x0E3A),
        (0x1AB0, 0x1AFF),
        (0x1DC0, 0x1DFF),
        (0x200B, 0x200F),
        (0x2028, 0x202E),
        (0x2060, 0x2064),
        (0x20D0, 0x20FF),
        (0xFE00, 0xFE0F),
        (0xFE20, 0xFE2F),
        (0xFEFF, 0xFEFF),
        (0xE0100, 0xE01EF),
    ];
    const WIDE: &[(u32, u32)] = &[
        (0x1100, 0x115F),
        (0x231A, 0x231B),
        (0x2329, 0x232A),
        (0x23E9, 0x23EC),
        (0x23F0, 0x23F0),
        (0x23F3, 0x23F3),
        (0x25FD, 0x25FE),
        (0x2614, 0x2615),
        (0x2648, 0x2653),
        (0x267F, 0x267F),
        (0x2693, 0x2693),
        (0x26A1, 0x26A1),
        (0x26AA, 0x26AB),
        (0x26BD, 0x26BE),
        (0x26C4, 0x26C5),
        (0x26CE, 0x26CE),
        (0x26D4, 0x26D4),
        (0x26EA, 0x26EA),
        (0x26F2, 0x26F3),
        (0x26F5, 0x26F5),
        (0x26FA, 0x26FA),
        (0x26FD, 0x26FD),
        (0x2705, 0x2705),
        (0x270A, 0x270B),
        (0x2728, 0x2728),
        (0x274C, 0x274C),
        (0x274E, 0x274E),
        (0x2753, 0x2755),
        (0x2757, 0x2757),
        (0x2795, 0x2797),
        (0x27B0, 0x27B0),
        (0x27BF, 0x27BF),
        (0x2B1B, 0x2B1C),
        (0x2B50, 0x2B50),
        (0x2B55, 0x2B55),
        (0x2E80, 0x303E),
        (0x3041, 0x33FF),
        (0x3400, 0x4DBF),
        (0x4E00, 0x9FFF),
        (0xA000, 0xA4CF),
        (0xA960, 0xA97F),
        (0xAC00, 0xD7A3),
        (0xF900, 0xFAFF),
        (0xFE10, 0xFE19),
        (0xFE30, 0xFE6F),
        (0xFF00, 0xFF60),
        (0xFFE0, 0xFFE6),
        (0x16FE0, 0x18CFF),
        (0x1B000, 0x1B2FF),
        (0x1F004, 0x1F004),
        (0x1F0CF, 0x1F0CF),
        (0x1F18E, 0x1F18E),
        (0x1F191, 0x1F19A),
        (0x1F200, 0x1F251),
        (0x1F300, 0x1F320),
        (0x1F32D, 0x1F335),
        (0x1F337, 0x1F37C),
        (0x1F37E, 0x1F393),
        (0x1F3A0, 0x1F3CA),
        (0x1F3CF, 0x1F3D3),
        (0x1F3E0, 0x1F3F0),
        (0x1F3F4, 0x1F3F4),
        (0x1F3F8, 0x1F43E),
        (0x1F440, 0x1F440),
        (0x1F442, 0x1F4FC),
        (0x1F4FF, 0x1F53D),
        (0x1F54B, 0x1F54E),
        (0x1F550, 0x1F567),
        (0x1F57A, 0x1F57A),
        (0x1F595, 0x1F596),
        (0x1F5A4, 0x1F5A4),
        (0x1F5FB, 0x1F64F),
        (0x1F680, 0x1F6C5),
        (0x1F6CC, 0x1F6CC),
        (0x1F6D0, 0x1F6D2),
        (0x1F6D5, 0x1F6D7),
        (0x1F6DC, 0x1F6DF),
        (0x1F6EB, 0x1F6EC),
        (0x1F6F4, 0x1F6FC),
        (0x1F7E0, 0x1F7EB),
        (0x1F7F0, 0x1F7F0),
        (0x1F90C, 0x1F93A),
        (0x1F93C, 0x1F945),
        (0x1F947, 0x1F9FF),
        (0x1FA70, 0x1FAFF),
        (0x20000, 0x2FFFD),
        (0x30000, 0x3FFFD),
    ];
    let within = |table: &[(u32, u32)]| {
        table
            .binary_search_by(|&(lo, hi)| {
                if hi < c {
                    std::cmp::Ordering::Less
                } else if lo > c {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    };
    if within(ZERO) {
        0
    } else if within(WIDE) {
        2
    } else {
        1
    }
}

/// Expected length of a UTF-8 sequence from its lead byte (0 for a byte that cannot lead one).
fn utf8_sequence_len(lead: u8) -> usize {
    match lead {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 0,
    }
}

/// Terminal cell color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellColor {
    #[default]
    Default,
    /// Standard 16 ANSI colors (0-7 normal, 8-15 bright).
    Ansi(u8),
    /// 256-color indexed palette.
    Indexed(u8),
    /// 24-bit RGB color.
    Rgb(u8, u8, u8),
}

/// Visual attributes of one cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellStyle {
    pub fg: CellColor,
    pub bg: CellColor,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub strikethrough: bool,
}

/// One cell on the terminal grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub style: CellStyle,
}

// Compile-time 64-bit size ceilings for hot terminal grid types (baseline before Wave 4 packing).
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<Cell>() <= 20);
    assert!(std::mem::size_of::<CellStyle>() <= 14);
    assert!(std::mem::size_of::<CellColor>() <= 4);
    assert!(std::mem::size_of::<ScreenLine>() <= 80);
};

impl Default for Cell {
    fn default() -> Self {
        Self { ch: ' ', style: CellStyle::default() }
    }
}

/// One line in the grid or scrollback buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenLine {
    pub cells: Vec<Cell>,
    /// True when this line soft-wrapped onto the next line.
    pub wrapped: bool,
    /// Explicit OSC 8 hyperlink spans `(start_col, end_col_exclusive, uri)`.
    pub hyperlinks: Vec<(u16, u16, Arc<str>)>,
    /// Combining marks written after a cell's character, `(column, marks)` by column.
    pub combining: Vec<(u16, String)>,
}

impl ScreenLine {
    fn blank(cols: usize) -> Self {
        Self { cells: vec![Cell::default(); cols], wrapped: false, hyperlinks: Vec::new(), combining: Vec::new() }
    }

    /// Plain text of the line with trailing spaces trimmed (`surface.ts:1995`).
    pub fn text(&self) -> String {
        let mut s = self.slice_text(0, self.cells.len());
        while s.ends_with(' ') {
            s.pop();
        }
        s
    }

    /// The combining marks on the character at `col`.
    pub fn marks_at(&self, col: usize) -> Option<&str> {
        let col = u16::try_from(col).ok()?;
        let at = self.combining.binary_search_by_key(&col, |(c, _)| *c).ok()?;
        self.combining.get(at).map(|(_, marks)| marks.as_str())
    }

    /// The whole grapheme cluster of the cell at `col`: its character and every combining mark
    /// on it (`ghosttyCellText`). Empty for a cell that holds no character of its own.
    pub fn cell_text(&self, col: usize) -> String {
        self.slice_text(col, col.saturating_add(1))
    }

    /// The text of columns `start..end`, spaces kept.
    fn slice_text(&self, start: usize, end: usize) -> String {
        let mut out = String::new();
        for (col, cell) in self.cells.iter().enumerate().take(end).skip(start) {
            if cell.ch == WIDE_CONTINUATION {
                continue;
            }
            out.push(cell.ch);
            if !self.combining.is_empty()
                && let Some(marks) = self.marks_at(col)
            {
                out.push_str(marks);
            }
        }
        out
    }

    fn push_mark(&mut self, col: usize, mark: char) {
        let Ok(col) = u16::try_from(col) else { return };
        match self.combining.binary_search_by_key(&col, |(c, _)| *c) {
            Ok(at) => {
                if let Some((_, marks)) = self.combining.get_mut(at)
                    && marks.len() + mark.len_utf8() <= MAX_CLUSTER_BYTES
                {
                    marks.push(mark);
                }
            }
            Err(at) => self.combining.insert(at, (col, mark.to_string())),
        }
    }

    fn drop_marks(&mut self, start: usize, end: usize) {
        self.combining.retain(|(c, _)| usize::from(*c) < start || usize::from(*c) >= end);
    }

    fn set_cols(&mut self, cols: usize) {
        self.cells.resize(cols, Cell::default());
        self.drop_marks(cols, usize::MAX);
    }

    /// Returns the explicit OSC 8 hyperlink URI at `col`, if any.
    pub fn hyperlink_at(&self, col: usize) -> Option<&str> {
        let col = u16::try_from(col).ok()?;
        self.hyperlinks.iter().find(|(start, end, _)| col >= *start && col < *end).map(|(_, _, uri)| uri.as_ref())
    }

    fn set_hyperlink_cell(&mut self, col: usize, uri: Option<&Arc<str>>) {
        let Ok(c) = u16::try_from(col) else { return };
        // Remove any existing span covering `c` (splitting if needed).
        let mut next = Vec::with_capacity(self.hyperlinks.len() + 1);
        for (start, end, existing) in self.hyperlinks.drain(..) {
            if c < start || c >= end {
                next.push((start, end, existing));
            } else {
                if start < c {
                    next.push((start, c, Arc::clone(&existing)));
                }
                if c + 1 < end {
                    next.push((c + 1, end, existing));
                }
            }
        }
        if let Some(uri) = uri {
            next.push((c, c + 1, Arc::clone(uri)));
        }
        next.sort_by_key(|(s, _, _)| *s);
        // Coalesce adjacent identical URIs.
        let mut merged: Vec<(u16, u16, Arc<str>)> = Vec::with_capacity(next.len());
        for (s, e, u) in next {
            if let Some(last) = merged.last_mut()
                && last.1 == s
                && last.2 == u
            {
                last.1 = e;
            } else {
                merged.push((s, e, u));
            }
        }
        self.hyperlinks = merged;
    }

    fn clear_range(&mut self, start: usize, end: usize, style: CellStyle) {
        let len = self.cells.len();
        let s = start.min(len);
        let e = end.min(len);
        for cell in &mut self.cells[s..e] {
            *cell = Cell { ch: ' ', style };
        }
        self.drop_marks(s, e);
        if !self.hyperlinks.is_empty() && s < e {
            let s16 = s as u16;
            let e16 = e as u16;
            let mut next = Vec::with_capacity(self.hyperlinks.len());
            for (hs, he, uri) in self.hyperlinks.drain(..) {
                if he <= s16 || hs >= e16 {
                    next.push((hs, he, uri));
                } else {
                    if hs < s16 {
                        next.push((hs, s16, Arc::clone(&uri)));
                    }
                    if he > e16 {
                        next.push((e16, he, uri));
                    }
                }
            }
            self.hyperlinks = next;
        }
    }
}

/// A 0-based coordinate in absolute buffer space (row 0 = oldest scrollback line).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CellPoint {
    pub row: usize,
    pub col: usize,
}

/// Selected range in absolute buffer coordinates (inclusive endpoints).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionRange {
    pub start: CellPoint,
    pub end: CellPoint,
}

/// Where the viewport sits in the whole buffer, in rows (`scrollbarState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollbarState {
    /// Scrollback and screen rows together.
    pub total: usize,
    /// The first visible row.
    pub offset: usize,
    /// Visible rows.
    pub len: usize,
}

#[derive(Clone, Debug)]
struct PresentedFrame {
    rows: Vec<ScreenLine>,
    cursor: (u16, u16),
    cursor_visible: bool,
}

#[derive(Clone, Debug)]
struct SavedMainScreen {
    grid: Vec<ScreenLine>,
    cursor_col: u16,
    cursor_row: u16,
    scroll_top: u16,
    scroll_bottom: u16,
    pending_wrap: bool,
}

#[derive(Clone, Debug, Default)]
enum ParserState {
    #[default]
    Ground,
    Escape,
    EscapeIntermediate,
    CsiEntry {
        /// The private-marker byte (`?`, `>`, `=`, `<`) or 0.
        prefix: u8,
        params: Vec<u16>,
        /// Per parameter: whether a `:` (sub-parameter) separator came before it.
        subs: Vec<bool>,
        current: Option<u16>,
        next_is_sub: bool,
        intermediate: Option<u8>,
    },
    Osc {
        buf: Vec<u8>,
        esc_seen: bool,
    },
    StringConsume {
        esc_seen: bool,
    },
}

/// Complete terminal screen state + VT parser.
#[derive(Clone, Debug)]
pub struct VtScreen {
    cols: u16,
    rows: u16,
    scrollback: VecDeque<ScreenLine>,
    grid: Vec<ScreenLine>,
    saved_main: Option<SavedMainScreen>,
    cursor_col: u16,
    cursor_row: u16,
    cursor_visible: bool,
    /// Whether the cursor blinks when focused and reduced-motion is off (default `true`,
    /// matching TS `applyDefaultCursorBlink`; updated by DECSCUSR and DEC private mode 12).
    cursor_blinking: bool,
    pending_wrap: bool,
    scroll_top: u16,
    scroll_bottom: u16,
    style: CellStyle,
    saved_cursor: Option<(u16, u16, CellStyle)>,
    /// Lines scrolled UP from the live bottom (0 = at live bottom).
    viewport_offset: usize,
    /// Selection in absolute buffer coordinates.
    selection: Option<SelectionRange>,
    /// Whether the floating "Add to chat" action is shown for the current selection.
    selection_action_visible: bool,
    /// DEC mode 2026 (synchronized output).
    synchronized_output: bool,
    /// Single paint deadline spanning back-to-back synchronized groups (`surface.ts:1947`).
    sync_paint_deadline_ms: Option<i64>,
    /// Deadline for the currently open synchronized group.
    sync_group_deadline_ms: Option<i64>,
    /// Whether this write closed a synchronized group (`onSynchronizedOutputEnd`).
    sync_group_closed: bool,
    /// Frozen frame shown while DEC 2026 synchronized output is active.
    presented_frame: Option<PresentedFrame>,
    /// DEC mouse reporting modes (1000, 1002, 1003, 1006).
    mouse_mode_1000: bool,
    mouse_mode_1002: bool,
    mouse_mode_1003: bool,
    mouse_mode_sgr: bool,
    /// Incremental parser state.
    parser: ParserState,
    /// Pending incomplete UTF-8 byte sequence across chunks.
    utf8_pending: Vec<u8>,
    /// Replies the terminal owes the program (device attributes, cursor position reports), in
    /// order; the PTY writer drains them with [`VtScreen::take_responses`].
    responses: Vec<u8>,
    /// DECCKM (`CSI ? 1 h`): arrow keys send `ESC O x` instead of `ESC [ x`.
    application_cursor: bool,
    /// Kitty keyboard flags pushed by the program on this screen, the last one in force.
    kitty_flags: Vec<u8>,
    /// The other screen's kitty flags (main and alternate keep their own).
    kitty_flags_other: Vec<u8>,
    /// Bracketed paste (`CSI ? 2004 h`).
    bracketed_paste: bool,
    /// Active OSC 8 hyperlink URI applied to newly written cells.
    active_hyperlink: Option<Arc<str>>,
    /// Recorded OSC 133 semantic prompt marks in absolute buffer coordinates.
    prompt_marks: Vec<PromptMark>,
}

impl VtScreen {
    /// Creates a new screen with dimensions clamped to `[MIN_COLS..=MAX_COLS]` x `[MIN_ROWS..=MAX_ROWS]`.
    pub fn new(cols: u16, rows: u16) -> Self {
        let cols = cols.clamp(MIN_COLS, MAX_COLS);
        let rows = rows.clamp(MIN_ROWS, MAX_ROWS);
        let grid = (0..rows as usize).map(|_| ScreenLine::blank(cols as usize)).collect();
        Self {
            cols,
            rows,
            scrollback: VecDeque::new(),
            grid,
            saved_main: None,
            cursor_col: 0,
            cursor_row: 0,
            cursor_visible: true,
            cursor_blinking: true,
            pending_wrap: false,
            scroll_top: 0,
            scroll_bottom: rows.saturating_sub(1),
            style: CellStyle::default(),
            saved_cursor: None,
            viewport_offset: 0,
            selection: None,
            selection_action_visible: false,
            synchronized_output: false,
            sync_paint_deadline_ms: None,
            sync_group_deadline_ms: None,
            sync_group_closed: false,
            presented_frame: None,
            mouse_mode_1000: false,
            mouse_mode_1002: false,
            mouse_mode_1003: false,
            mouse_mode_sgr: false,
            parser: ParserState::Ground,
            utf8_pending: Vec::new(),
            responses: Vec::new(),
            application_cursor: false,
            kitty_flags: Vec::new(),
            kitty_flags_other: Vec::new(),
            bracketed_paste: false,
            active_hyperlink: None,
            prompt_marks: Vec::new(),
        }
    }

    /// Whether the cursor is configured to blink (DECSCUSR / DEC private mode 12).
    pub fn is_cursor_blinking(&self) -> bool {
        self.cursor_blinking
    }

    /// Whether DECTCEM cursor visibility is enabled.
    pub fn is_cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    /// Total lines across scrollback + live grid.
    pub fn all_lines_count(&self) -> usize {
        self.total_lines()
    }

    /// Returns the line at `abs_row` (`0` = oldest scrollback line).
    pub fn line_at_abs(&self, abs_row: usize) -> Option<&ScreenLine> {
        self.line_at(abs_row)
    }

    /// All recorded OSC 133 semantic prompt marks in absolute buffer coordinates.
    pub fn prompt_marks(&self) -> &[PromptMark] {
        &self.prompt_marks
    }

    /// Scrolls the viewport so `abs_row` is visible (centered when possible).
    /// Returns `true` if `viewport_offset` changed.
    pub fn scroll_to_abs_row(&mut self, abs_row: usize) -> bool {
        if self.is_alternate_screen() {
            return false;
        }
        let rows = usize::from(self.rows);
        let max_offset = self.scrollback.len();
        let current_top = max_offset.saturating_sub(self.viewport_offset);
        let current_bottom = current_top + rows;
        if abs_row >= current_top && abs_row < current_bottom {
            return false;
        }
        let desired_top = abs_row.saturating_sub(rows / 2).min(max_offset);
        let next_offset = max_offset.saturating_sub(desired_top);
        if next_offset != self.viewport_offset {
            self.viewport_offset = next_offset;
            self.retire_selection_action();
            true
        } else {
            false
        }
    }

    /// Jumps the viewport to the previous `PromptStart` (OSC 133;A) mark above the current view.
    pub fn jump_to_prev_prompt(&mut self) -> bool {
        if self.is_alternate_screen() {
            return false;
        }
        let current_top = self.scrollback.len().saturating_sub(self.viewport_offset);
        let target = self
            .prompt_marks
            .iter()
            .rev()
            .find(|m| m.kind == PromptMarkKind::PromptStart && m.abs_row < current_top)
            .map(|m| m.abs_row);
        let Some(row) = target else { return false };
        let next_offset = self.scrollback.len().saturating_sub(row);
        if next_offset != self.viewport_offset {
            self.viewport_offset = next_offset;
            self.retire_selection_action();
            true
        } else {
            false
        }
    }

    /// Jumps the viewport to the next `PromptStart` (OSC 133;A) mark below the current top row.
    pub fn jump_to_next_prompt(&mut self) -> bool {
        if self.is_alternate_screen() {
            return false;
        }
        let current_top = self.scrollback.len().saturating_sub(self.viewport_offset);
        let target = self
            .prompt_marks
            .iter()
            .find(|m| m.kind == PromptMarkKind::PromptStart && m.abs_row > current_top)
            .map(|m| m.abs_row);
        let Some(row) = target else {
            return self.scroll_to_bottom();
        };
        let next_offset = self.scrollback.len().saturating_sub(row);
        if next_offset != self.viewport_offset {
            self.viewport_offset = next_offset;
            self.retire_selection_action();
            true
        } else {
            false
        }
    }

    /// Drains the replies owed to the program (`ESC [ ? 62 ; 22 c`, `ESC [ row ; col R`, ...).
    pub fn take_responses(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.responses)
    }

    /// Whether the program asked for application cursor keys (DECCKM).
    pub fn is_application_cursor(&self) -> bool {
        self.application_cursor
    }

    /// The kitty keyboard flags in force (0 = the legacy encoding).
    pub fn kitty_keyboard_flags(&self) -> u8 {
        self.kitty_flags.last().copied().unwrap_or(0)
    }

    /// Encodes a key press for the program as its modes ask (`encodeKey`). Empty when the key
    /// sends nothing.
    pub fn encode_key(&self, key: &crate::keys::KeyPress<'_>) -> Vec<u8> {
        crate::keys::encode_key(
            key,
            crate::keys::KeyModes {
                application_cursor: self.application_cursor,
                kitty_flags: self.kitty_keyboard_flags(),
            },
        )
    }

    /// Whether the program asked for bracketed paste (mode 2004).
    pub fn is_bracketed_paste(&self) -> bool {
        self.bracketed_paste
    }

    pub fn cols(&self) -> u16 {
        self.cols
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    pub fn is_alternate_screen(&self) -> bool {
        self.saved_main.is_some()
    }

    pub fn is_synchronized_output(&self) -> bool {
        self.synchronized_output
    }

    pub fn is_mouse_tracking(&self) -> bool {
        self.mouse_mode_1000 || self.mouse_mode_1002 || self.mouse_mode_1003
    }

    pub fn is_sgr_mouse(&self) -> bool {
        self.mouse_mode_sgr
    }

    pub fn viewport_offset(&self) -> usize {
        self.viewport_offset
    }

    /// The viewport's place in the buffer.
    pub fn scrollbar_state(&self) -> ScrollbarState {
        let history = self.scrollback_len();
        ScrollbarState {
            total: history + usize::from(self.rows),
            offset: history.saturating_sub(self.viewport_offset),
            len: usize::from(self.rows),
        }
    }

    pub fn scrollback_len(&self) -> usize {
        if self.is_alternate_screen() { 0 } else { self.scrollback.len() }
    }

    pub fn selection(&self) -> Option<SelectionRange> {
        self.selection
    }

    pub fn has_selection(&self) -> bool {
        self.selection.is_some()
    }

    pub fn selection_action_visible(&self) -> bool {
        self.selection.is_some() && self.selection_action_visible
    }

    /// Retires the floating selection action (without necessarily clearing the selection, or on move).
    pub fn retire_selection_action(&mut self) {
        self.selection_action_visible = false;
    }

    /// Clears both selection and floating selection action.
    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.selection_action_visible = false;
    }

    /// Selects all non-empty content in the terminal buffer and activates the floating action.
    pub fn select_all(&mut self) -> Option<SelectionRange> {
        let total = self.total_lines();
        if total == 0 {
            self.clear_selection();
            return None;
        }
        let mut first_non_empty = None;
        let mut last_non_empty = None;
        let mut last_col = 0usize;
        for row in 0..total {
            let last_cell = self
                .line_at(row)
                .and_then(|line| line.cells.iter().rposition(|c| c.ch != ' ' && c.ch != WIDE_CONTINUATION));
            if let Some(col) = last_cell {
                if first_non_empty.is_none() {
                    first_non_empty = Some(row);
                }
                last_non_empty = Some(row);
                // A wide character's selection covers both of its columns.
                let wide_tail =
                    self.line_at(row).and_then(|l| l.cells.get(col + 1)).is_some_and(|c| c.ch == WIDE_CONTINUATION);
                last_col = if wide_tail { col + 1 } else { col };
            }
        }
        let (start_row, end_row) = match (first_non_empty, last_non_empty) {
            (Some(s), Some(e)) => (s, e),
            _ => {
                self.clear_selection();
                return None;
            }
        };
        let range = SelectionRange {
            start: CellPoint { row: start_row, col: 0 },
            end: CellPoint { row: end_row, col: last_col },
        };
        self.selection = Some(range);
        self.selection_action_visible = true;
        Some(range)
    }

    /// The buffer point shown at viewport cell `(col, row)`, clamped into the viewport. The right
    /// half of a wide character means its head.
    pub fn viewport_point(&self, col: usize, row: usize) -> CellPoint {
        let row = row.min(usize::from(self.rows).saturating_sub(1));
        let col = col.min(usize::from(self.cols).saturating_sub(1));
        let top = self.scrollback_len().saturating_sub(self.viewport_offset);
        CellPoint { row: top + row, col }
    }

    /// Selects from `anchor` to `head`, whichever comes first, covering whole wide characters.
    /// A drag calls this on every move; [`Self::settle_selection`] ends it.
    pub fn select_between(&mut self, anchor: CellPoint, head: CellPoint) {
        let (mut start, mut end) = if anchor <= head { (anchor, head) } else { (head, anchor) };
        let continues = |p: CellPoint| {
            self.line_at(p.row).and_then(|l| l.cells.get(p.col)).is_some_and(|c| c.ch == WIDE_CONTINUATION)
        };
        if continues(start) {
            start.col = start.col.saturating_sub(1);
        }
        if continues(CellPoint { row: end.row, col: end.col + 1 }) {
            end.col += 1;
        }
        self.selection = Some(SelectionRange { start, end });
        self.selection_action_visible = false;
    }

    /// The word at `point` (`selectWord`): the run of non-blank, or of blank, cells around it.
    pub fn word_at(&self, point: CellPoint) -> SelectionRange {
        let Some(line) = self.line_at(point.row) else { return SelectionRange { start: point, end: point } };
        let blank = |col: usize| line.cells.get(col).is_none_or(|c| c.ch == ' ');
        let kind = blank(point.col);
        let mut start = point.col;
        while start > 0 && blank(start - 1) == kind {
            start -= 1;
        }
        let mut end = point.col;
        while end + 1 < line.cells.len() && blank(end + 1) == kind {
            end += 1;
        }
        SelectionRange { start: CellPoint { row: point.row, col: start }, end: CellPoint { row: point.row, col: end } }
    }

    /// The whole row at `point` (`selectLine`).
    pub fn row_at(&self, point: CellPoint) -> SelectionRange {
        SelectionRange {
            start: CellPoint { row: point.row, col: 0 },
            end: CellPoint { row: point.row, col: usize::from(self.cols).saturating_sub(1) },
        }
    }

    /// Ends a drag: the floating action shows when the selection holds text (`onSelectionSettled`).
    pub fn settle_selection(&mut self) {
        self.selection_action_visible = !self.selection_text().is_empty();
    }

    /// The selected text (`selectionText`), empty without a selection.
    pub fn selection_text(&self) -> String {
        self.selected_context("").map_or_else(String::new, |selected| selected.text)
    }

    /// Extracts the currently selected text and 1-based line numbers for composer attachment.
    pub fn selected_context(&self, label: &str) -> Option<TerminalContextSelection> {
        let range = self.selection?;
        let (start, end) = if range.start <= range.end { (range.start, range.end) } else { (range.end, range.start) };
        let total = self.total_lines();
        if start.row >= total {
            return None;
        }
        let end_row = end.row.min(total.saturating_sub(1));
        let mut lines = Vec::with_capacity(end_row - start.row + 1);
        for r in start.row..=end_row {
            let col_start = if r == start.row { start.col } else { 0 };
            let col_end = if r == end.row { end.col + 1 } else { usize::MAX };
            let mut slice = self.line_at(r).map_or_else(String::new, |line| line.slice_text(col_start, col_end));
            while slice.ends_with(' ') {
                slice.pop();
            }
            lines.push(slice);
        }
        let text = lines.join("\n");
        if text.trim().is_empty() {
            return None;
        }
        Some(TerminalContextSelection {
            label: label.to_owned(),
            line_start: start.row + 1,
            line_end: end_row + 1,
            text,
        })
    }

    /// Scrolls the viewport by `delta` lines (negative = up into history, positive = down toward live bottom).
    /// Returns `true` if the viewport offset changed.
    pub fn scroll_lines(&mut self, delta: isize) -> bool {
        if self.is_alternate_screen() {
            return false;
        }
        let max_offset = self.scrollback.len();
        let next = if delta < 0 {
            self.viewport_offset.saturating_add(delta.unsigned_abs()).min(max_offset)
        } else {
            self.viewport_offset.saturating_sub(delta as usize)
        };
        if next != self.viewport_offset {
            self.viewport_offset = next;
            self.selection_action_visible = false;
            true
        } else {
            false
        }
    }

    pub fn scroll_page_up(&mut self) -> bool {
        self.scroll_lines(-(self.rows as isize))
    }

    pub fn scroll_page_down(&mut self) -> bool {
        self.scroll_lines(self.rows as isize)
    }

    pub fn scroll_to_top(&mut self) -> bool {
        if self.is_alternate_screen() {
            return false;
        }
        let max_offset = self.scrollback.len();
        if self.viewport_offset != max_offset {
            self.viewport_offset = max_offset;
            self.selection_action_visible = false;
            true
        } else {
            false
        }
    }

    pub fn scroll_to_bottom(&mut self) -> bool {
        if self.viewport_offset != 0 {
            self.viewport_offset = 0;
            self.selection_action_visible = false;
            true
        } else {
            false
        }
    }

    /// Clears the visible terminal view and scrollback, retiring any active selection (`surface.ts` `clear()`).
    pub fn clear_view(&mut self) {
        self.scrollback.clear();
        self.prompt_marks.clear();
        for line in &mut self.grid {
            *line = ScreenLine::blank(self.cols as usize);
        }
        self.cursor_col = 0;
        self.cursor_row = 0;
        self.pending_wrap = false;
        self.viewport_offset = 0;
        self.presented_frame = None;
        self.active_hyperlink = None;
        self.clear_selection();
    }

    /// Resizes the grid, preserving existing lines and clamping cursor.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = cols.clamp(MIN_COLS, MAX_COLS);
        let rows = rows.clamp(MIN_ROWS, MAX_ROWS);
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.selection_action_visible = false;
        // The program redraws for the new size; a frame frozen at the old one would show wrong.
        self.end_synchronized_output();
        for line in &mut self.grid {
            line.set_cols(cols as usize);
        }
        // The main screen saved under the alternate one follows the new size too, so leaving the
        // alternate screen restores a grid of the current dimensions.
        if let Some(saved) = self.saved_main.as_mut() {
            for line in &mut saved.grid {
                line.set_cols(cols as usize);
            }
            let rows_now = rows as usize;
            if saved.grid.len() > rows_now {
                let excess = saved.grid.len() - rows_now;
                let drained: Vec<_> = saved.grid.drain(..excess).collect();
                saved.cursor_row = saved.cursor_row.saturating_sub(excess as u16);
                for line in drained {
                    if self.scrollback.len() >= MAX_SCROLLBACK_LINES {
                        self.scrollback.pop_front();
                    }
                    self.scrollback.push_back(line);
                }
            }
            while saved.grid.len() < rows_now {
                saved.grid.push(ScreenLine::blank(cols as usize));
            }
            saved.scroll_top = 0;
            saved.scroll_bottom = rows.saturating_sub(1);
        }

        let new_rows = rows as usize;
        if new_rows > self.grid.len() {
            while self.grid.len() < new_rows {
                self.grid.push(ScreenLine::blank(cols as usize));
            }
        } else if new_rows < self.grid.len() {
            let mut excess = self.grid.len() - new_rows;
            // Blank lines below the cursor go first, as in xterm and ghostty: shrinking a
            // screen that holds only a prompt must not push empty rows into scrollback.
            while excess > 0
                && self.grid.len() > usize::from(self.cursor_row) + 1
                && self.grid.last().is_some_and(|line| line.cells.iter().all(|c| c.ch == ' '))
            {
                self.grid.pop();
                excess -= 1;
            }
            if self.saved_main.is_none() {
                let drained: Vec<_> = self.grid.drain(..excess).collect();
                for line in drained {
                    self.push_scrollback(line);
                }
            } else {
                self.grid.truncate(new_rows);
            }
            self.cursor_row = self.cursor_row.saturating_sub(excess as u16);
        }
        self.cols = cols;
        self.rows = rows;
        self.cursor_col = self.cursor_col.min(cols.saturating_sub(1));
        self.cursor_row = self.cursor_row.min(rows.saturating_sub(1));
        self.scroll_top = 0;
        self.scroll_bottom = rows.saturating_sub(1);
        self.pending_wrap = false;
        self.viewport_offset = self.viewport_offset.min(self.scrollback_len());
    }

    /// Feeds raw PTY bytes into the VT parser at timestamp `now_ms`.
    /// New output retires the floating selection action (`terminal-drawer.tsx:282`).
    pub fn write_bytes(&mut self, bytes: &[u8], now_ms: i64) {
        self.write_reporting_sync_end(bytes, now_ms);
    }

    /// [`Self::write_bytes`], returning whether the synchronized group open before the write was
    /// closed by it, also when the same bytes open another one.
    pub fn write_reporting_sync_end(&mut self, bytes: &[u8], now_ms: i64) -> bool {
        if bytes.is_empty() {
            return false;
        }
        let was_synchronized = self.synchronized_output;
        self.sync_group_closed = false;
        self.selection_action_visible = false;
        let mut combined;
        let slice = if self.utf8_pending.is_empty() {
            bytes
        } else {
            combined = std::mem::take(&mut self.utf8_pending);
            combined.extend_from_slice(bytes);
            combined.as_slice()
        };

        let mut i = 0;
        while i < slice.len() {
            let b = slice[i];
            if !matches!(self.parser, ParserState::Ground) || b < 0x80 {
                self.feed_byte(b, now_ms);
                i += 1;
            } else {
                // Decode exactly one character: the bytes after it may be controls or escape
                // sequences, which must reach the parser rather than the grid.
                let need = utf8_sequence_len(b);
                if need == 0 {
                    self.put_char('\u{FFFD}');
                    i += 1;
                    continue;
                }
                let available = slice.len() - i;
                if available < need {
                    if slice[i + 1..].iter().all(|c| c & 0xC0 == 0x80) {
                        // Incomplete sequence at the end of this read: finish it with the next one.
                        self.utf8_pending.extend_from_slice(&slice[i..]);
                        break;
                    }
                    self.put_char('\u{FFFD}');
                    i += 1;
                    continue;
                }
                match std::str::from_utf8(&slice[i..i + need]).ok().and_then(|s| s.chars().next()) {
                    Some(ch) => {
                        self.put_char(ch);
                        i += need;
                    }
                    None => {
                        self.put_char('\u{FFFD}');
                        i += 1;
                    }
                }
            }
        }

        // If we finished the chunk outside synchronized output, release any frozen frame.
        if !self.synchronized_output {
            self.presented_frame = None;
            self.sync_paint_deadline_ms = None;
            self.sync_group_deadline_ms = None;
        }
        was_synchronized && self.sync_group_closed
    }

    /// Ends an open synchronized group from the host's side and shows what it drew so far.
    pub fn end_synchronized_output(&mut self) {
        self.synchronized_output = false;
        self.presented_frame = None;
        self.sync_group_deadline_ms = None;
        self.sync_paint_deadline_ms = None;
    }

    /// When an open synchronized redraw times out, so the owner can wake to call [`Self::tick`].
    pub fn sync_deadline_ms(&self) -> Option<i64> {
        if self.synchronized_output { self.sync_group_deadline_ms } else { None }
    }

    /// Checks DEC 2026 synchronized output timeout (`SYNCHRONIZED_OUTPUT_TIMEOUT_MS`).
    /// Returns `true` if an unterminated synchronized redraw was forced open.
    pub fn tick(&mut self, now_ms: i64) -> bool {
        if self.synchronized_output && self.sync_group_deadline_ms.is_some_and(|deadline| now_ms >= deadline) {
            self.end_synchronized_output();
            return true;
        }
        false
    }

    /// Returns the currently visible rows (honoring DEC 2026 frozen frame and viewport scroll offset).
    pub fn visible_rows(&self) -> Vec<ScreenLine> {
        if let Some(frame) = &self.presented_frame {
            return frame.rows.clone();
        }
        self.live_visible_rows()
    }

    /// Whether the first visible row continues a soft-wrapped line whose head is above the
    /// viewport (in scrollback), so link resolution can refuse its truncated tail.
    pub fn viewport_head_continues_above(&self) -> bool {
        if self.is_alternate_screen() {
            return false;
        }
        let top = self.scrollback.len().saturating_sub(self.viewport_offset);
        top > 0 && self.line_at(top - 1).is_some_and(|line| line.wrapped)
    }

    /// Cursor position `(col, row)` in viewport coordinates if visible (None when scrolled up or hidden).
    pub fn visible_cursor(&self) -> Option<(u16, u16)> {
        if let Some(frame) = &self.presented_frame {
            return frame.cursor_visible.then_some(frame.cursor);
        }
        if !self.cursor_visible || self.viewport_offset > 0 {
            return None;
        }
        Some((self.cursor_col, self.cursor_row))
    }

    /// Accessible terminal transcript text for the visible screen (`surface.ts:1992-1995`).
    pub fn visible_text(&self) -> String {
        let joined = self.visible_rows().iter().map(ScreenLine::text).collect::<Vec<_>>().join("\n");
        joined.trim_end().to_owned()
    }

    /// The rows the program has drawn at the viewport, including an unfinished synchronized frame
    /// that [`Self::visible_rows`] still holds back.
    pub fn live_visible_rows(&self) -> Vec<ScreenLine> {
        let rows = self.rows as usize;
        if self.is_alternate_screen() || self.viewport_offset == 0 {
            return self.grid.clone();
        }
        let sb_len = self.scrollback.len();
        let top = sb_len.saturating_sub(self.viewport_offset);
        let mut out = Vec::with_capacity(rows);
        for idx in top..(top + rows) {
            if let Some(line) = self.line_at(idx) {
                out.push(line.clone());
            } else {
                out.push(ScreenLine::blank(self.cols as usize));
            }
        }
        out
    }

    fn total_lines(&self) -> usize {
        if self.is_alternate_screen() { self.grid.len() } else { self.scrollback.len() + self.grid.len() }
    }

    fn line_at(&self, absolute_row: usize) -> Option<&ScreenLine> {
        if self.is_alternate_screen() {
            return self.grid.get(absolute_row);
        }
        let sb_len = self.scrollback.len();
        if absolute_row < sb_len { self.scrollback.get(absolute_row) } else { self.grid.get(absolute_row - sb_len) }
    }

    fn capture_presented_frame(&self) -> PresentedFrame {
        PresentedFrame {
            rows: self.live_visible_rows(),
            cursor: (self.cursor_col, self.cursor_row),
            cursor_visible: self.cursor_visible && self.viewport_offset == 0,
        }
    }

    fn feed_byte(&mut self, b: u8, now_ms: i64) {
        let state = std::mem::take(&mut self.parser);
        match state {
            ParserState::Ground => match b {
                0x1b => self.parser = ParserState::Escape,
                b'\r' => {
                    self.cursor_col = 0;
                    self.pending_wrap = false;
                }
                b'\n' | 0x0b | 0x0c => self.line_feed(),
                0x08 => {
                    self.pending_wrap = false;
                    self.cursor_col = self.cursor_col.saturating_sub(1);
                }
                b'\t' => {
                    self.pending_wrap = false;
                    let next = ((self.cursor_col / 8) + 1) * 8;
                    self.cursor_col = next.min(self.cols.saturating_sub(1));
                }
                0x07 | 0x00 | 0x0e | 0x0f => {}
                0x20..=0x7e => self.put_char(b as char),
                _ => {}
            },
            ParserState::Escape => match b {
                b'[' => {
                    self.parser = ParserState::CsiEntry {
                        prefix: 0,
                        params: Vec::new(),
                        subs: Vec::new(),
                        current: None,
                        next_is_sub: false,
                        intermediate: None,
                    };
                }
                b']' => self.parser = ParserState::Osc { buf: Vec::new(), esc_seen: false },
                b'P' | b'_' | b'^' | b'X' => self.parser = ParserState::StringConsume { esc_seen: false },
                b'7' => {
                    self.saved_cursor = Some((self.cursor_col, self.cursor_row, self.style));
                }
                b'8' => {
                    if let Some((c, r, st)) = self.saved_cursor {
                        self.cursor_col = c.min(self.cols.saturating_sub(1));
                        self.cursor_row = r.min(self.rows.saturating_sub(1));
                        self.style = st;
                        self.pending_wrap = false;
                    }
                }
                b'D' => self.line_feed(),
                b'M' => self.reverse_index(),
                b'E' => {
                    self.cursor_col = 0;
                    self.line_feed();
                }
                b'c' => self.full_reset(),
                b'(' | b')' | b'*' | b'+' | b'#' | b' ' => self.parser = ParserState::EscapeIntermediate,
                _ => {}
            },
            ParserState::EscapeIntermediate => {
                // Consume the single final byte of e.g. ESC ( B.
                self.parser = ParserState::Ground;
            }
            ParserState::Osc { mut buf, esc_seen } => {
                if b == 0x07 || (esc_seen && b == b'\\') {
                    self.dispatch_osc(&buf);
                    self.parser = ParserState::Ground;
                } else if b == 0x1b {
                    self.parser = ParserState::Osc { buf, esc_seen: true };
                } else {
                    if esc_seen && buf.len() < MAX_OSC_BYTES {
                        buf.push(0x1b);
                    }
                    if buf.len() < MAX_OSC_BYTES {
                        buf.push(b);
                    }
                    self.parser = ParserState::Osc { buf, esc_seen: false };
                }
            }
            ParserState::StringConsume { esc_seen } => {
                if esc_seen && b == b'\\' {
                    self.parser = ParserState::Ground;
                } else {
                    self.parser = ParserState::StringConsume { esc_seen: b == 0x1b };
                }
            }
            ParserState::CsiEntry {
                mut prefix,
                mut params,
                mut subs,
                mut current,
                mut next_is_sub,
                mut intermediate,
            } => match b {
                b'?' | b'>' | b'=' | b'<' if prefix == 0 && params.is_empty() && current.is_none() => {
                    prefix = b;
                    self.parser = ParserState::CsiEntry { prefix, params, subs, current, next_is_sub, intermediate };
                }
                b'0'..=b'9' => {
                    let digit = u16::from(b - b'0');
                    let next = current.unwrap_or(0).saturating_mul(10).saturating_add(digit);
                    current = Some(next);
                    self.parser = ParserState::CsiEntry { prefix, params, subs, current, next_is_sub, intermediate };
                }
                b';' | b':' => {
                    if params.len() < MAX_CSI_PARAMS {
                        params.push(current.unwrap_or(0));
                        subs.push(next_is_sub);
                    }
                    current = None;
                    next_is_sub = b == b':';
                    self.parser = ParserState::CsiEntry { prefix, params, subs, current, next_is_sub, intermediate };
                }
                0x20..=0x2f => {
                    intermediate = Some(b);
                    self.parser = ParserState::CsiEntry { prefix, params, subs, current, next_is_sub, intermediate };
                }
                0x40..=0x7e => {
                    if let Some(val) = current
                        && params.len() < MAX_CSI_PARAMS
                    {
                        params.push(val);
                        subs.push(next_is_sub);
                    }
                    self.dispatch_csi(prefix, &params, &subs, intermediate, b, now_ms);
                    self.parser = ParserState::Ground;
                }
                0x1b => {
                    self.parser = ParserState::Escape;
                }
                _ => {
                    self.parser = ParserState::Ground;
                }
            },
        }
    }

    fn dispatch_csi(
        &mut self,
        prefix: u8,
        params: &[u16],
        subs: &[bool],
        intermediate: Option<u8>,
        final_byte: u8,
        now_ms: i64,
    ) {
        let p0 = params.first().copied().unwrap_or(0);
        let p0_or1 = p0.max(1);
        let p1_or1 = params.get(1).copied().unwrap_or(0).max(1);

        // Sequences with an intermediate byte (`CSI 2 SP q` cursor style, `CSI ! p` soft reset,
        // `CSI ? 1 $ p` mode queries) are not cursor or attribute commands.
        if let Some(inter) = intermediate {
            // DECSCUSR (`CSI Ps SP q`): 0, 1, 3, 5 enable cursor blink; 2, 4, 6 steady.
            if inter == b' ' && prefix == 0 && final_byte == b'q' {
                match p0 {
                    0 | 1 | 3 | 5 => self.cursor_blinking = true,
                    2 | 4 | 6 => self.cursor_blinking = false,
                    _ => {}
                }
            }
            // DECRQM (`CSI [?] Pm $ p`): whether a mode is set.
            if inter == b'$' && final_byte == b'p' && matches!(prefix, 0 | b'?') {
                let (marker, state) = if prefix == b'?' { ("?", self.dec_private_mode_state(p0)) } else { ("", 0) };
                self.responses.extend_from_slice(format!("\x1b[{marker}{p0};{state}$y").as_bytes());
            }
            return;
        }
        if final_byte == b'u' && prefix != 0 {
            self.kitty_keyboard(prefix, params);
            return;
        }
        match prefix {
            0 | b'?' => {}
            b'>' => {
                // Secondary device attributes (`CSI > c`); `CSI > 4 ; 2 m` (modifyOtherKeys) and the
                // like are keyboard settings, never SGR.
                if final_byte == b'c' && p0 == 0 {
                    self.responses.extend_from_slice(b"\x1b[>1;10;0c");
                }
                return;
            }
            _ => return,
        }

        if prefix == b'?' {
            match final_byte {
                b'h' => {
                    for &mode in params {
                        self.set_dec_private_mode(mode, true, now_ms);
                    }
                }
                b'l' => {
                    for &mode in params {
                        self.set_dec_private_mode(mode, false, now_ms);
                    }
                }
                // DECXCPR, the cursor report that cannot be mistaken for a key.
                b'n' if p0 == 6 => {
                    let report = format!("\x1b[?{};{}R", self.cursor_row + 1, self.cursor_col + 1);
                    self.responses.extend_from_slice(report.as_bytes());
                }
                _ => {}
            }
            return;
        }

        match final_byte {
            b'A' => {
                self.pending_wrap = false;
                // Inside the scroll region the cursor stops at its top margin.
                let floor = if self.cursor_row >= self.scroll_top { self.scroll_top } else { 0 };
                self.cursor_row = self.cursor_row.saturating_sub(p0_or1).max(floor);
            }
            b'B' | b'e' => {
                self.pending_wrap = false;
                let ceiling = if self.cursor_row <= self.scroll_bottom {
                    self.scroll_bottom
                } else {
                    self.rows.saturating_sub(1)
                };
                self.cursor_row = self.cursor_row.saturating_add(p0_or1).min(ceiling);
            }
            b'C' | b'a' => {
                self.pending_wrap = false;
                self.cursor_col = (self.cursor_col + p0_or1).min(self.cols.saturating_sub(1));
            }
            b'D' => {
                self.pending_wrap = false;
                self.cursor_col = self.cursor_col.saturating_sub(p0_or1);
            }
            b'E' => {
                self.pending_wrap = false;
                self.cursor_row = (self.cursor_row + p0_or1).min(self.rows.saturating_sub(1));
                self.cursor_col = 0;
            }
            b'F' => {
                self.pending_wrap = false;
                self.cursor_row = self.cursor_row.saturating_sub(p0_or1);
                self.cursor_col = 0;
            }
            b'G' | b'`' => {
                self.pending_wrap = false;
                self.cursor_col = p0_or1.saturating_sub(1).min(self.cols.saturating_sub(1));
            }
            b'H' | b'f' => {
                self.pending_wrap = false;
                self.cursor_row = p0_or1.saturating_sub(1).min(self.rows.saturating_sub(1));
                self.cursor_col = p1_or1.saturating_sub(1).min(self.cols.saturating_sub(1));
            }
            b'd' => {
                self.pending_wrap = false;
                self.cursor_row = p0_or1.saturating_sub(1).min(self.rows.saturating_sub(1));
            }
            b'J' => self.erase_display(p0),
            b'K' => self.erase_line(p0),
            b'S' => self.scroll_up(p0_or1 as usize),
            b'T' => self.scroll_down(p0_or1 as usize),
            b'L' => self.insert_lines(p0_or1 as usize),
            b'M' => self.delete_lines(p0_or1 as usize),
            b'@' => self.insert_chars(p0_or1 as usize),
            b'P' => self.delete_chars(p0_or1 as usize),
            b'X' => {
                let row = self.cursor_row as usize;
                let start = self.cursor_col as usize;
                let end = start + p0_or1 as usize;
                let style = self.style;
                if let Some(line) = self.grid.get_mut(row) {
                    line.clear_range(start, end, style);
                }
            }
            b'r' => {
                let top = p0_or1.saturating_sub(1).min(self.rows.saturating_sub(1));
                let bottom = params
                    .get(1)
                    .copied()
                    .filter(|&v| v > 0)
                    .unwrap_or(self.rows)
                    .saturating_sub(1)
                    .min(self.rows.saturating_sub(1));
                if top < bottom {
                    self.scroll_top = top;
                    self.scroll_bottom = bottom;
                } else {
                    self.scroll_top = 0;
                    self.scroll_bottom = self.rows.saturating_sub(1);
                }
                self.cursor_col = 0;
                self.cursor_row = 0;
                self.pending_wrap = false;
            }
            b'm' => self.apply_sgr(params, subs),
            b'c' if p0 == 0 => {
                // Primary device attributes: a VT220-class terminal with ANSI colour.
                self.responses.extend_from_slice(b"\x1b[?62;22c");
            }
            b'n' => match p0 {
                5 => self.responses.extend_from_slice(b"\x1b[0n"),
                6 => {
                    let report = format!("\x1b[{};{}R", self.cursor_row + 1, self.cursor_col + 1);
                    self.responses.extend_from_slice(report.as_bytes());
                }
                _ => {}
            },
            // The screen's size in characters (`CSI 18 t`); pixel sizes are not this layer's to know.
            b't' if p0 == 18 => {
                let report = format!("\x1b[8;{};{}t", self.rows, self.cols);
                self.responses.extend_from_slice(report.as_bytes());
            }
            b's' => {
                self.saved_cursor = Some((self.cursor_col, self.cursor_row, self.style));
            }
            b'u' => {
                if let Some((c, r, st)) = self.saved_cursor {
                    self.cursor_col = c.min(self.cols.saturating_sub(1));
                    self.cursor_row = r.min(self.rows.saturating_sub(1));
                    self.style = st;
                    self.pending_wrap = false;
                }
            }
            _ => {}
        }
    }

    fn dispatch_osc(&mut self, buf: &[u8]) {
        let Ok(text) = std::str::from_utf8(buf) else {
            return;
        };
        let Some((code, rest)) = text.split_once(';') else {
            return;
        };
        match code {
            // OSC 8 ; params ; uri — explicit hyperlink.
            "8" => {
                if let Some((_, uri)) = rest.split_once(';') {
                    if uri.is_empty() {
                        self.active_hyperlink = None;
                    } else {
                        self.active_hyperlink = Some(Arc::from(uri));
                    }
                }
            }
            // OSC 133 ; A|B|C|D[;exit_code] — shell integration prompt marks.
            "133" => {
                if !self.is_alternate_screen()
                    && let Some(kind) = parse_osc_133(rest)
                {
                    let abs_row = self.scrollback.len() + usize::from(self.cursor_row);
                    self.prompt_marks.push(PromptMark { abs_row, col: self.cursor_col, kind });
                    // Bound prompt marks to prevent unbounded growth in long sessions.
                    const MAX_MARKS: usize = 4_096;
                    if self.prompt_marks.len() > MAX_MARKS {
                        let excess = self.prompt_marks.len() - MAX_MARKS;
                        self.prompt_marks.drain(0..excess);
                    }
                }
            }
            _ => {}
        }
    }

    /// DECRPM's answer for a private mode: 1 set, 2 reset, 0 not recognised.
    fn dec_private_mode_state(&self, mode: u16) -> u8 {
        let on = match mode {
            1 => self.application_cursor,
            12 => self.cursor_blinking,
            25 => self.cursor_visible,
            47 | 1047 | 1049 => self.is_alternate_screen(),
            1000 => self.mouse_mode_1000,
            1002 => self.mouse_mode_1002,
            1003 => self.mouse_mode_1003,
            1006 => self.mouse_mode_sgr,
            2004 => self.bracketed_paste,
            2026 => self.synchronized_output,
            _ => return 0,
        };
        if on { 1 } else { 2 }
    }

    /// The kitty keyboard protocol's query, push, pop and set (`CSI ? u`, `> f u`, `< n u`, `= f ; m u`).
    fn kitty_keyboard(&mut self, prefix: u8, params: &[u16]) {
        let first = params.first().copied();
        let flags = first.unwrap_or(0).to_le_bytes()[0] & SUPPORTED_KITTY_FLAGS;
        match prefix {
            b'?' => {
                let report = format!("\x1b[?{}u", self.kitty_keyboard_flags());
                self.responses.extend_from_slice(report.as_bytes());
            }
            b'>' => {
                if self.kitty_flags.len() >= MAX_KITTY_STACK {
                    self.kitty_flags.remove(0);
                }
                self.kitty_flags.push(flags);
            }
            b'<' => {
                let keep = self.kitty_flags.len().saturating_sub(usize::from(first.unwrap_or(1).max(1)));
                self.kitty_flags.truncate(keep);
            }
            b'=' => {
                let current = self.kitty_flags.pop().unwrap_or(0);
                self.kitty_flags.push(match params.get(1).copied().unwrap_or(1) {
                    2 => current | flags,
                    3 => current & !flags,
                    _ => flags,
                });
            }
            _ => {}
        }
    }

    fn set_dec_private_mode(&mut self, mode: u16, enabled: bool, now_ms: i64) {
        match mode {
            1 => self.application_cursor = enabled,
            12 => self.cursor_blinking = enabled,
            25 => self.cursor_visible = enabled,
            2004 => self.bracketed_paste = enabled,
            47 | 1047 | 1049 => {
                if enabled {
                    self.enter_alt_screen();
                } else {
                    self.leave_alt_screen();
                }
            }
            1000 => self.mouse_mode_1000 = enabled,
            1002 => self.mouse_mode_1002 = enabled,
            1003 => self.mouse_mode_1003 = enabled,
            1006 => self.mouse_mode_sgr = enabled,
            2026 => {
                if enabled {
                    if !self.synchronized_output {
                        if self.presented_frame.is_none() {
                            self.presented_frame = Some(self.capture_presented_frame());
                        }
                        self.synchronized_output = true;
                        self.sync_group_deadline_ms = Some(now_ms + SYNCHRONIZED_OUTPUT_TIMEOUT_MS);
                        if self.sync_paint_deadline_ms.is_none() {
                            self.sync_paint_deadline_ms = Some(now_ms + SYNCHRONIZED_OUTPUT_TIMEOUT_MS);
                        }
                    }
                } else if self.synchronized_output {
                    self.synchronized_output = false;
                    self.sync_group_closed = true;
                    self.sync_group_deadline_ms = None;
                    // `onSynchronizedOutputEnd`: if back-to-back groups have passed the shared
                    // paint deadline, flush this complete frame into `presented_frame` now so
                    // an immediately following `\x1b[?2026h` cannot starve the screen forever.
                    if self.sync_paint_deadline_ms.is_some_and(|deadline| now_ms >= deadline) {
                        self.presented_frame = Some(self.capture_presented_frame());
                        self.sync_paint_deadline_ms = Some(now_ms + SYNCHRONIZED_OUTPUT_TIMEOUT_MS);
                    }
                }
            }
            _ => {}
        }
    }

    fn enter_alt_screen(&mut self) {
        if self.saved_main.is_some() {
            return;
        }
        let cols = self.cols as usize;
        let rows = self.rows as usize;
        let main_grid = std::mem::replace(&mut self.grid, (0..rows).map(|_| ScreenLine::blank(cols)).collect());
        self.saved_main = Some(SavedMainScreen {
            grid: main_grid,
            cursor_col: self.cursor_col,
            cursor_row: self.cursor_row,
            scroll_top: self.scroll_top,
            scroll_bottom: self.scroll_bottom,
            pending_wrap: self.pending_wrap,
        });
        std::mem::swap(&mut self.kitty_flags, &mut self.kitty_flags_other);
        self.cursor_col = 0;
        self.cursor_row = 0;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows.saturating_sub(1);
        self.pending_wrap = false;
        self.viewport_offset = 0;
        self.clear_selection();
    }

    fn leave_alt_screen(&mut self) {
        if let Some(saved) = self.saved_main.take() {
            self.grid = saved.grid;
            // A full-screen program that died leaves its own flags behind with its screen.
            self.kitty_flags = std::mem::take(&mut self.kitty_flags_other);
            self.cursor_col = saved.cursor_col.min(self.cols.saturating_sub(1));
            self.cursor_row = saved.cursor_row.min(self.rows.saturating_sub(1));
            self.scroll_top = saved.scroll_top.min(self.rows.saturating_sub(1));
            self.scroll_bottom = saved.scroll_bottom.min(self.rows.saturating_sub(1));
            self.pending_wrap = saved.pending_wrap;
            self.viewport_offset = 0;
            self.clear_selection();
        }
    }

    fn wrap_to_next_line(&mut self) {
        if let Some(line) = self.grid.get_mut(self.cursor_row as usize) {
            line.wrapped = true;
        }
        self.cursor_col = 0;
        self.line_feed();
        self.pending_wrap = false;
    }

    /// Writes `ch` into `col` of `row`, first clearing the other half of any wide character the
    /// write splits.
    fn set_cell(&mut self, row: usize, col: usize, ch: char) {
        let style = self.style;
        let Some(line) = self.grid.get_mut(row) else { return };
        if line.cells.get(col).is_some_and(|c| c.ch == WIDE_CONTINUATION)
            && let Some(head) = col.checked_sub(1).and_then(|c| line.cells.get_mut(c))
        {
            head.ch = ' ';
            line.drop_marks(col - 1, col);
        }
        line.drop_marks(col, col + 1);
        if line.cells.get(col + 1).is_some_and(|c| c.ch == WIDE_CONTINUATION)
            && line.cells.get(col).is_some_and(|c| char_width(c.ch) == 2)
            && let Some(tail) = line.cells.get_mut(col + 1)
        {
            tail.ch = ' ';
        }
        if let Some(cell) = line.cells.get_mut(col) {
            *cell = Cell { ch, style };
        }
        line.set_hyperlink_cell(col, self.active_hyperlink.as_ref());
    }

    fn put_char(&mut self, ch: char) {
        let width = char_width(ch);
        if width == 0 {
            // Combining marks join the character before them; zero-width format characters
            // (joiners aside) show nothing and are dropped.
            if !matches!(ch, '\u{200B}'..='\u{200C}' | '\u{200E}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}')
            {
                self.join_to_previous(ch);
            }
            return;
        }
        if self.pending_wrap {
            self.wrap_to_next_line();
        }
        if width == 2 {
            if self.cols < 2 {
                return;
            }
            if self.cursor_col + 2 > self.cols {
                // A wide character never splits across lines: it moves to the next one.
                let row = self.cursor_row as usize;
                let col = self.cursor_col as usize;
                self.set_cell(row, col, ' ');
                self.wrap_to_next_line();
            }
            let row = self.cursor_row as usize;
            let col = self.cursor_col as usize;
            self.set_cell(row, col, ch);
            self.set_cell(row, col + 1, WIDE_CONTINUATION);
            if self.cursor_col + 2 >= self.cols {
                self.cursor_col = self.cols - 1;
                self.pending_wrap = true;
            } else {
                self.cursor_col += 2;
            }
            return;
        }
        let row = self.cursor_row as usize;
        let col = self.cursor_col as usize;
        self.set_cell(row, col, ch);
        if self.cursor_col + 1 >= self.cols {
            self.pending_wrap = true;
        } else {
            self.cursor_col += 1;
        }
    }

    /// Adds a combining mark to the character just left of the cursor, if there is one on this row.
    fn join_to_previous(&mut self, mark: char) {
        let after = usize::from(self.cursor_col);
        let previous = if self.pending_wrap { Some(after) } else { after.checked_sub(1) };
        let Some(mut col) = previous else { return };
        let Some(line) = self.grid.get_mut(usize::from(self.cursor_row)) else { return };
        if line.cells.get(col).is_some_and(|c| c.ch == WIDE_CONTINUATION) {
            let Some(head) = col.checked_sub(1) else { return };
            col = head;
        }
        line.push_mark(col, mark);
    }

    fn line_feed(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_bottom {
            self.scroll_up(1);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_top {
            self.scroll_down(1);
        } else {
            self.cursor_row = self.cursor_row.saturating_sub(1);
        }
    }

    fn scroll_up(&mut self, count: usize) {
        let top = self.scroll_top as usize;
        let bottom = (self.scroll_bottom as usize).min(self.grid.len().saturating_sub(1));
        if top > bottom {
            return;
        }
        let region_len = bottom - top + 1;
        let n = count.min(region_len);
        let save_to_scrollback = top == 0 && bottom == self.grid.len().saturating_sub(1) && self.saved_main.is_none();
        for _ in 0..n {
            let removed = self.grid.remove(top);
            if save_to_scrollback {
                self.push_scrollback(removed);
            }
            self.grid.insert(bottom, ScreenLine::blank(self.cols as usize));
        }
    }

    fn scroll_down(&mut self, count: usize) {
        let top = self.scroll_top as usize;
        let bottom = (self.scroll_bottom as usize).min(self.grid.len().saturating_sub(1));
        if top > bottom {
            return;
        }
        let region_len = bottom - top + 1;
        let n = count.min(region_len);
        for _ in 0..n {
            self.grid.remove(bottom);
            self.grid.insert(top, ScreenLine::blank(self.cols as usize));
        }
    }

    fn push_scrollback(&mut self, line: ScreenLine) {
        if self.scrollback.len() >= MAX_SCROLLBACK_LINES {
            self.scrollback.pop_front();
            // Shift prompt marks down by 1 row and drop marks that scrolled off the buffer.
            self.prompt_marks.retain_mut(|m| {
                if m.abs_row == 0 {
                    false
                } else {
                    m.abs_row -= 1;
                    true
                }
            });
        }
        self.scrollback.push_back(line);
        if self.viewport_offset > 0 {
            self.viewport_offset = (self.viewport_offset + 1).min(self.scrollback.len());
        }
    }

    fn insert_lines(&mut self, count: usize) {
        let row = self.cursor_row as usize;
        let bottom = self.scroll_bottom as usize;
        if row < self.scroll_top as usize || row > bottom {
            return;
        }
        let n = count.min(bottom - row + 1);
        for _ in 0..n {
            self.grid.remove(bottom);
            self.grid.insert(row, ScreenLine::blank(self.cols as usize));
        }
    }

    fn delete_lines(&mut self, count: usize) {
        let row = self.cursor_row as usize;
        let bottom = self.scroll_bottom as usize;
        if row < self.scroll_top as usize || row > bottom {
            return;
        }
        let n = count.min(bottom - row + 1);
        for _ in 0..n {
            self.grid.remove(row);
            self.grid.insert(bottom, ScreenLine::blank(self.cols as usize));
        }
    }

    fn insert_chars(&mut self, count: usize) {
        let row = self.cursor_row as usize;
        let col = self.cursor_col as usize;
        let cols = self.cols as usize;
        if let Some(line) = self.grid.get_mut(row) {
            let n = count.min(cols.saturating_sub(col));
            for _ in 0..n {
                line.cells.pop();
                line.cells.insert(col, Cell { ch: ' ', style: self.style });
            }
            for (at, _) in line.combining.iter_mut().filter(|(at, _)| usize::from(*at) >= col) {
                *at = at.saturating_add(n as u16);
            }
            line.drop_marks(cols, usize::MAX);
        }
    }

    fn delete_chars(&mut self, count: usize) {
        let row = self.cursor_row as usize;
        let col = self.cursor_col as usize;
        let cols = self.cols as usize;
        if let Some(line) = self.grid.get_mut(row) {
            let n = count.min(cols.saturating_sub(col));
            for _ in 0..n {
                line.cells.remove(col);
                line.cells.push(Cell { ch: ' ', style: self.style });
            }
            line.drop_marks(col, col + n);
            for (at, _) in line.combining.iter_mut().filter(|(at, _)| usize::from(*at) >= col) {
                *at = at.saturating_sub(n as u16);
            }
        }
    }

    fn erase_display(&mut self, mode: u16) {
        let style = self.style;
        let row = self.cursor_row as usize;
        let col = self.cursor_col as usize;
        let cols = self.cols as usize;
        match mode {
            0 => {
                if let Some(line) = self.grid.get_mut(row) {
                    line.clear_range(col, cols, style);
                }
                for line in self.grid.iter_mut().skip(row + 1) {
                    line.clear_range(0, cols, style);
                    line.wrapped = false;
                }
            }
            1 => {
                for line in self.grid.iter_mut().take(row) {
                    line.clear_range(0, cols, style);
                    line.wrapped = false;
                }
                if let Some(line) = self.grid.get_mut(row) {
                    line.clear_range(0, col + 1, style);
                }
            }
            2 => {
                for line in &mut self.grid {
                    line.clear_range(0, cols, style);
                    line.wrapped = false;
                }
            }
            3 => {
                let removed = self.scrollback.len();
                self.scrollback.clear();
                self.viewport_offset = 0;
                // Marks and the selection name buffer rows; the ones left moved up by what went.
                self.prompt_marks.retain(|m| m.abs_row >= removed);
                for mark in &mut self.prompt_marks {
                    mark.abs_row -= removed;
                }
                if removed > 0 && !self.is_alternate_screen() {
                    self.clear_selection();
                }
            }
            _ => {}
        }
    }

    fn erase_line(&mut self, mode: u16) {
        let style = self.style;
        let row = self.cursor_row as usize;
        let col = self.cursor_col as usize;
        let cols = self.cols as usize;
        if let Some(line) = self.grid.get_mut(row) {
            match mode {
                0 => line.clear_range(col, cols, style),
                1 => line.clear_range(0, col + 1, style),
                2 => line.clear_range(0, cols, style),
                _ => {}
            }
        }
    }

    fn full_reset(&mut self) {
        let responses = std::mem::take(&mut self.responses);
        *self = Self::new(self.cols, self.rows);
        self.responses = responses;
    }

    fn apply_sgr(&mut self, params: &[u16], subs: &[bool]) {
        if params.is_empty() {
            self.style = CellStyle::default();
            return;
        }
        let is_sub = |idx: usize| subs.get(idx).copied().unwrap_or(false);
        let mut i = 0;
        while i < params.len() {
            // `4:3` (curly underline) and other colon forms: the group is one attribute.
            if params[i] == 4 && is_sub(i + 1) {
                self.style.underline = params[i + 1] != 0;
                i += 2;
                while is_sub(i) {
                    i += 1;
                }
                continue;
            }
            if matches!(params[i], 38 | 48 | 58) && is_sub(i + 1) {
                // ITU T.416 colon form: `38:5:idx`, `38:2:r:g:b` or `38:2:cs:r:g:b`.
                let start = i + 1;
                let mut end = start;
                while is_sub(end) {
                    end += 1;
                }
                let group = &params[start..end.min(params.len())];
                let color = match group {
                    [5, idx, ..] => Some(CellColor::Indexed((*idx).min(255) as u8)),
                    [2, _, r, g, b, ..] => {
                        Some(CellColor::Rgb((*r).min(255) as u8, (*g).min(255) as u8, (*b).min(255) as u8))
                    }
                    [2, r, g, b] => Some(CellColor::Rgb((*r).min(255) as u8, (*g).min(255) as u8, (*b).min(255) as u8)),
                    _ => None,
                };
                if let Some(color) = color {
                    match params[i] {
                        38 => self.style.fg = color,
                        48 => self.style.bg = color,
                        _ => {}
                    }
                }
                i = end;
                continue;
            }
            match params[i] {
                0 => self.style = CellStyle::default(),
                1 => self.style.bold = true,
                2 => self.style.dim = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                7 => self.style.inverse = true,
                9 => self.style.strikethrough = true,
                22 => {
                    self.style.bold = false;
                    self.style.dim = false;
                }
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                27 => self.style.inverse = false,
                29 => self.style.strikethrough = false,
                30..=37 => self.style.fg = CellColor::Ansi((params[i] - 30) as u8),
                39 => self.style.fg = CellColor::Default,
                40..=47 => self.style.bg = CellColor::Ansi((params[i] - 40) as u8),
                49 => self.style.bg = CellColor::Default,
                90..=97 => self.style.fg = CellColor::Ansi((params[i] - 90 + 8) as u8),
                100..=107 => self.style.bg = CellColor::Ansi((params[i] - 100 + 8) as u8),
                38 | 48 | 58 => {
                    // `58` (underline colour) is consumed so its arguments are not read as SGR.
                    let target = params[i];
                    let mut color = None;
                    if let Some(&mode) = params.get(i + 1) {
                        if mode == 5
                            && let Some(&idx) = params.get(i + 2)
                        {
                            color = Some(CellColor::Indexed(idx.min(255) as u8));
                            i += 2;
                        } else if mode == 2
                            && let (Some(&r), Some(&g), Some(&b)) =
                                (params.get(i + 2), params.get(i + 3), params.get(i + 4))
                        {
                            color = Some(CellColor::Rgb(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8));
                            i += 4;
                        }
                    }
                    match (target, color) {
                        (38, Some(c)) => self.style.fg = c,
                        (48, Some(c)) => self.style.bg = c,
                        _ => {}
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synchronized_output_holds_partial_frame_and_times_out_unfinished() {
        let mut vt = VtScreen::new(80, 24);
        vt.write_bytes(b"prompt$ ", 1000);
        assert_eq!(vt.visible_text(), "prompt$");

        vt.write_bytes(b"\x1b[?2026hframe-begun", 1010);
        assert!(vt.is_synchronized_output());
        assert!(!vt.visible_text().contains("frame-begun"), "partial synchronized frame must stay hidden");

        vt.write_bytes(b" frame-finished\x1b[?2026l\r\n", 1260);
        assert!(!vt.is_synchronized_output());
        assert!(vt.visible_text().contains("frame-begun frame-finished"));

        // Unfinished synchronized redraw flushes after 500ms timeout.
        vt.write_bytes(b"\x1b[?2026hstuck-output\r\n", 2000);
        assert!(!vt.visible_text().contains("stuck-output"));
        assert!(!vt.tick(2499));
        assert!(vt.tick(2500));
        assert!(!vt.is_synchronized_output());
        assert!(vt.visible_text().contains("stuck-output"));
    }

    #[test]
    fn back_to_back_synchronized_redraws_flush_once_deadline_passes() {
        let mut vt = VtScreen::new(80, 24);
        vt.write_bytes(b"\x1b[?2026h", 1000);
        for i in 1..=15 {
            let now = 1000 + i * 50;
            let chunk = format!("tick-{i}\r\n\x1b[?2026l\x1b[?2026h");
            vt.write_bytes(chunk.as_bytes(), now);
        }
        assert!(vt.visible_text().contains("tick-3"), "back-to-back sync groups must flush: {}", vt.visible_text());
    }

    #[test]
    fn scrollback_pages_and_jumps_without_mutating_grid() {
        let mut vt = VtScreen::new(80, 10);
        for i in 1..=100 {
            vt.write_bytes(format!("line-{i}\r\n").as_bytes(), i * 10);
        }
        assert!(vt.visible_text().contains("line-100"));
        assert!(vt.scroll_page_up());
        assert!(!vt.visible_text().contains("line-100"));
        assert!(vt.scroll_page_down());
        assert!(vt.visible_text().contains("line-100"));
        assert!(vt.scroll_to_top());
        assert!(vt.visible_text().contains("line-1"));
        assert!(vt.scroll_to_bottom());
        assert!(vt.visible_text().contains("line-100"));
    }

    #[test]
    fn mouse_tracking_toggles_on_dec_1000() {
        let mut vt = VtScreen::new(80, 24);
        assert!(!vt.is_mouse_tracking());
        vt.write_bytes(b"\x1b[?1000hmouse-on\r\n", 100);
        assert!(vt.is_mouse_tracking());
        vt.write_bytes(b"\x1b[?1000l", 200);
        assert!(!vt.is_mouse_tracking());
    }

    #[test]
    fn selection_action_retires_on_scroll_output_and_clear() {
        let mut vt = VtScreen::new(80, 10);
        for i in 1..=50 {
            vt.write_bytes(format!("row-{i}\r\n").as_bytes(), i * 10);
        }
        assert!(vt.select_all().is_some());
        assert!(vt.selection_action_visible());
        let ctx = vt.selected_context("Terminal 1").expect("context");
        assert!(ctx.text.contains("row-50"));

        vt.scroll_page_up();
        assert!(!vt.selection_action_visible());

        vt.select_all();
        assert!(vt.selection_action_visible());
        vt.write_bytes(b"new-line\r\n", 999);
        assert!(!vt.selection_action_visible());

        vt.select_all();
        assert!(vt.selection_action_visible());
        vt.clear_view();
        assert!(!vt.selection_action_visible());
        assert!(!vt.has_selection());
    }
    fn cell(vt: &VtScreen, row: usize, col: usize) -> Cell {
        vt.visible_rows()[row].cells[col]
    }

    /// rust-only: non-ASCII output followed by an escape sequence in the same read still parses the sequence.
    #[test]
    fn non_ascii_text_does_not_swallow_following_escape_sequences() {
        let mut vt = VtScreen::new(40, 5);
        vt.write_bytes("café \x1b[31mred\x1b[0m ok".as_bytes(), 0);
        assert_eq!(vt.visible_text(), "café red ok");
        assert_eq!(cell(&vt, 0, 5).style.fg, CellColor::Ansi(1));
        assert_eq!(cell(&vt, 0, 9).style.fg, CellColor::Default);
    }

    /// rust-only: a UTF-8 character split across two PTY reads arrives whole.
    #[test]
    fn utf8_split_across_reads_is_reassembled() {
        let mut vt = VtScreen::new(40, 5);
        let euro = "€".as_bytes();
        vt.write_bytes(&euro[..1], 0);
        vt.write_bytes(&euro[1..], 0);
        vt.write_bytes(b"!", 0);
        assert_eq!(vt.visible_text(), "€!");
        vt.write_bytes(b"\xff", 0);
        assert_eq!(vt.visible_text(), "€!\u{FFFD}");
    }

    /// rust-only: CSI cursor moves and erases place and clear the right cells.
    #[test]
    fn cursor_moves_and_erases() {
        let mut vt = VtScreen::new(20, 5);
        vt.write_bytes(b"abcdef\x1b[1;3H\x1b[K", 0);
        assert_eq!(vt.visible_text(), "ab");
        vt.write_bytes(b"\x1b[3;5Hx\x1b[2D\x1b[Ay", 0);
        assert_eq!(vt.visible_rows()[1].text(), "   y");
        assert_eq!(vt.visible_rows()[2].text(), "    x");
        vt.write_bytes(b"\x1b[2J", 0);
        assert_eq!(vt.visible_text(), "");
    }

    /// rust-only: SGR 256-colour and truecolour, semicolon and colon forms; `CSI > m` is not SGR.
    #[test]
    fn sgr_extended_colours_and_private_m_sequences() {
        let mut vt = VtScreen::new(20, 5);
        vt.write_bytes(b"\x1b[38;5;196ma\x1b[48;2;1;2;3mb\x1b[38:2::10:20:30mc\x1b[38:5:21md\x1b[0m", 0);
        assert_eq!(cell(&vt, 0, 0).style.fg, CellColor::Indexed(196));
        assert_eq!(cell(&vt, 0, 1).style.bg, CellColor::Rgb(1, 2, 3));
        assert_eq!(cell(&vt, 0, 2).style.fg, CellColor::Rgb(10, 20, 30));
        assert_eq!(cell(&vt, 0, 3).style.fg, CellColor::Indexed(21));
        // vim's modifyOtherKeys request and an underline colour must not turn on attributes.
        vt.write_bytes(b"\x1b[>4;2m\x1b[58;2;9;9;9me", 0);
        assert_eq!(cell(&vt, 0, 4).style, CellStyle::default());
    }

    /// rust-only: a scroll region scrolls only its own lines and never feeds scrollback.
    #[test]
    fn scroll_region_scrolls_only_its_lines() {
        let mut vt = VtScreen::new(20, 5);
        vt.write_bytes(b"top\r\n1\r\n2\r\n3\r\nbottom", 0);
        vt.write_bytes(b"\x1b[2;4r\x1b[4;1H\nnew", 0);
        let rows: Vec<String> = vt.visible_rows().iter().map(ScreenLine::text).collect();
        assert_eq!(rows, vec!["top", "2", "3", "new", "bottom"]);
        assert_eq!(vt.scrollback_len(), 0);
    }

    /// rust-only: wide characters take two columns and wrap whole.
    #[test]
    fn wide_characters_take_two_columns() {
        let mut vt = VtScreen::new(20, 5);
        vt.write_bytes("中a".as_bytes(), 0);
        assert_eq!(vt.visible_cursor(), Some((3, 0)));
        assert_eq!(cell(&vt, 0, 1).ch, WIDE_CONTINUATION);
        assert_eq!(vt.visible_text(), "中a");
        let mut vt = VtScreen::new(20, 5);
        vt.write_bytes(format!("{}中", "x".repeat(19)).as_bytes(), 0);
        let rows: Vec<String> = vt.visible_rows().iter().map(ScreenLine::text).collect();
        assert_eq!(&rows[..2], &["x".repeat(19), "中".to_owned()]);
        // Overwriting half of a wide character clears the other half.
        vt.write_bytes(b"\x1b[2;2Hz", 0);
        assert_eq!(vt.visible_rows()[1].text(), " z");
    }

    /// rust-only: OSC titles (BEL or ST terminated, split across reads) never reach the screen.
    #[test]
    fn osc_sequences_never_reach_the_screen() {
        let mut vt = VtScreen::new(40, 5);
        vt.write_bytes(b"a\x1b]0;my title\x07b\x1b]2;sp", 0);
        vt.write_bytes(b"lit\x1b", 0);
        vt.write_bytes(b"\\c", 0);
        assert_eq!(vt.visible_text(), "abc");
    }

    /// rust-only: device attribute and cursor position queries get the replies programs wait for.
    #[test]
    fn device_queries_are_answered() {
        let mut vt = VtScreen::new(40, 5);
        vt.write_bytes(b"ab\x1b[c\x1b[6n\x1b[5n", 0);
        assert_eq!(vt.take_responses(), b"\x1b[?62;22c\x1b[1;3R\x1b[0n".to_vec());
        assert!(vt.take_responses().is_empty());
        vt.write_bytes(b"\x1b[?1h\x1b[?2004h", 0);
        assert!(vt.is_application_cursor());
        assert!(vt.is_bracketed_paste());
    }

    /// rust-only: shrinking drops blank rows below the cursor before pushing any line to scrollback.
    #[test]
    fn shrinking_drops_blank_rows_below_the_cursor_first() {
        let mut vt = VtScreen::new(40, 24);
        vt.write_bytes(b"$ prompt", 0);
        vt.resize(40, 10);
        assert_eq!(vt.scrollback_len(), 0);
        assert_eq!(vt.visible_rows()[0].text(), "$ prompt");
        vt.write_bytes(b"\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9", 0);
        vt.resize(40, 5);
        assert_eq!(vt.scrollback_len(), 5);
        assert_eq!(vt.visible_rows()[4].text(), "9");
        assert_eq!(vt.visible_cursor(), Some((1, 4)));
    }

    /// rust-only: resizing on the alternate screen leaves a main screen of the new size behind it.
    #[test]
    fn resize_on_alternate_screen_restores_a_matching_main_screen() {
        let mut vt = VtScreen::new(40, 10);
        vt.write_bytes(b"main-line", 0);
        vt.write_bytes(b"\x1b[?1049h", 0);
        vt.resize(30, 6);
        vt.write_bytes(b"\x1b[?1049l", 0);
        let rows = vt.visible_rows();
        assert_eq!(rows.len(), 6);
        assert!(rows.iter().all(|r| r.cells.len() == 30));
        // The main screen's top lines left for scrollback; its text is still reachable there.
        assert_eq!(vt.scrollback_len(), 4);
        assert!(vt.scroll_to_top());
        assert!(vt.visible_text().contains("main-line"));
    }
}
