//! `DesignTweaksEditor` and `DesignTweaksFloat` (`renderer/design/design-tweaks-panel.tsx`),
//! backed by [`crate::frame_helpers::tweak_versions::TweakVersionPictureStore`].

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use aiden_design_core::schema::{DesignCanvasLimits, DesignFrame};
use aiden_design_core::tweaks::{
    DesignTweakAxis, DesignTweakControl, DesignTweakControlKind, DesignTweakPoint, DesignTweakSummaryOptions,
    DesignTweakValue, DesignTweakValues, DesignTweakVersion, DesignTweakVersionLimits, clean_design_tweak_text,
    describe_design_tweak, design_tweak_summary, extract_design_tweak_controls, next_design_tweak_version_name,
    read_design_tweak, shows_design_tweak_version, shuffle_design_tweaks, with_design_tweak,
};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{Choice, segmented, switch};
use aiden_ui::components::overlay::{MenuEntry, MenuItem};
use aiden_ui::focus::FocusExt;
use aiden_ui::toast::ToastKind;
use aiden_ui::{Motion, Pal, ShapeExt, Type};
use rune::{Drag, El, Key, KeyEvent, LiveRegion, Phase, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};

pub use crate::frame_helpers::tweak_versions::{
    DESIGN_TWEAK_V1, TweakPictureCanvasView, TweakPictureCaptureRequest, TweakPictureCaptureTicket,
    TweakVersionPictureStore,
};

use super::menu_button::{ButtonMenus, MenuAccess, MenuChoose, menu_button};
use super::styled_input_with_key;
use crate::nodes::shared::{sized_snapshot_image_el, with_shadows};

/// Maximum number of pages whose closed folders are remembered.
pub const TWEAK_FOLDER_PAGES: usize = 50;
/// Key of the polite status announcer inside `DesignTweaksEditor`.
pub const TWEAKS_STATUS_KEY: &str = "design-tweaks-status";

/// Key of the floating tweaks panel (`role="region"`, `label="Tweaks"`).
pub const TWEAKS_FLOAT_KEY: &str = "design-tweaks-float";
/// Key of the floating tweaks fold button.
pub const TWEAKS_FLOAT_FOLD_KEY: &str = "design-tweaks-float-fold";
/// Key of the Dark switch.
pub const TWEAKS_DARK_SWITCH_KEY: &str = "design-tweaks-dark-switch";
/// Key of the Save version button.
pub const TWEAKS_SAVE_VERSION_KEY: &str = "design-tweaks-save-version";
/// Key of the Show all button.
pub const TWEAKS_SHOW_ALL_KEY: &str = "design-tweaks-show-all";
/// Key of the Send to Aiden button.
pub const TWEAKS_SEND_KEY: &str = "design-tweaks-send";
/// Key of the Make default button.
pub const TWEAKS_MAKE_DEFAULT_KEY: &str = "design-tweaks-make-default";
/// Key of the Shuffle button.
pub const TWEAKS_SHUFFLE_KEY: &str = "design-tweaks-shuffle";
/// Key of the Copy button.
pub const TWEAKS_COPY_KEY: &str = "design-tweaks-copy";
/// Key of the Reset tweaks button.
pub const TWEAKS_RESET_KEY: &str = "design-tweaks-reset";

/// Key of a version chip button.
#[must_use]
pub fn version_chip_key(version_id: &str) -> String {
    format!("design-tweak-version-{version_id}")
}

/// Key of a version thumbnail indicator.
#[must_use]
pub fn version_picture_key(version_id: &str) -> String {
    format!("design-tweak-version-pic-{version_id}")
}

/// Key of a version delete button.
#[must_use]
pub fn version_delete_key(version_id: &str) -> String {
    format!("design-tweak-version-delete-{version_id}")
}

/// Key of a folder toggle button.
#[must_use]
pub fn folder_toggle_key(name: &str) -> String {
    format!("design-tweak-folder-{name}")
}

/// Key of a number control's slider.
#[must_use]
pub fn number_slider_key(id: &str) -> String {
    format!("design-tweak-slider-{id}")
}

/// Key of a number control's value textbox.
#[must_use]
pub fn number_entry_key(id: &str) -> String {
    format!("design-tweak-number-entry-{id}")
}

/// Key of a colour control's value textbox, named by the control.
#[must_use]
pub fn color_control_key(id: &str) -> String {
    format!("design-tweak-color-value-{id}")
}

/// Key of a pad control's 2D slider handle.
#[must_use]
pub fn pad_slider_key(id: &str) -> String {
    format!("design-tweak-pad-{id}")
}

/// Key of a pad axis value textbox (`axis` is `"x"` or `"y"`).
#[must_use]
pub fn pad_axis_entry_key(id: &str, axis: &str) -> String {
    format!("design-tweak-pad-{id}-{axis}")
}

/// Key of a text control's textbox.
#[must_use]
pub fn text_control_key(id: &str) -> String {
    format!("design-tweak-text-{id}")
}

/// Key of an action control's button.
#[must_use]
pub fn action_control_key(id: &str) -> String {
    format!("design-tweak-action-{id}")
}

/// Key of a switch control.
#[must_use]
pub fn switch_control_key(id: &str) -> String {
    format!("design-tweak-switch-{id}")
}

/// Persisted closed-folder state per page path + floating panel open preference.
#[derive(Debug, Clone)]
pub struct TweaksPreferences {
    /// Closed folder names per page path (ordered for LRU eviction at [`TWEAK_FOLDER_PAGES`]).
    closed_folders: Vec<(String, Vec<String>)>,
    /// Floating panel open preference (default `true`).
    pub float_open: bool,
}

impl Default for TweaksPreferences {
    fn default() -> Self {
        Self { closed_folders: Vec::new(), float_open: true }
    }
}

/// Storage key of the folders closed on each page.
pub const TWEAK_FOLDERS_STORAGE_KEY: &str = "aiden.design.tweakFolders";
/// Storage key of the floating panel's fold.
pub const TWEAKS_FLOAT_STORAGE_KEY: &str = "aiden.design.tweaksFloat";

impl TweaksPreferences {
    /// Reads what [`Self::write`] kept; storage that can't be read opens everything.
    #[must_use]
    pub fn read(storage: &std::collections::BTreeMap<String, String>) -> Self {
        let parsed = |key: &str| storage.get(key).and_then(|raw| aiden_json::parse(raw).ok());
        let mut prefs = Self::default();
        if let Some(pages) = parsed(TWEAK_FOLDERS_STORAGE_KEY).as_ref().and_then(|saved| saved.as_object()) {
            for (path, names) in pages {
                if let Some(names) = names.as_array() {
                    let names = names.iter().filter_map(|name| name.as_str().map(str::to_owned)).collect();
                    prefs.closed_folders.push((path.clone(), names));
                }
            }
        }
        prefs.float_open = parsed(TWEAKS_FLOAT_STORAGE_KEY)
            .and_then(|saved| saved.get("open").and_then(aiden_json::Value::as_bool))
            .unwrap_or(true);
        prefs
    }

    /// Keeps the closed folders and the float's fold in the canvas's storage.
    pub fn write(&self, storage: &mut std::collections::BTreeMap<String, String>) {
        let pages: serde_json::Map<String, serde_json::Value> =
            self.closed_folders.iter().map(|(path, names)| (path.clone(), serde_json::json!(names))).collect();
        storage.insert(TWEAK_FOLDERS_STORAGE_KEY.to_owned(), serde_json::Value::Object(pages).to_string());
        storage.insert(TWEAKS_FLOAT_STORAGE_KEY.to_owned(), serde_json::json!({ "open": self.float_open }).to_string());
    }

    /// Whether `folder_name` on `path` is currently closed.
    #[must_use]
    pub fn is_folder_closed(&self, path: &str, folder_name: &str) -> bool {
        self.closed_folders
            .iter()
            .find(|(p, _)| p == path)
            .is_some_and(|(_, names)| names.iter().any(|n| n == folder_name))
    }

    /// Remember whether `folder_name` on `path` is `open`.
    pub fn set_folder_open(&mut self, path: &str, folder_name: &str, open: bool) {
        let mut names = self.closed_folders.iter().find(|(p, _)| p == path).map_or_else(Vec::new, |(_, n)| n.clone());
        self.closed_folders.retain(|(p, _)| p != path);
        if open {
            names.retain(|n| n != folder_name);
        } else if !names.iter().any(|n| n == folder_name) {
            names.push(folder_name.to_owned());
        }
        if !names.is_empty() {
            self.closed_folders.push((path.to_owned(), names));
        }
        while self.closed_folders.len() > TWEAK_FOLDER_PAGES {
            self.closed_folders.remove(0);
        }
    }
}

fn round6(value: f64) -> f64 {
    (value * 1_000_000.0).round() / 1_000_000.0
}

fn snap_axis(min: f64, max: f64, step: f64, value: f64) -> f64 {
    let stepped = min + ((value - min) / step).round() * step;
    round6(stepped.clamp(min, max))
}

/// A colour well's `#rrggbb` for what was typed, with or without `#`.
pub fn whole_hex(typed: &str) -> Option<String> {
    let digits = typed.trim().trim_start_matches('#').to_ascii_lowercase();
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        6 => Some(format!("#{digits}")),
        3 => Some(digits.chars().fold("#".to_owned(), |hex, c| hex + &c.to_string().repeat(2))),
        _ => None,
    }
}

/// Where a pointer sits along a track whose 16 pt thumb stays inside it, 0 to 1.
fn thumb_fraction(at: f32, length: f32) -> f64 {
    f64::from(((at - 8.0) / (length - 16.0).max(1.0)).clamp(0.0, 1.0))
}

/// Format a numeric tweak value cleanly (up to 4 decimal places, stripping trailing zeros).
#[must_use]
pub fn shown_number(value: f64) -> String {
    let rounded = (value * 10_000.0).round() / 10_000.0;
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    aiden_json::js_number_to_string(normalized)
}

/// Loose controls and grouped folders in first-appearance order (`intoFolders`).
pub struct TweakFolders<'a> {
    pub loose: Vec<&'a DesignTweakControl>,
    pub folders: Vec<(&'a str, Vec<&'a DesignTweakControl>)>,
}

/// Partition `controls` into loose controls first, then named folders in declaration order.
#[must_use]
pub fn into_folders(controls: &[DesignTweakControl]) -> TweakFolders<'_> {
    let mut loose = Vec::new();
    let mut folders: Vec<(&str, Vec<&DesignTweakControl>)> = Vec::new();
    for control in controls {
        let Some(group) = control.group.as_deref().filter(|g| !g.is_empty()) else {
            loose.push(control);
            continue;
        };
        if let Some((_, list)) = folders.iter_mut().find(|(name, _)| *name == group) {
            list.push(control);
        } else {
            folders.push((group, vec![control]));
        }
    }
    TweakFolders { loose, folders }
}

/// State owned by the host for [`design_tweaks_editor_view`] and [`design_tweaks_float_view`].
#[derive(Clone)]
pub struct DesignTweaksState {
    pub frame: DesignFrame,
    pub controls: Vec<DesignTweakControl>,
    pub file_version: u64,
    pub prefs: TweaksPreferences,
    pub pictures: Rc<RefCell<TweakVersionPictureStore>>,
    /// Open state of folders for the mounted editor instance (hydrated from `prefs` on mount).
    pub open_folders: HashMap<String, bool>,
    /// Open state of the floating panel (hydrated from `prefs.float_open` on mount).
    pub float_open: bool,
    /// Text drafts for number entries, pad axis entries, and text controls keyed by entry key.
    pub drafts: HashMap<String, TextEdit>,
    /// Focused flags keyed by entry key.
    pub focused: HashMap<String, bool>,
    /// Live in-flight pad points before keyUp/blur commits.
    pub pad_drafts: HashMap<String, DesignTweakPoint>,
    /// Where a number's slider is dragged to, until it is let go.
    pub slider_drafts: HashMap<String, f64>,
    /// The open menu of a choice with more options than fit side by side.
    pub menus: ButtonMenus,
    /// Toasts for the host to show, oldest first.
    pub said: Vec<(ToastKind, String)>,
    /// Polite status announcement (version saved/limit, send/action failures).
    pub announcement: String,
    /// Deterministic PRNG state for Shuffle.
    rng_state: u64,
}

impl DesignTweaksState {
    /// Create a new tweaks editor state over `frame` and `controls`, hydrating folder/float prefs.
    #[must_use]
    pub fn new(frame: DesignFrame, controls: Vec<DesignTweakControl>, prefs: TweaksPreferences) -> Self {
        Self::with_pictures(frame, controls, prefs, Rc::new(RefCell::new(TweakVersionPictureStore::new())))
    }

    /// Create a new tweaks editor state sharing a canvas-wide [`TweakVersionPictureStore`].
    #[must_use]
    pub fn with_pictures(
        frame: DesignFrame,
        controls: Vec<DesignTweakControl>,
        prefs: TweaksPreferences,
        pictures: Rc<RefCell<TweakVersionPictureStore>>,
    ) -> Self {
        let mut st = Self {
            frame,
            controls,
            file_version: 0,
            float_open: prefs.float_open,
            prefs,
            pictures,
            open_folders: HashMap::new(),
            drafts: HashMap::new(),
            focused: HashMap::new(),
            pad_drafts: HashMap::new(),
            announcement: String::new(),
            slider_drafts: HashMap::new(),
            menus: ButtonMenus::default(),
            said: Vec::new(),
            rng_state: uuid::Uuid::new_v4().as_u64_pair().0,
        };
        st.hydrate_folders();
        st.sync_all_drafts();
        st
    }

    /// Records a polite status announcement, adding a trailing NBSP on exact repeat so live regions re-fire.
    pub fn announce(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.announcement = if self.announcement == msg { format!("{msg}\u{00a0}") } else { msg };
    }

    /// Build a floating tweaks state from raw page HTML source (`extract_design_tweak_controls`).
    #[must_use]
    pub fn from_source(frame: DesignFrame, html_source: Option<&str>, prefs: TweaksPreferences) -> Self {
        let controls = html_source.map_or_else(Vec::new, extract_design_tweak_controls);
        Self::new(frame, controls, prefs)
    }

    fn folder_scope(&self) -> &str {
        self.frame.path.as_deref().unwrap_or(&self.frame.id)
    }

    fn hydrate_folders(&mut self) {
        let scope = self.folder_scope().to_owned();
        let mut names = HashSet::new();
        for c in &self.controls {
            if let Some(g) = &c.group
                && !g.is_empty()
            {
                names.insert(g.clone());
            }
        }
        for name in names {
            let open = !self.prefs.is_folder_closed(&scope, &name);
            self.open_folders.insert(name, open);
        }
    }

    /// Takes the page as the canvas now has it. The same page with the same controls keeps its open
    /// folders and what is being typed, except in controls whose value changed.
    pub fn show(&mut self, frame: DesignFrame, controls: Vec<DesignTweakControl>) {
        if self.frame.id != frame.id {
            let prefs = self.prefs.clone();
            let said = std::mem::take(&mut self.said);
            *self = Self::with_pictures(frame, controls, prefs, Rc::clone(&self.pictures));
            self.said = said;
            return;
        }
        let before = std::mem::replace(&mut self.frame, frame);
        if self.controls == controls {
            self.sync_drafts(Some(before.tweaks.as_ref()));
            return;
        }
        self.controls = controls;
        self.open_folders.clear();
        self.hydrate_folders();
        self.sync_all_drafts();
    }

    /// Sync all text/number/pad drafts from the current `self.frame.tweaks`.
    pub fn sync_all_drafts(&mut self) {
        self.sync_drafts(None);
    }

    /// Syncs the drafts, only those whose value is no longer `before`'s when it is given.
    #[allow(clippy::option_option, reason = "no tweaks at all is a state of the page before")]
    fn sync_drafts(&mut self, before: Option<Option<&DesignTweakValues>>) {
        for control in &self.controls {
            let val = read_design_tweak(control, self.frame.tweaks.as_ref());
            if before.is_some_and(|before| read_design_tweak(control, before) == val) {
                continue;
            }
            self.slider_drafts.remove(&control.id);
            match (&control.kind, val) {
                (DesignTweakControlKind::Number { .. }, DesignTweakValue::Number(n)) => {
                    let key = number_entry_key(&control.id);
                    let entry = self.drafts.entry(key).or_default();
                    entry.text = shown_number(n);
                }
                (DesignTweakControlKind::Text { .. }, DesignTweakValue::String(s)) => {
                    let key = text_control_key(&control.id);
                    let entry = self.drafts.entry(key).or_default();
                    entry.text = s;
                }
                (DesignTweakControlKind::Pad { .. }, DesignTweakValue::Point(pt)) => {
                    self.pad_drafts.insert(control.id.clone(), pt);
                    let kx = pad_axis_entry_key(&control.id, "x");
                    self.drafts.entry(kx).or_default().text = shown_number(pt.x);
                    let ky = pad_axis_entry_key(&control.id, "y");
                    self.drafts.entry(ky).or_default().text = shown_number(pt.y);
                }
                (DesignTweakControlKind::Color { .. }, DesignTweakValue::String(s)) => {
                    self.drafts.entry(color_control_key(&control.id)).or_default().text = s;
                }
                _ => {}
            }
        }
    }

    fn number_axis(&self, control_id: &str) -> Option<(f64, f64, f64, f64)> {
        let control = self.controls.iter().find(|c| c.id == control_id)?;
        let DesignTweakControlKind::Number { min, max, step, .. } = control.kind else {
            return None;
        };
        let DesignTweakValue::Number(current) = read_design_tweak(control, self.frame.tweaks.as_ref()) else {
            return None;
        };
        Some((min, max, step, current))
    }

    /// Moves a number's slider by a key; false for a key a slider doesn't take.
    pub fn step_number_key(&mut self, control_id: &str, key: &Key) -> bool {
        let Some((min, max, step, current)) = self.number_axis(control_id) else {
            return false;
        };
        let page = step.max((max - min) / 10.0);
        let to = match key {
            Key::Right | Key::Up => current + step,
            Key::Left | Key::Down => current - step,
            Key::PageUp => current + page,
            Key::PageDown => current - page,
            Key::Home => min,
            Key::End => max,
            _ => return false,
        };
        let next = snap_axis(min, max, step, to);
        if (next - current).abs() > f64::EPSILON {
            self.set_control_value(control_id, &DesignTweakValue::Number(next));
        }
        true
    }

    /// Drags a number's slider to `fraction` of its track; the page changes once it is let go.
    fn drag_slider(&mut self, control_id: &str, fraction: f64, drag: &Drag) {
        let Some((min, max, step, current)) = self.number_axis(control_id) else {
            return;
        };
        let at = snap_axis(min, max, step, min + fraction * (max - min));
        let shown = if drag.cancelled() { current } else { at };
        self.drafts.entry(number_entry_key(control_id)).or_default().text = shown_number(shown);
        if drag.phase != Phase::Up {
            self.slider_drafts.insert(control_id.to_owned(), at);
            return;
        }
        self.slider_drafts.remove(control_id);
        if (shown - current).abs() > f64::EPSILON {
            self.set_control_value(control_id, &DesignTweakValue::Number(shown));
        }
    }

    /// Drags a pad's point to the fractions of its two axes; the page changes once it is let go.
    fn drag_pad(&mut self, control_id: &str, (fx, fy): (f64, f64), drag: &Drag) {
        let Some(control) = self.controls.iter().find(|c| c.id == control_id) else {
            return;
        };
        let DesignTweakControlKind::Pad { x, y } = &control.kind else {
            return;
        };
        let DesignTweakValue::Point(current) = read_design_tweak(control, self.frame.tweaks.as_ref()) else {
            return;
        };
        let at = DesignTweakPoint {
            x: snap_axis(x.min, x.max, x.step, x.min + fx * (x.max - x.min)),
            y: snap_axis(y.min, y.max, y.step, y.min + fy * (y.max - y.min)),
        };
        let shown = if drag.cancelled() { current } else { at };
        self.pad_drafts.insert(control_id.to_owned(), shown);
        self.drafts.entry(pad_axis_entry_key(control_id, "x")).or_default().text = shown_number(shown.x);
        self.drafts.entry(pad_axis_entry_key(control_id, "y")).or_default().text = shown_number(shown.y);
        if drag.phase == Phase::Up && shown != current {
            self.set_control_value(control_id, &DesignTweakValue::Point(shown));
        }
    }

    /// Takes a typed colour, `#rrggbb` or `#rgb`; anything else puts the value back.
    pub fn commit_color_entry(&mut self, control_id: &str) {
        let Some(control) = self.controls.iter().find(|c| c.id == control_id) else {
            return;
        };
        let DesignTweakValue::String(current) = read_design_tweak(control, self.frame.tweaks.as_ref()) else {
            return;
        };
        let draft = self.drafts.entry(color_control_key(control_id)).or_default();
        let next = whole_hex(&draft.text).unwrap_or_else(|| current.clone());
        draft.text.clone_from(&next);
        if next != current {
            self.set_control_value(control_id, &DesignTweakValue::String(next));
        }
    }

    /// Escape in a field: the value comes back.
    fn put_back_entry(&mut self, control_id: &str) {
        let Some(control) = self.controls.iter().find(|c| c.id == control_id) else {
            return;
        };
        match read_design_tweak(control, self.frame.tweaks.as_ref()) {
            DesignTweakValue::Number(n) => {
                self.drafts.entry(number_entry_key(control_id)).or_default().text = shown_number(n);
            }
            DesignTweakValue::Point(point) => {
                self.drafts.entry(pad_axis_entry_key(control_id, "x")).or_default().text = shown_number(point.x);
                self.drafts.entry(pad_axis_entry_key(control_id, "y")).or_default().text = shown_number(point.y);
            }
            DesignTweakValue::String(words) => {
                let key = if matches!(control.kind, DesignTweakControlKind::Color { .. }) {
                    color_control_key(control_id)
                } else {
                    text_control_key(control_id)
                };
                self.drafts.entry(key).or_default().text = words;
            }
            DesignTweakValue::Bool(_) => {}
        }
    }

    /// Toggle folder `name` and persist to `self.prefs`.
    pub fn toggle_folder(&mut self, name: &str) {
        let currently_open = self.open_folders.get(name).copied().unwrap_or(true);
        let next = !currently_open;
        self.open_folders.insert(name.to_owned(), next);
        let scope = self.folder_scope().to_owned();
        self.prefs.set_folder_open(&scope, name, next);
    }

    /// Toggle the floating panel fold and persist to `self.prefs`.
    pub fn toggle_float(&mut self) {
        self.float_open = !self.float_open;
        self.prefs.float_open = self.float_open;
    }

    /// Apply a tweak value change for control `control_id`.
    pub fn set_control_value(&mut self, control_id: &str, value: &DesignTweakValue) {
        let Some(control) = self.controls.iter().find(|c| c.id == control_id).cloned() else {
            return;
        };
        self.frame.tweaks = with_design_tweak(self.frame.tweaks.as_ref(), &control, value);
        self.sync_all_drafts();
    }

    /// Commit a typed number entry for control `control_id`, clamped to `[min, max]` (allowing values between steps).
    pub fn commit_number_entry(&mut self, control_id: &str) {
        let Some(control) = self.controls.iter().find(|c| c.id == control_id).cloned() else {
            return;
        };
        let DesignTweakControlKind::Number { min, max, .. } = control.kind else {
            return;
        };
        let current = match read_design_tweak(&control, self.frame.tweaks.as_ref()) {
            DesignTweakValue::Number(n) => n,
            _ => min,
        };
        let key = number_entry_key(control_id);
        let raw = self.drafts.get(&key).map_or("", |e| e.text.trim()).to_owned();
        let Ok(parsed) = raw.parse::<f64>() else {
            self.drafts.entry(key).or_default().text = shown_number(current);
            return;
        };
        if !parsed.is_finite() {
            self.drafts.entry(key).or_default().text = shown_number(current);
            return;
        }
        let next = round6(parsed.clamp(min, max));
        self.drafts.entry(key).or_default().text = shown_number(next);
        if (next - current).abs() > f64::EPSILON {
            self.set_control_value(control_id, &DesignTweakValue::Number(next));
        }
    }

    /// Commit a typed pad axis entry (`axis_x`: true for x, false for y).
    pub fn commit_pad_axis_entry(&mut self, control_id: &str, axis_x: bool) {
        let Some(control) = self.controls.iter().find(|c| c.id == control_id).cloned() else {
            return;
        };
        let DesignTweakControlKind::Pad { ref x, ref y } = control.kind else {
            return;
        };
        let axis: &DesignTweakAxis = if axis_x { x } else { y };
        let current_pt = self.pad_drafts.get(control_id).copied().unwrap_or_else(|| {
            match read_design_tweak(&control, self.frame.tweaks.as_ref()) {
                DesignTweakValue::Point(pt) => pt,
                _ => DesignTweakPoint { x: x.default, y: y.default },
            }
        });
        let current_val = if axis_x { current_pt.x } else { current_pt.y };
        let key = pad_axis_entry_key(control_id, if axis_x { "x" } else { "y" });
        let raw = self.drafts.get(&key).map_or("", |e| e.text.trim()).to_owned();
        let Ok(parsed) = raw.parse::<f64>() else {
            self.drafts.entry(key).or_default().text = shown_number(current_val);
            return;
        };
        if !parsed.is_finite() {
            self.drafts.entry(key).or_default().text = shown_number(current_val);
            return;
        }
        let next_val = round6(parsed.clamp(axis.min, axis.max));
        self.drafts.entry(key).or_default().text = shown_number(next_val);
        let next_pt = if axis_x {
            DesignTweakPoint { x: next_val, y: current_pt.y }
        } else {
            DesignTweakPoint { x: current_pt.x, y: next_val }
        };
        self.pad_drafts.insert(control_id.to_owned(), next_pt);
        self.set_control_value(control_id, &DesignTweakValue::Point(next_pt));
    }

    /// Step a pad slider by arrow keys (Shift = 10 steps) and commit immediately (mirrors keyDown + keyUp).
    pub fn step_pad_key(&mut self, control_id: &str, key: &Key, shift: bool) -> bool {
        let Some(control) = self.controls.iter().find(|c| c.id == control_id).cloned() else {
            return false;
        };
        let DesignTweakControlKind::Pad { ref x, ref y } = control.kind else {
            return false;
        };
        let current = self.pad_drafts.get(control_id).copied().unwrap_or_else(|| {
            match read_design_tweak(&control, self.frame.tweaks.as_ref()) {
                DesignTweakValue::Point(pt) => pt,
                _ => DesignTweakPoint { x: x.default, y: y.default },
            }
        });
        let steps = if shift { 10.0 } else { 1.0 };
        let next = match key {
            Key::Left => {
                DesignTweakPoint { x: snap_axis(x.min, x.max, x.step, current.x - steps * x.step), y: current.y }
            }
            Key::Right => {
                DesignTweakPoint { x: snap_axis(x.min, x.max, x.step, current.x + steps * x.step), y: current.y }
            }
            Key::Up => {
                DesignTweakPoint { x: current.x, y: snap_axis(y.min, y.max, y.step, current.y - steps * y.step) }
            }
            Key::Down => {
                DesignTweakPoint { x: current.x, y: snap_axis(y.min, y.max, y.step, current.y + steps * y.step) }
            }
            _ => return false,
        };
        self.pad_drafts.insert(control_id.to_owned(), next);
        self.set_control_value(control_id, &DesignTweakValue::Point(next));
        true
    }

    /// Commit a text control entry through `clean_design_tweak_text`.
    pub fn commit_text_entry(&mut self, control_id: &str) {
        let Some(control) = self.controls.iter().find(|c| c.id == control_id).cloned() else {
            return;
        };
        let current = match read_design_tweak(&control, self.frame.tweaks.as_ref()) {
            DesignTweakValue::String(s) => s,
            _ => String::new(),
        };
        let key = text_control_key(control_id);
        let raw = self.drafts.get(&key).map_or("", |e| e.text.as_str()).to_owned();
        let next = clean_design_tweak_text(&raw);
        self.drafts.entry(key).or_default().text = next.clone();
        if next != current {
            self.set_control_value(control_id, &DesignTweakValue::String(next));
        }
    }

    /// Save the current look as a new version (`V2`, `V3`, ...) and schedule an immediate picture capture.
    pub fn save_version(&mut self) -> Option<DesignTweakVersion> {
        let showing_v1 = self.frame.tweaks.is_none() && self.frame.dark != Some(true);
        let versions = self.frame.tweak_versions.as_deref().unwrap_or(&[]);
        let frame_dark = self.frame.dark == Some(true);
        let already_saved = showing_v1
            || versions.iter().any(|v| {
                shows_design_tweak_version(
                    self.frame.tweaks.as_ref(),
                    frame_dark,
                    v.tweaks.as_ref(),
                    v.dark == Some(true),
                )
            });
        if already_saved || versions.len() >= DesignTweakVersionLimits::VERSIONS {
            return None;
        }
        let version = DesignTweakVersion {
            id: uuid::Uuid::new_v4().to_string(),
            name: next_design_tweak_version_name(Some(versions)),
            tweaks: self.frame.tweaks.clone(),
            dark: self.frame.dark.filter(|&d| d),
        };
        let mut next_versions = versions.to_vec();
        next_versions.push(version.clone());
        self.frame.tweak_versions = Some(next_versions);
        self.pictures.borrow_mut().schedule_picture(&self.frame.id, &version.id, 0);
        Some(version)
    }

    /// Switch the frame to `version_id` (`"v1"` or a saved version id) and schedule a 400ms capture.
    pub fn show_version(&mut self, version_id: &str) {
        if version_id == DESIGN_TWEAK_V1 {
            self.frame.tweaks = None;
            self.frame.dark = None;
        } else if let Some(ver) =
            self.frame.tweak_versions.as_deref().and_then(|list| list.iter().find(|v| v.id == version_id)).cloned()
        {
            self.frame.tweaks = ver.tweaks;
            self.frame.dark = ver.dark;
        } else {
            return;
        }
        self.sync_all_drafts();
        self.pictures.borrow_mut().schedule_picture(&self.frame.id, version_id, 400);
    }

    /// Delete a saved version and forget its thumbnail.
    pub fn delete_version(&mut self, version_id: &str) {
        let mut next: Vec<DesignTweakVersion> = self
            .frame
            .tweak_versions
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|v| v.id != version_id)
            .cloned()
            .collect();
        if next.is_empty() {
            self.frame.tweak_versions = None;
        } else {
            next.shrink_to_fit();
            self.frame.tweak_versions = Some(next);
        }
        self.pictures.borrow_mut().forget_picture(&self.frame.id, version_id);
    }

    /// Build the note text for `Send to Aiden` / `Copy`.
    #[must_use]
    pub fn build_summary(&self) -> String {
        let frame_dark = self.frame.dark == Some(true);
        let showing = self.frame.tweak_versions.as_deref().and_then(|list| {
            list.iter().find(|v| {
                shows_design_tweak_version(
                    self.frame.tweaks.as_ref(),
                    frame_dark,
                    v.tweaks.as_ref(),
                    v.dark == Some(true),
                )
            })
        });
        design_tweak_summary(
            &self.controls,
            self.frame.tweaks.as_ref(),
            DesignTweakSummaryOptions {
                dark: frame_dark,
                version: showing.map(|v| v.name.as_str()),
                max_chars: Some(DesignCanvasLimits::NOTE_CHARS),
            },
        )
    }

    /// Shuffle all non-text, non-action controls within their limits and steps.
    pub fn shuffle(&mut self) {
        let mut state = self.rng_state;
        let next = shuffle_design_tweaks(&self.controls, self.frame.tweaks.as_ref(), || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((state >> 11) as f64) / ((1u64 << 53) as f64)
        });
        self.rng_state = state;
        self.frame.tweaks = next;
        self.sync_all_drafts();
    }

    /// Reset all tweaks back to file defaults.
    pub fn reset_tweaks(&mut self) {
        self.frame.tweaks = None;
        self.sync_all_drafts();
    }

    /// Toggle the Dark switch on the frame.
    pub fn toggle_dark(&mut self) {
        self.frame.dark = if self.frame.dark == Some(true) { None } else { Some(true) };
    }

    /// Current tweaks values map.
    #[must_use]
    pub fn tweaks(&self) -> Option<&DesignTweakValues> {
        self.frame.tweaks.as_ref()
    }
}

/// Host callbacks for [`design_tweaks_editor_view`] and [`design_tweaks_float_view`].
pub struct DesignTweaksHooks<S> {
    pub state: fn(&S) -> &DesignTweaksState,
    pub state_mut: fn(&mut S) -> &mut DesignTweaksState,
    pub on_action: fn(&mut S, String, String) -> bool,
    pub on_send: fn(&mut S, String, String) -> bool,
    pub on_make_default: fn(&mut S, String),
    pub on_show_all: fn(&mut S, String),
    /// The state changed: the host keeps the frame's values, the folds, and shows what was said.
    pub on_change: fn(&mut S),
}

/// Closure-backed hooks used internally so both `DesignTweaksEditor` and `DesignSidePanel`'s
/// Tweaks tab share one view implementation without duplicating code.
#[allow(clippy::type_complexity, reason = "closure table mirroring DesignTweaksHooks")]
pub(crate) struct DesignTweaksClosures<S> {
    pub state: Rc<dyn Fn(&S) -> &DesignTweaksState>,
    pub state_mut: Rc<dyn Fn(&mut S) -> &mut DesignTweaksState>,
    pub on_action: Rc<dyn Fn(&mut S, String, String) -> bool>,
    pub on_send: Rc<dyn Fn(&mut S, String, String) -> bool>,
    pub on_make_default: Rc<dyn Fn(&mut S, String)>,
    pub on_show_all: Rc<dyn Fn(&mut S, String)>,
    pub on_change: Rc<dyn Fn(&mut S)>,
}

/// Changes the panel's state and tells the host.
type TweakEdit<S> = Rc<dyn Fn(&mut S, &mut dyn FnMut(&mut DesignTweaksState))>;

impl<S: 'static> DesignTweaksClosures<S> {
    fn edit(&self) -> TweakEdit<S> {
        let state_mut = Rc::clone(&self.state_mut);
        let on_change = Rc::clone(&self.on_change);
        Rc::new(move |s: &mut S, act: &mut dyn FnMut(&mut DesignTweaksState)| {
            act(state_mut(s));
            on_change(s);
        })
    }
}

impl<S: 'static> From<DesignTweaksHooks<S>> for DesignTweaksClosures<S> {
    fn from(hooks: DesignTweaksHooks<S>) -> Self {
        Self {
            state: Rc::new(hooks.state),
            state_mut: Rc::new(hooks.state_mut),
            on_action: Rc::new(hooks.on_action),
            on_send: Rc::new(hooks.on_send),
            on_make_default: Rc::new(hooks.on_make_default),
            on_show_all: Rc::new(hooks.on_show_all),
            on_change: Rc::new(hooks.on_change),
        }
    }
}

/// Build the Rune `El` for `DesignTweakDark`.
pub fn design_tweak_dark_view<S: 'static>(
    host: &S,
    state: fn(&S) -> &DesignTweaksState,
    state_mut: fn(&mut S) -> &mut DesignTweaksState,
    on_change: fn(&mut S),
    p: &Pal,
    t: &Type,
) -> El {
    let on = state(host).frame.dark == Some(true);
    design_tweak_dark_switch(
        on,
        move |s: &mut S| {
            state_mut(s).toggle_dark();
            on_change(s);
        },
        p,
        t,
    )
}

/// Shared `DesignTweakDark` switch row accepting any toggle closure.
pub(crate) fn design_tweak_dark_switch<S: 'static>(
    on: bool,
    on_toggle: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    row()
        .w_full()
        .min_h(28.0)
        .items_center()
        .gap(8.0)
        .child(text("Dark").font(t.small).color(p.text).grow(1.0).min_w(0.0).truncate())
        .child(switch::<S>(TWEAKS_DARK_SWITCH_KEY, "Dark", on, on_toggle, p))
}

/// Build the Rune `El` for `DesignTweaksEditor`.
pub fn design_tweaks_editor_view<S: 'static>(
    host: &S,
    hooks: DesignTweaksHooks<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    design_tweaks_editor_view_rc(host, &DesignTweaksClosures::from(hooks), m, p, t)
}

pub(crate) fn design_tweaks_editor_view_rc<S: 'static>(
    host: &S,
    hooks: &DesignTweaksClosures<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let st = (hooks.state)(host);
    let edit = hooks.edit();
    let on_send = Rc::clone(&hooks.on_send);
    let on_make_default = Rc::clone(&hooks.on_make_default);
    let on_show_all = Rc::clone(&hooks.on_show_all);

    let frame = &st.frame;
    let frame_dark = frame.dark == Some(true);
    let versions = frame.tweak_versions.as_deref().unwrap_or(&[]);
    let showing_v1 = frame.tweaks.is_none() && !frame_dark;
    let already_saved = showing_v1
        || versions.iter().any(|v| {
            shows_design_tweak_version(frame.tweaks.as_ref(), frame_dark, v.tweaks.as_ref(), v.dark == Some(true))
        });
    let full = versions.len() >= DesignTweakVersionLimits::VERSIONS;

    // Versions section
    let mut versions_header = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .child(text("Versions").font(t.small_strong).color(p.text2).grow(1.0).min_w(0.0));
    if !versions.is_empty() {
        let fid = frame.id.clone();
        let on_show_all_cb = Rc::clone(&on_show_all);
        versions_header = versions_header.child(
            Button::<S>::new(TWEAKS_SHOW_ALL_KEY, "Show all")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::LAYOUT_GRID)
                .on_press(move |s: &mut S, _| on_show_all_cb(s, fid.clone()))
                .build(p, t),
        );
    }

    let mut chips_group = row().role("group").label("Versions").w_full().flex_wrap().gap(6.0);
    chips_group = chips_group.child(build_version_chip(st, DESIGN_TWEAK_V1, "V1", showing_v1, false, &edit, p, t));
    for ver in versions {
        let active =
            shows_design_tweak_version(frame.tweaks.as_ref(), frame_dark, ver.tweaks.as_ref(), ver.dark == Some(true));
        chips_group = chips_group.child(build_version_chip(st, &ver.id, &ver.name, active, true, &edit, p, t));
    }
    let save = Rc::clone(&edit);
    chips_group = chips_group.child(
        Button::<S>::new(TWEAKS_SAVE_VERSION_KEY, "Save version")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::PLUS)
            .disabled(already_saved || full)
            .on_press(move |s: &mut S, _| {
                save(s, &mut |st_mut| match st_mut.save_version() {
                    Some(ver) => st_mut.announce(format!("Saved {}", ver.name)),
                    None if st_mut
                        .frame
                        .tweak_versions
                        .as_deref()
                        .is_some_and(|list| list.len() >= DesignTweakVersionLimits::VERSIONS) =>
                    {
                        st_mut.announce(format!(
                            "You can save up to {} versions on a page.",
                            DesignTweakVersionLimits::VERSIONS
                        ));
                    }
                    None => {}
                });
            })
            .build(p, t),
    );

    let versions_block = col().w_full().gap(6.0).child(versions_header).child(chips_group);

    // Controls: loose first, then folders
    let partitioned = into_folders(&st.controls);
    let mut controls_col = col().w_full().gap(8.0);
    for control in partitioned.loose {
        controls_col = controls_col.child(build_tweak_control(st, control, hooks, m, p, t));
    }
    for (folder_name, folder_controls) in partitioned.folders {
        let open = st.open_folders.get(folder_name).copied().unwrap_or(true);
        let fname = folder_name.to_owned();
        let fold = Rc::clone(&edit);
        let toggle = row()
            .key(folder_toggle_key(folder_name))
            .role("button")
            .label(folder_name.to_owned())
            .expanded(open)
            .focusable(true)
            .w_full()
            .h(28.0)
            .items_center()
            .gap(4.0)
            .px(4.0)
            .radius(RADII.button)
            .hover_fill(p.list_hover)
            .focus_default(p)
            .on_press(move |s: &mut S| fold(s, &mut |st| st.toggle_folder(&fname)))
            .child(
                icon(&lucide::CHEVRON_RIGHT, 14.0)
                    .rotate(if open { std::f32::consts::FRAC_PI_2 } else { 0.0 })
                    .color(p.text2)
                    .a11y_hidden(),
            )
            .child(text(folder_name.to_owned()).font(t.small_strong).color(p.text2).grow(1.0).min_w(0.0).truncate());
        let mut folder_el = col().w_full().gap(8.0).child(toggle);
        if open {
            let mut inner = col().w_full().gap(8.0).pl(16.0);
            for control in folder_controls {
                inner = inner.child(build_tweak_control(st, control, hooks, m, p, t));
            }
            folder_el = folder_el.child(inner);
        }
        controls_col = controls_col.child(folder_el);
    }

    // Action buttons row
    let can_shuffle = st
        .controls
        .iter()
        .any(|c| !matches!(c.kind, DesignTweakControlKind::Text { .. } | DesignTweakControlKind::Action));
    let has_tweaks = frame.tweaks.is_some();
    let fid_send = frame.id.clone();
    let fid_default = frame.id.clone();
    let summary = st.build_summary();
    let copied = summary.clone();
    let say_sent = Rc::clone(&edit);
    let say_copied = Rc::clone(&edit);
    let shuffle = Rc::clone(&edit);
    let reset = Rc::clone(&edit);

    let actions_row = row()
        .w_full()
        .flex_wrap()
        .gap(6.0)
        .child(
            Button::<S>::new(TWEAKS_SEND_KEY, "Send to Aiden")
                .variant(Variant::Muted)
                .size(Size::Small)
                .icon(&lucide::MESSAGE_SQUARE_PLUS)
                .on_press(move |s: &mut S, _| {
                    let said = if on_send(s, fid_send.clone(), summary.clone()) {
                        (ToastKind::Success, "Added to your next message.")
                    } else {
                        (ToastKind::Error, "These values couldn't be added. Remove a comment and try again.")
                    };
                    say_sent(s, &mut |st| st.said.push((said.0, said.1.to_owned())));
                })
                .build(p, t),
        )
        .child(
            Button::<S>::new(TWEAKS_MAKE_DEFAULT_KEY, "Make default")
                .variant(Variant::Muted)
                .size(Size::Small)
                .icon(&lucide::STAMP)
                .disabled(!has_tweaks)
                .on_press(move |s: &mut S, _| on_make_default(s, fid_default.clone()))
                .build(p, t),
        )
        .child(
            Button::<S>::new(TWEAKS_SHUFFLE_KEY, "Shuffle")
                .variant(Variant::Muted)
                .size(Size::Small)
                .icon(&lucide::DICES)
                .disabled(!can_shuffle)
                .on_press(move |s: &mut S, _| shuffle(s, &mut DesignTweaksState::shuffle))
                .build(p, t),
        )
        .child(
            Button::<S>::new(TWEAKS_COPY_KEY, "Copy")
                .variant(Variant::Muted)
                .size(Size::Small)
                .icon(&lucide::COPY)
                .on_press(move |_: &mut S, tx: &mut Tx| {
                    let say = Rc::clone(&say_copied);
                    tx.copy_then(copied.clone(), move |s: &mut S, result, _: &mut Tx| {
                        let said = match result {
                            Ok(()) => (ToastKind::Success, "Copied the values."),
                            Err(_) => (ToastKind::Error, "The values couldn't be copied."),
                        };
                        say(s, &mut |st| st.said.push((said.0, said.1.to_owned())));
                    });
                })
                .build(p, t),
        )
        .child(
            Button::<S>::new(TWEAKS_RESET_KEY, "Reset tweaks")
                .variant(Variant::Muted)
                .size(Size::Small)
                .icon(&lucide::ROTATE_CCW)
                .disabled(!has_tweaks)
                .on_press(move |s: &mut S, _| reset(s, &mut DesignTweaksState::reset_tweaks))
                .build(p, t),
        );

    let status = text(st.announcement.clone())
        .key(TWEAKS_STATUS_KEY)
        .role("status")
        .live_region(LiveRegion::Polite)
        .size(0.0, 0.0)
        .font(t.small)
        .color(p.text2);

    col()
        .key("design-tweaks-editor")
        .w_full()
        .gap(12.0)
        .child(versions_block)
        .child(controls_col)
        .child(actions_row)
        .child(text("Tweaks change only this frame until you choose Make default.").font(t.small).color(p.text2).wrap())
        .child(status)
}

#[allow(clippy::too_many_arguments, reason = "version chip builder")]
fn build_version_chip<S: 'static>(
    st: &DesignTweaksState,
    version_id: &str,
    name: &str,
    active: bool,
    removable: bool,
    edit: &TweakEdit<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let vid_show = version_id.to_owned();
    let vid_del = version_id.to_owned();
    let pictures = st.pictures.borrow();
    let picture = pictures.picture(&st.frame.id, version_id, Some(st.file_version));
    let show = Rc::clone(edit);

    let mut show_btn = row()
        .key(version_chip_key(version_id))
        .role("button")
        .label(name.to_owned())
        .checked(active)
        .focusable(true)
        .h(28.0)
        .items_center()
        .gap(6.0)
        .pl(4.0)
        .pr(8.0)
        .radius(RADII.button)
        .focus_default(p)
        .on_press(move |s: &mut S| show(s, &mut |st| st.show_version(&vid_show)));

    if let Some(picture) = picture {
        show_btn = show_btn
            .child(sized_snapshot_image_el(version_picture_key(version_id), picture, 32.0, 20.0, p).clip_rounded(4.0));
    }
    show_btn = show_btn.child(text(name.to_owned()).font(t.small).color(p.text));

    let mut chip = row()
        .items_center()
        .radius(RADII.button)
        .fill(if active { p.list_selection } else { p.control.alpha(p.control.a * 0.5) })
        .hover_fill(if active { p.list_selection } else { p.control })
        .child(show_btn);

    if removable {
        let remove = Rc::clone(edit);
        let del_btn = Button::<S>::new(version_delete_key(version_id), format!("Delete {name}"))
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::X)
            .icon_only()
            .on_press(move |s: &mut S, _| remove(s, &mut |st| st.delete_version(&vid_del)))
            .build(p, t);
        chip = chip.child(del_btn);
    }
    chip
}

fn build_tweak_control<S: 'static>(
    st: &DesignTweaksState,
    control: &DesignTweakControl,
    hooks: &DesignTweaksClosures<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let edit = hooks.edit();
    let on_action = &hooks.on_action;
    let value = read_design_tweak(control, st.frame.tweaks.as_ref());

    match &control.kind {
        DesignTweakControlKind::Switch { .. } => {
            let checked = matches!(value, DesignTweakValue::Bool(true));
            let cid = control.id.clone();
            let edit = Rc::clone(&edit);
            row()
                .w_full()
                .min_h(28.0)
                .items_center()
                .gap(8.0)
                .child(text(control.label.clone()).font(t.small).color(p.text).grow(1.0).min_w(0.0).truncate())
                .child(switch::<S>(
                    &switch_control_key(&control.id),
                    &control.label,
                    checked,
                    move |s: &mut S| {
                        edit(s, &mut |st| st.set_control_value(&cid, &DesignTweakValue::Bool(!checked)));
                    },
                    p,
                ))
        }
        DesignTweakControlKind::Choice { options, .. } => {
            let current = match value {
                DesignTweakValue::String(s) => s,
                _ => String::new(),
            };
            let cid = control.id.clone();
            if options.len() > 3 || options.iter().any(|option| option.encode_utf16().count() > 10) {
                return choice_menu(st, control, options, &current, hooks, m, p, t);
            }
            let choices: Vec<Choice> = options.iter().map(|o| Choice { value: o.clone(), label: o.clone() }).collect();
            col().w_full().gap(4.0).child(text(control.label.clone()).font(t.small).color(p.text)).child(
                segmented::<S>(
                    &format!("design-tweak-choice-{}", control.id),
                    &control.label,
                    &choices,
                    &current,
                    move |s: &mut S, val: &str| {
                        edit(s, &mut |st| st.set_control_value(&cid, &DesignTweakValue::String(val.to_owned())));
                    },
                    p,
                    t,
                ),
            )
        }
        DesignTweakControlKind::Number { unit, min, max, step, .. } => {
            let mut entry_row = row().items_center().gap(4.0).child(el().w(64.0).child(tweak_entry(
                st,
                hooks,
                &number_entry_key(&control.id),
                &format!("{} value", control.label),
                &control.id,
                DesignTweaksState::commit_number_entry,
                p,
                t,
            )));
            if !unit.is_empty() {
                entry_row = entry_row.child(text(unit.clone()).font(t.small).color(p.text2));
            }
            let current = match value {
                DesignTweakValue::Number(n) => n,
                _ => *min,
            };
            let shown = st.slider_drafts.get(&control.id).copied().unwrap_or(current);
            col()
                .w_full()
                .gap(4.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(text(control.label.clone()).font(t.small).color(p.text).grow(1.0).min_w(0.0).truncate())
                        .child(entry_row),
                )
                .child(number_slider(control, shown, (*min, *max, *step), &edit, p))
        }
        DesignTweakControlKind::Color { .. } => {
            let current = match value {
                DesignTweakValue::String(s) => s,
                _ => "#000000".to_owned(),
            };
            let color = rune_core::color::hex(&current).unwrap_or(p.control);
            row()
                .w_full()
                .min_h(28.0)
                .items_center()
                .gap(8.0)
                .child(text(control.label.clone()).font(t.small).color(p.text).grow(1.0).min_w(0.0).truncate())
                .child(el().w(104.0).child(tweak_entry(
                    st,
                    hooks,
                    &color_control_key(&control.id),
                    &control.label,
                    &control.id,
                    DesignTweaksState::commit_color_entry,
                    p,
                    t,
                )))
                .child(
                    el().key(format!("design-tweak-color-{}", control.id))
                        .size(36.0, 28.0)
                        .radius(RADII.button)
                        .fill(color)
                        .a11y_hidden(),
                )
        }
        DesignTweakControlKind::Text { .. } => {
            col().w_full().gap(4.0).child(text(control.label.clone()).font(t.small).color(p.text).truncate()).child(
                tweak_entry(
                    st,
                    hooks,
                    &text_control_key(&control.id),
                    &control.label,
                    &control.id,
                    DesignTweaksState::commit_text_entry,
                    p,
                    t,
                )
                .w_full(),
            )
        }
        DesignTweakControlKind::Pad { x, y } => {
            let fallback_pt = match value {
                DesignTweakValue::Point(pt) => pt,
                _ => DesignTweakPoint { x: x.default, y: y.default },
            };
            let pt = st.pad_drafts.get(&control.id).copied().unwrap_or(fallback_pt);
            let value_text = describe_design_tweak(control, &DesignTweakValue::Point(pt));
            let cid_pad = control.id.clone();
            let press = Rc::clone(&edit);
            let fraction = |axis: &DesignTweakAxis, n: f64| {
                if axis.max > axis.min { ((n - axis.min) / (axis.max - axis.min)).clamp(0.0, 1.0) as f32 } else { 0.0 }
            };
            let (fx, fy) = (fraction(x, pt.x), fraction(y, pt.y));
            let pad_handle = el()
                .key(pad_slider_key(&control.id))
                .role("slider")
                .label(control.label.clone())
                .help(value_text)
                .focusable(true)
                .size(16.0, 16.0)
                .circle()
                .fill(p.fill_accent.rest)
                .focus_default(p)
                .range_value(pt.x, x.min, x.max)
                .on_key(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
                    if !matches!(ev.key, Key::Left | Key::Right | Key::Up | Key::Down) {
                        return false;
                    }
                    press(s, &mut |st| {
                        st.step_pad_key(&cid_pad, &ev.key, ev.mods.shift);
                    });
                    true
                });

            let drag_id = control.id.clone();
            let dragged = Rc::clone(&edit);
            let line = || el().fill(p.separator).a11y_hidden();
            let pad_surface = el()
                .key(format!("design-tweak-pad-surface-{}", control.id))
                .w_full()
                .h(112.0)
                .radius(RADII.card)
                .fill(p.well)
                .on_drag(move |s: &mut S, drag: &mut Drag, tx: &mut Tx| {
                    let at = (thumb_fraction(drag.x, drag.w), thumb_fraction(drag.y, drag.h));
                    dragged(s, &mut |st| st.drag_pad(&drag_id, at, drag));
                    if drag.phase == Phase::Down {
                        tx.focus(pad_slider_key(&drag_id), false);
                    }
                })
                .child(line().pin(Some(0.0), Some(55.5), Some(0.0), None).h(1.0))
                .child(
                    row()
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .justify_center()
                        .inert()
                        .child(line().w(1.0).h_full()),
                )
                .child(
                    col()
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .child(el().grow(fy))
                        .child(
                            row()
                                .w_full()
                                .h(16.0)
                                .child(el().grow(fx))
                                .child(with_shadows(pad_handle, p.elevation.control))
                                .child(el().grow(1.0 - fx)),
                        )
                        .child(el().grow(1.0 - fy)),
                );

            let x_row = build_pad_axis_row(st, &control.id, &control.label, x, true, hooks, p, t);
            let y_row = build_pad_axis_row(st, &control.id, &control.label, y, false, hooks, p, t);

            col()
                .w_full()
                .gap(6.0)
                .child(text(control.label.clone()).font(t.small).color(p.text))
                .child(pad_surface)
                .child(x_row)
                .child(y_row)
        }
        DesignTweakControlKind::Action => {
            let fid = st.frame.id.clone();
            let cid = control.id.clone();
            let act_cb = Rc::clone(on_action);
            Button::<S>::new(action_control_key(&control.id), control.label.clone())
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(move |s: &mut S, _| {
                    if !act_cb(s, fid.clone(), cid.clone()) {
                        edit(s, &mut |st| {
                            st.said.push((ToastKind::Normal, "Select the page so it runs, then try again.".to_owned()));
                        });
                    }
                })
                .build(p, t)
        }
    }
}

/// A field whose value is taken on Enter or when it is left, and comes back on Escape.
#[allow(clippy::too_many_arguments, reason = "one field's names and what it commits")]
fn tweak_entry<S: 'static>(
    st: &DesignTweaksState,
    hooks: &DesignTweaksClosures<S>,
    key: &str,
    label: &str,
    control_id: &str,
    commit: fn(&mut DesignTweaksState, &str),
    p: &Pal,
    t: &Type,
) -> El {
    let draft = st.drafts.get(key).cloned().unwrap_or_default();
    let focused = st.focused.get(key).copied().unwrap_or(false);
    let (edit_key, focus_key) = (key.to_owned(), key.to_owned());
    let (blur_id, key_id) = (control_id.to_owned(), control_id.to_owned());
    let state_mut = Rc::clone(&hooks.state_mut);
    let (left, pressed) = (hooks.edit(), hooks.edit());
    styled_input_with_key::<S>(
        key,
        label,
        None,
        &draft,
        "",
        focused,
        false,
        move |s: &mut S| state_mut(s).drafts.entry(edit_key.clone()).or_default(),
        move |s: &mut S, on: bool, _: &mut Tx| {
            left(s, &mut |st| {
                st.focused.insert(focus_key.clone(), on);
                if !on {
                    commit(st, &blur_id);
                }
            });
        },
        move |s: &mut S, ev: &KeyEvent, _: &mut Tx| {
            match ev.key {
                Key::Enter => pressed(s, &mut |st| commit(st, &key_id)),
                Key::Escape => pressed(s, &mut |st| st.put_back_entry(&key_id)),
                _ => return false,
            }
            true
        },
        p,
        t,
    )
}

/// A number's slider: dragged, or moved by its keys a step at a time.
fn number_slider<S: 'static>(
    control: &DesignTweakControl,
    value: f64,
    (min, max, step): (f64, f64, f64),
    edit: &TweakEdit<S>,
    p: &Pal,
) -> El {
    let key = number_slider_key(&control.id);
    let ratio = if max > min { ((value - min) / (max - min)).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let (press, nudge, dragged) = (Rc::clone(edit), Rc::clone(edit), Rc::clone(edit));
    let (key_id, step_id, drag_id) = (control.id.clone(), control.id.clone(), control.id.clone());
    let thumb = with_shadows(
        el().key(key.clone())
            .role("slider")
            .label(control.label.clone())
            .range_value(value, min, max)
            .range_step(step)
            .focusable(true)
            .size(16.0, 16.0)
            .circle()
            .fill(p.popover)
            .focus_default(p),
        p.elevation.control,
    )
    .on_key(move |s: &mut S, ev: &KeyEvent, _: &mut Tx| {
        let mut taken = false;
        press(s, &mut |st| taken = st.step_number_key(&key_id, &ev.key));
        taken
    })
    .on_step(move |s: &mut S, by: i32, _: &mut Tx| {
        let key = if by < 0 { Key::Left } else { Key::Right };
        nudge(s, &mut |st| {
            st.step_number_key(&step_id, &key);
        });
    });
    let track = el()
        .w_full()
        .h(4.0)
        .circle()
        .fill(p.control)
        .clip_rounded(RADII.pill)
        .child(el().w_frac(ratio).h(4.0).circle().fill(p.accent));
    row()
        .key(format!("{key}-root"))
        .w_full()
        .h(20.0)
        .items_center()
        .on_drag(move |s: &mut S, drag: &mut Drag, tx: &mut Tx| {
            let at = thumb_fraction(drag.x, drag.w);
            dragged(s, &mut |st| st.drag_slider(&drag_id, at, drag));
            if drag.phase == Phase::Down {
                tx.focus(number_slider_key(&drag_id), false);
            }
        })
        .child(track)
        .child(
            row()
                .absolute(0.0, 2.0)
                .w_full()
                .h(16.0)
                .child(el().grow(ratio))
                .child(thumb)
                .child(el().grow(1.0 - ratio)),
        )
}

/// A choice whose options don't fit side by side, as a menu named by its label and value.
#[allow(clippy::too_many_arguments, reason = "one control's parts")]
fn choice_menu<S: 'static>(
    st: &DesignTweaksState,
    control: &DesignTweakControl,
    options: &[String],
    current: &str,
    hooks: &DesignTweaksClosures<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let key = format!("design-tweak-choice-{}", control.id);
    let entries = options
        .iter()
        .map(|option| MenuEntry::Radio { item: MenuItem::new(option, option), checked: option == current })
        .collect();
    let (open, menus) = (Rc::clone(&hooks.state_mut), Rc::clone(&hooks.state_mut));
    let open_key = key.clone();
    let button = Button::<S>::new(key.clone(), current)
        .aria_label(format!("{} {current}", control.label))
        .variant(Variant::Muted)
        .size(Size::Small)
        .trailing_icon(&lucide::CHEVRON_DOWN)
        .on_press(move |s: &mut S, _| open(s).menus.toggle(&open_key))
        .build(p, t);
    let edit = hooks.edit();
    let id = control.id.clone();
    let choose: MenuChoose<S> = Rc::new(move |s: &mut S, picked: &str, _: &mut Tx| {
        edit(s, &mut |st| st.set_control_value(&id, &DesignTweakValue::String(picked.to_owned())));
    });
    let access: MenuAccess<S> = Rc::new(move |s: &mut S| &mut menus(s).menus);
    row()
        .w_full()
        .min_h(28.0)
        .items_center()
        .gap(8.0)
        .child(text(control.label.clone()).font(t.small).color(p.text).grow(1.0).min_w(0.0).truncate())
        .child(menu_button(&key, button, &control.label, entries, &st.menus, access, choose, m, p, t))
}

#[allow(clippy::too_many_arguments, reason = "pad axis row builder")]
fn build_pad_axis_row<S: 'static>(
    st: &DesignTweaksState,
    control_id: &str,
    control_label: &str,
    axis: &DesignTweakAxis,
    axis_x: bool,
    hooks: &DesignTweaksClosures<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let commit: fn(&mut DesignTweaksState, &str) =
        if axis_x { |st, id| st.commit_pad_axis_entry(id, true) } else { |st, id| st.commit_pad_axis_entry(id, false) };
    let mut entry = row().items_center().gap(4.0).child(el().w(64.0).child(tweak_entry(
        st,
        hooks,
        &pad_axis_entry_key(control_id, if axis_x { "x" } else { "y" }),
        &format!("{control_label} {} value", axis.label),
        control_id,
        commit,
        p,
        t,
    )));
    if !axis.unit.is_empty() {
        entry = entry.child(text(axis.unit.clone()).font(t.small).color(p.text2));
    }

    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(text(axis.label.clone()).font(t.small).color(p.text2).grow(1.0).min_w(0.0).truncate())
        .child(entry)
}

/// Build the Rune `El` for `DesignTweaksFloat`. Returns an empty element when the page declares
/// no tweak controls.
pub fn design_tweaks_float_view<S: 'static>(
    host: &S,
    hooks: DesignTweaksHooks<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let st = (hooks.state)(host);
    if st.controls.is_empty() {
        return el();
    }
    let (state_mut, on_change) = (hooks.state_mut, hooks.on_change);
    let open = st.float_open;
    let fold_label = format!("Tweaks {}", st.frame.title);

    let fold_btn = row()
        .key(TWEAKS_FLOAT_FOLD_KEY)
        .role("button")
        .label(fold_label)
        .expanded(open)
        .focusable(true)
        .w_full()
        .h(36.0)
        .items_center()
        .gap(6.0)
        .px(12.0)
        .hover_fill(p.list_hover)
        .focus_default(p)
        .on_press(move |s: &mut S| {
            state_mut(s).toggle_float();
            on_change(s);
        })
        .child(
            icon(&lucide::CHEVRON_RIGHT, 14.0)
                .rotate(if open { std::f32::consts::FRAC_PI_2 } else { 0.0 })
                .color(p.text2)
                .a11y_hidden(),
        )
        .child(text("Tweaks").font(t.small_strong).color(p.text).grow(1.0).min_w(0.0))
        .child(text(st.frame.title.clone()).font(t.small).color(p.text2).max_w(128.0).truncate());

    let mut panel = col()
        .key(TWEAKS_FLOAT_KEY)
        .role("region")
        .label("Tweaks")
        .w(304.0)
        .radius(RADII.menu)
        .fill(p.popover)
        .child(fold_btn);

    if open {
        let inner = col()
            .w_full()
            .gap(12.0)
            .px(12.0)
            .pb(12.0)
            .pt(4.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(design_tweak_dark_view(host, hooks.state, hooks.state_mut, hooks.on_change, p, t))
            .child(design_tweaks_editor_view(host, hooks, m, p, t));
        panel = panel.child(inner);
    }

    panel
}
