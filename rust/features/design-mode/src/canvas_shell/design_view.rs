//! Per-chat view of the workspace design canvas (`renderer/design/use-design-view.ts`).
//!
//! Tracks the page on screen, per-page viewports, canvas size, Aiden `focusId` ordering,
//! fallback page resolution (current -> chat claim -> earlier history -> first page),
//! 250 ms debounced view reporting, unmount flush + `{ mounted: false }`, and stacked-pane
//! visibility reporting without saving the shared canvas document.

use std::collections::BTreeMap;

use aiden_design_core::schema::{DesignCanvas, DesignViewport};
use aiden_design_core::view::{DESIGN_FRESH_VIEWPORT, DesignChatView, DesignViewSize};
use aiden_ui::{Pal, Type};
use rune::{El, el, text};

/// Debounce delay before reporting a view change to main (`DESIGN_VIEW_REPORT_DELAY_MS`).
pub const DESIGN_VIEW_REPORT_DELAY_MS: u64 = 250;

const MAX_EARLIER: usize = 16;

/// Which pane is visible in the stacked layout (`DesignPane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DesignPane {
    /// Stacked layout showing the Chat pane (canvas hidden).
    Chat,
    /// Stacked layout showing the Canvas pane (canvas visible).
    #[default]
    Canvas,
}

/// Stacked layout state from `DesignPaneContext`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DesignPaneState {
    /// True when the chat and canvas are stacked instead of side-by-side.
    pub stacked: bool,
    /// Active pane when stacked.
    pub pane: DesignPane,
}

impl DesignPaneState {
    /// Whether the person can see the canvas pane now (main separately judges window visibility).
    pub const fn canvas_visible(self) -> bool {
        !self.stacked || matches!(self.pane, DesignPane::Canvas)
    }
}

/// Kept view returned by `designCanvas:view:get`.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptDesignView {
    /// Last page shown by this chat.
    pub page_id: String,
    /// Viewport on `page_id`.
    pub viewport: DesignViewport,
    /// Newest Aiden `focusId` main has seen for this chat.
    pub focus_id: u64,
    /// Per-page remembered viewports.
    pub viewports: BTreeMap<String, DesignViewport>,
}

/// Payload sent on `designCanvas:view`.
#[derive(Debug, Clone, PartialEq)]
pub enum DesignViewReportPayload {
    /// View update while the canvas is mounted.
    View { workspace_id: String, view: DesignChatView, focus_id: u64, visible: bool },
    /// Unmount notification (`{ mounted: false }`).
    Unmounted { mounted: bool },
}

/// One `designCanvas:view` IPC report emitted by [`DesignViewController`].
#[derive(Debug, Clone, PartialEq)]
pub struct DesignViewReport {
    /// Chat id reporting its view.
    pub chat_id: String,
    /// Report payload.
    pub payload: DesignViewReportPayload,
}

/// Focus update passed to [`DesignViewController::apply_focus`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesignViewFocusUpdate {
    /// Page to show, if specified.
    pub page_id: Option<String>,
    /// Counted focus sequence from main, if specified.
    pub focus_id: Option<u64>,
}

/// State machine implementing `useDesignView`.
#[derive(Debug, Clone)]
pub struct DesignViewController {
    workspace_id: String,
    chat_id: String,
    loaded: bool,
    page_id: Option<String>,
    earlier: Vec<String>,
    viewports: BTreeMap<String, DesignViewport>,
    focus_id: u64,
    size: Option<DesignViewSize>,
    visible: bool,
    pending_report_due_ms: Option<u64>,
    last_effect_key: Option<(bool, bool, String, bool)>,
    mounted: bool,
}

impl DesignViewController {
    /// Creates a fresh unloaded view controller for `(workspace_id, chat_id)`.
    pub fn new(workspace_id: impl Into<String>, chat_id: impl Into<String>, pane: DesignPaneState) -> Self {
        Self {
            workspace_id: workspace_id.into(),
            chat_id: chat_id.into(),
            loaded: false,
            page_id: None,
            earlier: Vec::new(),
            viewports: BTreeMap::new(),
            focus_id: 0,
            size: None,
            visible: pane.canvas_visible(),
            pending_report_due_ms: None,
            last_effect_key: None,
            mounted: true,
        }
    }

    /// Chat id owning this view.
    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    /// Workspace id owning this view.
    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    /// False until main's kept view has been read.
    pub const fn loaded(&self) -> bool {
        self.loaded
    }

    /// Current `focusId` echoed in view reports.
    pub const fn focus_id(&self) -> u64 {
        self.focus_id
    }

    /// Whether the canvas is currently reported visible.
    pub const fn visible(&self) -> bool {
        self.visible
    }

    /// Whether a debounced view report timer is armed.
    pub const fn has_pending_report(&self) -> bool {
        self.pending_report_due_ms.is_some()
    }

    /// Resolves the page on screen for `doc`.
    pub fn page_id<'a>(&'a self, doc: Option<&'a DesignCanvas>) -> &'a str {
        match doc {
            Some(canvas) => self.shown_page_id(canvas),
            None => self.page_id.as_deref().unwrap_or(""),
        }
    }

    /// Resolves the viewport for the page currently on screen.
    pub fn viewport(&self, doc: Option<&DesignCanvas>) -> DesignViewport {
        let page = self.page_id(doc);
        self.viewports.get(page).copied().unwrap_or(DESIGN_FRESH_VIEWPORT)
    }

    /// Applies the response of `designCanvas:view:get`.
    pub fn on_load_succeeded(&mut self, kept: Option<KeptDesignView>, doc: Option<&DesignCanvas>, now_ms: u64) {
        if !self.mounted {
            return;
        }
        let applied = self.focus_id;
        let kept_focus_id = kept.as_ref().map_or(0, |k| k.focus_id);
        self.focus_id = applied.max(kept_focus_id);

        if let Some(kept) = kept {
            let mut merged = kept.viewports;
            for (k, v) in &self.viewports {
                merged.insert(k.clone(), *v);
            }
            let kept_wins = self.page_id.is_none() || kept.focus_id > applied;
            if kept_wins && !merged.contains_key(&kept.page_id) {
                merged.insert(kept.page_id.clone(), kept.viewport);
            }
            self.viewports = merged;
            self.loaded = true;
            if kept_wins {
                self.showing(&kept.page_id);
            }
        } else {
            self.loaded = true;
        }
        self.sync_effect(doc, now_ms);
    }

    /// Handles `designCanvas:view:get` failure by opening on the first page at the fresh viewport.
    pub fn on_load_failed(&mut self, doc: Option<&DesignCanvas>, now_ms: u64) {
        if !self.mounted {
            return;
        }
        self.loaded = true;
        self.sync_effect(doc, now_ms);
    }

    /// Switches to `page_id` (preserving its remembered viewport) and schedules a report.
    pub fn show_page(&mut self, page_id: &str, doc: Option<&DesignCanvas>, now_ms: u64) {
        self.showing(page_id);
        self.schedule(now_ms);
        self.update_effect_key(doc);
    }

    /// Records a pan or zoom on the page currently on screen and schedules a report.
    pub fn moved(&mut self, viewport: DesignViewport, doc: Option<&DesignCanvas>, now_ms: u64) {
        let Some(canvas) = doc else {
            return;
        };
        let page = self.shown_page_id(canvas).to_owned();
        let unchanged = self
            .viewports
            .get(&page)
            .is_some_and(|before| before.x == viewport.x && before.y == viewport.y && before.zoom == viewport.zoom);
        if !unchanged {
            self.viewports.insert(page, viewport);
        }
        self.schedule(now_ms);
    }

    /// Updates the canvas region size in CSS pixels and schedules a report when changed.
    pub fn set_size(&mut self, w: f64, h: f64, now_ms: u64) {
        if let Some(current) = self.size
            && current.w == w
            && current.h == h
        {
            return;
        }
        let next = if w >= 1.0 && h >= 1.0 { Some(DesignViewSize { w, h }) } else { None };
        if self.size == next {
            return;
        }
        self.size = next;
        self.schedule(now_ms);
    }

    /// Applies Aiden's `designCanvas:focus` page change and `focusId`.
    pub fn apply_focus(&mut self, focus: DesignViewFocusUpdate, doc: Option<&DesignCanvas>, now_ms: u64) {
        if let Some(fid) = focus.focus_id {
            if fid < self.focus_id {
                return;
            }
            self.focus_id = fid;
        }
        if let Some(page_id) = focus.page_id.as_deref() {
            self.showing(page_id);
        }
        self.schedule(now_ms);
        self.update_effect_key(doc);
    }

    /// Syncs external document or pane visibility changes (equivalent to React's effect hook).
    pub fn sync(&mut self, doc: Option<&DesignCanvas>, pane: DesignPaneState, now_ms: u64) {
        self.visible = pane.canvas_visible();
        self.sync_effect(doc, now_ms);
    }

    /// When the pending debounced report is due, for a host that arms a wake.
    pub const fn report_due_ms(&self) -> Option<u64> {
        self.pending_report_due_ms
    }

    /// Checks whether the 250 ms debounce timer has elapsed at `now_ms`, returning a report if due.
    pub fn tick(&mut self, now_ms: u64, doc: Option<&DesignCanvas>) -> Option<DesignViewReport> {
        let due = self.pending_report_due_ms?;
        if now_ms < due {
            return None;
        }
        self.pending_report_due_ms = None;
        self.build_report(doc)
    }

    /// Flushes any pending debounced report first, then emits `{ mounted: false }`.
    pub fn unmount(&mut self, doc: Option<&DesignCanvas>) -> Vec<DesignViewReport> {
        if !self.mounted {
            return Vec::new();
        }
        self.mounted = false;
        let mut out = Vec::new();
        if self.pending_report_due_ms.take().is_some()
            && let Some(report) = self.build_report(doc)
        {
            out.push(report);
        }
        out.push(DesignViewReport {
            chat_id: self.chat_id.clone(),
            payload: DesignViewReportPayload::Unmounted { mounted: false },
        });
        out
    }

    fn showing(&mut self, page_id: &str) {
        if self.page_id.as_deref() == Some(page_id) {
            return;
        }
        if let Some(prev) = self.page_id.take() {
            self.earlier.retain(|id| id != &prev);
            self.earlier.insert(0, prev);
        }
        self.earlier.retain(|id| id != page_id);
        self.earlier.truncate(MAX_EARLIER);
        self.page_id = Some(page_id.to_owned());
    }

    fn shown_page_id<'a>(&'a self, doc: &'a DesignCanvas) -> &'a str {
        let exists = |id: &str| doc.pages.iter().any(|p| p.id == id);
        if let Some(id) = self.page_id.as_deref()
            && exists(id)
        {
            return id;
        }
        if let Some(claim) = doc.chat_pages.get(&self.chat_id)
            && exists(claim)
        {
            return claim.as_str();
        }
        for earlier_id in &self.earlier {
            if exists(earlier_id) {
                return earlier_id.as_str();
            }
        }
        doc.pages.first().map_or("", |p| p.id.as_str())
    }

    fn schedule(&mut self, now_ms: u64) {
        if !self.mounted {
            return;
        }
        self.pending_report_due_ms = Some(now_ms.saturating_add(DESIGN_VIEW_REPORT_DELAY_MS));
    }

    fn effect_key(&self, doc: Option<&DesignCanvas>) -> (bool, bool, String, bool) {
        (self.loaded, doc.is_some(), self.page_id(doc).to_owned(), self.visible)
    }

    fn update_effect_key(&mut self, doc: Option<&DesignCanvas>) {
        if self.loaded && doc.is_some() {
            self.last_effect_key = Some(self.effect_key(doc));
        }
    }

    fn sync_effect(&mut self, doc: Option<&DesignCanvas>, now_ms: u64) {
        if !self.loaded || doc.is_none() {
            return;
        }
        let key = self.effect_key(doc);
        if self.last_effect_key.as_ref() != Some(&key) {
            self.last_effect_key = Some(key);
            self.schedule(now_ms);
        }
    }

    fn build_report(&self, doc: Option<&DesignCanvas>) -> Option<DesignViewReport> {
        if !self.loaded {
            return None;
        }
        let canvas = doc?;
        let page_id = self.shown_page_id(canvas).to_owned();
        let viewport = self.viewports.get(&page_id).copied().unwrap_or(DESIGN_FRESH_VIEWPORT);
        Some(DesignViewReport {
            chat_id: self.chat_id.clone(),
            payload: DesignViewReportPayload::View {
                workspace_id: self.workspace_id.clone(),
                view: DesignChatView { page_id, viewport, size: self.size },
                focus_id: self.focus_id,
                visible: self.visible,
            },
        })
    }
}

/// Mountable Rune host state for driving [`DesignViewController`] inside `aiden_rune_test::Harness`.
#[derive(Debug, Clone)]
pub struct DesignViewHost {
    /// Controller under test.
    pub controller: DesignViewController,
    /// Current canvas document.
    pub doc: Option<DesignCanvas>,
    /// Current stacked pane context.
    pub pane: DesignPaneState,
    /// Reports emitted on `designCanvas:view`.
    pub reports: Vec<DesignViewReport>,
    /// Document save calls (always 0 for view operations).
    pub save_calls: usize,
    /// Simulated document visibility state (ignored on purpose; main judges window visibility).
    pub document_hidden: bool,
    /// Current clock in ms.
    pub now_ms: u64,
}

impl DesignViewHost {
    /// Creates a mounted view host and delivers the initial `designCanvas:view:get` response.
    pub fn new(
        workspace_id: impl Into<String>,
        chat_id: impl Into<String>,
        doc: Option<DesignCanvas>,
        pane: DesignPaneState,
        kept: Option<KeptDesignView>,
    ) -> Self {
        let mut controller = DesignViewController::new(workspace_id, chat_id, pane);
        controller.on_load_succeeded(kept, doc.as_ref(), 0);
        Self { controller, doc, pane, reports: Vec::new(), save_calls: 0, document_hidden: false, now_ms: 0 }
    }

    /// Advances the clock by `ms` and flushes any due report.
    pub fn tick(&mut self, ms: u64) {
        self.now_ms = self.now_ms.saturating_add(ms);
        if let Some(report) = self.controller.tick(self.now_ms, self.doc.as_ref()) {
            self.reports.push(report);
        }
    }

    /// Switches to `page_id`.
    pub fn show_page(&mut self, page_id: &str) {
        self.controller.show_page(page_id, self.doc.as_ref(), self.now_ms);
    }

    /// Records a viewport pan/zoom.
    pub fn moved(&mut self, viewport: DesignViewport) {
        self.controller.moved(viewport, self.doc.as_ref(), self.now_ms);
    }

    /// Updates canvas region size.
    pub fn set_size(&mut self, w: f64, h: f64) {
        self.controller.set_size(w, h, self.now_ms);
    }

    /// Applies Aiden focus update.
    pub fn apply_focus(&mut self, focus: DesignViewFocusUpdate) {
        self.controller.apply_focus(focus, self.doc.as_ref(), self.now_ms);
    }

    /// Replaces the document (simulating React rerender with updated canvas).
    pub fn set_doc(&mut self, doc: Option<DesignCanvas>) {
        self.doc = doc;
        self.controller.sync(self.doc.as_ref(), self.pane, self.now_ms);
    }

    /// Replaces stacked pane visibility (simulating `DesignPaneContext` rerender).
    pub fn set_pane(&mut self, pane: DesignPaneState) {
        self.pane = pane;
        self.controller.sync(self.doc.as_ref(), self.pane, self.now_ms);
    }

    /// Unmounts the view and records all emitted reports.
    pub fn unmount(&mut self) {
        let emitted = self.controller.unmount(self.doc.as_ref());
        self.reports.extend(emitted);
    }
}

/// Minimal themed Rune view for [`DesignViewHost`] (exposes active page and visibility in the a11y tree).
///
/// Accepts host-provided [`Pal`] and [`Type`] tokens rather than defaulting appearance.
pub fn design_view_probe(state: &DesignViewHost, pal: &Pal, ty: &Type) -> El {
    let page = state.controller.page_id(state.doc.as_ref()).to_owned();
    let visible = state.controller.visible();
    el().key("design-view-probe")
        .role("region")
        .label("Design view probe")
        .fill(pal.window_base)
        .w_full()
        .h_full()
        .child(text(format!("page:{page} visible:{visible}")).font(ty.small).color(pal.text))
}
