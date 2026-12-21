//! The packed cells and rows of the terminal grid.
//!
//! A full scrollback is 5,000 rows of up to 500 cells, so a stored [`Cell`] is eight bytes: its
//! character, and its text colour and attributes in one word. What few rows have — backgrounds,
//! links, combining marks — sits beside the cells as column spans, in one allocation a plain row
//! never makes. [`ScreenLine::cell`] puts a column back together as a [`RenderedCell`].

use std::sync::Arc;

/// The cell right of a wide (two-column) character: it holds no character of its own.
pub const WIDE_CONTINUATION: char = '\u{0}';
/// Most bytes of combining marks one cell keeps, so output cannot grow a single cell forever.
const MAX_CLUSTER_BYTES: usize = 1024 * 1024;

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

/// A cell's on/off attributes, one bit each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellFlags(u8);

impl CellFlags {
    pub const BOLD: Self = Self(1);
    pub const DIM: Self = Self(1 << 1);
    pub const ITALIC: Self = Self(1 << 2);
    pub const UNDERLINE: Self = Self(1 << 3);
    pub const INVERSE: Self = Self(1 << 4);
    pub const STRIKETHROUGH: Self = Self(1 << 5);

    pub const fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }

    pub(crate) fn set(&mut self, flag: Self, on: bool) {
        if on {
            self.0 |= flag.0;
        } else {
            self.0 &= !flag.0;
        }
    }
}

/// Visual attributes of one cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellStyle {
    pub fg: CellColor,
    pub bg: CellColor,
    pub flags: CellFlags,
}

impl CellStyle {
    pub const fn is_bold(self) -> bool {
        self.flags.contains(CellFlags::BOLD)
    }

    pub const fn is_italic(self) -> bool {
        self.flags.contains(CellFlags::ITALIC)
    }

    pub const fn is_underline(self) -> bool {
        self.flags.contains(CellFlags::UNDERLINE)
    }

    pub const fn is_inverse(self) -> bool {
        self.flags.contains(CellFlags::INVERSE)
    }
}

/// A cell's text colour and [`CellFlags`] in one word: the colour's kind in bits 30–31, the flags
/// in bits 24–29, the colour's value in bits 0–23.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Ink(u32);

impl Ink {
    fn new(style: CellStyle) -> Self {
        let (kind, value) = match style.fg {
            CellColor::Default => (0, 0),
            CellColor::Ansi(n) => (1, u32::from(n)),
            CellColor::Indexed(n) => (2, u32::from(n)),
            CellColor::Rgb(r, g, b) => (3, u32::from_be_bytes([0, r, g, b])),
        };
        Self(kind << 30 | u32::from(style.flags.0) << 24 | value)
    }

    fn fg(self) -> CellColor {
        let [top, r, g, b] = self.0.to_be_bytes();
        match top >> 6 {
            0 => CellColor::Default,
            1 => CellColor::Ansi(b),
            2 => CellColor::Indexed(b),
            _ => CellColor::Rgb(r, g, b),
        }
    }

    fn flags(self) -> CellFlags {
        CellFlags(self.0.to_be_bytes()[0] & 0x3F)
    }
}

/// One stored cell. `ch` is the head of its grapheme cluster and the key to the rest of it:
/// [`ScreenLine::cell_text`] adds the marks the row keeps for the column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    ink: Ink,
}

impl Cell {
    fn new(ch: char, style: CellStyle) -> Self {
        Self { ch, ink: Ink::new(style) }
    }

    fn rendered(self, bg: CellColor) -> RenderedCell {
        RenderedCell { ch: self.ch, style: CellStyle { fg: self.ink.fg(), bg, flags: self.ink.flags() } }
    }
}

impl Default for Cell {
    fn default() -> Self {
        Self::new(' ', CellStyle::default())
    }
}

/// One column as it is drawn: its character and full style, background included.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderedCell {
    pub ch: char,
    pub style: CellStyle,
}

/// Columns `start..end` painted in `color`. A row's spans are in order, never overlap, never
/// hold [`CellColor::Default`], and touching spans differ in colour, so equal rows compare equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BgSpan {
    pub start: u16,
    pub end: u16,
    pub color: CellColor,
}

/// An OSC 8 hyperlink over columns `start..end`: `(start, end, uri)`.
pub type LinkSpan = (u16, u16, Arc<str>);

/// What a row holds besides its cells. Most rows have none of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct LineExtras {
    backgrounds: Vec<BgSpan>,
    /// By start column.
    hyperlinks: Vec<LinkSpan>,
    /// Combining marks written after a cell's character, `(column, marks)` by column.
    combining: Vec<(u16, String)>,
}

/// One line in the grid or scrollback buffer.
#[derive(Clone, Debug)]
pub struct ScreenLine {
    pub cells: Box<[Cell]>,
    extras: Option<Box<LineExtras>>,
    /// True when this line soft-wrapped onto the next line.
    pub wrapped: bool,
}

// Compile-time 64-bit size ceilings for hot terminal grid types (20-byte cells and 80-byte lines
// before packing). A cell is `Copy`, so dropping a row runs no per-cell glue.
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<Cell>() <= 8);
    assert!(size_of::<RenderedCell>() <= 16);
    assert!(size_of::<CellStyle>() <= 9);
    assert!(size_of::<CellColor>() <= 4);
    assert!(size_of::<BgSpan>() <= 8);
    assert!(size_of::<ScreenLine>() <= 32);
    assert!(!std::mem::needs_drop::<Cell>() && !std::mem::needs_drop::<RenderedCell>());
};

impl PartialEq for ScreenLine {
    fn eq(&self, other: &Self) -> bool {
        self.wrapped == other.wrapped
            && self.cells == other.cells
            && self.backgrounds() == other.backgrounds()
            && self.hyperlinks() == other.hyperlinks()
            && self.combining() == other.combining()
    }
}

impl Eq for ScreenLine {}

fn column(col: usize) -> u16 {
    u16::try_from(col).unwrap_or(u16::MAX)
}

/// Paints `start..end` in `color`, keeping the [`BgSpan`] order rules.
fn paint(spans: &mut Vec<BgSpan>, mut start: u16, mut end: u16, color: CellColor) {
    if start >= end {
        return;
    }
    // Text arrives left to right, so the usual write extends the last span.
    if let Some(last) = spans.last_mut()
        && last.end == start
        && last.color == color
    {
        last.end = end;
        return;
    }
    // Spans touching the range are replaced by what is left of them around it.
    let from = spans.partition_point(|span| span.end < start);
    let to = spans.partition_point(|span| span.start <= end);
    let mut left = None;
    let mut right = None;
    for &span in spans.get(from..to).unwrap_or_default() {
        if span.color == color {
            start = start.min(span.start);
            end = end.max(span.end);
            continue;
        }
        if span.start < start {
            left = Some(BgSpan { end: span.end.min(start), ..span });
        }
        if span.end > end {
            right = Some(BgSpan { start: span.start.max(end), ..span });
        }
    }
    let middle = (color != CellColor::Default).then_some(BgSpan { start, end, color });
    spans.splice(from..to, left.into_iter().chain(middle).chain(right));
}

impl ScreenLine {
    pub(crate) fn blank(cols: usize) -> Self {
        Self { cells: vec![Cell::default(); cols].into_boxed_slice(), extras: None, wrapped: false }
    }

    /// A blank line of `cols` columns, in this line's memory when it already has that width.
    pub(crate) fn into_blank(mut self, cols: usize) -> Self {
        if self.cells.len() != cols {
            return Self::blank(cols);
        }
        self.cells.fill(Cell::default());
        Self { cells: self.cells, extras: None, wrapped: false }
    }

    /// The painted column spans; every other column has the default background.
    pub fn backgrounds(&self) -> &[BgSpan] {
        self.extras.as_ref().map_or(&[], |extras| &extras.backgrounds)
    }

    /// Explicit OSC 8 hyperlink spans.
    pub fn hyperlinks(&self) -> &[LinkSpan] {
        self.extras.as_ref().map_or(&[], |extras| &extras.hyperlinks)
    }

    fn combining(&self) -> &[(u16, String)] {
        self.extras.as_ref().map_or(&[], |extras| &extras.combining)
    }

    fn extras_mut(&mut self) -> &mut LineExtras {
        self.extras.get_or_insert_default()
    }

    /// The background of the cell at `col`.
    pub fn background_at(&self, col: usize) -> CellColor {
        let (spans, col) = (self.backgrounds(), column(col));
        let at = spans.partition_point(|span| span.end <= col);
        spans.get(at).filter(|span| span.start <= col).map_or(CellColor::Default, |span| span.color)
    }

    /// The cell at `col` as it is drawn.
    pub fn cell(&self, col: usize) -> Option<RenderedCell> {
        self.cells.get(col).map(|cell| cell.rendered(self.background_at(col)))
    }

    /// Every cell as it is drawn, in column order.
    pub fn rendered_cells(&self) -> impl Iterator<Item = RenderedCell> + '_ {
        let mut spans = self.backgrounds().iter().peekable();
        self.cells.iter().enumerate().map(move |(col, cell)| {
            let col = column(col);
            while spans.next_if(|span| span.end <= col).is_some() {}
            cell.rendered(spans.peek().filter(|span| span.start <= col).map_or(CellColor::Default, |span| span.color))
        })
    }

    /// Plain text of the line with trailing spaces trimmed (`surface.ts:1995`).
    pub fn text(&self) -> String {
        let mut s = self.slice_text(0, self.cells.len());
        s.truncate(s.trim_end_matches(' ').len());
        s
    }

    /// The combining marks on the character at `col`.
    pub fn marks_at(&self, col: usize) -> Option<&str> {
        let combining = self.combining();
        let at = combining.binary_search_by_key(&u16::try_from(col).ok()?, |(c, _)| *c).ok()?;
        combining.get(at).map(|(_, marks)| marks.as_str())
    }

    /// The whole grapheme cluster of the cell at `col`: its character and every combining mark
    /// on it (`ghosttyCellText`). Empty for a cell that holds no character of its own.
    pub fn cell_text(&self, col: usize) -> String {
        self.slice_text(col, col.saturating_add(1))
    }

    /// The text of columns `start..end`, spaces kept.
    pub(crate) fn slice_text(&self, start: usize, end: usize) -> String {
        let end = end.min(self.cells.len());
        let mut out = String::with_capacity(end.saturating_sub(start));
        for (col, cell) in self.cells.iter().enumerate().take(end).skip(start) {
            if cell.ch == WIDE_CONTINUATION {
                continue;
            }
            out.push(cell.ch);
            if let Some(marks) = self.marks_at(col) {
                out.push_str(marks);
            }
        }
        out
    }

    /// Writes `ch` in `style` at `col`, background included.
    pub(crate) fn write(&mut self, col: usize, ch: char, style: CellStyle) {
        let Some(cell) = self.cells.get_mut(col) else { return };
        *cell = Cell::new(ch, style);
        self.paint_columns(col, col + 1, style.bg);
    }

    fn paint_columns(&mut self, start: usize, end: usize, color: CellColor) {
        if color != CellColor::Default || !self.backgrounds().is_empty() {
            paint(&mut self.extras_mut().backgrounds, column(start), column(end), color);
        }
    }

    pub(crate) fn push_mark(&mut self, col: usize, mark: char) {
        let Ok(col) = u16::try_from(col) else { return };
        let combining = &mut self.extras_mut().combining;
        match combining.binary_search_by_key(&col, |(c, _)| *c) {
            Ok(at) => {
                if let Some((_, marks)) = combining.get_mut(at)
                    && marks.len() + mark.len_utf8() <= MAX_CLUSTER_BYTES
                {
                    marks.push(mark);
                }
            }
            Err(at) => combining.insert(at, (col, mark.to_string())),
        }
    }

    pub(crate) fn drop_marks(&mut self, start: usize, end: usize) {
        if let Some(extras) = &mut self.extras {
            extras.combining.retain(|(c, _)| usize::from(*c) < start || usize::from(*c) >= end);
        }
    }

    pub(crate) fn set_cols(&mut self, cols: usize) {
        let mut cells = std::mem::take(&mut self.cells).into_vec();
        cells.resize(cols, Cell::default());
        self.cells = cells.into_boxed_slice();
        self.drop_marks(cols, usize::MAX);
        self.paint_columns(cols, usize::MAX, CellColor::Default);
    }

    /// Inserts `count` blank cells in `style` at `col`, pushing the rest right and off the line
    /// (ICH).
    pub(crate) fn insert_blanks(&mut self, col: usize, count: usize, style: CellStyle) {
        let cols = self.cells.len();
        let count = count.min(cols.saturating_sub(col));
        let Some(tail) = self.cells.get_mut(col..) else { return };
        tail.rotate_right(count);
        if let Some(blanks) = tail.get_mut(..count) {
            blanks.fill(Cell::new(' ', style));
        }
        if let Some(extras) = &mut self.extras {
            // Cut a span at `col`, so what is right of it can move.
            let (at, by) = (column(col), column(count));
            let moved = extras.backgrounds.iter().filter(|span| span.end > at).map(|span| BgSpan {
                start: span.start.max(at).saturating_add(by).min(column(cols)),
                end: span.end.saturating_add(by).min(column(cols)),
                color: span.color,
            });
            let moved: Vec<BgSpan> = moved.filter(|span| span.start < span.end).collect();
            paint(&mut extras.backgrounds, at, column(cols), CellColor::Default);
            for span in moved {
                paint(&mut extras.backgrounds, span.start, span.end, span.color);
            }
            for (mark, _) in extras.combining.iter_mut().filter(|(mark, _)| *mark >= at) {
                *mark = mark.saturating_add(by);
            }
        }
        self.paint_columns(col, col + count, style.bg);
        self.drop_marks(cols, usize::MAX);
    }

    /// Removes `count` cells at `col`, pulling the rest left and filling the end with blanks in
    /// `style` (DCH).
    pub(crate) fn remove_cells(&mut self, col: usize, count: usize, style: CellStyle) {
        let cols = self.cells.len();
        let count = count.min(cols.saturating_sub(col));
        self.drop_marks(col, col + count);
        let Some(tail) = self.cells.get_mut(col..) else { return };
        tail.rotate_left(count);
        if let Some(blanks) = tail.get_mut(cols - col - count..) {
            blanks.fill(Cell::new(' ', style));
        }
        if let Some(extras) = &mut self.extras {
            let (at, by) = (column(col), column(count));
            let gone = at.saturating_add(by);
            let moved = extras.backgrounds.iter().filter(|span| span.end > gone).map(|span| BgSpan {
                start: span.start.max(gone) - by,
                end: span.end - by,
                color: span.color,
            });
            let moved: Vec<BgSpan> = moved.collect();
            paint(&mut extras.backgrounds, at, column(cols), CellColor::Default);
            for span in moved {
                paint(&mut extras.backgrounds, span.start, span.end, span.color);
            }
            for (mark, _) in extras.combining.iter_mut().filter(|(mark, _)| *mark >= at) {
                *mark = mark.saturating_sub(by);
            }
        }
        self.paint_columns(cols - count, cols, style.bg);
    }

    /// Returns the explicit OSC 8 hyperlink URI at `col`, if any.
    pub fn hyperlink_at(&self, col: usize) -> Option<&str> {
        let col = u16::try_from(col).ok()?;
        self.hyperlinks().iter().find(|(start, end, _)| col >= *start && col < *end).map(|(_, _, uri)| uri.as_ref())
    }

    pub(crate) fn set_hyperlink_cell(&mut self, col: usize, uri: Option<&Arc<str>>) {
        let Ok(c) = u16::try_from(col) else { return };
        if self.hyperlinks().is_empty() && uri.is_none() {
            return;
        }
        let hyperlinks = &mut self.extras_mut().hyperlinks;
        cut_links(hyperlinks, c, c.saturating_add(1));
        let Some(uri) = uri else { return };
        let at = hyperlinks.partition_point(|(start, _, _)| *start < c);
        hyperlinks.insert(at, (c, c.saturating_add(1), Arc::clone(uri)));
        // Coalesce adjacent identical URIs.
        hyperlinks.dedup_by(|next, last| {
            let joins = last.1 == next.0 && last.2 == next.2;
            if joins {
                last.1 = next.1;
            }
            joins
        });
    }

    pub(crate) fn clear_range(&mut self, start: usize, end: usize, style: CellStyle) {
        let end = end.min(self.cells.len());
        let start = start.min(end);
        if let Some(cells) = self.cells.get_mut(start..end) {
            cells.fill(Cell::new(' ', style));
        }
        self.paint_columns(start, end, style.bg);
        self.drop_marks(start, end);
        if let Some(extras) = &mut self.extras
            && start < end
        {
            cut_links(&mut extras.hyperlinks, column(start), column(end));
        }
    }

    /// Gives back what the row no longer uses, before it goes to scrollback for good.
    pub(crate) fn compact(&mut self) {
        let Some(extras) = &mut self.extras else { return };
        if **extras == LineExtras::default() {
            self.extras = None;
            return;
        }
        extras.backgrounds.shrink_to_fit();
        extras.hyperlinks.shrink_to_fit();
        extras.combining.shrink_to_fit();
    }
}

/// Takes columns `start..end` out of every link, splitting the ones that go past both ends.
fn cut_links(links: &mut Vec<LinkSpan>, start: u16, end: u16) {
    let Some(at) = links.iter().position(|(s, e, _)| *s < end && *e > start) else { return };
    let mut tail = links.split_off(at).into_iter().peekable();
    while let Some((s, e, uri)) = tail.next_if(|(s, _, _)| *s < end) {
        if s < start {
            links.push((s, start, Arc::clone(&uri)));
        }
        if e > end {
            links.push((end, e, uri));
        }
    }
    links.extend(tail);
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: CellColor = CellColor::Ansi(1);
    const BLUE: CellColor = CellColor::Rgb(1, 2, 255);

    fn styled(bg: CellColor) -> CellStyle {
        CellStyle { bg, ..CellStyle::default() }
    }

    /// rust-only: a stored cell gives back every colour and attribute it was written with.
    #[test]
    fn a_packed_cell_keeps_every_colour_and_attribute() {
        let colours = [
            CellColor::Default,
            CellColor::Ansi(0),
            CellColor::Ansi(15),
            CellColor::Indexed(0),
            CellColor::Indexed(255),
            CellColor::Rgb(0, 0, 0),
            CellColor::Rgb(255, 254, 253),
        ];
        let mut line = ScreenLine::blank(20);
        for fg in colours {
            for bg in colours {
                for bits in 0..64 {
                    let style = CellStyle { fg, bg, flags: CellFlags(bits) };
                    line.write(7, '\u{10FFFF}', style);
                    assert_eq!(line.cell(7), Some(RenderedCell { ch: '\u{10FFFF}', style }));
                }
            }
        }
        assert_eq!(line.cell(20), None);
    }

    /// The row a plain one-background-per-cell line would be, to check the spans against.
    struct Model(Vec<CellColor>);

    impl Model {
        fn check(&self, line: &ScreenLine, step: &str) {
            let drawn: Vec<CellColor> = line.rendered_cells().map(|cell| cell.style.bg).collect();
            assert_eq!(drawn, self.0, "{step}");
            for (col, colour) in self.0.iter().enumerate() {
                assert_eq!(line.background_at(col), *colour, "{step} at {col}");
            }
            for pair in line.backgrounds().windows(2) {
                let [a, b] = pair else { continue };
                assert!(a.end < b.start || (a.end == b.start && a.color != b.color), "{step}: {a:?} {b:?}");
            }
            assert!(line.backgrounds().iter().all(|s| s.start < s.end && s.color != CellColor::Default), "{step}");
        }
    }

    /// rust-only: after any mix of writes, erases, inserts, deletes and resizes, the spans hold
    /// the same background for every column as one colour kept per cell would.
    #[test]
    fn background_spans_match_a_colour_per_cell() {
        let mut line = ScreenLine::blank(24);
        let mut model = Model(vec![CellColor::Default; 24]);
        // A fixed xorshift sequence, so a failure repeats.
        let mut seed = 0x9E37_79B9_u32;
        let mut next = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % below
        };
        for step in 0..20_000 {
            let cols = model.0.len();
            let (col, count) = (next(cols), 1 + next(8));
            let colour = [CellColor::Default, RED, BLUE][next(3)];
            let style = styled(colour);
            let end = (col + count).min(cols);
            let what = match next(12) {
                0..=5 => {
                    line.write(col, 'x', style);
                    model.0[col] = colour;
                    "write"
                }
                6 | 7 => {
                    line.clear_range(col, col + count, style);
                    model.0[col..end].fill(colour);
                    "erase"
                }
                8 | 9 => {
                    line.insert_blanks(col, count, style);
                    model.0[col..].rotate_right(end - col);
                    model.0[col..end].fill(colour);
                    "insert"
                }
                10 => {
                    line.remove_cells(col, count, style);
                    model.0[col..].rotate_left(end - col);
                    model.0[cols - (end - col)..].fill(colour);
                    "delete"
                }
                _ => {
                    let cols = 20 + next(12);
                    line.set_cols(cols);
                    model.0.resize(cols, CellColor::Default);
                    "resize"
                }
            };
            model.check(&line, &format!("step {step}: {what} {colour:?} at {col}+{count}"));
        }
    }

    /// rust-only: rows that look the same are equal, whether or not one held spans before.
    #[test]
    fn a_row_painted_and_erased_equals_an_untouched_one() {
        let mut line = ScreenLine::blank(20);
        line.write(3, 'a', styled(RED));
        line.push_mark(3, '\u{301}');
        line.set_hyperlink_cell(3, Some(&Arc::from("https://example.com")));
        assert_ne!(line, ScreenLine::blank(20));
        line.clear_range(0, 20, CellStyle::default());
        assert_eq!(line, ScreenLine::blank(20));
        line.compact();
        assert!(line.extras.is_none(), "an erased row keeps no extra allocation");
    }

    /// rust-only: writing plain text over part of a link leaves the link on both sides of it.
    #[test]
    fn a_link_written_over_in_the_middle_keeps_both_ends() {
        let uri: Arc<str> = Arc::from("https://example.com");
        let mut line = ScreenLine::blank(20);
        for col in 2..10 {
            line.set_hyperlink_cell(col, Some(&uri));
        }
        assert_eq!(line.hyperlinks(), [(2, 10, Arc::clone(&uri))]);
        line.set_hyperlink_cell(5, None);
        assert_eq!(line.hyperlinks(), [(2, 5, Arc::clone(&uri)), (6, 10, Arc::clone(&uri))]);
        assert_eq!((line.hyperlink_at(4), line.hyperlink_at(5)), (Some(&*uri), None));
        line.set_hyperlink_cell(5, Some(&uri));
        assert_eq!(line.hyperlinks(), [(2, 10, uri)]);
        line.clear_range(4, 6, CellStyle::default());
        assert_eq!(line.hyperlinks().iter().map(|(s, e, _)| (*s, *e)).collect::<Vec<_>>(), [(2, 4), (6, 10)]);
    }
}
