//! Actual Size, Zoom In and Zoom Out: how large the main window draws its contents (Electron's
//! `resetZoom`, `zoomIn` and `zoomOut` menu roles).
//!
//! A level is Chromium's: each whole one is 1.2 times as large, and a step is half of one. Rune
//! lays the window out in zoomed points ([`rune::Cx::zoom`]), so only what is measured in window
//! points (the saved window size, the room design mode asks for, the size of a web page) goes
//! through [`App::window_size`] and [`App::zoom_factor`].

use std::cell::Cell;
use std::path::Path;

use aiden_json::{Object, Value};
use rune::{Cx, KeyEvent, Tx};

use crate::app::App;

/// Where the level is kept in `rust-ui-state.json`.
const STORAGE_KEY: &str = "aiden-agent.window-zoom-level";
/// Half a level, as the menu roles step.
const STEP: f64 = 0.5;
/// Chromium's zoom limits.
const FACTORS: std::ops::RangeInclusive<f64> = 0.25..=5.0;

/// One of the three menu items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZoomStep {
    Reset,
    In,
    Out,
}

impl ZoomStep {
    /// The step a key press asks for: ⌘0, ⌘+ (⌘= without Shift) or ⌘−, with Ctrl off macOS.
    fn of_key(ev: &KeyEvent) -> Option<Self> {
        let rune::Key::Command(key) = ev.key else { return None };
        // `cmd` is ⌘ or Ctrl; Control held with ⌘ is another shortcut.
        let chord = ev.mods.cmd && !ev.mods.alt && !(ev.mods.ctrl && ev.mods.logo);
        chord.then(|| Self::of_character(key.encode_utf8(&mut [0; 4])))?
    }

    /// The step this character asks for, pressed with the primary modifier.
    pub(crate) fn of_character(key: &str) -> Option<Self> {
        match key {
            "0" => Some(Self::Reset),
            "=" | "+" => Some(Self::In),
            "-" => Some(Self::Out),
            _ => None,
        }
    }

    /// The factor after this step, for something that is zoomed by `factor` now.
    pub(crate) fn after_factor(self, factor: f64) -> f64 {
        factor_of(self.after_level(factor.max(f64::MIN_POSITIVE).log(1.2)))
    }

    fn after_level(self, level: f64) -> f64 {
        match self {
            Self::Reset => 0.0,
            Self::In => level + STEP,
            Self::Out => level - STEP,
        }
        .clamp(FACTORS.start().log(1.2), FACTORS.end().log(1.2))
    }
}

fn factor_of(level: f64) -> f64 {
    1.2_f64.powf(level).clamp(*FACTORS.start(), *FACTORS.end())
}

/// The main window's zoom.
#[derive(Clone, Debug, Default)]
pub struct WindowZoom {
    level: f64,
    /// The factor the last view was laid out with: a layout measured before a change says nothing
    /// about the window after it.
    laid_out: Cell<Option<f32>>,
}

impl WindowZoom {
    /// The saved zoom, or the one the Electron app keeps for its main window.
    pub(crate) fn load(user_data: &Path) -> Self {
        let saved = crate::ui_state::load_from(user_data);
        let level = match saved.get(STORAGE_KEY).and_then(Value::as_str) {
            Some(level) => level.parse().ok(),
            None => electron_level(user_data),
        };
        let level = level.filter(|level: &f64| level.is_finite()).unwrap_or_default();
        Self { level, laid_out: Cell::new(None) }
    }

    pub(crate) fn factor(&self) -> f32 {
        factor_of(self.level) as f32
    }

    /// Lays this view out zoomed. True when the last layout already was, so its sizes count.
    pub(crate) fn lay_out<S>(&self, cx: &mut Cx<S>) -> bool {
        let factor = self.factor();
        cx.zoom(factor);
        self.laid_out.replace(Some(factor)).is_none_or(|last| last == factor)
    }
}

/// Chromium keeps a zoom per page in the profile's `Preferences`. Only read, never written.
fn electron_level(user_data: &Path) -> Option<f64> {
    let text = aiden_fs::read_regular_utf8_file(&user_data.join("Preferences")).ok()?;
    let preferences = aiden_json::parse(&text).ok()?;
    let partitions = preferences.get("partition")?.get("per_host_zoom_levels")?.as_object()?;
    partitions.values().filter_map(Value::as_object).flat_map(Object::iter).find_map(|(page, level)| {
        let page = page.split(['?', '#']).next().unwrap_or(page);
        page.ends_with("/main-window.html").then(|| level.get("zoom_level").unwrap_or(level).as_f64())?
    })
}

impl App {
    /// How much larger than at Actual Size the window draws.
    pub fn zoom_factor(&self) -> f32 {
        self.window_state.zoom.factor()
    }

    /// The window's size in window points. [`Self::viewport`] is in the points of the layout.
    pub(crate) fn window_size(&self) -> (f32, f32) {
        let ((width, height), factor) = (self.viewport(), self.zoom_factor());
        (width * factor, height * factor)
    }
}

impl App {
    /// The three keys inside a web page zoom the page, as the menu roles do for the web contents
    /// that has the keyboard. Its zoom shows in the browser's own menu.
    pub(crate) fn zoom_page_key(&mut self, tab_id: &str, kind: &str, key: &str, mods: u32) -> bool {
        use crate::browser_grab::{MOD_ALT, MOD_CMD, MOD_CTRL};
        let mac = self.env.platform == aiden_core::Platform::MacOs;
        let (primary, others) = if mac { (MOD_CMD, MOD_CTRL | MOD_ALT) } else { (MOD_CTRL, MOD_ALT) };
        if kind != "down" || mods & primary == 0 || mods & others != 0 {
            return false;
        }
        let Some(step) = ZoomStep::of_character(key) else { return false };
        let workspace = self.active_browser_workspace_id();
        let pages = self.services.browser.get_state(&workspace);
        let Some(page) = pages.tabs.iter().find(|tab| tab.id == tab_id) else { return false };
        let shown = self.services.browser.set_zoom(&workspace, tab_id, step.after_factor(page.zoom));
        self.accept_browser_snapshot(shown);
        true
    }
}

/// Runs one of the three menu items.
pub(crate) fn step(s: &mut App, step: ZoomStep, tx: &mut Tx) {
    let before = s.zoom_factor();
    let level = step.after_level(s.window_state.zoom.level);
    if level == s.window_state.zoom.level {
        return;
    }
    s.window_state.zoom.level = level;
    let ratio = before / s.zoom_factor();
    let (width, height) = s.viewport();
    let size = (width * ratio, height * ratio);
    s.set_viewport(size, tx);
    // The next poll compares with the last frame, which was laid out before the step.
    s.observe_viewport(size);
    crate::ui_state::persist(s, STORAGE_KEY, &level.to_string());
    s.sync();
}

/// The three keys, once nothing in front wanted them: a picture, a diagram and the canvas zoom
/// themselves.
pub(crate) fn on_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(asked) = ZoomStep::of_key(ev) else { return false };
    step(s, asked, tx);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level_with(files: &[(&str, &str)]) -> f64 {
        let temp = tempfile::TempDir::new().unwrap();
        for (name, text) in files {
            std::fs::write(temp.path().join(name), text).unwrap();
        }
        WindowZoom::load(temp.path()).level
    }

    /// rust-only: Chromium saves the zoom of main's window in `Preferences`
    #[test]
    fn the_zoom_of_the_electron_app_is_the_first_one_here() {
        let electron = r#"{"partition":{"per_host_zoom_levels":{"42":{
            "file:///Applications/Aiden.app/Contents/Resources/app.asar/dist/quick-chat.html":{"zoom_level":3.0},
            "file:///Applications/Aiden.app/Contents/Resources/app.asar/dist/main-window.html":{"last_modified":"1","zoom_level":-0.5}
        }}}}"#;
        assert_eq!(level_with(&[("Preferences", electron)]), -0.5);
        assert_eq!(
            level_with(&[("Preferences", &electron.replace("{\"last_modified\":\"1\",\"zoom_level\":-0.5}", "1"))]),
            1.0
        );
        let own = r#"{"aiden-agent.window-zoom-level":"0"}"#;
        assert_eq!(level_with(&[("Preferences", electron), ("rust-ui-state.json", own)]), 0.0);
        assert_eq!(level_with(&[("Preferences", "not JSON")]), 0.0);
    }

    #[test]
    fn a_step_stays_between_a_quarter_and_five_times() {
        let far = |step: ZoomStep| (0..40).fold(1.0, |factor, _| step.after_factor(factor));
        assert!((far(ZoomStep::In) - 5.0).abs() < 1e-9 && (far(ZoomStep::Out) - 0.25).abs() < 1e-9);
        assert!((ZoomStep::Out.after_factor(ZoomStep::In.after_factor(1.0)) - 1.0).abs() < 1e-9);
        assert_eq!(ZoomStep::Reset.after_factor(3.0), 1.0);
    }
}
