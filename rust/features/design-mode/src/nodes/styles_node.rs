//! The Styles frame on the design canvas (`renderer/design/nodes/styles-node.tsx`).

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use aiden_design_core::design_md_status::design_md_status_words;
use aiden_design_core::design_tokens::AppCssVar;
use aiden_design_core::element_chips::{DesignChip, DesignDraftChip, DesignTokenChip, design_chip_label};
use aiden_design_core::schema::{DesignFrame, DesignFrameKind};
use aiden_design_core::styles_frame::{
    CssVarSnapshot, StylesColor, StylesComponentRef, StylesComponentRefStatus, StylesFindingSeverity, StylesFontFamily,
    StylesLengthRow, StylesModel, StylesProseBlock, StylesProseBlockType, StylesTypeLevel, css_var_snapshot,
    is_generic_font_family, styles_model,
};
use aiden_icons::lucide;
use aiden_json::Value;
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::space;
use aiden_ui::{Pal, ShapeExt as _, Type};
use rune::{El, Family, Key, KeyEvent, ScrollSpec, TextStyle, Tx, col, el, row, text};

use crate::nodes::shared::{
    AddChipOutcome, CHIP_STORE_FULL_MESSAGE, ElementChipStore, FontAvailabilityProbe, FontMeasurer, FrameEvent,
    NodeTitleRow, UnavailableFontMeasurer, canvas_node_chrome, frame_skeleton, live_announcement, next_announcement,
    with_shadows,
};

const SAMPLE: &str = "The quick brown fox jumps over the lazy dog";
const ALREADY: &str = "Already in your message";
const REOPEN: &str = "Changes to DESIGN.md show when you reopen this canvas.";
const CANT_SHOW: &str = "This DESIGN.md can't be shown right now.";
const NOT_INSTALLED: &str = "Not installed here";
const REFUSED_FAMILY: &str = "Can't show this font family";

/// S316: after a page load, a read that finds no variables is tried again at these delays (ms).
pub const LIVE_VARS_FOLLOW_UP_MS: [i64; 2] = [1000, 3000];

/// Focus key of the composer region input (for Draft DESIGN.md focus handoff).
pub const STYLES_COMPOSER_TARGET_KEY: &str = "styles-composer-input";

/// Reference to the first live app frame for an app root (`firstLiveAppFrame`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveAppFrameRef {
    pub frame_id: String,
    pub title: String,
}

/// The first live app frame of `app_root` on `page_id`, in reading order (top, then left).
pub fn first_live_app_frame(
    frames: &[DesignFrame],
    page_id: &str,
    live: &HashSet<String>,
    app_root: &str,
) -> Option<LiveAppFrameRef> {
    let mut best: Option<&DesignFrame> = None;
    for frame in frames {
        if frame.kind != DesignFrameKind::App
            || frame.page_id != page_id
            || frame.app_root.as_deref() != Some(app_root)
            || frame.hidden == Some(true)
            || !live.contains(&frame.id)
        {
            continue;
        }
        let better = match best {
            None => true,
            Some(b) => frame.y < b.y || (frame.y == b.y && frame.x < b.x),
        };
        if better {
            best = Some(frame);
        }
    }
    best.map(|f| LiveAppFrameRef { frame_id: f.id.clone(), title: f.title.clone() })
}

/// Result of reading `DESIGN.md` through main (`DesignSystemRead`).
#[derive(Clone, Debug, PartialEq)]
pub enum DesignSystemRead {
    Loading,
    Ready(Value),
    Failed,
}

/// Raw root CSS variables read from a live app frame.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveCssVars {
    pub vars: Vec<AppCssVar>,
    pub root_font_size: f64,
}

/// Live variable fetch status for a missing `DESIGN.md`.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveVarsState {
    None,
    Loading,
    Failed,
    Snapshot(CssVarSnapshot),
}

/// Computed CSS-equivalent style for a typography level sample.
#[derive(Clone, Debug, PartialEq)]
pub struct TypeSampleStyle {
    pub token: String,
    pub font_family: Option<String>,
    pub font_size_px: Option<f64>,
    pub line_height_px: Option<f64>,
    pub letter_spacing_px: Option<f64>,
    pub font_weight: Option<String>,
    pub note: Option<String>,
}

/// Metadata for a rendered `StylesFrame` section item (for roving tab-index & keyboard inspection).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StylesItemMeta {
    pub section: String,
    pub item_key: String,
    pub element_key: String,
    pub aria_label: String,
    pub tab_index: i32,
    pub aria_disabled: bool,
}

/// Pending `readVars` request issued by `StylesFrameState`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveVarsRequest {
    pub generation: u64,
    pub frame_id: String,
}

/// Pending `activate` call for a `DESIGN.md` component ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentCardActivation {
    pub ref_key: String,
    pub file: String,
    pub export_name: Option<String>,
}

/// Host port injected into [`StylesFrameState`] for IPC, toasts, and canvas callbacks.
pub trait StylesNodePort {
    fn on_enter(&self, _frame_id: &str) {}
    fn on_leave(&self, _frame_id: &str) {}
    fn on_remove(&self, _frame_id: &str) {}
    fn on_refresh_read(&self) {}
    fn on_design_system_request(&self, _chat_id: &str, _app_root: &str) {}
    fn on_live_vars_request(&self, _req: LiveVarsRequest) {}
    fn on_activate_component_ref(&self, _activation: ComponentCardActivation) {}
    fn on_toast(&self, _message: &str) {}
    fn on_point_used(&self, _point: &str) {}
    fn on_leaked_key(&self, _key: &str) {}
}

/// Default no-op host port for headless/standalone construction.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopStylesNodePort;

impl StylesNodePort for NoopStylesNodePort {}

/// Wrapper adapting `Box<dyn FontMeasurer>` to [`FontMeasurer`].
struct BoxedFontMeasurer(Box<dyn FontMeasurer>);

impl FontMeasurer for BoxedFontMeasurer {
    fn measure(&mut self, font: &str, text: &str) -> Result<f64, String> {
        self.0.measure(font, text)
    }
}

/// State backing `StylesFrame` and `StylesNode` (`renderer/design/nodes/styles-node.tsx`).
pub struct StylesFrameState {
    pub frame: DesignFrame,
    pub chat_id: String,
    pub workspace_id: String,
    pub selected: bool,
    pub entered: bool,
    pub zoomed_out: bool,
    pub design_live: bool,
    pub read: DesignSystemRead,
    pub watch_failed: bool,
    pub live_frame: Option<LiveAppFrameRef>,
    font_probe: RefCell<FontAvailabilityProbe<BoxedFontMeasurer>>,
    pub include_composer_target: bool,
    pub include_node_wrapper: bool,
    pub now_ms: i64,

    // Component card links lookup (6b)
    pub existing_component_cards: HashMap<String, Vec<String>>,
    pub busy_refs: HashSet<String>,

    // Live CSS variables state machine
    live_vars_frame_id: Option<String>,
    live_vars_state: LiveVarsState,
    live_vars_generation: u64,
    live_vars_follow_ups: usize,
    live_vars_retry_due_ms: Option<i64>,

    // Roving tab stops per section title ("Colors", "Typography", "Rounded", "Spacing", "Components")
    section_stops: HashMap<String, String>,
    was_entered: bool,

    // UI overlays & live region
    pub more_menu_open: bool,
    pub said: String,
    chip_counter: u64,

    // Shared per-canvas chip store & injected host port
    pub chips: ElementChipStore,
    port: Rc<dyn StylesNodePort>,
}

impl StylesFrameState {
    /// Creates a new `StylesFrameState` with a fresh chip store and no-op host port.
    pub fn new(frame: DesignFrame, read: DesignSystemRead) -> Self {
        Self::with_chips_and_port(frame, read, ElementChipStore::new(), Rc::new(NoopStylesNodePort))
    }

    /// Creates a new `StylesFrameState` sharing a canvas-wide [`ElementChipStore`] and injected [`StylesNodePort`].
    pub fn with_chips_and_port(
        frame: DesignFrame,
        read: DesignSystemRead,
        chips: ElementChipStore,
        port: Rc<dyn StylesNodePort>,
    ) -> Self {
        let mut s = Self {
            frame,
            chat_id: "chat-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            selected: false,
            entered: false,
            zoomed_out: false,
            design_live: true,
            read,
            watch_failed: false,
            live_frame: None,
            font_probe: RefCell::new(FontAvailabilityProbe::new(BoxedFontMeasurer(Box::new(UnavailableFontMeasurer)))),
            include_composer_target: false,
            include_node_wrapper: false,
            now_ms: 0,
            existing_component_cards: HashMap::new(),
            busy_refs: HashSet::new(),
            live_vars_frame_id: None,
            live_vars_state: LiveVarsState::None,
            live_vars_generation: 0,
            live_vars_follow_ups: 0,
            live_vars_retry_due_ms: None,
            section_stops: HashMap::new(),
            was_entered: false,
            more_menu_open: false,
            said: String::new(),
            chip_counter: 1,
            chips,
            port,
        };
        s.sync_live_vars_target();
        s
    }

    /// Creates a `StylesNode`-level state that requests `designCanvas:designSystem` iff `design_live`.
    pub fn new_node(
        frame: DesignFrame,
        design_live: bool,
        watch_failed: bool,
        chips: ElementChipStore,
        port: Rc<dyn StylesNodePort>,
    ) -> Self {
        let mut s = Self::with_chips_and_port(frame, DesignSystemRead::Loading, chips, port);
        s.design_live = design_live;
        s.watch_failed = watch_failed;
        if design_live {
            let root = s.app_root().to_owned();
            s.port.on_design_system_request(&s.chat_id, &root);
        }
        s
    }

    /// Replaces the injected host port.
    pub fn set_port(&mut self, port: Rc<dyn StylesNodePort>) {
        self.port = port;
    }

    /// Installs a real host [`FontMeasurer`] into the cached [`FontAvailabilityProbe`].
    pub fn set_font_measurer<M: FontMeasurer + 'static>(&mut self, measurer: M) {
        self.font_probe = RefCell::new(FontAvailabilityProbe::new(BoxedFontMeasurer(Box::new(measurer))));
    }

    fn font_available(&self, family: &str) -> bool {
        self.font_probe.borrow_mut().font_available(family)
    }

    /// App root (defaulting to `"."`).
    pub fn app_root(&self) -> &str {
        self.frame.app_root.as_deref().unwrap_or(".")
    }

    /// Frame display label (`title` or `appRoot`).
    pub fn label(&self) -> &str {
        if self.frame.title.is_empty() { self.app_root() } else { &self.frame.title }
    }

    /// Key of the enclosing node wrapper (`.react-flow__node`).
    pub fn node_wrapper_key(&self) -> String {
        // On the canvas the shell draws the node; its own wrapper is for a node mounted alone.
        if self.include_node_wrapper {
            format!("styles-node-wrapper-{}", self.frame.id)
        } else {
            format!("frame-node-{}", self.frame.id)
        }
    }

    /// Key of the Styles region (`role="region"`, `label="Styles for <label>"`).
    pub fn region_key(&self) -> String {
        format!("styles-region-{}", self.frame.id)
    }

    /// Key of the `Draft DESIGN.md` button.
    pub fn draft_button_key(&self) -> String {
        format!("styles-draft-{}", self.frame.id)
    }

    /// Key of the polite live-region status element.
    pub fn status_key(&self) -> String {
        format!("styles-frame-{}-status", self.frame.id)
    }

    /// Current `DESIGN.md` reply if `read` is `Ready`.
    pub fn reply(&self) -> Option<&Value> {
        match &self.read {
            DesignSystemRead::Ready(v) => Some(v),
            _ => None,
        }
    }

    /// Status string on the reply (`"ok"`, `"missing"`, `"too-large"`, ...).
    pub fn reply_status(&self) -> Option<&str> {
        self.reply()?.as_object()?.get("status")?.as_str()
    }

    /// Parsed `StylesModel` from the current reply.
    pub fn model(&self) -> Option<StylesModel> {
        self.reply().map(styles_model)
    }

    /// True when the reply status is `"missing"`.
    pub fn is_missing(&self) -> bool {
        self.reply_status() == Some("missing")
    }

    /// Header status text (path + lint counts, or live CSS variables source title).
    pub fn header_status_text(&self) -> Option<String> {
        let reply = self.reply()?;
        let status = self.reply_status();
        if status == Some("missing") {
            return self.live_frame.as_ref().map(|lf| format!("From the running app's CSS variables ({})", lf.title));
        }
        let obj = reply.as_object()?;
        let path = obj.get("path").and_then(Value::as_str).map(str::to_owned);
        let counts = if status == Some("ok") { count_words_from_value(obj.get("summary")) } else { None };
        let parts: Vec<String> = [path, counts].into_iter().flatten().collect();
        if parts.is_empty() { None } else { Some(parts.join(" · ")) }
    }

    /// Computed typography sample styles for all levels in the current model.
    pub fn type_sample_styles(&self) -> Vec<TypeSampleStyle> {
        let Some(model) = self.model() else { return Vec::new() };
        model
            .type_levels
            .iter()
            .map(|level| {
                let (font_family, note) = match &level.family {
                    StylesFontFamily::Refused => (None, Some(REFUSED_FAMILY.to_owned())),
                    StylesFontFamily::Ok { css, first } => {
                        let installed = self.font_available(first);
                        (Some(css.clone()), if installed { None } else { Some(NOT_INSTALLED.to_owned()) })
                    }
                    StylesFontFamily::None => (None, None),
                };
                TypeSampleStyle {
                    token: level.token.clone(),
                    font_family,
                    font_size_px: level.px.size,
                    line_height_px: level.px.line_height,
                    letter_spacing_px: level.px.letter_spacing,
                    font_weight: level.weight.clone(),
                    note,
                }
            })
            .collect()
    }

    /// Current live CSS variables state.
    pub fn live_vars(&self) -> &LiveVarsState {
        &self.live_vars_state
    }

    /// Whether the body is scrollable / pointer-active (only when `entered`).
    pub fn body_takes_pointer(&self) -> bool {
        self.entered
    }

    /// Whether the body has `overflow-y: auto` and `nowheel` (only when `entered`).
    pub fn body_scrolls(&self) -> bool {
        self.entered
    }

    /// Earliest pending timer delay in ms (1 s / 3 s live-variable follow-ups).
    #[must_use]
    pub fn next_timer_delay_ms(&self) -> Option<u64> {
        let due = self.live_vars_retry_due_ms?;
        Some(u64::try_from((due - self.now_ms).max(1)).unwrap_or(1))
    }

    /// Schedules Rune's timer wake via [`Tx::wake_after`] when a follow-up read is pending.
    pub fn schedule_timers(&self, tx: &mut Tx) {
        if let Some(delay_ms) = self.next_timer_delay_ms() {
            tx.wake_after(Duration::from_millis(delay_ms));
        }
    }

    /// Sets `live_frame` and synchronizes live CSS variable reads (forgetting stopped run's values immediately).
    pub fn set_live_frame(&mut self, live_frame: Option<LiveAppFrameRef>) {
        self.live_frame = live_frame;
        self.sync_live_vars_target();
    }

    /// Updates `read` and synchronizes live CSS variable reads.
    pub fn set_read(&mut self, read: DesignSystemRead) {
        self.read = read;
        self.sync_live_vars_target();
    }

    /// Synchronizes `useLiveVars` state whenever `missing` or `live_frame` changes.
    pub fn sync_live_vars_target(&mut self) {
        let target_id = if self.is_missing() { self.live_frame.as_ref().map(|f| f.frame_id.clone()) } else { None };
        if target_id != self.live_vars_frame_id {
            self.live_vars_frame_id = target_id.clone();
            self.live_vars_retry_due_ms = None;
            self.live_vars_follow_ups = 0;
            match target_id {
                None => {
                    self.live_vars_generation += 1;
                    self.live_vars_state = LiveVarsState::None;
                }
                Some(fid) => {
                    self.live_vars_state = LiveVarsState::Loading;
                    self.trigger_live_vars_read(&fid, true);
                }
            }
        }
    }

    fn trigger_live_vars_read(&mut self, frame_id: &str, from_event: bool) {
        self.live_vars_retry_due_ms = None;
        if from_event {
            self.live_vars_follow_ups = 0;
        }
        self.live_vars_generation += 1;
        let generation = self.live_vars_generation;
        self.port.on_live_vars_request(LiveVarsRequest { generation, frame_id: frame_id.to_owned() });
    }

    /// Resolves a pending `readVars` request by `generation`.
    pub fn resolve_live_vars(&mut self, generation: u64, vars: Option<LiveCssVars>) {
        if generation != self.live_vars_generation || self.live_vars_frame_id.is_none() {
            return;
        }
        let is_empty = vars.as_ref().is_none_or(|v| v.vars.is_empty());
        self.live_vars_state = match vars {
            None => LiveVarsState::Failed,
            Some(v) => LiveVarsState::Snapshot(css_var_snapshot(&v.vars, v.root_font_size)),
        };
        if is_empty && let Some(&delay) = LIVE_VARS_FOLLOW_UP_MS.get(self.live_vars_follow_ups) {
            self.live_vars_follow_ups += 1;
            self.live_vars_retry_due_ms = Some(self.now_ms + delay);
        }
    }

    /// Resolves a pending `readVars` request and arms `tx.wake_after` if a 1 s / 3 s follow-up was scheduled.
    pub fn resolve_live_vars_tx(&mut self, generation: u64, vars: Option<LiveCssVars>, tx: &mut Tx) {
        self.resolve_live_vars(generation, vars);
        self.schedule_timers(tx);
    }

    /// Delivers a `FrameEvent` for `frame_id`; re-reads CSS vars on `Ready`, `Hmr`, or `Scheme`.
    pub fn on_frame_event(&mut self, frame_id: &str, event: &FrameEvent) {
        if self.live_vars_frame_id.as_deref() != Some(frame_id) {
            return;
        }
        if matches!(event, FrameEvent::Ready { .. } | FrameEvent::Hmr | FrameEvent::Scheme { .. }) {
            self.trigger_live_vars_read(frame_id, true);
        }
    }

    /// Advances timers by `delta_ms` (S316 lazy stylesheet follow-up reads at 1 s and 3 s).
    pub fn advance_ms(&mut self, delta_ms: i64) {
        self.now_ms += delta_ms;
        if let Some(due) = self.live_vars_retry_due_ms
            && self.now_ms >= due
            && let Some(fid) = self.live_vars_frame_id.clone()
        {
            self.live_vars_retry_due_ms = None;
            self.trigger_live_vars_read(&fid, false);
        }
    }

    /// Polls due follow-up timers at `now_ms` and re-arms `tx.wake_after` if needed.
    pub fn poll(&mut self, now_ms: i64, tx: &mut Tx) {
        let delta = (now_ms - self.now_ms).max(0);
        if delta > 0 {
            self.advance_ms(delta);
        }
        self.schedule_timers(tx);
    }

    /// Sets `entered` state; on `false -> true`, triggers `onRefreshRead` and focuses the first item.
    pub fn set_entered(&mut self, entered: bool, tx: &mut Tx) {
        let before = self.was_entered;
        self.entered = entered;
        self.was_entered = entered;
        if entered && !before {
            self.port.on_refresh_read();
            let focus_key = self.first_entry_focus_key();
            tx.focus(focus_key, false);
        }
    }

    /// First focusable stop key when entering the Styles frame (first section item, or Draft button, or region).
    pub fn first_entry_focus_key(&self) -> String {
        if let Some(first) = self.all_section_items().into_iter().find(|it| it.tab_index == 0) {
            return first.element_key;
        }
        if self.is_missing() && self.draft_target().is_some() {
            return self.draft_button_key();
        }
        self.region_key()
    }

    /// Main's `target` path on a `missing` reply, if present and non-empty.
    pub fn draft_target(&self) -> Option<String> {
        let reply = self.reply()?;
        let target = reply.as_object()?.get("target")?.as_str()?;
        if target.is_empty() { None } else { Some(target.to_owned()) }
    }

    /// Double-click gesture on the frame (enters when not already entered).
    pub fn double_click(&mut self) {
        if !self.entered {
            self.port.on_enter(&self.frame.id);
        }
    }

    /// Announces text politely (appending NBSP on repeat so live regions fire again).
    pub fn announce(&mut self, msg: &str) {
        self.said = next_announcement(&self.said, msg);
    }

    fn next_chip_id(&mut self) -> String {
        let id = self.chip_counter;
        self.chip_counter += 1;
        format!("chip-{id}")
    }

    /// Adds a `DesignChip` with a synchronous ticket into the shared [`ElementChipStore`] and announces the result.
    pub fn add_chip(&mut self, chip: DesignChip) -> AddChipOutcome {
        let ticket = self.chips.ticket(&self.chat_id);
        let label = design_chip_label(&chip);
        let outcome = self.chips.add(&self.chat_id, &self.workspace_id, chip, None, Some(ticket));
        match outcome {
            AddChipOutcome::Stale => {}
            AddChipOutcome::Already => self.announce(ALREADY),
            AddChipOutcome::Full => {
                self.announce(CHIP_STORE_FULL_MESSAGE);
                self.port.on_toast(CHIP_STORE_FULL_MESSAGE);
            }
            AddChipOutcome::Added | AddChipOutcome::Replaced => {
                self.announce(&format!("Added {label} to your message"));
            }
        }
        outcome
    }

    /// Adds a token chip for `(token, value)` (no `pointUsed`), announcing full/already/added.
    pub fn add_token_chip(&mut self, token: &str, value: &str) -> Option<AddChipOutcome> {
        let reply = self.reply()?;
        if self.reply_status() != Some("ok") {
            return None;
        }
        let path = reply.as_object()?.get("path").and_then(Value::as_str)?.to_owned();
        let chip = DesignChip::Token(DesignTokenChip {
            id: self.next_chip_id(),
            app_root: self.app_root().to_owned(),
            token: token.to_owned(),
            value: value.to_owned(),
            design_md_path: path,
        });
        Some(self.add_chip(chip))
    }

    /// Handles clicking `Draft DESIGN.md`: adds draft chip, leaves frame, focuses composer.
    pub fn trigger_draft(&mut self, target: &str, tx: &mut Tx) {
        let chip = DesignChip::Draft(DesignDraftChip {
            id: self.next_chip_id(),
            app_root: self.app_root().to_owned(),
            target: target.to_owned(),
        });
        let outcome = self.add_chip(chip);
        if !matches!(outcome, AddChipOutcome::Added | AddChipOutcome::Already) {
            return;
        }
        self.port.on_leave(&self.frame.id);
        // The app's composer, or the stand-in of a node mounted alone.
        tx.focus(if self.include_composer_target { STYLES_COMPOSER_TARGET_KEY } else { "composer-input" }, false);
    }

    /// Handles clicking a component ref's `Show cards` / `Focus cards` button (6b m4/M2/m5/M6).
    pub fn activate_component_ref(&mut self, ref_item: &StylesComponentRef, tx: &mut Tx) {
        let key = component_ref_key(ref_item);
        if self.busy_refs.contains(&key) {
            self.announce("Already adding those cards.");
            return;
        }
        self.busy_refs.insert(key.clone());
        // Move focus to frame node BEFORE leaving so focus never drops to <body> (M2).
        tx.focus(self.node_wrapper_key(), false);
        self.port.on_leave(&self.frame.id);
        self.port.on_activate_component_ref(ComponentCardActivation {
            ref_key: key,
            file: ref_item.file.clone(),
            export_name: ref_item.export_name.clone(),
        });
    }

    /// Settles an in-flight component ref activation: clears busy flag and triggers refresh read (M6).
    pub fn settle_component_ref_activation(&mut self, ref_key: &str) {
        self.busy_refs.remove(ref_key);
        self.port.on_refresh_read();
    }

    /// Returns the active roving tab stop key for `section` given its ordered item `keys`.
    pub fn section_stop<'a>(&'a self, section: &str, keys: &'a [String]) -> Option<&'a str> {
        if let Some(saved) = self.section_stops.get(section)
            && keys.iter().any(|k| k == saved)
        {
            return Some(saved.as_str());
        }
        keys.first().map(String::as_str)
    }

    /// Updates the roving tab stop for `section` when an item receives focus.
    pub fn set_section_stop(&mut self, section: &str, key: &str) {
        self.section_stops.insert(section.to_owned(), key.to_owned());
    }

    /// Returns metadata for every interactive item across sections (in exact visual/DOM order).
    pub fn all_section_items(&self) -> Vec<StylesItemMeta> {
        let Some(model) = self.model() else { return Vec::new() };
        let status = self.reply_status();
        let mut out = Vec::new();
        if status == Some("ok") && !self.zoomed_out {
            // Colors
            let c_keys = color_keys(&model);
            let c_stop = self.section_stop("Colors", &c_keys).map(str::to_owned);
            for color in all_colors_ordered(&model) {
                let k = color.token.clone();
                out.push(StylesItemMeta {
                    section: "Colors".to_owned(),
                    element_key: styles_item_el_key(&self.frame.id, "Colors", &k),
                    aria_label: color_label(&color),
                    tab_index: if c_stop.as_deref() == Some(k.as_str()) { 0 } else { -1 },
                    aria_disabled: false,
                    item_key: k,
                });
            }
            // Typography
            let t_keys: Vec<String> = model.type_levels.iter().map(|l| l.token.clone()).collect();
            let t_stop = self.section_stop("Typography", &t_keys).map(str::to_owned);
            for level in &model.type_levels {
                let note = self.type_level_note(level);
                let label = match note {
                    Some(n) => format!("Change {}, {}, {n}", level.token, level.text),
                    None => format!("Change {}, {}", level.token, level.text),
                };
                out.push(StylesItemMeta {
                    section: "Typography".to_owned(),
                    element_key: styles_item_el_key(&self.frame.id, "Typography", &level.token),
                    aria_label: label,
                    tab_index: if t_stop.as_deref() == Some(level.token.as_str()) { 0 } else { -1 },
                    aria_disabled: false,
                    item_key: level.token.clone(),
                });
            }
            // Rounded
            let r_keys: Vec<String> = model.rounded.iter().map(|r| r.token.clone()).collect();
            let r_stop = self.section_stop("Rounded", &r_keys).map(str::to_owned);
            for r in &model.rounded {
                out.push(StylesItemMeta {
                    section: "Rounded".to_owned(),
                    element_key: styles_item_el_key(&self.frame.id, "Rounded", &r.token),
                    aria_label: format!("Change {}, {}", r.token, r.text),
                    tab_index: if r_stop.as_deref() == Some(r.token.as_str()) { 0 } else { -1 },
                    aria_disabled: false,
                    item_key: r.token.clone(),
                });
            }
            // Spacing
            let s_keys: Vec<String> = model.spacing.iter().map(|r| r.token.clone()).collect();
            let s_stop = self.section_stop("Spacing", &s_keys).map(str::to_owned);
            for r in &model.spacing {
                out.push(StylesItemMeta {
                    section: "Spacing".to_owned(),
                    element_key: styles_item_el_key(&self.frame.id, "Spacing", &r.token),
                    aria_label: format!("Change {}, {}", r.token, r.text),
                    tab_index: if s_stop.as_deref() == Some(r.token.as_str()) { 0 } else { -1 },
                    aria_disabled: false,
                    item_key: r.token.clone(),
                });
            }
            // Components
            self.collect_component_items(&model, &mut out);
        } else if status != Some("missing") && !model.component_refs.is_empty() && !self.zoomed_out {
            self.collect_component_items(&model, &mut out);
        }
        out
    }

    /// Items in one named section (in visual order).
    pub fn section_items(&self, section: &str) -> Vec<StylesItemMeta> {
        self.all_section_items().into_iter().filter(|it| it.section == section).collect()
    }

    fn type_level_note(&self, level: &aiden_design_core::styles_frame::StylesTypeLevel) -> Option<&'static str> {
        match &level.family {
            StylesFontFamily::Refused => Some(REFUSED_FAMILY),
            StylesFontFamily::Ok { first, .. } => {
                if self.font_available(first) {
                    None
                } else {
                    Some(NOT_INSTALLED)
                }
            }
            StylesFontFamily::None => None,
        }
    }

    fn collect_component_items(&self, model: &StylesModel, out: &mut Vec<StylesItemMeta>) {
        let (refs_by_comp, unmatched) = group_component_refs(model);
        let mut keys = Vec::new();
        for comp in &model.components {
            if let Some(list) = refs_by_comp.get(&comp.name) {
                for r in list {
                    if r.status == StylesComponentRefStatus::Ok {
                        keys.push(component_ref_key(r));
                    }
                }
            }
            for prop in &comp.properties {
                keys.push(format!("components.{}.{}", comp.name, prop.name));
            }
        }
        for r in &unmatched {
            if r.status == StylesComponentRefStatus::Ok {
                keys.push(component_ref_key(r));
            }
        }
        let stop = self.section_stop("Components", &keys).map(str::to_owned);
        for comp in &model.components {
            if let Some(list) = refs_by_comp.get(&comp.name) {
                for r in list {
                    if r.status == StylesComponentRefStatus::Ok {
                        let k = component_ref_key(r);
                        let lbl = self.component_ref_button_aria_label(r, false);
                        out.push(StylesItemMeta {
                            section: "Components".to_owned(),
                            element_key: styles_item_el_key(&self.frame.id, "Components", &k),
                            aria_label: lbl,
                            tab_index: if stop.as_deref() == Some(k.as_str()) { 0 } else { -1 },
                            aria_disabled: self.busy_refs.contains(&k),
                            item_key: k,
                        });
                    }
                }
            }
            for prop in &comp.properties {
                let token = format!("components.{}.{}", comp.name, prop.name);
                let unresolved = prop.kind == "unresolved";
                let label = format!("Change {token}, {}{}", prop.value, if unresolved { ", not found" } else { "" });
                out.push(StylesItemMeta {
                    section: "Components".to_owned(),
                    element_key: styles_item_el_key(&self.frame.id, "Components", &token),
                    aria_label: label,
                    tab_index: if stop.as_deref() == Some(token.as_str()) { 0 } else { -1 },
                    aria_disabled: false,
                    item_key: token,
                });
            }
        }
        for r in &unmatched {
            if r.status == StylesComponentRefStatus::Ok {
                let k = component_ref_key(r);
                let lbl = self.component_ref_button_aria_label(r, true);
                out.push(StylesItemMeta {
                    section: "Components".to_owned(),
                    element_key: styles_item_el_key(&self.frame.id, "Components", &k),
                    aria_label: lbl,
                    tab_index: if stop.as_deref() == Some(k.as_str()) { 0 } else { -1 },
                    aria_disabled: self.busy_refs.contains(&k),
                    item_key: k,
                });
            }
        }
    }

    pub fn component_ref_button_label(&self, ref_item: &StylesComponentRef) -> &'static str {
        let lookup = format!("{}#{}", ref_item.file, ref_item.export_name.as_deref().unwrap_or(""));
        let exists = self.existing_component_cards.get(&lookup).is_some_and(|ids| !ids.is_empty());
        if exists { "Focus cards" } else { "Show cards" }
    }

    pub fn component_ref_button_aria_label(&self, ref_item: &StylesComponentRef, show_component_name: bool) -> String {
        let label = self.component_ref_button_label(ref_item);
        let display_path = match &ref_item.export_name {
            Some(exp) => format!("{}#{exp}", ref_item.file),
            None => ref_item.file.clone(),
        };
        let display_name = match (show_component_name, &ref_item.component_name) {
            (true, Some(name)) => format!("{name} ({display_path})"),
            _ => display_path,
        };
        format!("{label} for {display_name}")
    }

    /// Handles roving navigation key inside `section` from `current_item_key`.
    /// Lets `Tab`, `Enter`, and `Space` perform their native focus/activation work, and returns
    /// `false` when the item isn't found (matching TS `styles-node.tsx:220, 946`).
    pub fn handle_section_key(&mut self, section: &str, current_item_key: &str, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if !self.entered {
            return false;
        }
        if ev.key == Key::Escape {
            tx.focus(self.node_wrapper_key(), false);
            self.port.on_leave(&self.frame.id);
            return true;
        }
        if ev.mods.alt || ev.mods.cmd || ev.mods.ctrl {
            return false;
        }
        let items = self.section_items(section);
        let Some(from) = items.iter().position(|it| it.item_key == current_item_key) else {
            return false;
        };
        let next = match ev.key {
            Key::Left | Key::Up => Some(from.saturating_sub(1)),
            Key::Right | Key::Down => Some((from + 1).min(items.len().saturating_sub(1))),
            Key::Home => Some(0),
            Key::End => Some(items.len().saturating_sub(1)),
            _ => None,
        };
        if let Some(idx) = next
            && let Some(target) = items.get(idx)
        {
            self.set_section_stop(section, &target.item_key);
            tx.focus(target.element_key.clone(), true);
            return true;
        }
        // S319: non-modifier keys stay trapped inside entered Styles frame (never leak to canvas),
        // while Tab, Enter, and Space keep their native focus/activation behaviour.
        !is_native_styles_key(&ev.key)
    }

    /// Handles keydown on the entered region container (Escape leaves; non-modifier keys trapped).
    pub fn handle_region_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if !self.entered {
            return false;
        }
        if ev.key == Key::Escape {
            tx.focus(self.node_wrapper_key(), false);
            self.port.on_leave(&self.frame.id);
            return true;
        }
        !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !is_native_styles_key(&ev.key)
    }
}

fn is_native_styles_key(key: &Key) -> bool {
    matches!(key, Key::Tab | Key::Enter) || matches!(key, Key::Text(s) if s == " ")
}

fn component_ref_key(ref_item: &StylesComponentRef) -> String {
    format!("componentRef:{}#{}", ref_item.file, ref_item.export_name.as_deref().unwrap_or(""))
}

fn styles_item_el_key(frame_id: &str, section: &str, item_key: &str) -> String {
    format!("styles-item-{frame_id}-{section}-{item_key}")
}

fn color_label(color: &StylesColor) -> String {
    format!("Change {}, {}{}", color.token, color.hex, if color.alpha { ", with alpha" } else { "" })
}

fn color_keys(model: &StylesModel) -> Vec<String> {
    all_colors_ordered(model).into_iter().map(|c| c.token).collect()
}

fn all_colors_ordered(model: &StylesModel) -> Vec<StylesColor> {
    let mut out = model.colors.base.clone();
    for row in &model.colors.schemes {
        if let Some(l) = &row.light {
            out.push(l.clone());
        }
        if let Some(d) = &row.dark {
            out.push(d.clone());
        }
    }
    out
}

fn group_component_refs(model: &StylesModel) -> (HashMap<String, Vec<StylesComponentRef>>, Vec<StylesComponentRef>) {
    let mut lookup: HashMap<String, String> = HashMap::new();
    for comp in &model.components {
        lookup.insert(comp.name.to_lowercase(), comp.name.clone());
    }
    let mut by_comp: HashMap<String, Vec<StylesComponentRef>> = HashMap::new();
    let mut unmatched = Vec::new();
    for r in &model.component_refs {
        let matched = r.component_name.as_ref().and_then(|n| lookup.get(&n.to_lowercase()));
        if let Some(name) = matched {
            by_comp.entry(name.clone()).or_default().push(r.clone());
        } else {
            unmatched.push(r.clone());
        }
    }
    (by_comp, unmatched)
}

fn count_words_from_value(summary: Option<&Value>) -> Option<String> {
    let obj = summary?.as_object()?;
    let mut parts = Vec::new();
    let mut add = |key: &str, one: &str, many: &str| {
        if let Some(n) = obj.get(key).and_then(Value::as_f64)
            && n.is_finite()
            && n > 0.0
        {
            let count = n as u64;
            parts.push(format!("{count} {}", if count == 1 { one } else { many }));
        }
    };
    add("errors", "error", "errors");
    add("warnings", "warning", "warnings");
    add("infos", "info", "info");
    Some(if parts.is_empty() { "No findings".to_owned() } else { parts.join(", ") })
}

// ── Rune view builders ──

/// A colour, drawn over the checker when it has alpha (`.design-alpha-checker`: 4 px tiles of the
/// pressed-control fill on the opaque card surface).
fn swatch_el(hex: &str, small: bool, p: &Pal) -> El {
    let side: f32 = if small { 12.0 } else { 32.0 };
    let radius = if small { 3.0 } else { RADII.menu };
    let solid = rune_core::color::hex(hex.get(..7).unwrap_or(hex)).unwrap_or(p.control);
    let alpha = hex.get(7..9).and_then(|a| u8::from_str_radix(a, 16).ok()).map_or(1.0, |a| f32::from(a) / 255.0);
    let swatch = el().w(side).h(side).radius(radius).a11y_hidden();
    let swatch = if alpha < 1.0 {
        let tiles = (side / 4.0) as u8;
        let mut checker = swatch.fill(p.popover).clip_corners([radius; 4]);
        for (x, y) in (0..tiles).flat_map(|y| (0..tiles).map(move |x| (x, y))).filter(|(x, y)| (x + y) % 2 == 1) {
            checker = checker
                .child(el().absolute(f32::from(x) * 4.0, f32::from(y) * 4.0).w(4.0).h(4.0).fill(p.control_active));
        }
        checker.child(el().absolute(0.0, 0.0).w(side).h(side).fill(solid.alpha(alpha)))
    } else {
        swatch.fill(solid)
    };
    with_shadows(swatch, p.elevation.control)
}

/// A level's CSS family as a Rune family.
fn sample_family(css: &str, first: &str) -> Family {
    match first.to_ascii_lowercase().as_str() {
        "monospace" | "ui-monospace" => Family::SystemMono,
        _ if is_generic_font_family(first) => Family::Sans,
        _ => named_family(css),
    }
}

/// `Family::Named` for a name from the person's file; each name is kept once.
pub fn named_family(css: &str) -> Family {
    static NAMES: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = names.get(css) {
        return Family::Named(known);
    }
    let name: &'static str = Box::leak(css.to_owned().into_boxed_str());
    names.insert(name);
    Family::Named(name)
}

/// The level's own type, as far as the file gives it (`TypeSection`'s sample style).
fn sample_type(level: &StylesTypeLevel, base: TextStyle) -> TextStyle {
    let mut style = base;
    if let StylesFontFamily::Ok { css, first } = &level.family {
        style.family = sample_family(css, first);
    }
    if let Some(size) = level.px.size {
        style.size = size as f32;
        style.line_height = 0.0;
    }
    if let Some(line) = level.px.line_height {
        style.line_height = line as f32;
    }
    if let Some(tracking) = level.px.letter_spacing {
        style.tracking = tracking as f32;
    }
    if let Some(weight) = level.weight.as_ref().and_then(|w| w.parse().ok()) {
        style.weight = weight;
    }
    style
}

fn color_text_el(color: &StylesColor, p: &Pal, t: &Type) -> El {
    let mut val_row = row().gap(space::S1).child(text(color.hex.clone()).font(t.code).color(p.text2));
    if color.alpha {
        val_row = val_row.child(text("with alpha").font(t.small).color(p.text3));
    }
    col().min_w(0.0).child(text(color.token.clone()).font(t.code).color(p.text).truncate()).child(val_row)
}

/// Host state accessors for [`styles_frame_view_for`].
pub struct StylesFrameHooks<S> {
    pub state: for<'a> fn(&'a S, &str) -> Option<&'a StylesFrameState>,
    pub state_mut: for<'a> fn(&'a mut S, &str) -> Option<&'a mut StylesFrameState>,
}

impl<S> Clone for StylesFrameHooks<S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for StylesFrameHooks<S> {}

#[allow(clippy::too_many_arguments, reason = "roving focusable Styles token item builder")]
fn styles_item_el<S: 'static>(
    frame_id: &str,
    lookup_id: &str,
    hooks: StylesFrameHooks<S>,
    section: &'static str,
    item_key: String,
    aria_label: String,
    entered: bool,
    is_stop: bool,
    content: El,
    on_activate: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
) -> El {
    let el_key = styles_item_el_key(frame_id, section, &item_key);
    if !entered {
        return row().key(el_key).items_center().gap(space::S2).px(space::S2).py(space::S1_5).child(content);
    }
    let lid_focus = lookup_id.to_owned();
    let lid_key = lookup_id.to_owned();
    let key_for_focus = item_key.clone();
    let key_for_key = item_key;
    row()
        .key(el_key)
        .role("button")
        .label(aria_label)
        .focusable(true)
        .tab_index(if is_stop { 0 } else { -1 })
        .press_on_return()
        .items_center()
        .gap(space::S2)
        .px(space::S2)
        .py(space::S1_5)
        .button_shape()
        .hover_fill(p.list_hover)
        .on_focus_change(move |host: &mut S, focused: bool, _| {
            if focused && let Some(s) = (hooks.state_mut)(host, &lid_focus) {
                s.set_section_stop(section, &key_for_focus);
            }
        })
        .on_press(on_activate)
        .on_key(move |host: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            (hooks.state_mut)(host, &lid_key).is_some_and(|s| s.handle_section_key(section, &key_for_key, ev, tx))
        })
        .child(content)
}

fn section_el(key_prefix: &str, title: &str, body: El, p: &Pal, t: &Type) -> El {
    col()
        .key(format!("{key_prefix}-section-{title}"))
        .role("group")
        .label(title.to_owned())
        .w_full()
        .gap(space::S2)
        .child(text(title.to_owned()).role("heading").level(3).font(t.small_strong_plain).color(p.text2))
        .child(body)
}

fn empty_line(msg: &str, p: &Pal, t: &Type) -> El {
    text(msg.to_owned()).font(t.small).color(p.text3)
}

fn colors_section_view<S: 'static>(
    state: &StylesFrameState,
    lookup_id: &str,
    hooks: StylesFrameHooks<S>,
    model: &StylesModel,
    p: &Pal,
    t: &Type,
) -> El {
    let keys = color_keys(model);
    let stop = state.section_stop("Colors", &keys).map(str::to_owned);
    let fid = &state.frame.id;
    let entered = state.entered;

    let make_item = |color: &StylesColor| {
        let lid = lookup_id.to_owned();
        let tok = color.token.clone();
        let hex = color.hex.clone();
        let is_stop = stop.as_deref() == Some(color.token.as_str());
        let content = row()
            .items_center()
            .gap(space::S2)
            .child(swatch_el(&color.hex, false, p))
            .child(color_text_el(color, p, t));
        styles_item_el(
            fid,
            lookup_id,
            hooks,
            "Colors",
            color.token.clone(),
            color_label(color),
            entered,
            is_stop,
            content,
            move |host: &mut S, _| {
                if let Some(s) = (hooks.state_mut)(host, &lid) {
                    s.add_token_chip(&tok, &hex);
                }
            },
            p,
        )
    };

    let mut inner = col().w_full().gap(space::S2);
    if keys.is_empty() {
        inner = inner.child(empty_line("No color tokens in DESIGN.md.", p, t));
    }
    if !model.colors.base.is_empty() {
        let mut grid = col().w_full().gap(space::S1).padding(space::S2).radius(RADII.button).fill(p.well);
        for color in &model.colors.base {
            grid = grid.child(make_item(color));
        }
        inner = inner.child(grid);
    }
    if !model.colors.schemes.is_empty() {
        let mut schemes = col().w_full().gap(space::S1).padding(space::S2).radius(RADII.button).fill(p.well).child(
            row()
                .w_full()
                .gap(space::S2)
                .px(space::S2)
                .child(text("Light").font(t.small).color(p.text3).grow(1.0))
                .child(text("Dark").font(t.small).color(p.text3).grow(1.0)),
        );
        for scheme_row in &model.colors.schemes {
            let mut r = row().key(format!("styles-scheme-row-{}", scheme_row.name)).w_full().gap(space::S2);
            if let Some(l) = &scheme_row.light {
                r = r.child(make_item(l).grow(1.0));
            } else {
                r = r.child(el().grow(1.0));
            }
            if let Some(d) = &scheme_row.dark {
                r = r.child(make_item(d).grow(1.0));
            } else {
                r = r.child(el().grow(1.0));
            }
            schemes = schemes.child(r);
        }
        inner = inner.child(schemes);
    }
    section_el(&format!("styles-{}", state.frame.id), "Colors", inner, p, t)
}

fn type_section_view<S: 'static>(
    state: &StylesFrameState,
    lookup_id: &str,
    hooks: StylesFrameHooks<S>,
    model: &StylesModel,
    p: &Pal,
    t: &Type,
) -> El {
    let keys: Vec<String> = model.type_levels.iter().map(|l| l.token.clone()).collect();
    let stop = state.section_stop("Typography", &keys).map(str::to_owned);
    let fid = &state.frame.id;
    let entered = state.entered;

    let body = if model.type_levels.is_empty() {
        empty_line("No typography tokens in DESIGN.md.", p, t)
    } else {
        let mut list = col().w_full().gap(space::S1).padding(space::S2).radius(RADII.button).fill(p.well);
        for level in &model.type_levels {
            let note = state.type_level_note(level);
            let label = match note {
                Some(n) => format!("Change {}, {}, {n}", level.token, level.text),
                None => format!("Change {}, {}", level.token, level.text),
            };
            let is_stop = stop.as_deref() == Some(level.token.as_str());
            let mut meta = row().gap(space::S2).child(text(level.text.clone()).font(t.code).color(p.text3));
            if let Some(n) = note {
                meta = meta.child(text(n).font(t.small).color(p.text3));
            }
            let content = col().gap(space::S1).child(text(level.token.clone()).font(t.code).color(p.text2)).child(meta);
            let lid = lookup_id.to_owned();
            let tok = level.token.clone();
            let val = level.text.clone();
            let item = styles_item_el(
                fid,
                lookup_id,
                hooks,
                "Typography",
                level.token.clone(),
                label,
                entered,
                is_stop,
                content,
                move |host: &mut S, _| {
                    if let Some(s) = (hooks.state_mut)(host, &lid) {
                        s.add_token_chip(&tok, &val);
                    }
                },
                p,
            );
            let sample = text(SAMPLE)
                .key(format!("styles-type-sample-{}", level.token))
                .font(sample_type(level, t.regular))
                .color(p.text)
                .px(space::S2)
                .pb(space::S1_5)
                .a11y_hidden();
            list = list.child(col().key(format!("styles-type-level-{}", level.token)).child(item).child(sample));
        }
        list
    };
    section_el(&format!("styles-{}", state.frame.id), "Typography", body, p, t)
}

#[allow(clippy::too_many_arguments, reason = "shared Rounded/Spacing token section builder")]
fn length_section_view<S: 'static>(
    state: &StylesFrameState,
    lookup_id: &str,
    hooks: StylesFrameHooks<S>,
    title: &'static str,
    empty_msg: &str,
    rows: &[StylesLengthRow],
    is_radius: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let keys: Vec<String> = rows.iter().map(|r| r.token.clone()).collect();
    let stop = state.section_stop(title, &keys).map(str::to_owned);
    let fid = &state.frame.id;
    let entered = state.entered;

    let body = if rows.is_empty() {
        empty_line(empty_msg, p, t)
    } else {
        let mut list = col().w_full().gap(space::S1).padding(space::S2).radius(RADII.button).fill(p.well);
        for row_item in rows {
            let is_stop = stop.as_deref() == Some(row_item.token.as_str());
            let mut content = row().items_center().gap(space::S2);
            if is_radius {
                let rad = row_item.px.unwrap_or(0.0) as f32;
                content = content.child(el().w(48.0).h(48.0).radius(rad).fill(p.control).a11y_hidden());
            }
            content = content.child(
                col()
                    .min_w(0.0)
                    .child(text(row_item.token.clone()).font(t.code).color(p.text).truncate())
                    .child(text(row_item.text.clone()).font(t.code).color(p.text2).truncate()),
            );
            if !is_radius {
                let bar_w = row_item.px.unwrap_or(0.0) as f32;
                content = content.child(el().w(bar_w).h(8.0).radius(RADII.pill).fill(p.accent).a11y_hidden());
            }
            let lid = lookup_id.to_owned();
            let tok = row_item.token.clone();
            let val = row_item.text.clone();
            list = list.child(styles_item_el(
                fid,
                lookup_id,
                hooks,
                title,
                row_item.token.clone(),
                format!("Change {}, {}", row_item.token, row_item.text),
                entered,
                is_stop,
                content,
                move |host: &mut S, _| {
                    if let Some(s) = (hooks.state_mut)(host, &lid) {
                        s.add_token_chip(&tok, &val);
                    }
                },
                p,
            ));
        }
        list
    };
    section_el(&format!("styles-{}", state.frame.id), title, body, p, t)
}

#[allow(clippy::too_many_arguments, reason = "component ref row builder with host hooks")]
fn component_ref_row_view<S: 'static>(
    state: &StylesFrameState,
    lookup_id: &str,
    hooks: StylesFrameHooks<S>,
    ref_item: &StylesComponentRef,
    show_component_name: bool,
    stop: Option<&str>,
    p: &Pal,
    t: &Type,
) -> El {
    let display_path = match &ref_item.export_name {
        Some(exp) => format!("{}#{exp}", ref_item.file),
        None => ref_item.file.clone(),
    };
    let mut left = col().min_w(0.0).grow(1.0);
    if show_component_name && let Some(name) = &ref_item.component_name {
        left = left.child(text(name.clone()).font(t.small_strong).color(p.text).truncate());
    }
    left = left.child(text(display_path).font(t.code).color(p.text2).truncate());

    let trailing = match ref_item.status {
        StylesComponentRefStatus::Missing => text("File not found").font(t.small).color(p.text3),
        StylesComponentRefStatus::Unreadable => text("Can't read file").font(t.small).color(p.text3),
        StylesComponentRefStatus::Ok => {
            let label = state.component_ref_button_label(ref_item);
            if state.entered {
                let item_key = component_ref_key(ref_item);
                let el_key = styles_item_el_key(&state.frame.id, "Components", &item_key);
                let aria_label = state.component_ref_button_aria_label(ref_item, show_component_name);
                let is_stop = stop == Some(item_key.as_str());
                let busy = state.busy_refs.contains(&item_key);
                let ref_clone = ref_item.clone();
                let key_focus = item_key.clone();
                let key_nav = item_key;
                let lid_focus = lookup_id.to_owned();
                let lid_press = lookup_id.to_owned();
                let lid_key = lookup_id.to_owned();
                // Keep focusable even while busy (`aria-disabled` preserves roving Tab stop per 6b m5).
                let mut btn = row()
                    .key(el_key)
                    .role("button")
                    .label(aria_label)
                    .focusable(true)
                    .tab_index(if is_stop { 0 } else { -1 })
                    .press_on_return()
                    .px(space::S3)
                    .py(space::S1)
                    .button_shape()
                    .fill(p.control.alpha(p.control.a * 0.5))
                    .hover_fill(p.control)
                    .on_focus_change(move |host: &mut S, focused: bool, _| {
                        if focused && let Some(s) = (hooks.state_mut)(host, &lid_focus) {
                            s.set_section_stop("Components", &key_focus);
                        }
                    })
                    .on_press(move |host: &mut S, tx: &mut Tx| {
                        if let Some(s) = (hooks.state_mut)(host, &lid_press) {
                            s.activate_component_ref(&ref_clone, tx);
                        }
                    })
                    .on_key(move |host: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                        (hooks.state_mut)(host, &lid_key)
                            .is_some_and(|s| s.handle_section_key("Components", &key_nav, ev, tx))
                    })
                    .child(text(label).font(t.small_strong).color(p.text));
                if busy {
                    btn = btn.opacity(DISABLED_OPACITY);
                }
                btn
            } else {
                // Unentered: drawn, never a button (S427/n4).
                row()
                    .px(space::S3)
                    .py(space::S1)
                    .radius(RADII.button)
                    .fill(p.control.alpha(p.control.a * 0.5))
                    .child(text(label).font(t.small_strong).color(p.text))
            }
        }
    };

    row()
        .key(format!("styles-comp-ref-{}", component_ref_key(ref_item)))
        .w_full()
        .items_center()
        .gap(space::S2)
        .px(space::S2)
        .py(space::S1)
        .child(left)
        .child(trailing)
}

fn components_section_view<S: 'static>(
    state: &StylesFrameState,
    lookup_id: &str,
    hooks: StylesFrameHooks<S>,
    model: &StylesModel,
    p: &Pal,
    t: &Type,
) -> El {
    let (refs_by_comp, unmatched) = group_component_refs(model);
    let comp_items = state.section_items("Components");
    let keys: Vec<String> = comp_items.iter().map(|i| i.item_key.clone()).collect();
    let stop = state.section_stop("Components", &keys).map(str::to_owned);
    let fid = &state.frame.id;
    let entered = state.entered;

    let body = if model.components.is_empty() && model.component_refs.is_empty() {
        empty_line("No component tokens in DESIGN.md.", p, t)
    } else {
        let mut inner = col().w_full().gap(space::S2);
        for comp in &model.components {
            let mut group = col()
                .w_full()
                .gap(space::S1)
                .child(text(comp.name.clone()).role("heading").level(4).font(t.code).color(p.text3));
            let matched = refs_by_comp.get(&comp.name);
            if let Some(list) = matched
                && !list.is_empty()
            {
                let mut ref_box = col().w_full().gap(space::S1).padding(space::S1_5).radius(RADII.button).fill(p.well);
                for r in list {
                    ref_box =
                        ref_box.child(component_ref_row_view(state, lookup_id, hooks, r, false, stop.as_deref(), p, t));
                }
                group = group.child(ref_box);
            }
            if comp.properties.is_empty() {
                if matched.is_none_or(Vec::is_empty) {
                    group = group.child(empty_line("No properties.", p, t));
                }
            } else {
                let mut props_box = col().w_full().gap(space::S1).padding(space::S2).radius(RADII.button).fill(p.well);
                for prop in &comp.properties {
                    let token = format!("components.{}.{}", comp.name, prop.name);
                    let unresolved = prop.kind == "unresolved";
                    let label =
                        format!("Change {token}, {}{}", prop.value, if unresolved { ", not found" } else { "" });
                    let is_stop = stop.as_deref() == Some(token.as_str());
                    let mut content = row().items_center().gap(space::S2);
                    if let Some(hex) = &prop.hex {
                        content = content.child(swatch_el(hex, true, p));
                    }
                    content = content
                        .child(text(prop.name.clone()).font(t.code).color(p.text).truncate())
                        .child(text(prop.value.clone()).font(t.code).color(p.text2).truncate());
                    if unresolved {
                        content = content.child(text("not found").font(t.small).color(p.text3));
                    }
                    let lid = lookup_id.to_owned();
                    let tok = token.clone();
                    let val = prop.value.clone();
                    props_box = props_box.child(styles_item_el(
                        fid,
                        lookup_id,
                        hooks,
                        "Components",
                        token,
                        label,
                        entered,
                        is_stop,
                        content,
                        move |host: &mut S, _| {
                            if let Some(s) = (hooks.state_mut)(host, &lid) {
                                s.add_token_chip(&tok, &val);
                            }
                        },
                        p,
                    ));
                }
                group = group.child(props_box);
            }
            inner = inner.child(group);
        }
        if !unmatched.is_empty() {
            let mut u_box = col().w_full().gap(space::S1).padding(space::S1_5).radius(RADII.button).fill(p.well);
            for r in &unmatched {
                u_box = u_box.child(component_ref_row_view(state, lookup_id, hooks, r, true, stop.as_deref(), p, t));
            }
            inner = inner.child(
                col()
                    .w_full()
                    .gap(space::S1)
                    .child(text("Component cards").role("heading").level(4).font(t.small).color(p.text3))
                    .child(u_box),
            );
        }
        inner
    };
    section_el(&format!("styles-{}", state.frame.id), "Components", body, p, t)
}

fn prose_view(blocks: &[StylesProseBlock], p: &Pal, t: &Type) -> El {
    let mut out = col().w_full().gap(space::S2);
    for block in blocks {
        let item = match block.block_type {
            StylesProseBlockType::P => text(block.text.clone()).font(t.regular).color(p.text).wrap(),
            StylesProseBlockType::Li => row()
                .role("listitem")
                .gap(space::S1_5)
                .child(text(block.text.clone()).font(t.regular).color(p.text).wrap()),
        };
        out = out.child(item);
    }
    out
}

fn guidance_section_view(state: &StylesFrameState, model: &StylesModel, p: &Pal, t: &Type) -> El {
    let mut body = col().w_full().gap(space::S2);
    if model.prose.overview.is_empty() && model.prose.dos_and_donts.is_empty() {
        body = body.child(empty_line("No Overview or Do's and Don'ts in DESIGN.md.", p, t));
    }
    if !model.prose.overview.is_empty() {
        body = body.child(
            col()
                .w_full()
                .gap(space::S1)
                .padding(space::S3)
                .radius(RADII.button)
                .fill(p.well)
                .child(text("Overview").role("heading").level(4).font(t.small_strong_plain).color(p.text2))
                .child(prose_view(&model.prose.overview, p, t)),
        );
    }
    if !model.prose.dos_and_donts.is_empty() {
        body = body.child(
            col()
                .w_full()
                .gap(space::S1)
                .padding(space::S3)
                .radius(RADII.button)
                .fill(p.well)
                .child(text("Do's and Don'ts").role("heading").level(4).font(t.small_strong_plain).color(p.text2))
                .child(prose_view(&model.prose.dos_and_donts, p, t)),
        );
    }
    section_el(&format!("styles-{}", state.frame.id), "Guidance", body, p, t)
}

fn findings_section_view(state: &StylesFrameState, model: &StylesModel, p: &Pal, t: &Type) -> El {
    let body = if model.findings.is_empty() {
        empty_line("No findings.", p, t)
    } else {
        let mut list = col().role("list").w_full().radius(RADII.button).fill(p.well);
        for (idx, finding) in model.findings.iter().enumerate() {
            let (word, tone) = match finding.severity {
                StylesFindingSeverity::Error => ("Error", Tone::Red),
                StylesFindingSeverity::Warning => ("Warning", Tone::Warning),
                StylesFindingSeverity::Info => ("Info", Tone::Accent),
            };
            let st = p.status(tone);
            let badge =
                row().px(space::S1).radius(RADII.control).fill(st.surface).child(text(word).font(t.mini).color(st.ink));
            let mut detail =
                col().gap(space::S0_5).child(text(finding.message.clone()).font(t.small).color(p.text).wrap());
            if finding.rule.is_some() || finding.path.is_some() {
                let mut meta = row().gap(space::S2);
                if let Some(rule) = &finding.rule {
                    meta = meta.child(text(rule.clone()).font(t.code).color(p.text3));
                }
                if let Some(path) = &finding.path {
                    meta = meta.child(text(path.clone()).font(t.code).color(p.text3));
                }
                detail = detail.child(meta);
            }
            list = list.child(
                row()
                    .key(format!("styles-finding-{idx}"))
                    .role("listitem")
                    .w_full()
                    .gap(space::S2)
                    .px(space::S3)
                    .py(space::S2)
                    .child(badge)
                    .child(detail),
            );
        }
        list
    };
    section_el(&format!("styles-{}", state.frame.id), "Findings", body, p, t)
}

fn section_counts_view(model: &StylesModel, p: &Pal, t: &Type) -> El {
    let comp_names: HashSet<String> = model.components.iter().map(|c| c.name.to_lowercase()).collect();
    let unmatched_refs = model
        .component_refs
        .iter()
        .filter(|r| r.component_name.as_ref().is_none_or(|n| !comp_names.contains(&n.to_lowercase())))
        .count();
    let rows: [(&str, usize); 7] = [
        ("Colors", color_keys(model).len()),
        ("Typography", model.type_levels.len()),
        ("Rounded", model.rounded.len()),
        ("Spacing", model.spacing.len()),
        ("Components", model.components.len() + unmatched_refs),
        ("Guidance", model.prose.overview.len() + model.prose.dos_and_donts.len()),
        ("Findings", model.findings.len()),
    ];
    let mut list = col().role("list").w_full().gap(space::S2);
    for (name, count) in rows {
        list = list.child(
            row()
                .key(format!("styles-count-{name}"))
                .role("listitem")
                .w_full()
                .gap(space::S4)
                .child(text(name).font(t.heading1).color(p.text).grow(1.0))
                .child(text(count.to_string()).font(t.heading1).color(p.text2)),
        );
    }
    list
}

fn live_variables_view(snapshot: &CssVarSnapshot, p: &Pal, t: &Type) -> El {
    if snapshot.colors.is_empty() && snapshot.lengths.is_empty() && snapshot.fonts.is_empty() && snapshot.other == 0 {
        return empty_line("No CSS variables on this page.", p, t);
    }
    let mut out = col().w_full().gap(space::S3);
    if !snapshot.colors.is_empty() {
        let mut grid = col().w_full().gap(space::S1).padding(space::S2).radius(RADII.button).fill(p.well);
        for color in &snapshot.colors {
            grid = grid.child(
                row()
                    .items_center()
                    .gap(space::S2)
                    .px(space::S2)
                    .py(space::S1_5)
                    .child(swatch_el(&color.hex, false, p))
                    .child(color_text_el(color, p, t)),
            );
        }
        out = out.child(grid);
    }
    if !snapshot.lengths.is_empty() {
        let mut list = col().role("list").w_full().px(space::S3).py(space::S1).radius(RADII.button).fill(p.well);
        for len in &snapshot.lengths {
            let px_text = if len.px.fract() == 0.0 { format!("{}px", len.px as i64) } else { format!("{}px", len.px) };
            list = list.child(
                row()
                    .role("listitem")
                    .w_full()
                    .gap(space::S2)
                    .py(space::S1)
                    .child(text(len.name.clone()).font(t.code).color(p.text).grow(1.0))
                    .child(text(px_text).font(t.code).color(p.text2)),
            );
        }
        out = out.child(list);
    }
    if !snapshot.fonts.is_empty() {
        let mut list = col().role("list").w_full().px(space::S3).py(space::S1).radius(RADII.button).fill(p.well);
        for f in &snapshot.fonts {
            list = list.child(
                row()
                    .role("listitem")
                    .py(space::S1)
                    .child(text(format!("{}: {}", f.name, f.text)).font(t.code).color(p.text)),
            );
        }
        out = out.child(list);
    }
    if snapshot.other > 0 {
        let unit = if snapshot.other == 1 { "variable" } else { "variables" };
        out = out.child(text(format!("and {} other {unit}", snapshot.other)).font(t.small).color(p.text3));
    }
    out
}

fn missing_body_view<S: 'static>(
    state: &StylesFrameState,
    lookup_id: &str,
    hooks: StylesFrameHooks<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut banner = row()
        .w_full()
        .items_center()
        .gap(space::S2)
        .padding(space::S3)
        .radius(RADII.button)
        .fill(p.well)
        .child(text("This app has no DESIGN.md yet.").font(t.regular).color(p.text).grow(1.0));

    if let Some(target) = state.draft_target() {
        if state.entered {
            let lid = lookup_id.to_owned();
            let target_clone = target.clone();
            banner = banner.child(
                Button::<S>::new(state.draft_button_key(), "Draft DESIGN.md")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |host: &mut S, tx| {
                        if let Some(s) = (hooks.state_mut)(host, &lid) {
                            s.trigger_draft(&target_clone, tx);
                        }
                    })
                    .build(p, t)
                    .press_on_return(),
            );
        } else {
            // Drawn non-interactive while not entered (S242).
            banner = banner.child(
                row()
                    .px(space::S3)
                    .py(space::S1)
                    .radius(RADII.button)
                    .fill(p.control.alpha(p.control.a * 0.5))
                    .child(text("Draft DESIGN.md").font(t.small_strong).color(p.text)),
            );
        }
    }

    let vars_body = match (&state.live_frame, &state.live_vars_state) {
        (None, _) => empty_line("Start the app and show one of its pages to see its CSS variables.", p, t),
        (Some(lf), LiveVarsState::Loading | LiveVarsState::None) => frame_skeleton(
            format!("styles-vars-skeleton-{}", state.frame.id),
            &format!("Reading {}'s CSS variables", lf.title),
            p,
        ),
        (Some(_), LiveVarsState::Failed) => empty_line("The app's CSS variables couldn't be read.", p, t),
        (Some(_), LiveVarsState::Snapshot(snap)) => live_variables_view(snap, p, t),
    };

    col().w_full().gap(space::S3).child(banner).child(vars_body)
}

/// Rune `El` view for `StylesFrame` with explicit palette and typography (self-hosted [`StylesFrameState`]).
pub fn styles_frame_view_with(state: &StylesFrameState, p: &Pal, t: &Type) -> El {
    let hooks = StylesFrameHooks { state: |s, _| Some(s), state_mut: |s, _| Some(s) };
    styles_frame_view_for(state, &state.frame.id, hooks, NodeTitleRow::default(), p, t)
}

/// Host-generic Rune `El` view for `StylesFrame`, registering every event handler on `S`.
pub fn styles_frame_view_for<S: 'static>(
    host: &S,
    frame_id: &str,
    hooks: StylesFrameHooks<S>,
    title_row: NodeTitleRow,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(state) = (hooks.state)(host, frame_id) else {
        return el().key(format!("styles-frame-{frame_id}"));
    };
    let lookup_id = frame_id.to_owned();
    let label = state.label().to_owned();
    let key_prefix = format!("styles-frame-{}", state.frame.id);
    let model = state.model();
    let status_el = state.header_status_text().map(|s| text(s).font(t.small).color(p.text2).truncate());
    let more_name = if state.frame.title.is_empty() { "frame".to_owned() } else { state.frame.title.clone() };
    let lid_more = lookup_id.clone();
    let toolbar = Button::<S>::new(format!("{key_prefix}-more"), format!("More actions for {more_name}"))
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::ELLIPSIS)
        .icon_only()
        .expanded(state.more_menu_open)
        .on_press(move |host: &mut S, _| {
            if let Some(s) = (hooks.state_mut)(host, &lid_more) {
                s.more_menu_open = !s.more_menu_open;
            }
        })
        .build(p, t);

    let lid_region_key = lookup_id.clone();
    let mut region = col()
        .key(state.region_key())
        .role("region")
        .label(format!("Styles for {label}"))
        .w_full()
        .h_full()
        .gap(space::S4)
        .padding(space::S4)
        .fill(p.popover)
        .on_key(move |host: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            (hooks.state_mut)(host, &lid_region_key).is_some_and(|s| s.handle_region_key(ev, tx))
        });
    if state.entered {
        region = region.scroll(ScrollSpec::default());
    }

    if state.watch_failed {
        region = region.child(text(REOPEN).font(t.small).color(p.text3));
    }

    let body_content = match (&state.read, &model) {
        (DesignSystemRead::Loading, _) => frame_skeleton(format!("{key_prefix}-skeleton"), &label, p),
        (DesignSystemRead::Failed, _) | (_, None) => empty_line(CANT_SHOW, p, t),
        (DesignSystemRead::Ready(_), Some(m)) => match state.reply_status() {
            Some("ok") => {
                if state.zoomed_out {
                    section_counts_view(m, p, t)
                } else {
                    col()
                        .w_full()
                        .gap(space::S4)
                        .child(colors_section_view(state, &lookup_id, hooks, m, p, t))
                        .child(type_section_view(state, &lookup_id, hooks, m, p, t))
                        .child(length_section_view(
                            state,
                            &lookup_id,
                            hooks,
                            "Rounded",
                            "No rounded tokens in DESIGN.md.",
                            &m.rounded,
                            true,
                            p,
                            t,
                        ))
                        .child(length_section_view(
                            state,
                            &lookup_id,
                            hooks,
                            "Spacing",
                            "No spacing tokens in DESIGN.md.",
                            &m.spacing,
                            false,
                            p,
                            t,
                        ))
                        .child(components_section_view(state, &lookup_id, hooks, m, p, t))
                        .child(guidance_section_view(state, m, p, t))
                        .child(findings_section_view(state, m, p, t))
                }
            }
            Some("missing") => missing_body_view(state, &lookup_id, hooks, p, t),
            other => {
                let words = other.and_then(design_md_status_words).unwrap_or(CANT_SHOW);
                let mut c = col().w_full().gap(space::S4).child(text(words).font(t.regular).color(p.text));
                if !m.component_refs.is_empty() && !state.zoomed_out {
                    c = c.child(components_section_view(state, &lookup_id, hooks, m, p, t));
                }
                if !m.findings.is_empty() && !state.zoomed_out {
                    c = c.child(findings_section_view(state, m, p, t));
                }
                c
            }
        },
    };
    region = region.child(body_content);

    let title = text(label.clone()).font(t.strong_plain).color(p.text).truncate();
    let chrome = canvas_node_chrome(
        format!("{key_prefix}-chrome"),
        &label,
        Some(NodeTitleRow::title(title_row.title, title_row.pressable, title)),
        status_el,
        NodeTitleRow::toolbar(title_row.actions, Some(toolbar)),
        region,
        state.selected,
        false,
        p,
        t,
    );

    let mut frame_root = col()
        .key(key_prefix.clone())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(chrome)
        .child(live_announcement(state.status_key(), &state.said));

    if state.more_menu_open {
        let locked = state.frame.locked == Some(true);
        let lid_remove = lookup_id.clone();
        let menu_box = col()
            .key(format!("{key_prefix}-more-menu"))
            .role("menu")
            .label(format!("More actions for {more_name}"))
            .min_w(192.0)
            .padding(space::S1)
            .radius(RADII.menu)
            .fill(p.popover)
            .child(
                row()
                    .key(format!("{key_prefix}-more-remove"))
                    .role("menuitem")
                    .label("Remove from canvas")
                    .disabled(locked)
                    .focusable(!locked)
                    .px(space::S2)
                    .py(space::S1_5)
                    .radius(RADII.control)
                    .hover_fill(p.list_hover)
                    .on_press(move |host: &mut S, _: &mut Tx| {
                        if let Some(s) = (hooks.state_mut)(host, &lid_remove)
                            && s.frame.locked != Some(true)
                        {
                            let fid = s.frame.id.clone();
                            s.port.on_remove(&fid);
                            s.more_menu_open = false;
                        }
                    })
                    .child(text("Remove from canvas").font(t.small).color(p.text)),
            );
        frame_root =
            frame_root.child(with_shadows(menu_box, p.elevation.popover).pin(Some(44.0), Some(8.0), None, None));
    }

    let wrapped = if state.include_node_wrapper {
        col().key(state.node_wrapper_key()).focusable(true).w_full().grow(1.0).child(frame_root)
    } else {
        frame_root
    };

    let lid_outer = lookup_id;
    let mut outer = col().w_full().h_full().fill(p.window_base).on_key(move |host: &mut S, ev: &KeyEvent, _| {
        if let Some(s) = (hooks.state_mut)(host, &lid_outer) {
            s.port.on_leaked_key(&format!("{:?}", ev.key));
        }
        false
    });
    if state.include_composer_target {
        outer = outer.child(
            el().key(STYLES_COMPOSER_TARGET_KEY)
                .role("textbox")
                .label("Message")
                .focusable(true)
                .w(120.0)
                .h(24.0)
                .fill(p.input),
        );
    }
    outer.child(wrapped)
}
