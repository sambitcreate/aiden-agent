//! Terminal screens as islands. A pane's grid, output log and prompt marks change with every line
//! a program prints and twice a second for the cursor, while the tabs, the find bar and the rest
//! of the window stay as they are. Each pane's screen is one island that is redrawn alone.
//!
//! The focusable input, the input method's caret, the buttons and the find field stay outside:
//! an island may hold no focus, scroll or text field.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use rune::{El, ImePurpose, RetainedRegion, Tx, el};

use crate::grid::{DEFAULT_CELL_H, DEFAULT_CELL_W, TerminalColors};
use crate::view::{TerminalHost, TerminalPaneView, pane_screen};

/// Where the input method composes (`ghostty-input`'s place over the cursor).
pub const TERMINAL_IME_KEY: &str = "terminal-ime";
/// How long the cursor rests before the input method's caret follows it.
pub const IME_SETTLE_MS: i64 = 150;

/// One pane's screen as it is now.
pub struct PaneDrawing {
    pub view: TerminalPaneView,
    pub colors: TerminalColors,
    /// Changes whenever the screen would look different.
    pub revision: u64,
}

#[derive(Debug, Default)]
struct PaneIsland {
    region: RetainedRegion,
    /// The [`PaneDrawing::revision`] on screen.
    drawn: Rc<Cell<Option<u64>>>,
}

/// The islands of the open panes, by pane id.
#[derive(Debug, Default)]
pub struct PaneIslands {
    panes: RefCell<Vec<(usize, PaneIsland)>>,
}

impl PaneIslands {
    /// The pane's screen in its island, which fills the pane and draws what
    /// [`TerminalHost::terminal_pane_drawing`] gives.
    pub fn view<H: TerminalHost>(&self, pane_id: usize) -> El {
        let mut panes = self.panes.borrow_mut();
        let at = panes.iter().position(|(id, _)| *id == pane_id).unwrap_or_else(|| {
            panes.push((pane_id, PaneIsland::default()));
            panes.len() - 1
        });
        let (_, island) = &panes[at];
        let drawn = Rc::clone(&island.drawn);
        let fill = |el: El| el.grow(1.0).min_w(0.0).min_h(0.0).w_full().h_full();
        let region = island.region.view(format!("terminal-island-{pane_id}"), move |host: &H, _| {
            let Some(drawing) = host.terminal_pane_drawing(pane_id) else { return el() };
            drawn.set(Some(drawing.revision));
            fill(el()).children(pane_screen::<H>(drawing.view, &drawing.colors))
        });
        fill(region)
    }

    /// Redraws the panes whose revision moved, given every pane on screen. Returns false when one
    /// of them is not in an island on screen, so the whole view must run instead.
    pub fn redraw(&self, shown: &[(usize, u64)], tx: &mut Tx) -> bool {
        let panes = self.panes.borrow();
        let island = |id: usize| panes.iter().find(|(pane, _)| *pane == id).map(|(_, island)| island);
        if !shown.iter().all(|(id, _)| island(*id).is_some_and(|island| island.region.is_mounted())) {
            return false;
        }
        for (id, revision) in shown {
            if let Some(island) = island(*id).filter(|island| island.drawn.get() != Some(*revision)) {
                tx.invalidate_region(island.region.token());
            }
        }
        true
    }

    /// Ends a handler that changed nothing but `pane_id`'s screen: only its island is redrawn.
    pub fn redraw_only(&self, pane_id: usize, tx: &mut Tx) {
        let panes = self.panes.borrow();
        if let Some((_, island)) = panes.iter().find(|(id, island)| *id == pane_id && island.region.is_mounted()) {
            tx.retained_only(island.region.token());
        }
    }

    /// Forgets the panes that closed.
    pub fn retain(&self, open: impl Fn(usize) -> bool) {
        self.panes.borrow_mut().retain(|(id, _)| open(*id));
    }
}

/// Where the input method's caret is and where the terminal's cursor went since. The caret is
/// outside the island, so moving it takes a full view: it follows once the cursor rests, not on
/// every line a program prints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImeSyncState {
    /// No caret is drawn.
    #[default]
    Hidden,
    /// The caret is on the cursor.
    Placed { at: (u16, u16) },
    /// The cursor moved to `to`; the caret follows at `due_ms` if it stays there.
    Moved { drawn: (u16, u16), to: (u16, u16), due_ms: i64 },
}

impl ImeSyncState {
    /// The caret's cell as last drawn.
    pub const fn drawn_at(self) -> Option<(u16, u16)> {
        match self {
            Self::Hidden => None,
            Self::Placed { at } | Self::Moved { drawn: at, .. } => Some(at),
        }
    }

    /// The view drew the caret at `at`, or none.
    pub fn drew(&mut self, at: Option<(u16, u16)>) {
        *self = at.map_or(Self::Hidden, |at| Self::Placed { at });
    }

    /// The cursor is at `to`. Returns whether the caret is due to follow, which is once per rest.
    pub fn cursor_at(&mut self, to: (u16, u16), now_ms: i64) -> bool {
        let Some(drawn) = self.drawn_at() else { return false };
        match *self {
            _ if to == drawn => *self = Self::Placed { at: drawn },
            Self::Moved { to: before, due_ms, .. } if before == to => {
                if now_ms >= due_ms {
                    *self = Self::Hidden;
                    return true;
                }
            }
            _ => *self = Self::Moved { drawn, to, due_ms: now_ms + IME_SETTLE_MS },
        }
        false
    }

    /// Milliseconds until the caret may be due, while it waits for the cursor to rest.
    pub fn wake_in_ms(self, now_ms: i64) -> Option<i64> {
        match self {
            Self::Moved { due_ms, .. } => Some((due_ms - now_ms).max(0)),
            Self::Hidden | Self::Placed { .. } => None,
        }
    }
}

/// The input method's caret over the cell `(col, row)`.
pub(crate) fn ime_caret((col, row): (u16, u16)) -> El {
    el().key(TERMINAL_IME_KEY)
        .absolute(f32::from(col) * DEFAULT_CELL_W, f32::from(row) * DEFAULT_CELL_H)
        .size(DEFAULT_CELL_W, DEFAULT_CELL_H)
        .a11y_hidden()
        .ime_cursor()
        .ime_purpose(ImePurpose::Terminal)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// rust-only: output that keeps moving the cursor never moves the caret; it follows once,
    /// 150 ms after the cursor rests, and nothing waits while they agree.
    #[test]
    fn the_caret_follows_once_the_cursor_rests() {
        let mut ime = ImeSyncState::default();
        assert!(!ime.cursor_at((3, 0), 0), "no caret, nothing to move");
        assert_eq!(ime.wake_in_ms(0), None);

        ime.drew(Some((2, 0)));
        assert!(!ime.cursor_at((2, 0), 0));
        assert_eq!(ime.wake_in_ms(0), None);
        for line in 1..20 {
            assert!(!ime.cursor_at((2, line), i64::from(line) * 100), "still printing");
        }
        assert_eq!(ime.drawn_at(), Some((2, 0)));
        assert_eq!(ime.wake_in_ms(2_000), Some(50));
        assert!(!ime.cursor_at((2, 19), 2_049));
        assert!(ime.cursor_at((2, 19), 2_050));
        assert!(!ime.cursor_at((2, 19), 2_051), "asked for once");
        ime.drew(Some((2, 19)));
        assert_eq!(ime.wake_in_ms(2_051), None);
    }

    /// rust-only: a cursor that comes back before it rested leaves nothing to do.
    #[test]
    fn a_cursor_that_comes_back_cancels_the_move() {
        let mut ime = ImeSyncState::Placed { at: (5, 1) };
        assert!(!ime.cursor_at((0, 2), 0));
        assert!(!ime.cursor_at((5, 1), 60));
        assert_eq!(ime, ImeSyncState::Placed { at: (5, 1) });
        assert!(!ime.cursor_at((5, 1), 1_000));
    }
}
