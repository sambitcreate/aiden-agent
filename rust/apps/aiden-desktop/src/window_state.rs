//! `main-window-state.json` writes per `main-window-state.ts` / `main-window-state-core.ts`:
//! when to save (resize, maximize and unmaximize, close), the debounce, and the bounds and
//! maximized format. Writes go through `aiden-fs` with the TS bytes (`JSON.stringify(state, null,
//! 2)` plus the trailing newline, `version`/`bounds`/`maximized`/`fullScreen` in that order).
//!
//! Rune at the pinned revision reports the window's content size and maximized state, but no
//! position: the stored `x`/`y` are kept and the current size (and maximized flag) are written,
//! exactly the fallback the package doc prescribes. `fullScreen` is kept as stored; Rune exposes
//! no full-screen query.
//!
//! While the window is maximized the written `bounds` keep the last settled normal size, as TS
//! writes `getNormalBounds()` (the restore rectangle) rather than the zoomed frame.
//!
//! Saves are debounced: a resize drag updates the tracked state on every frame but writes once
//! the size has been still for [`SAVE_DEBOUNCE_MS`], and a close writes immediately (the TS
//! `mainWindowState.save(window)` on quit). A fresh launch whose size never changes writes
//! nothing until close, as the TS app does.

pub mod zoom;

use std::path::Path;

use aiden_json::js_round;
use aiden_shell_core::window_state::{MainWindowState, WindowBounds, normalize_main_window_state};
use rune::Tx;

use crate::app::App;
use crate::ui_state::{MAIN_WINDOW_STATE_FILE, save_window_state};

/// How long the window size must hold still before it is written (`mainWindowState.save` has no
/// timer of its own; the debounce keeps a drag from writing every frame).
pub const SAVE_DEBOUNCE_MS: i64 = 250;

/// The window properties a save captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Observed {
    width: i64,
    height: i64,
    maximized: bool,
}

impl Observed {
    fn of(viewport: (f32, f32), maximized: bool) -> Self {
        let round = |value: f32| {
            if value.is_finite() { js_round(f64::from(value)) as i64 } else { 0 }
        };
        Self { width: round(viewport.0), height: round(viewport.1), maximized }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pending {
    observed: Observed,
    due: i64,
}

/// The tracked main-window state and the pending debounced save.
#[derive(Debug, Clone)]
pub struct WindowState {
    saved: MainWindowState,
    /// The size/maximized state the launch found: a save is only scheduled once one changes.
    baseline: Observed,
    /// The last settled normal (not maximized) size: what a maximized window's `bounds` keep
    /// (TS `getNormalBounds()`). Only debounced or closing observations update it, so the
    /// intermediate frames of a zoom animation never become the restore size.
    normal: (i64, i64),
    pending: Option<Pending>,
    writes: u64,
    /// The last write error (logged; window geometry never blocks a close).
    pub last_error: Option<String>,
    /// How large the window draws its contents.
    pub zoom: crate::window_state::zoom::WindowZoom,
    /// 3-tier memory reclaim state machine (`W4-4`: Active 30 s / Maintenance 5 min / FullRest 10 s).
    pub reclaim: crate::memory_reclaim::MemoryReclaimMachine,
}

impl WindowState {
    /// Reads the profile's saved state and starts tracking at the launch size.
    #[must_use]
    pub fn load(user_data: &Path, window_size: (f32, f32)) -> Self {
        let value = aiden_fs::read_regular_utf8_file(&user_data.join(MAIN_WINDOW_STATE_FILE))
            .ok()
            .and_then(|text| aiden_json::parse(&text).ok());
        let saved = normalize_main_window_state(value.as_ref());
        let baseline = Observed::of(window_size, false);
        let normal = saved.bounds.map_or((baseline.width, baseline.height), |bounds| (bounds.width, bounds.height));
        Self {
            saved,
            baseline,
            normal,
            pending: None,
            writes: 0,
            last_error: None,
            zoom: crate::window_state::zoom::WindowZoom::load(user_data),
            reclaim: crate::memory_reclaim::MemoryReclaimMachine::new(),
        }
    }

    /// The state last loaded or written.
    #[must_use]
    pub const fn saved(&self) -> &MainWindowState {
        &self.saved
    }

    /// How many times the file was written this run.
    #[must_use]
    pub const fn writes(&self) -> u64 {
        self.writes
    }

    /// Whether a save is waiting for its debounce.
    #[must_use]
    pub const fn pending(&self) -> Option<i64> {
        match self.pending {
            Some(pending) => Some(pending.due),
            None => None,
        }
    }

    /// The document a save of `observed` writes: the stored x/y, the normal size (the current
    /// size, or the last settled normal size while maximized), the maximized flag and the stored
    /// full-screen flag (`trackMainWindowState` with no position getter).
    fn capture(&self, observed: Observed) -> MainWindowState {
        let (x, y) = self.saved.bounds.map_or((0, 0), |bounds| (bounds.x, bounds.y));
        let (width, height) = if observed.maximized { self.normal } else { (observed.width, observed.height) };
        MainWindowState {
            bounds: Some(WindowBounds::new(x, y, width.max(1), height.max(1))),
            maximized: observed.maximized,
            full_screen: self.saved.full_screen,
        }
    }

    /// Feeds one observed window state. Returns whether the frame asked for a wake (a save is
    /// scheduled).
    fn observe(&mut self, observed: Observed, now: i64) -> bool {
        if observed == self.baseline {
            // Back where the file has it: there is nothing left to save.
            self.pending = None;
            return false;
        }
        match self.pending {
            // Already saving this exact state: stay on the earlier deadline.
            Some(pending) if pending.observed == observed => false,
            // A further change moves the deadline (trailing-edge debounce).
            _ => {
                self.pending = Some(Pending { observed, due: now + SAVE_DEBOUNCE_MS });
                true
            }
        }
    }
}

/// The close hook: `mainWindowState.save(window)` runs right before the window goes.
pub fn close(s: &mut App, tx: &mut Tx) {
    let observed = Observed::of(s.window_size(), tx.window_maximized());
    write_now(s, observed);
}

/// Writes `observed` and records it in `s.window_state`.
fn write_now(s: &mut App, observed: Observed) {
    let state = s.window_state.capture(observed);
    match save_window_state(s, &state) {
        Ok(()) => {
            if !observed.maximized {
                s.window_state.normal = (observed.width, observed.height);
            }
            s.window_state.saved = state;
            s.window_state.baseline = observed;
            s.window_state.pending = None;
            s.window_state.writes += 1;
            s.window_state.last_error = None;
        }
        Err(error) => {
            // Window placement is a convenience preference: a failed write is logged and
            // retried on the next change, never shown to the person.
            s.window_state.last_error = Some(error);
            s.window_state.pending = None;
        }
    }
}

/// `poll`: schedule/save the window state when the size or maximized state changed, and step
/// the 3-tier memory reclaim machine (`W4-4`) without triggering redraws.
pub fn tick(s: &mut App, tx: &mut Tx, now: i64) {
    crate::memory_reclaim::poll(s, tx);
    let observed = Observed::of(s.window_size(), tx.window_maximized());
    s.window_state.observe(observed, now);
    let Some(pending) = s.window_state.pending else { return };
    if pending.due > now {
        // The debounce timer: the next poll after the deadline writes.
        tx.wake_after(std::time::Duration::from_millis(u64::try_from(pending.due - now).unwrap_or(1)));
        return;
    }
    write_now(s, pending.observed);
}

/// Registers the close hook on the Rune app.
pub fn install(app: rune::App<App>) -> rune::App<App> {
    app.on_close(|s: &mut App, tx| close(s, tx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_document_keeps_the_stored_position_and_the_current_size() {
        let state = WindowState {
            saved: MainWindowState {
                bounds: Some(WindowBounds::new(300, 120, 1_280, 800)),
                maximized: false,
                full_screen: false,
            },
            baseline: Observed { width: 1_280, height: 800, maximized: false },
            normal: (1_280, 800),
            pending: None,
            writes: 0,
            last_error: None,
            zoom: crate::window_state::zoom::WindowZoom::default(),
            reclaim: crate::memory_reclaim::MemoryReclaimMachine::new(),
        };
        let captured = state.capture(Observed { width: 1_100, height: 700, maximized: false });
        assert_eq!(captured.bounds, Some(WindowBounds::new(300, 120, 1_100, 700)));
        assert!(!captured.maximized);
        // Maximized: the zoomed frame is not the restore size; the normal size is kept.
        let captured = state.capture(Observed { width: 1_728, height: 1_080, maximized: true });
        assert_eq!(captured.bounds, Some(WindowBounds::new(300, 120, 1_280, 800)));
        assert!(captured.maximized);
        assert!(!captured.full_screen);
        let value = captured.to_value();
        assert_eq!(value.get("version").and_then(aiden_json::Value::as_f64), Some(1.0));
    }

    #[test]
    fn a_launch_that_never_changes_schedules_nothing() {
        let mut state = WindowState {
            saved: MainWindowState::default(),
            baseline: Observed { width: 1_280, height: 800, maximized: false },
            normal: (1_280, 800),
            pending: None,
            writes: 0,
            last_error: None,
            zoom: crate::window_state::zoom::WindowZoom::default(),
            reclaim: crate::memory_reclaim::MemoryReclaimMachine::new(),
        };
        assert!(!state.observe(Observed { width: 1_280, height: 800, maximized: false }, 0));
        assert!(state.pending().is_none());
        assert!(state.observe(Observed { width: 1_100, height: 700, maximized: false }, 0));
        assert_eq!(state.pending(), Some(SAVE_DEBOUNCE_MS));
        // A second resize while the first is pending moves the deadline.
        assert!(state.observe(Observed { width: 1_000, height: 650, maximized: false }, 100));
        assert_eq!(state.pending(), Some(100 + SAVE_DEBOUNCE_MS));
    }
}
