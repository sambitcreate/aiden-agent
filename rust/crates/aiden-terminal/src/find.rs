//! Terminal find (search across scrollback + visible rows, next/prev navigation, match counts).

use crate::vt::{VtScreen, WIDE_CONTINUATION, char_width};

/// One match in the terminal buffer (`start_col..end_col` half-open in grid columns).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindMatch {
    pub abs_row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

/// Finds all case-insensitive occurrences of `query` across scrollback + live rows of `vt`.
pub fn find_matches_in_screen(vt: &VtScreen, query: &str) -> Vec<FindMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = query.to_lowercase();
    let needle_chars: Vec<char> = needle.chars().collect();
    if needle_chars.is_empty() {
        return Vec::new();
    }

    let mut matches = Vec::new();
    let total = vt.all_lines_count();
    for abs_row in 0..total {
        let Some(line) = vt.line_at_abs(abs_row) else {
            continue;
        };
        // Build lowercase char sequence alongside each char's (col_start, col_end_exclusive).
        let mut row_chars: Vec<(char, usize, usize)> = Vec::new();
        let mut col = 0usize;
        while col < line.cells.len() {
            let ch = line.cells[col].ch;
            if ch == WIDE_CONTINUATION {
                col += 1;
                continue;
            }
            let width = char_width(ch).max(1);
            let col_end = (col + width).min(line.cells.len());
            for lc in ch.to_lowercase() {
                row_chars.push((lc, col, col_end));
            }
            col += width;
        }
        if row_chars.len() < needle_chars.len() {
            continue;
        }
        let mut idx = 0usize;
        while idx + needle_chars.len() <= row_chars.len() {
            if row_chars[idx..idx + needle_chars.len()].iter().zip(&needle_chars).all(|((c, _, _), n)| c == n) {
                let start_col = row_chars[idx].1;
                let end_col = row_chars[idx + needle_chars.len() - 1].2;
                matches.push(FindMatch { abs_row, start_col, end_col });
                idx += needle_chars.len();
            } else {
                idx += 1;
            }
        }
    }
    matches
}

/// Interactive find bar state for a terminal pane or drawer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalFindState {
    pub open: bool,
    pub query: String,
    pub matches: Vec<FindMatch>,
    pub active_index: Option<usize>,
}

impl TerminalFindState {
    /// Opens the find bar and refreshes matches against `vt`.
    pub fn open(&mut self, vt: &mut VtScreen) {
        self.open = true;
        self.refresh(vt);
    }

    /// Closes the find bar and clears active match highlights.
    pub fn close(&mut self) {
        self.open = false;
        self.matches.clear();
        self.active_index = None;
    }

    /// Updates the query, recomputes matches, and scrolls to the first match if any.
    pub fn set_query(&mut self, query: String, vt: &mut VtScreen) {
        self.query = query;
        self.matches = find_matches_in_screen(vt, &self.query);
        if self.matches.is_empty() {
            self.active_index = None;
        } else {
            self.active_index = Some(0);
            vt.scroll_to_abs_row(self.matches[0].abs_row);
        }
    }

    /// Recomputes matches for the current query without jumping unless active_index is out of bounds.
    pub fn refresh(&mut self, vt: &mut VtScreen) {
        if !self.open {
            return;
        }
        self.matches = find_matches_in_screen(vt, &self.query);
        if self.matches.is_empty() {
            self.active_index = None;
        } else {
            let idx = self.active_index.map_or(0, |i| i.min(self.matches.len() - 1));
            self.active_index = Some(idx);
        }
    }

    /// Advances to the next match (wrapping around) and scrolls `vt` to it.
    pub fn next(&mut self, vt: &mut VtScreen) -> Option<FindMatch> {
        if self.matches.is_empty() {
            self.active_index = None;
            return None;
        }
        let next = match self.active_index {
            Some(i) => (i + 1) % self.matches.len(),
            None => 0,
        };
        self.active_index = Some(next);
        let m = self.matches[next];
        vt.scroll_to_abs_row(m.abs_row);
        Some(m)
    }

    /// Moves to the previous match (wrapping around) and scrolls `vt` to it.
    pub fn prev(&mut self, vt: &mut VtScreen) -> Option<FindMatch> {
        if self.matches.is_empty() {
            self.active_index = None;
            return None;
        }
        let prev = match self.active_index {
            Some(0) | None => self.matches.len() - 1,
            Some(i) => i - 1,
        };
        self.active_index = Some(prev);
        let m = self.matches[prev];
        vt.scroll_to_abs_row(m.abs_row);
        Some(m)
    }

    /// Returns the currently focused match, if any.
    pub fn active_match(&self) -> Option<FindMatch> {
        self.active_index.and_then(|i| self.matches.get(i).copied())
    }

    /// Formats the match counter (`"1 of 3"`, `"No results"`, or `""` when query is empty).
    pub fn match_count_label(&self) -> String {
        if self.query.is_empty() {
            return String::new();
        }
        if self.matches.is_empty() {
            return "No results".to_owned();
        }
        let current = self.active_index.map_or(1, |i| i + 1);
        format!("{current} of {}", self.matches.len())
    }
}
