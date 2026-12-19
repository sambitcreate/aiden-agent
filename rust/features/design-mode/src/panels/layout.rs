//! `DesignLayout`, `DesignWorkbench`, `DesignModeBanner`, `DesignPaneSwitch`, and layout math
//! (`renderer/design/design-layout.tsx`, `renderer/lib/environment-panel-layout.ts`,
//! `renderer/components/design-mode-banner.tsx`).

use std::collections::HashMap;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{Choice, segmented};
use aiden_ui::components::text::empty_state;
use aiden_ui::focus::FocusExt;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Key, KeyEvent, Tx, col, el, icon, row, text};

use super::canvas_region::{CanvasPlacement, DESIGN_CANVAS_EMPTY_COPY};

/// Storage key for the Environment panel width.
pub const ENVIRONMENT_WIDTH_STORAGE_KEY: &str = "aiden-agent.environment.width";
/// Storage key for the Design chat column width.
pub const DESIGN_CHAT_WIDTH_STORAGE_KEY: &str = "aiden-agent.design.chat-width";
/// Storage key for sidebar collapsed state (`"1"` / `"0"`).
pub const SIDEBAR_COLLAPSED_STORAGE_KEY: &str = "aiden-agent.sidebar-collapsed";
/// Storage key for whether design mode collapsed the sidebar (stores reserved sidebar width).
pub const SIDEBAR_COLLAPSED_BY_DESIGN_STORAGE_KEY: &str = "aiden-agent.design.sidebar-collapsed-by-design";
/// Storage key for the saved workbench snapshot across design mode / reload.
pub const SAVED_WORKBENCH_STORAGE_KEY: &str = "aiden-agent.design.saved-workbench";
/// Storage key for whether the user left design mode expanded.
pub const DESIGN_EXPANDED_STORAGE_KEY: &str = "aiden-agent.design.expanded";

/// Design chat column width bounds (`360..=560`, default `420`).
pub const DESIGN_CHAT_MIN_WIDTH: f32 = 360.0;
pub const DESIGN_CHAT_MAX_WIDTH: f32 = 560.0;
pub const DESIGN_CHAT_DEFAULT_WIDTH: f32 = 420.0;
/// Minimum canvas width in split mode.
pub const DESIGN_CANVAS_MIN_WIDTH: f32 = 320.0;
/// Minimum content width for split mode (`360 + 320 = 680`).
pub const DESIGN_SPLIT_MIN_WIDTH: f32 = DESIGN_CHAT_MIN_WIDTH + DESIGN_CANVAS_MIN_WIDTH;
/// Target window width when widening for design mode.
pub const DESIGN_WIDEN_TARGET: f32 = 1280.0;
/// Bottom-left dock lane in stacked canvas mode.
pub const STACKED_DOCK_LANE: f32 = 128.0;
/// Fallback sidebar width if an older snapshot lacks the width.
pub const FALLBACK_SIDEBAR_WIDTH: f32 = 272.0;
/// Debounce duration after resize before re-checking sidebar or `canWiden`.
pub const RESIZE_SETTLE_MS: f64 = 150.0;
/// Default sidebar width when open.
pub const DEFAULT_SIDEBAR_WIDTH: f32 = 260.0;

/// Keyboard resize step sizes for the divider.
pub const DIVIDER_STEP_PX: f32 = 16.0;
pub const DIVIDER_SHIFT_STEP_PX: f32 = 40.0;

/// Key of the outer layout container.
pub const LAYOUT_ROOT_KEY: &str = "design-layout-root";
/// Key of the chat column.
pub const LAYOUT_CHAT_COLUMN_KEY: &str = "design-layout-chat-column";
/// Key of the chat body region.
pub const LAYOUT_CHAT_BODY_KEY: &str = "design-layout-chat-body";
/// Key of the resize divider (`role="separator"`, `label="Resize chat"`).
pub const LAYOUT_DIVIDER_KEY: &str = "design-layout-divider";
/// Key of the canvas region inside layout.
pub const LAYOUT_CANVAS_KEY: &str = "design-layout-canvas";
/// Key of the Chat | Canvas radiogroup (`role="radiogroup"`, `label="Design mode view"`).
pub const LAYOUT_PANE_SWITCH_KEY: &str = "design-pane-switch";
/// Key of the Design mode toggle button.
pub const LAYOUT_TOGGLE_KEY: &str = "design-mode-toggle";
/// Key of the Expand / Minimize canvas button.
pub const LAYOUT_EXPAND_KEY: &str = "design-canvas-expand";
/// Key of the Side panel button on the canvas chrome.
pub const LAYOUT_SIDE_PANEL_BTN_KEY: &str = "design-canvas-side-panel-btn";
/// Key of the Widen window button in the banner.
pub const LAYOUT_WIDEN_BTN_KEY: &str = "design-banner-widen";
/// Key of the Dismiss button in the banner.
pub const LAYOUT_DISMISS_BTN_KEY: &str = "design-banner-dismiss";

/// Active layout mode of `DesignLayout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignLayoutMode {
    Off,
    Split,
    Stacked,
}

impl DesignLayoutMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            DesignLayoutMode::Off => "off",
            DesignLayoutMode::Split => "split",
            DesignLayoutMode::Stacked => "stacked",
        }
    }
}

/// Active pane when stacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DesignPane {
    #[default]
    Chat,
    Canvas,
}

impl DesignPane {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            DesignPane::Chat => "chat",
            DesignPane::Canvas => "canvas",
        }
    }
}

/// Resolved split/stacked widths (`DesignCanvasLayout`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DesignCanvasLayout {
    pub mode: DesignLayoutMode,
    pub chat_width: f32,
    pub canvas_width: f32,
}

/// Action taken on a person's explicit entry into design mode (`resolveDesignEntryAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignEntryAction {
    None,
    CollapseSidebar,
    WidenWindow,
}

/// Source of a design mode toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignEntrySource {
    Toggle,
    Shortcut,
    Slash,
    External,
}

/// Resolve chat and canvas widths for `container_width` (`resolveDesignCanvasLayout`).
#[must_use]
pub fn resolve_design_canvas_layout(preferred_chat_width: Option<f32>, container_width: f32) -> DesignCanvasLayout {
    let container = if container_width.is_finite() { container_width.max(0.0) } else { 0.0 };
    let preferred = match preferred_chat_width {
        Some(w) if w.is_finite() => w,
        _ => DESIGN_CHAT_DEFAULT_WIDTH,
    };
    if container < DESIGN_SPLIT_MIN_WIDTH {
        return DesignCanvasLayout { mode: DesignLayoutMode::Stacked, chat_width: container, canvas_width: container };
    }
    let clamped = preferred.clamp(DESIGN_CHAT_MIN_WIDTH, DESIGN_CHAT_MAX_WIDTH);
    let chat_width = clamped.min(container - DESIGN_CANVAS_MIN_WIDTH);
    DesignCanvasLayout { mode: DesignLayoutMode::Split, chat_width, canvas_width: container - chat_width }
}

/// Widest the design chat divider may go in `container_width` (`designChatMaxWidth`).
#[must_use]
pub fn design_chat_max_width(container_width: f32) -> f32 {
    (container_width - DESIGN_CANVAS_MIN_WIDTH).clamp(DESIGN_CHAT_MIN_WIDTH, DESIGN_CHAT_MAX_WIDTH)
}

/// What a person's own entry into design mode may do to make room for the split (`resolveDesignEntryAction`).
#[must_use]
pub fn resolve_design_entry_action(container_width: f32, sidebar_width: f32, can_widen: bool) -> DesignEntryAction {
    if container_width >= DESIGN_SPLIT_MIN_WIDTH {
        return DesignEntryAction::None;
    }
    if sidebar_width > 0.0 && container_width + sidebar_width >= DESIGN_SPLIT_MIN_WIDTH {
        return DesignEntryAction::CollapseSidebar;
    }
    if can_widen { DesignEntryAction::WidenWindow } else { DesignEntryAction::None }
}

/// Saved workbench snapshot (persisted across design mode entry/reload).
#[derive(Debug, Clone, PartialEq)]
pub struct SavedWorkbenchSnapshot {
    pub tab: String,
    pub tools_open: bool,
    pub quick_view_open: bool,
    pub width: f32,
}

/// Chat record tracked by [`DesignLayoutState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutChat {
    pub id: String,
    pub workspace_id: String,
    pub design_mode: bool,
    pub bot_id: Option<String>,
}

/// Environment panel state coordinated with design mode.
#[derive(Debug, Clone)]
pub struct EnvironmentPanelState {
    pub tools_open: bool,
    pub quick_view_open: bool,
    pub tab: String,
    pub width: f32,
    pub dock_right_inset: f32,
    pub per_chat_tab: HashMap<String, String>,
    pub saved_workbench: Option<SavedWorkbenchSnapshot>,
}

impl Default for EnvironmentPanelState {
    fn default() -> Self {
        Self {
            tools_open: false,
            quick_view_open: false,
            tab: "new-tab".to_owned(),
            width: 560.0,
            dock_right_inset: 0.0,
            per_chat_tab: HashMap::new(),
            saved_workbench: None,
        }
    }
}

/// Sidebar state coordinated with design mode (`SplitView`).
#[derive(Debug, Clone)]
pub struct SidebarState {
    pub collapsed: bool,
    pub overlaid: bool,
    pub reserved_width: f32,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self { collapsed: false, overlaid: false, reserved_width: DEFAULT_SIDEBAR_WIDTH }
    }
}

/// Complete host state for [`design_layout_view`], reproducing `DesignWorkbench` + `DesignLayout`
/// + `EnvironmentWorkbench` + `SplitView` sidebar coordination.
#[derive(Debug, Clone)]
pub struct DesignLayoutState {
    pub design_mode_capability: bool,
    pub active_chat_id: String,
    pub chats: HashMap<String, LayoutChat>,
    pub container_width: f32,
    pub window_width: f32,
    pub preferred_chat_width: f32,
    pub drag_start_x: Option<f32>,
    pub drag_start_width: f32,
    pub dragging_divider: bool,
    pub sidebar: SidebarState,
    pub panel: EnvironmentPanelState,
    pub stacked_pane_by_chat: HashMap<String, DesignPane>,
    pub can_widen: bool,
    pub widen_result: bool,
    pub widen_calls: u32,
    pub banner_dismissed: bool,
    pub widen_failed: bool,
    pub recheck_sidebar_after_resize: bool,
    /// Persistent key-value storage mirroring `localStorage`.
    pub storage: HashMap<String, String>,
    /// History of `(chat_id, enabled)` persisted via `chats:setDesignMode`.
    pub saved_design_modes: Vec<(String, bool)>,
    /// History of canvas region mounts `(chat_id, mode)` to verify zero stale renders.
    pub observed_canvas_chats: Vec<String>,
    pending_resize_ms: Option<f64>,
    was_active: bool,
}

impl Default for DesignLayoutState {
    fn default() -> Self {
        let mut chats = HashMap::new();
        for (id, dm, bot) in [
            ("design-chat", true, None),
            ("second-design-chat", true, None),
            ("plain-chat", false, None),
            ("second-plain-chat", false, None),
            ("bot-chat", false, Some("bot-1")),
        ] {
            chats.insert(
                id.to_owned(),
                LayoutChat {
                    id: id.to_owned(),
                    workspace_id: "site".to_owned(),
                    design_mode: dm,
                    bot_id: bot.map(str::to_owned),
                },
            );
        }
        Self {
            design_mode_capability: true,
            active_chat_id: "design-chat".to_owned(),
            chats,
            container_width: 1400.0,
            window_width: 1024.0,
            preferred_chat_width: DESIGN_CHAT_DEFAULT_WIDTH,
            drag_start_x: None,
            drag_start_width: DESIGN_CHAT_DEFAULT_WIDTH,
            dragging_divider: false,
            sidebar: SidebarState::default(),
            panel: EnvironmentPanelState::default(),
            stacked_pane_by_chat: HashMap::new(),
            can_widen: false,
            widen_result: true,
            widen_calls: 0,
            banner_dismissed: false,
            widen_failed: false,
            recheck_sidebar_after_resize: false,
            storage: HashMap::new(),
            saved_design_modes: Vec::new(),
            observed_canvas_chats: Vec::new(),
            pending_resize_ms: None,
            was_active: false,
        }
    }
}

impl DesignLayoutState {
    /// The layout state of a window that has shown no chat yet, over its saved preferences. The
    /// first [`Self::switch_chat`] then settles what an earlier session left behind: anything but
    /// a design chat reopens a sidebar design mode had collapsed.
    #[must_use]
    pub fn for_window(window_width: f32, storage: HashMap<String, String>) -> Self {
        let mut state = Self { window_width, container_width: window_width, storage, ..Self::default() };
        state.chats.clear();
        state.active_chat_id = String::new();
        state.hydrate_from_storage();
        state.was_active = true;
        state
    }

    /// Initialize derived storage/sidebar/panel state before mounting.
    pub fn hydrate_from_storage(&mut self) {
        if let Some(w) = self.storage.get(DESIGN_CHAT_WIDTH_STORAGE_KEY).and_then(|s| s.parse::<f32>().ok())
            && (DESIGN_CHAT_MIN_WIDTH..=DESIGN_CHAT_MAX_WIDTH).contains(&w)
        {
            self.preferred_chat_width = w;
        }
        if let Some(w) = self.storage.get(ENVIRONMENT_WIDTH_STORAGE_KEY).and_then(|s| s.parse::<f32>().ok()) {
            self.panel.width = w;
        }
        if self.storage.get(SIDEBAR_COLLAPSED_STORAGE_KEY).map(String::as_str) == Some("1") {
            self.sidebar.collapsed = true;
            self.sidebar.reserved_width = 0.0;
        }
        if let Some(raw) = self.storage.get(SAVED_WORKBENCH_STORAGE_KEY)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(raw)
        {
            let tab = val.get("tab").and_then(|v| v.as_str()).unwrap_or("files").to_owned();
            let tools_open = val.get("toolsOpen").and_then(|v| v.as_bool()).unwrap_or(false);
            let quick_view_open = val.get("quickViewOpen").and_then(|v| v.as_bool()).unwrap_or(false);
            let width = val.get("width").and_then(|v| v.as_f64()).map_or(560.0, |n| n as f32);
            self.panel.saved_workbench = Some(SavedWorkbenchSnapshot { tab, tools_open, quick_view_open, width });
        }
        self.sidebar.overlaid = self.window_width < 700.0;
        if self.is_design_active() {
            self.panel.tools_open = false;
            self.panel.quick_view_open = false;
            self.was_active = true;
        }
        self.recompute_dock_inset();
    }

    /// Whether the active chat can use design mode (capability on, non-bot chat).
    #[must_use]
    pub fn controls_available(&self) -> bool {
        if !self.design_mode_capability {
            return false;
        }
        self.chats.get(&self.active_chat_id).is_some_and(|c| c.bot_id.is_none())
    }

    /// Whether design mode is currently active on the open chat.
    #[must_use]
    pub fn is_design_active(&self) -> bool {
        self.controls_available() && self.chats.get(&self.active_chat_id).is_some_and(|c| c.design_mode)
    }

    /// Resolved layout geometry (`Off`, `Split`, or `Stacked`).
    #[must_use]
    pub fn resolved_layout(&self) -> DesignCanvasLayout {
        if !self.is_design_active() {
            return DesignCanvasLayout {
                mode: DesignLayoutMode::Off,
                chat_width: self.container_width,
                canvas_width: 0.0,
            };
        }
        resolve_design_canvas_layout(Some(self.preferred_chat_width), self.container_width)
    }

    /// Current layout mode (`off`, `split`, or `stacked`).
    #[must_use]
    pub fn layout_mode(&self) -> DesignLayoutMode {
        self.resolved_layout().mode
    }

    /// Current stacked pane for the active chat.
    #[must_use]
    pub fn active_pane(&self) -> DesignPane {
        self.stacked_pane_by_chat.get(&self.active_chat_id).copied().unwrap_or(DesignPane::Chat)
    }

    /// Set the stacked pane for the active chat.
    pub fn set_pane(&mut self, pane: DesignPane) {
        self.stacked_pane_by_chat.insert(self.active_chat_id.clone(), pane);
        self.recompute_dock_inset();
    }

    /// Whether the wider-window banner is currently visible.
    #[must_use]
    pub fn banner_visible(&self) -> bool {
        self.layout_mode() == DesignLayoutMode::Stacked
            && self.can_widen
            && !self.banner_dismissed
            && !self.widen_failed
    }

    /// Whether Expand / Minimize canvas is available (active design mode and sidebar not overlaid).
    #[must_use]
    pub fn expand_available(&self) -> bool {
        self.is_design_active() && !self.sidebar.overlaid
    }

    /// Whether design mode is currently expanded (sidebar collapsed while active).
    #[must_use]
    pub fn is_expanded(&self) -> bool {
        self.is_design_active() && self.sidebar.collapsed
    }

    /// Show the Environment panel on `tab` for the active chat.
    pub fn show_tools(&mut self, tab: &str) {
        self.panel.tools_open = true;
        self.panel.tab = tab.to_owned();
        self.panel.per_chat_tab.insert(self.active_chat_id.clone(), tab.to_owned());
    }

    /// Show Quick View.
    pub fn show_quick_view(&mut self) {
        self.panel.quick_view_open = true;
    }

    /// Switch the active chat without leaking the canvas to a normal chat.
    pub fn switch_chat(&mut self, next_chat_id: &str) {
        self.active_chat_id = next_chat_id.to_owned();
        let next_active = self.is_design_active();
        if self.was_active && !next_active {
            // Restore workbench panel for the newly opened normal chat.
            self.restore_workbench_for_chat(next_chat_id);
            self.restore_sidebar_if_collapsed_by_design();
            self.banner_dismissed = false;
            self.widen_failed = false;
            self.recheck_sidebar_after_resize = false;
        } else if !self.was_active && next_active {
            // Entering a design chat by switch: close panel (save workbench) without resizing/collapsing sidebar.
            self.capture_workbench_if_open();
            self.panel.tools_open = false;
            self.panel.quick_view_open = false;
        }
        self.was_active = next_active;
        if next_active {
            self.observed_canvas_chats.push(next_chat_id.to_owned());
        }
        self.recompute_dock_inset();
    }

    /// Toggle design mode on the active chat from `source`.
    pub fn set_design_mode(&mut self, chat_id: &str, enabled: bool, source: DesignEntrySource) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.design_mode = enabled;
        }
        if matches!(source, DesignEntrySource::Toggle | DesignEntrySource::Shortcut | DesignEntrySource::Slash) {
            self.saved_design_modes.push((chat_id.to_owned(), enabled));
        }
        if chat_id != self.active_chat_id {
            return;
        }
        let now_active = self.is_design_active();
        if now_active && !self.was_active {
            self.enter_design_mode(source);
        } else if !now_active && self.was_active {
            self.leave_design_mode();
        }
        self.was_active = now_active;
        self.recompute_dock_inset();
    }

    /// Toggle design mode on the open chat via `source` (returns `true` if handled).
    pub fn toggle_design_mode(&mut self, source: DesignEntrySource) -> bool {
        if !self.controls_available() {
            return false;
        }
        let next = !self.is_design_active();
        let chat_id = self.active_chat_id.clone();
        self.set_design_mode(&chat_id, next, source);
        true
    }

    fn capture_workbench_if_open(&mut self) {
        if self.panel.tools_open || self.panel.quick_view_open || self.panel.saved_workbench.is_none() {
            let snap = SavedWorkbenchSnapshot {
                tab: self.panel.tab.clone(),
                tools_open: self.panel.tools_open,
                quick_view_open: self.panel.quick_view_open,
                width: self.panel.width,
            };
            self.panel.saved_workbench = Some(snap.clone());
            self.storage.insert(
                SAVED_WORKBENCH_STORAGE_KEY.to_owned(),
                serde_json::json!({
                    "version": 1,
                    "tab": snap.tab,
                    "toolsOpen": snap.tools_open,
                    "quickViewOpen": snap.quick_view_open,
                    "width": snap.width,
                })
                .to_string(),
            );
        }
    }

    fn restore_workbench_for_chat(&mut self, chat_id: &str) {
        if let Some(snap) = self.panel.saved_workbench.clone() {
            self.panel.tools_open = snap.tools_open;
            self.panel.quick_view_open = snap.quick_view_open;
            self.panel.width = snap.width;
            self.storage.insert(ENVIRONMENT_WIDTH_STORAGE_KEY.to_owned(), format!("{}", snap.width.round() as i64));
            let chat_tab =
                self.panel.per_chat_tab.get(chat_id).cloned().unwrap_or_else(|| {
                    if self.panel.per_chat_tab.is_empty() { snap.tab } else { "new-tab".to_owned() }
                });
            self.panel.tab = chat_tab;
        }
    }

    fn enter_design_mode(&mut self, source: DesignEntrySource) {
        self.capture_workbench_if_open();
        self.panel.tools_open = false;
        self.panel.quick_view_open = false;
        self.banner_dismissed = false;
        self.widen_failed = false;

        let person_entry =
            matches!(source, DesignEntrySource::Toggle | DesignEntrySource::Shortcut | DesignEntrySource::Slash);
        if !person_entry {
            return;
        }
        let sidebar_width =
            if self.sidebar.collapsed || self.sidebar.overlaid { 0.0 } else { self.sidebar.reserved_width };
        let available_container = (self.window_width - sidebar_width).max(0.0);
        if self.read_design_expanded() && !self.sidebar.overlaid {
            if !self.sidebar.collapsed {
                let saved_w = if sidebar_width > 0.0 { sidebar_width } else { FALLBACK_SIDEBAR_WIDTH };
                self.set_sidebar_collapsed_internal(true);
                self.write_sidebar_collapsed_by_design(Some(saved_w));
            }
            return;
        }
        match resolve_design_entry_action(available_container, sidebar_width, true) {
            DesignEntryAction::CollapseSidebar => {
                self.set_sidebar_collapsed_internal(true);
                self.write_sidebar_collapsed_by_design(Some(sidebar_width));
            }
            DesignEntryAction::WidenWindow => {
                self.trigger_widen();
            }
            DesignEntryAction::None => {}
        }
    }

    fn leave_design_mode(&mut self) {
        let chat_id = self.active_chat_id.clone();
        self.restore_workbench_for_chat(&chat_id);
        self.restore_sidebar_if_collapsed_by_design();
        self.banner_dismissed = false;
        self.widen_failed = false;
        self.recheck_sidebar_after_resize = false;
    }

    fn restore_sidebar_if_collapsed_by_design(&mut self) {
        if self.read_sidebar_collapsed_by_design().is_some() {
            self.write_sidebar_collapsed_by_design(None);
            if self.sidebar.collapsed {
                self.set_sidebar_collapsed_internal(false);
            }
        }
    }

    fn set_sidebar_collapsed_internal(&mut self, collapsed: bool) {
        self.sidebar.collapsed = collapsed;
        self.sidebar.reserved_width = if collapsed { 0.0 } else { DEFAULT_SIDEBAR_WIDTH };
        self.storage
            .insert(SIDEBAR_COLLAPSED_STORAGE_KEY.to_owned(), if collapsed { "1".to_owned() } else { "0".to_owned() });
    }

    /// Manual user sidebar toggle (`sidebar.setCollapsed`). Opening by hand clears design-mode ownership.
    pub fn set_sidebar_collapsed_by_user(&mut self, collapsed: bool) {
        let was_collapsed = self.sidebar.collapsed;
        self.set_sidebar_collapsed_internal(collapsed);
        if self.is_design_active() && was_collapsed && !collapsed {
            self.write_design_expanded(false);
            self.write_sidebar_collapsed_by_design(None);
        }
    }

    /// Expand or minimize the canvas (collapses/reopens the sidebar and remembers the choice).
    pub fn set_expanded(&mut self, expanded: bool) -> bool {
        if !self.expand_available() {
            return false;
        }
        self.write_design_expanded(expanded);
        if !expanded {
            self.write_sidebar_collapsed_by_design(None);
            self.set_sidebar_collapsed_internal(false);
            return true;
        }
        if !self.sidebar.collapsed {
            if self.read_sidebar_collapsed_by_design().is_none() {
                let w = if self.sidebar.reserved_width > 0.0 {
                    self.sidebar.reserved_width
                } else {
                    FALLBACK_SIDEBAR_WIDTH
                };
                self.write_sidebar_collapsed_by_design(Some(w));
            }
            self.set_sidebar_collapsed_internal(true);
        }
        true
    }

    /// Toggle Expand / Minimize canvas (`⌘⇧\`). Returns `true` if handled.
    pub fn toggle_expanded(&mut self) -> bool {
        if !self.expand_available() {
            return false;
        }
        let next = !self.is_expanded();
        self.set_expanded(next)
    }

    /// Trigger `app:widenForDesign`.
    pub fn trigger_widen(&mut self) {
        self.widen_calls = self.widen_calls.saturating_add(1);
        if self.widen_result {
            self.recheck_sidebar_after_resize = true;
            self.can_widen = false;
        } else {
            self.widen_failed = true;
        }
    }

    /// Dismiss the wider-window banner.
    pub fn dismiss_banner(&mut self) {
        self.banner_dismissed = true;
    }

    /// Notify a window/container resize; settles after [`RESIZE_SETTLE_MS`].
    pub fn notify_resize(&mut self, new_container_width: f32) {
        self.container_width = new_container_width;
        self.pending_resize_ms = Some(RESIZE_SETTLE_MS);
        self.recompute_dock_inset();
    }

    /// Advance timers for debounced resize settlement.
    pub fn advance_ms(&mut self, ms: f64) {
        if let Some(remaining) = self.pending_resize_ms.take() {
            let left = remaining - ms;
            if left <= 0.0 {
                if self.recheck_sidebar_after_resize {
                    self.recheck_sidebar_after_resize = false;
                    self.recheck_sidebar();
                }
            } else {
                self.pending_resize_ms = Some(left);
            }
        }
    }

    fn recheck_sidebar(&mut self) {
        let Some(sidebar_w) = self.read_sidebar_collapsed_by_design() else {
            return;
        };
        if !self.sidebar.collapsed || self.read_design_expanded() {
            return;
        }
        if self.container_width - sidebar_w >= DESIGN_SPLIT_MIN_WIDTH {
            self.write_sidebar_collapsed_by_design(None);
            self.set_sidebar_collapsed_internal(false);
        }
    }

    /// Begin pointer drag on the chat divider.
    pub fn divider_pointer_down(&mut self, client_x: f32) {
        let layout = self.resolved_layout();
        self.drag_start_x = Some(client_x);
        self.drag_start_width = layout.chat_width;
        self.dragging_divider = false;
    }

    /// Continue pointer drag on the chat divider (updates live width without saving yet).
    pub fn divider_pointer_move(&mut self, client_x: f32) {
        let Some(start_x) = self.drag_start_x else {
            return;
        };
        let delta = client_x - start_x;
        if !self.dragging_divider && delta.abs() < 3.0 {
            return;
        }
        self.dragging_divider = true;
        let max_w = design_chat_max_width(self.container_width);
        self.preferred_chat_width = (self.drag_start_width + delta).clamp(DESIGN_CHAT_MIN_WIDTH, max_w);
        self.recompute_dock_inset();
    }

    /// End pointer drag on the chat divider and save the clamped width to storage.
    pub fn divider_pointer_up(&mut self, client_x: f32) {
        let Some(start_x) = self.drag_start_x.take() else {
            return;
        };
        let delta = client_x - start_x;
        let was_dragging = self.dragging_divider || delta.abs() >= 3.0;
        self.dragging_divider = false;
        if !was_dragging {
            return;
        }
        let max_w = design_chat_max_width(self.container_width);
        let final_w = (self.drag_start_width + delta).clamp(DESIGN_CHAT_MIN_WIDTH, max_w).round();
        self.commit_chat_width(final_w);
    }

    /// Handle a keyboard resize press on the divider. Returns `true` if handled.
    pub fn divider_key(&mut self, key: &Key, shift: bool) -> bool {
        let max_w = design_chat_max_width(self.container_width);
        let current = self.resolved_layout().chat_width;
        let step = if shift { DIVIDER_SHIFT_STEP_PX } else { DIVIDER_STEP_PX };
        let next = match key {
            Key::Right => (current + step).clamp(DESIGN_CHAT_MIN_WIDTH, max_w),
            Key::Left => (current - step).clamp(DESIGN_CHAT_MIN_WIDTH, max_w),
            Key::Home => DESIGN_CHAT_MIN_WIDTH,
            Key::End => max_w,
            _ => return false,
        };
        self.commit_chat_width(next.round());
        true
    }

    /// Keep `width` as the chat column's width and save it.
    pub fn commit_chat_width(&mut self, width: f32) {
        self.preferred_chat_width = width;
        self.storage.insert(DESIGN_CHAT_WIDTH_STORAGE_KEY.to_owned(), format!("{}", width.round() as i64));
        self.recompute_dock_inset();
    }

    /// Handle global keyboard shortcuts (`⌘⇧L` for `design.toggle`, `⌘⇧\` for `design.expand`).
    /// Returns `true` if Aiden consumed the chord.
    pub fn handle_global_shortcut(&mut self, ev: &KeyEvent) -> bool {
        let mod_held = ev.mods.cmd || ev.mods.ctrl;
        if !mod_held || !ev.mods.shift || ev.mods.alt {
            return false;
        }
        match &ev.key {
            Key::Text(s) if s.eq_ignore_ascii_case("l") => self.toggle_design_mode(DesignEntrySource::Shortcut),
            Key::Text(s) if s == "\\" || s == "|" => self.toggle_expanded(),
            _ => false,
        }
    }

    fn recompute_dock_inset(&mut self) {
        let layout = self.resolved_layout();
        self.panel.dock_right_inset = match layout.mode {
            DesignLayoutMode::Off => 0.0,
            DesignLayoutMode::Split => layout.canvas_width,
            DesignLayoutMode::Stacked => match self.active_pane() {
                DesignPane::Canvas => (self.container_width - STACKED_DOCK_LANE).max(0.0),
                DesignPane::Chat => 0.0,
            },
        };
    }

    fn read_design_expanded(&self) -> bool {
        self.storage.get(DESIGN_EXPANDED_STORAGE_KEY).map(String::as_str) == Some("1")
    }

    fn write_design_expanded(&mut self, expanded: bool) {
        if expanded {
            self.storage.insert(DESIGN_EXPANDED_STORAGE_KEY.to_owned(), "1".to_owned());
        } else {
            self.storage.remove(DESIGN_EXPANDED_STORAGE_KEY);
        }
    }

    fn read_sidebar_collapsed_by_design(&self) -> Option<f32> {
        let raw = self.storage.get(SIDEBAR_COLLAPSED_BY_DESIGN_STORAGE_KEY)?;
        let width = raw.parse::<f32>().ok()?;
        Some(if width.is_finite() && width > 1.0 { width } else { FALLBACK_SIDEBAR_WIDTH })
    }

    fn write_sidebar_collapsed_by_design(&mut self, width: Option<f32>) {
        match width {
            Some(w) => {
                self.storage
                    .insert(SIDEBAR_COLLAPSED_BY_DESIGN_STORAGE_KEY.to_owned(), format!("{}", w.round() as i64));
            }
            None => {
                self.storage.remove(SIDEBAR_COLLAPSED_BY_DESIGN_STORAGE_KEY);
            }
        }
    }
}

/// Hooks for [`design_layout_view`].
pub struct DesignLayoutHooks<S> {
    pub state: fn(&S) -> &DesignLayoutState,
    pub state_mut: fn(&mut S) -> &mut DesignLayoutState,
}

/// Build the Rune `El` for `DesignModeBanner`.
pub fn design_mode_banner_view<S: 'static>(
    on_widen: impl Fn(&mut S, &mut Tx) + 'static,
    on_dismiss: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let warn = p.status(Tone::Warning);
    row()
        .key("design-mode-banner")
        .role("status")
        .w_full()
        .items_center()
        .gap(12.0)
        .py(8.0)
        .pl(12.0)
        .pr(8.0)
        .radius(RADII.card)
        .fill(warn.surface)
        .child(icon(&lucide::ARROW_LEFT_RIGHT, 16.0).color(warn.ink).a11y_hidden())
        .child(text("Design mode needs a wider window").font(t.small).color(warn.ink).grow(1.0).min_w(0.0))
        .child(
            Button::<S>::new(LAYOUT_WIDEN_BTN_KEY, "Widen window")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(on_widen)
                .build(p, t),
        )
        .child(
            Button::<S>::new(LAYOUT_DISMISS_BTN_KEY, "Dismiss")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::X)
                .icon_only()
                .on_press(on_dismiss)
                .build(p, t),
        )
}

/// Build the Rune `El` for `DesignLayout` / `DesignWorkbench`.
pub fn design_layout_view<S: 'static>(host: &S, hooks: DesignLayoutHooks<S>, p: &Pal, t: &Type) -> El {
    let st = (hooks.state)(host);
    let state_mut = hooks.state_mut;
    let layout = st.resolved_layout();
    let on = layout.mode != DesignLayoutMode::Off;
    let stacked = layout.mode == DesignLayoutMode::Stacked;
    let pane = st.active_pane();
    let canvas_hidden = stacked && pane == DesignPane::Chat;
    let chat_body_hidden = stacked && pane == DesignPane::Canvas;

    let mut top_bar = row().key("design-layout-top-bar").w_full().h(48.0).items_center().gap(8.0).padding(8.0);
    if st.controls_available() {
        top_bar = top_bar.child(
            Button::<S>::new(LAYOUT_TOGGLE_KEY, "Design mode")
                .variant(Variant::Bar)
                .size(Size::Small)
                .on_press(move |s: &mut S, _tx: &mut Tx| {
                    state_mut(s).toggle_design_mode(DesignEntrySource::Toggle);
                })
                .build(p, t),
        );
    }

    if stacked {
        let choices = [
            Choice { value: "chat".to_owned(), label: "Chat".to_owned() },
            Choice { value: "canvas".to_owned(), label: "Canvas".to_owned() },
        ];
        top_bar = top_bar.child(segmented::<S>(
            LAYOUT_PANE_SWITCH_KEY,
            "Design mode view",
            &choices,
            pane.as_str(),
            move |s: &mut S, val: &str| {
                let next = if val == "canvas" { DesignPane::Canvas } else { DesignPane::Chat };
                state_mut(s).set_pane(next);
            },
            p,
            t,
        ));
    }

    let mut chat_col = col().key(LAYOUT_CHAT_COLUMN_KEY).h_full().min_w(0.0);
    if on && !stacked {
        chat_col = chat_col.w(layout.chat_width);
    } else {
        chat_col = chat_col.grow(1.0);
    }

    let mut chat_body = col().key(LAYOUT_CHAT_BODY_KEY).w_full().grow(1.0).child(
        Button::<S>::new("design-layout-terminal-drawer-btn", "Terminal drawer")
            .variant(Variant::Muted)
            .size(Size::Small)
            .build(p, t),
    );
    if chat_body_hidden {
        chat_body = chat_body.w(0.0).h(0.0).clip_soft(0.0).inert().a11y_hidden();
    }

    let mut inner = col()
        .key(if st.banner_visible() { "design-layout-chat-inner-banner" } else { "design-layout-chat-inner" })
        .w_full()
        .h_full()
        .child(top_bar);
    if st.banner_visible() {
        inner = inner.child(design_mode_banner_view::<S>(
            move |s: &mut S, _tx: &mut Tx| state_mut(s).trigger_widen(),
            move |s: &mut S, _tx: &mut Tx| state_mut(s).dismiss_banner(),
            p,
            t,
        ));
    }
    inner = inner.child(chat_body);
    chat_col = chat_col.child(inner);

    let mut root = row().key(LAYOUT_ROOT_KEY).w(st.container_width).h_full().fill(p.background).child(chat_col);

    if on {
        if !stacked {
            let max_w = design_chat_max_width(st.container_width);
            let divider = el()
                .key(LAYOUT_DIVIDER_KEY)
                .role("separator")
                .label("Resize chat")
                .focusable(true)
                .w(6.0)
                .h_full()
                .fill(p.separator)
                .focus_default(p)
                .help(format!(
                    "min={} max={} now={}",
                    DESIGN_CHAT_MIN_WIDTH as i64, max_w as i64, layout.chat_width as i64
                ))
                .on_key(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| state_mut(s).divider_key(&ev.key, ev.mods.shift));
            root = root.child(divider);
        }

        let placement = if stacked { CanvasPlacement::Stacked } else { CanvasPlacement::Split };
        let mut canvas_chrome = row().w_full().items_center().justify_end().gap(4.0).padding(8.0);
        if st.expand_available() {
            let expanded = st.is_expanded();
            let expand_label = if expanded { "Minimize canvas" } else { "Expand canvas" };
            canvas_chrome = canvas_chrome.child(
                Button::<S>::new(LAYOUT_EXPAND_KEY, expand_label)
                    .variant(Variant::Bar)
                    .size(Size::Small)
                    .on_press(move |s: &mut S, _tx: &mut Tx| {
                        state_mut(s).toggle_expanded();
                    })
                    .build(p, t),
            );
        }
        canvas_chrome = canvas_chrome.child(
            Button::<S>::new(LAYOUT_SIDE_PANEL_BTN_KEY, "Show side panel")
                .variant(Variant::Bar)
                .size(Size::Small)
                .icon(&lucide::PANEL_RIGHT)
                .icon_only()
                .build(p, t),
        );

        let mut canvas_box = col()
            .key(LAYOUT_CANVAS_KEY)
            .h_full()
            .fill(p.background)
            .help(format!("placement={} chat={}", placement.as_str(), st.active_chat_id))
            .child(
                col()
                    .key("design-layout-canvas-landmark")
                    .role("region")
                    .label("Design canvas")
                    .w_full()
                    .h_full()
                    .child(canvas_chrome)
                    .child(el().grow(1.0).w_full().items_center().justify_center().child(empty_state(
                        DESIGN_CANVAS_EMPTY_COPY,
                        None,
                        None,
                        true,
                        p,
                        t,
                    ))),
            );

        if placement == CanvasPlacement::Split {
            canvas_box = canvas_box.w(layout.canvas_width);
        } else if canvas_hidden {
            canvas_box = canvas_box.w(0.0).h(0.0).clip_soft(0.0).inert().a11y_hidden();
        } else {
            canvas_box = canvas_box.w(st.container_width);
        }
        root = root.child(canvas_box);
    }

    root
}
