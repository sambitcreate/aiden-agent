//! Selecting text with the pointer (`surface.ts` `beginSelection` … `onPointerUp`): by character,
//! by word on a double click, by row on a triple click, scrolling while held past an edge.

use crate::keys::{SELECTION_AUTOSCROLL_MS, terminal_selection_autoscroll_rows};
use crate::vt::{CellPoint, SelectionRange, VtScreen};

/// Where the pointer is over the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DragPointer {
    pub col: usize,
    pub row: usize,
    /// Distance from the screen's top, in points; outside `0..height` past an edge.
    pub y: f32,
    /// The screen's height in points.
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Cell,
    Word,
    Row,
}

/// One selection gesture, from press to release.
#[derive(Clone, Copy, Debug)]
pub struct SelectionDrag {
    unit: Unit,
    /// What the press selected; the drag extends from its far end.
    base: SelectionRange,
    pointer: DragPointer,
    moved: bool,
    scroll_rows: isize,
    next_scroll_ms: i64,
}

impl SelectionDrag {
    /// The press. `clicks` is which click of a run it is.
    pub fn begin(vt: &mut VtScreen, pointer: DragPointer, clicks: u32) -> Self {
        let point = vt.viewport_point(pointer.col, pointer.row);
        let unit = match clicks {
            0 | 1 => Unit::Cell,
            2 => Unit::Word,
            _ => Unit::Row,
        };
        let base = range_of(vt, unit, point);
        if unit == Unit::Cell {
            vt.clear_selection();
        } else {
            vt.select_between(base.start, base.end);
        }
        Self { unit, base, pointer, moved: false, scroll_rows: 0, next_scroll_ms: 0 }
    }

    /// The pointer moved with the button held.
    pub fn move_to(&mut self, vt: &mut VtScreen, pointer: DragPointer, now_ms: i64) {
        let scroll = terminal_selection_autoscroll_rows(pointer.y, 0.0, pointer.height);
        if self.scroll_rows == 0 && scroll != 0 {
            self.next_scroll_ms = now_ms + SELECTION_AUTOSCROLL_MS;
        }
        self.scroll_rows = scroll;
        let same_cell = (pointer.col, pointer.row) == (self.pointer.col, self.pointer.row);
        self.pointer = pointer;
        if !same_cell {
            self.extend(vt);
        }
    }

    /// How long until the next autoscroll step, while the pointer is held past an edge.
    pub fn wake_in_ms(&self, now_ms: i64) -> Option<i64> {
        (self.scroll_rows != 0).then(|| (self.next_scroll_ms - now_ms).max(0))
    }

    /// Scrolls and extends when a step is due. Returns whether the screen changed.
    pub fn tick(&mut self, vt: &mut VtScreen, now_ms: i64) -> bool {
        if self.scroll_rows == 0 || now_ms < self.next_scroll_ms {
            return false;
        }
        self.next_scroll_ms = now_ms + SELECTION_AUTOSCROLL_MS;
        if !vt.scroll_lines(self.scroll_rows) {
            return false;
        }
        self.extend(vt);
        true
    }

    /// The release: a click that selected nothing leaves no selection.
    pub fn end(self, vt: &mut VtScreen) {
        if self.unit == Unit::Cell && !self.moved {
            vt.clear_selection();
        } else {
            vt.settle_selection();
        }
    }

    fn extend(&mut self, vt: &mut VtScreen) {
        self.moved = true;
        let point = vt.viewport_point(self.pointer.col, self.pointer.row);
        let head = range_of(vt, self.unit, point);
        if point < self.base.start {
            vt.select_between(self.base.end, head.start);
        } else {
            vt.select_between(self.base.start, head.end);
        }
    }
}

fn range_of(vt: &VtScreen, unit: Unit, point: CellPoint) -> SelectionRange {
    match unit {
        Unit::Cell => SelectionRange { start: point, end: point },
        Unit::Word => vt.word_at(point),
        Unit::Row => vt.row_at(point),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(col: usize, row: usize, y: f32) -> DragPointer {
        DragPointer { col, row, y, height: 64.0 }
    }

    /// rust-only: holding the drag above the screen scrolls into history and keeps selecting.
    #[test]
    fn a_drag_held_past_the_edge_scrolls_and_extends() {
        let mut vt = VtScreen::new(20, 4);
        for i in 0..40 {
            vt.write_bytes(format!("line {i}\r\n").as_bytes(), 0);
        }
        let mut drag = SelectionDrag::begin(&mut vt, at(3, 1, 20.0), 1);
        assert!(!vt.has_selection());
        assert_eq!(drag.wake_in_ms(0), None);
        drag.move_to(&mut vt, at(0, 0, -1.0), 1_000);
        assert_eq!(drag.wake_in_ms(1_000), Some(SELECTION_AUTOSCROLL_MS));
        assert!(!drag.tick(&mut vt, 1_010));
        assert!(drag.tick(&mut vt, 1_080));
        assert_eq!(vt.viewport_offset(), 1);
        assert!(vt.selection_text().starts_with("line 36\nline 37\nline"), "{}", vt.selection_text());
        drag.end(&mut vt);
        assert!(vt.selection_action_visible());
    }

    /// rust-only: a plain click clears; a double click takes a word and a drag extends by words.
    #[test]
    fn clicks_select_nothing_a_word_or_a_row() {
        let mut vt = VtScreen::new(20, 4);
        vt.write_bytes(b"one two three", 0);
        SelectionDrag::begin(&mut vt, at(5, 0, 1.0), 1).end(&mut vt);
        assert!(!vt.has_selection());
        let mut drag = SelectionDrag::begin(&mut vt, at(5, 0, 1.0), 2);
        assert_eq!(vt.selection_text(), "two");
        drag.move_to(&mut vt, at(1, 0, 1.0), 0);
        assert_eq!(vt.selection_text(), "one two");
        drag.end(&mut vt);
        SelectionDrag::begin(&mut vt, at(5, 0, 1.0), 3).end(&mut vt);
        assert_eq!(vt.selection_text(), "one two three");
    }
}
