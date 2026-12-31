//! Converts [`aiden_terminal::ScreenLine`] rows into Rune [`GridRow`]s for `rune::grid`.

use std::rc::Rc;

use aiden_terminal::{
    CellColor, CellPoint, FindMatch, ScreenLine, SelectionRange, TerminalLinkRange, WIDE_CONTINUATION, char_width,
};
use aiden_theme::statics::Cascade;
use aiden_ui::pal::{CLEAR, to_color};
use rune::{Color, GridRow, Shape, Span, TextStyle};

/// Default monospace cell width in points for 12 px code font.
pub const DEFAULT_CELL_W: f32 = 7.2;
/// Default monospace cell height in points for 12 px code font.
pub const DEFAULT_CELL_H: f32 = 16.0;

/// The terminal's colours from the `--terminal-*` tokens, as `terminalTheme()` in
/// `terminal-drawer.tsx` reads them: bright colours repeat the normal ones, bright black is
/// `--text-tertiary` and bright white the foreground.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerminalColors {
    pub background: Color,
    pub foreground: Color,
    pub cursor: Color,
    pub selection: Color,
    /// ANSI 0–15.
    pub ansi: [Color; 16],
}

impl TerminalColors {
    /// The colours of one applied appearance.
    pub fn from_cascade(c: Cascade<'_>) -> Self {
        let k = |name: &str| c.color(name).map_or(CLEAR, to_color);
        let foreground = k("--terminal-foreground");
        let white = c.color("--terminal-white").map_or(foreground, to_color);
        let [black, red, green, yellow, blue, magenta, cyan] = [
            "--terminal-black",
            "--terminal-red",
            "--terminal-green",
            "--terminal-yellow",
            "--terminal-blue",
            "--terminal-magenta",
            "--terminal-cyan",
        ]
        .map(k);
        let bright_black = k("--text-tertiary");
        Self {
            background: k("--terminal-background"),
            foreground,
            cursor: k("--terminal-cursor"),
            selection: k("--terminal-selection"),
            ansi: [
                black,
                red,
                green,
                yellow,
                blue,
                magenta,
                cyan,
                white,
                bright_black,
                red,
                green,
                yellow,
                blue,
                magenta,
                cyan,
                foreground,
            ],
        }
    }
}

fn rgb8(r: u8, g: u8, b: u8) -> Color {
    Color::p3(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0)
}

fn resolve_color(color: CellColor, default: Color, colors: &TerminalColors) -> Color {
    match color {
        CellColor::Default => default,
        CellColor::Ansi(idx) => colors.ansi.get(usize::from(idx)).copied().unwrap_or(default),
        CellColor::Indexed(idx) => indexed_color(idx, colors),
        CellColor::Rgb(r, g, b) => rgb8(r, g, b),
    }
}

/// The xterm 256-colour palette above the theme's 16: the 6×6×6 cube and the grey ramp are the
/// standard's fixed values, which the program chose by number.
pub fn indexed_color(idx: u8, colors: &TerminalColors) -> Color {
    if idx < 16 {
        return colors.ansi[usize::from(idx)];
    }
    if idx < 232 {
        let n = idx - 16;
        let r = n / 36;
        let g = (n % 36) / 6;
        let b = n % 6;
        let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
        return rgb8(level(r), level(g), level(b));
    }
    let gray = 8 + (idx - 232) * 10;
    rgb8(gray, gray, gray)
}

/// What one built row shows: its cells, wrap flag, selected columns, cursor column, find
/// highlights, and hovered link columns. A row with the same key looks the same, so its
/// `GridRow` (and Rune's shaped layout) is reused.
#[derive(Clone, Debug, PartialEq)]
struct RowKey {
    line: ScreenLine,
    selected: Option<(u16, u16)>,
    cursor_col: Option<usize>,
    find_runs: Vec<(u16, u16, bool)>,
    hovered_link: Option<(u16, u16)>,
}

/// The rows last built for one pane. While the screen's revision, colours, font and overlay
/// state (cursor blink phase, find highlights, hovered link) are unchanged the same rows come
/// back without reading the screen; otherwise only rows whose content or highlights changed are
/// rebuilt (`rune::grid` reshapes only new rows).
#[derive(Default)]
pub struct GridRowCache {
    revision: Option<(u64, TerminalColors, TextStyle)>,
    rows: Vec<(RowKey, Rc<GridRow>)>,
}

impl std::fmt::Debug for GridRowCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GridRowCache").field("rows", &self.rows.len()).finish()
    }
}

/// What the cache needs from a screen when its revision moved.
pub struct GridSource {
    pub lines: Vec<ScreenLine>,
    pub first_abs_row: usize,
    pub selection: Option<SelectionRange>,
    pub cursor: Option<(u16, u16)>,
    /// Find matches to highlight (in absolute buffer rows).
    pub find_matches: Vec<FindMatch>,
    /// Active find match (highlighted more prominently than other matches).
    pub active_find_match: Option<FindMatch>,
    /// Currently hovered link range (in visible viewport coordinates, inclusive).
    pub hovered_link: Option<TerminalLinkRange>,
}

impl GridRowCache {
    /// The rows for `revision`, reading the screen through `source` only when it changed.
    pub fn rows(
        &mut self,
        revision: u64,
        colors: &TerminalColors,
        code_style: TextStyle,
        source: impl FnOnce() -> GridSource,
    ) -> Vec<Rc<GridRow>> {
        let key = (revision, *colors, code_style);
        if self.revision.as_ref() == Some(&key) {
            return self.rows.iter().map(|(_, row)| Rc::clone(row)).collect();
        }
        let style_changed = self.revision.as_ref().is_none_or(|(_, c, t)| c != colors || *t != code_style);
        let GridSource { lines, first_abs_row, selection, cursor, find_matches, active_find_match, hovered_link } =
            source();
        let norm = normalized(selection);
        let previous = std::mem::take(&mut self.rows);
        self.rows = lines
            .into_iter()
            .enumerate()
            .map(|(row_idx, line)| {
                let abs_row = first_abs_row + row_idx;
                let selected = selected_columns(norm, abs_row, line.cells.len());
                let cursor_col = cursor_col_of(cursor, row_idx);
                let find_runs = find_runs_for_row(&find_matches, active_find_match, abs_row, line.cells.len());
                let link_cols = hovered_link_columns(hovered_link, row_idx, line.cells.len());
                let row_key = RowKey { line, selected, cursor_col, find_runs, hovered_link: link_cols };
                match previous.get(row_idx) {
                    Some((old, row)) if !style_changed && *old == row_key => (row_key, Rc::clone(row)),
                    _ => {
                        let row = Rc::new(build_row(
                            &row_key.line,
                            selected,
                            cursor_col,
                            &row_key.find_runs,
                            link_cols,
                            code_style,
                            colors,
                        ));
                        (row_key, row)
                    }
                }
            })
            .collect();
        self.revision = Some(key);
        self.rows.iter().map(|(_, row)| Rc::clone(row)).collect()
    }
}

fn find_runs_for_row(
    matches: &[FindMatch],
    active: Option<FindMatch>,
    abs_row: usize,
    len: usize,
) -> Vec<(u16, u16, bool)> {
    matches
        .iter()
        .filter(|m| m.abs_row == abs_row)
        .filter_map(|m| {
            let start = m.start_col.min(len) as u16;
            let end = m.end_col.min(len) as u16;
            (end > start).then_some((start, end, active == Some(*m)))
        })
        .collect()
}

fn hovered_link_columns(link: Option<TerminalLinkRange>, row_idx: usize, len: usize) -> Option<(u16, u16)> {
    let range = link?;
    if row_idx < range.start.row || row_idx > range.end.row {
        return None;
    }
    let start = if row_idx == range.start.row { range.start.col.min(len) as u16 } else { 0 };
    let end = if row_idx == range.end.row { (range.end.col + 1).min(len) as u16 } else { len as u16 };
    (end > start).then_some((start, end))
}

fn normalized(selection: Option<SelectionRange>) -> Option<(CellPoint, CellPoint)> {
    selection.map(|r| if r.start <= r.end { (r.start, r.end) } else { (r.end, r.start) })
}

fn selected_columns(norm: Option<(CellPoint, CellPoint)>, abs_row: usize, len: usize) -> Option<(u16, u16)> {
    let (start, end) = norm?;
    if abs_row < start.row || abs_row > end.row {
        return None;
    }
    let c_start = if abs_row == start.row { start.col as u16 } else { 0 };
    let c_end = if abs_row == end.row { (end.col + 1) as u16 } else { len as u16 };
    (c_end > c_start).then_some((c_start, c_end))
}

fn cursor_col_of(cursor: Option<(u16, u16)>, row_idx: usize) -> Option<usize> {
    cursor.filter(|&(_, r)| usize::from(r) == row_idx).map(|(c, _)| usize::from(c))
}

/// Builds `Vec<Rc<GridRow>>` from visible terminal lines, applying ANSI colours, the block
/// cursor at `cursor` (`(col, row)` in these lines), and selection fills.
pub fn build_grid_rows(
    lines: &[ScreenLine],
    first_abs_row: usize,
    selection: Option<SelectionRange>,
    cursor: Option<(u16, u16)>,
    code_style: TextStyle,
    colors: &TerminalColors,
) -> Vec<Rc<GridRow>> {
    let norm = normalized(selection);
    lines
        .iter()
        .enumerate()
        .map(|(row_idx, line)| {
            let selected = selected_columns(norm, first_abs_row + row_idx, line.cells.len());
            Rc::new(build_row(line, selected, cursor_col_of(cursor, row_idx), &[], None, code_style, colors))
        })
        .collect()
}

/// A solid powerline separator (U+E0B0 points right, U+E0B2 left) as the triangle that fills the
/// cell at `left`: a font's own glyph is a hair short of the cell and leaves seams between runs.
/// `None` for every other character, which the font draws.
fn powerline_triangle(ch: char, left: f32) -> Option<[[f32; 2]; 3]> {
    let (base, tip) = match ch {
        '\u{E0B0}' => (left, left + DEFAULT_CELL_W),
        '\u{E0B2}' => (left + DEFAULT_CELL_W, left),
        _ => return None,
    };
    Some([[base, 0.0], [tip, DEFAULT_CELL_H / 2.0], [base, DEFAULT_CELL_H]])
}

/// What one row draws, before it becomes a [`GridRow`].
#[derive(Debug, Default)]
pub struct RowPlan {
    /// The line's text, a space for every cell drawn another way.
    pub text: String,
    spans: Vec<Span>,
    backgrounds: Vec<(u16, u16, Color)>,
    /// Characters pinned to their own cells: `(column, columns, text, colour)`.
    pub pinned: Vec<(u16, u16, String, Color)>,
    /// Filled triangles, in the row's points.
    pub triangles: Vec<([[f32; 2]; 3], Color)>,
}

fn build_row(
    line: &ScreenLine,
    selected: Option<(u16, u16)>,
    cursor_col: Option<usize>,
    find_runs: &[(u16, u16, bool)],
    hovered_link: Option<(u16, u16)>,
    code_style: TextStyle,
    colors: &TerminalColors,
) -> GridRow {
    let plan = plan_row(line, cursor_col, hovered_link, colors);
    let mut row = GridRow::new(plan.text, plan.spans, code_style).color(colors.foreground).wraps(line.wrapped);
    for (start, end, color) in plan.backgrounds {
        row = row.fill(start, end, color);
    }
    for &(start, end, is_active) in find_runs {
        let color = if is_active { colors.cursor } else { colors.selection };
        row = row.fill(start, end, color);
    }
    if let Some((start, end)) = selected {
        row = row.fill(start, end, colors.selection);
    }
    for (col, width, text, fg) in plan.pinned {
        row = row.cell(col, width, text, code_style, fg);
    }
    let shape = plan.triangles.into_iter().fold(Shape::new(), |shape, (points, fg)| shape.fill(points, fg));
    row.shape(shape)
}

/// Lays out one line's text, colours, backgrounds and separately drawn cells.
pub fn plan_row(
    line: &ScreenLine,
    cursor_col: Option<usize>,
    hovered_link: Option<(u16, u16)>,
    colors: &TerminalColors,
) -> RowPlan {
    let default_fg = colors.foreground;
    let default_bg = colors.background;
    let mut text = String::with_capacity(line.cells.len());
    let mut spans: Vec<Span> = Vec::new();
    let mut bg_runs: Vec<(u16, u16, Color)> = Vec::new();
    let mut pinned: Vec<(u16, u16, String, Color)> = Vec::new();
    let mut triangles = Vec::new();
    for (col_idx, cell) in line.rendered_cells().enumerate() {
        let byte_start = text.len();
        let is_wide = char_width(cell.ch) == 2;
        let has_marks = line.marks_at(col_idx).is_some();
        let triangle = powerline_triangle(cell.ch, col_idx as f32 * DEFAULT_CELL_W);
        // Wide characters and clusters sit pinned on their columns; the line holds spaces there.
        if cell.ch == WIDE_CONTINUATION || is_wide || has_marks || triangle.is_some() {
            text.push(' ');
        } else {
            text.push(cell.ch);
        }
        let byte_end = text.len();

        let (fg_raw, bg_raw) =
            if cell.style.is_inverse() { (cell.style.bg, cell.style.fg) } else { (cell.style.fg, cell.style.bg) };
        let mut fg = resolve_color(fg_raw, default_fg, colors);
        let mut bg = resolve_color(bg_raw, default_bg, colors);
        if cell.style.is_inverse() {
            if fg_raw == CellColor::Default {
                fg = default_bg;
            }
            if bg_raw == CellColor::Default {
                bg = default_fg;
            }
        }
        if cursor_col == Some(col_idx) {
            fg = default_bg;
            bg = colors.cursor;
        }
        if let Some(points) = triangle {
            triangles.push((points, fg));
        } else if is_wide || has_marks {
            pinned.push((col_idx as u16, if is_wide { 2 } else { 1 }, line.cell_text(col_idx), fg));
        }

        let is_link_col = hovered_link.is_some_and(|(s, e)| (col_idx as u16) >= s && (col_idx as u16) < e);
        let underline = cell.style.is_underline() || is_link_col;
        if fg != default_fg || cell.style.is_bold() || cell.style.is_italic() || underline {
            let mut span = Span::new(byte_start, byte_end).color(fg);
            if cell.style.is_bold() {
                span = span.weight(700.0);
            }
            if cell.style.is_italic() {
                span = span.italic();
            }
            if underline {
                span = span.underline(fg);
            }
            spans.push(span);
        }

        if bg != default_bg {
            let col = col_idx as u16;
            if let Some(last) = bg_runs.last_mut()
                && last.1 == col
                && last.2 == bg
            {
                last.1 = col + 1;
            } else {
                bg_runs.push((col, col + 1, bg));
            }
        }
    }

    RowPlan { text, spans, backgrounds: bg_runs, pinned, triangles }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_terminal::VtScreen;
    use aiden_theme::config::Scheme;

    fn source(vt: &VtScreen) -> GridSource {
        GridSource {
            lines: vt.visible_rows(),
            first_abs_row: vt.scrollback_len(),
            selection: vt.selection(),
            cursor: vt.visible_cursor(),
            find_matches: Vec::new(),
            active_find_match: None,
            hovered_link: None,
        }
    }

    /// rust-only: text without a colour of its own has the terminal's, so it can be read in light
    /// colours too (Rune's own is white).
    #[test]
    fn plain_text_has_the_terminals_colour() {
        for scheme in [Scheme::Light, Scheme::Dark] {
            let colors = TerminalColors::from_cascade(Cascade::fallback(scheme));
            let mut vt = VtScreen::new(20, 1);
            vt.write_bytes(b"plain", 0);
            let style = aiden_ui::Type::at(13.0, 12.0).code;
            let rows = build_grid_rows(&vt.visible_rows(), 0, None, None, style, &colors);
            assert_eq!(rows[0].default_color(), Some(colors.foreground));
        }
    }

    /// rust-only: an unchanged screen hands back the same rows; one changed line rebuilds only its row.
    #[test]
    fn unchanged_rows_are_reused() {
        let colors = TerminalColors::from_cascade(Cascade::fallback(Scheme::Light));
        let style = aiden_ui::Type::at(13.0, 12.0).code;
        let mut vt = VtScreen::new(20, 4);
        vt.write_bytes(b"one\r\ntwo\r\nthree", 0);
        let mut cache = GridRowCache::default();
        let first = cache.rows(1, &colors, style, || source(&vt));
        let again = cache.rows(1, &colors, style, || panic!("an unchanged revision must not read the screen"));
        assert!(first.iter().zip(&again).all(|(a, b)| Rc::ptr_eq(a, b)));

        vt.write_bytes(b"!", 0);
        let next = cache.rows(2, &colors, style, || source(&vt));
        assert!(Rc::ptr_eq(&first[0], &next[0]) && Rc::ptr_eq(&first[1], &next[1]));
        assert!(!Rc::ptr_eq(&first[2], &next[2]), "the line that changed is rebuilt");
    }

    /// rust-only: terminal colours come from the `--terminal-*` tokens, brights as `terminalTheme()` maps them.
    #[test]
    fn colours_follow_terminal_tokens() {
        let c = Cascade::fallback(Scheme::Dark);
        let colors = TerminalColors::from_cascade(c);
        let token = |n: &str| c.color(n).map(to_color).expect(n);
        assert_eq!(colors.background, token("--terminal-background"));
        assert_eq!(colors.ansi[5], token("--terminal-magenta"));
        assert_eq!(colors.ansi[13], token("--terminal-magenta"));
        assert_eq!(colors.ansi[8], token("--text-tertiary"));
        assert_eq!(colors.ansi[15], token("--terminal-foreground"));
        assert_eq!(colors.selection, token("--terminal-selection"));
    }
}
