//! Design mode's window policy in the desktop app: `useDesignLayoutController` and
//! `useDesignWindowPolicy` (`renderer/design/design-layout.tsx`) plus the sidebar scope of
//! `renderer/main/chat-layout.tsx`.
//!
//! [`DesignLayoutState`] holds the rules. [`poll`] runs them as React's effects do: it copies the
//! real sidebar, window and open chat in, lets the state act on what changed, and applies the
//! sidebar, saved preferences and window size it asks for.

use std::collections::{BTreeSet, HashMap};

use aiden_design_canvas::canvas_tools::design_window_core::{
    DESIGN_WIDEN_TARGET, DesignWindow, Rectangle, can_widen_for_design, widened_bounds,
};
use aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource;
use aiden_feature_design_mode::panels::layout::{
    DESIGN_CHAT_MIN_WIDTH, DESIGN_CHAT_WIDTH_STORAGE_KEY, DESIGN_EXPANDED_STORAGE_KEY, DesignCanvasLayout,
    DesignEntrySource, DesignLayoutMode, DesignLayoutState, DesignPane, LAYOUT_DIVIDER_KEY, LayoutChat,
    RESIZE_SETTLE_MS, SIDEBAR_COLLAPSED_BY_DESIGN_STORAGE_KEY, design_chat_max_width, design_mode_banner_view,
};
use aiden_json::{Object, Value};
use aiden_shell::resize::{ResizeDrag, ResizeEvent, ResizeOptions, resize_divider};
use aiden_shell_core::split::SplitEvent;
use aiden_ui::components::shell::divider_line;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col};

use crate::app::App;

/// The wider-window banner's slot under the top bar (`data-design-banner`).
pub const BANNER_SLOT_KEY: &str = "design-mode-banner-slot";
/// The chat column's width cap in design mode: none, so its gutter is the dock's 16 px minimum.
pub const DESIGN_COLUMN_MAX_WIDTH: f32 = 100_000.0;

/// The preferences the layout rules own in `rust-ui-state.json`.
const OWNED_KEYS: [&str; 3] =
    [DESIGN_CHAT_WIDTH_STORAGE_KEY, DESIGN_EXPANDED_STORAGE_KEY, SIDEBAR_COLLAPSED_BY_DESIGN_STORAGE_KEY];

/// The design layout of the main window.
pub struct DesignLayoutHost {
    pub state: DesignLayoutState,
    /// The entry a person just started, whose source decides whether it may make room
    /// (`notePendingDesignEntry`).
    pending_entry: Option<(String, DesignEntrySource)>,
    /// When the window's last resize settles.
    settle_at: Option<i64>,
    /// The owned preferences as last read or written.
    saved: HashMap<String, String>,
    /// Chats whose sidebar shows all workspaces although design mode would scope it. This session only.
    scope_cleared: BTreeSet<String>,
    divider_drag: Option<ResizeDrag>,
    /// The display's work area in tests; the real one otherwise.
    pub work_area_override: Option<Rectangle>,
    /// The size the window was last asked to take.
    pub requested_window_size: Option<(f32, f32)>,
}

impl DesignLayoutHost {
    /// The layout at launch, over the saved UI preferences.
    #[must_use]
    pub fn restore(saved_ui_state: &Object, window_width: f32) -> Self {
        let saved: HashMap<String, String> = OWNED_KEYS
            .iter()
            .filter_map(|key| Some(((*key).to_owned(), saved_ui_state.get(key).and_then(Value::as_str)?.to_owned())))
            .collect();
        Self {
            state: DesignLayoutState::for_window(window_width, saved.clone()),
            pending_entry: None,
            settle_at: None,
            saved,
            scope_cleared: BTreeSet::new(),
            divider_drag: None,
            work_area_override: None,
            requested_window_size: None,
        }
    }

    /// A person started design mode for `chat_id`; the next [`poll`] makes room for it.
    pub fn note_entry(&mut self, chat_id: &str, source: DesignModeSource) {
        let source = match source {
            DesignModeSource::Shortcut => DesignEntrySource::Shortcut,
            DesignModeSource::Slash => DesignEntrySource::Slash,
            // Enter on Aiden's card makes room as the toggle does.
            DesignModeSource::Toggle | DesignModeSource::Card => DesignEntrySource::Toggle,
        };
        self.pending_entry = Some((chat_id.to_owned(), source));
    }

    /// Takes the size the window was asked for, for a host that applies it itself (the test harness).
    pub fn take_window_request(&mut self) -> Option<(f32, f32)> {
        self.requested_window_size.take()
    }
}

/// The main window as widening sees it. Rune reports no position, so the saved one stands in.
struct MainWindow {
    bounds: Rectangle,
    maximized: bool,
    full_screen: bool,
}

impl DesignWindow for MainWindow {
    fn is_destroyed(&self) -> bool {
        false
    }
    fn is_full_screen(&self) -> bool {
        self.full_screen
    }
    fn is_maximized(&self) -> bool {
        self.maximized
    }
    fn get_bounds(&self) -> Rectangle {
        self.bounds
    }
    fn set_bounds(&mut self, bounds: Rectangle, _animate: bool) {
        self.bounds = bounds;
    }
}

fn main_window(app: &App, tx: &Tx) -> MainWindow {
    let (width, height) = app.window_size();
    let (x, y) = app.window_state.saved().bounds.map_or((0, 0), |b| (b.x as i32, b.y as i32));
    MainWindow {
        bounds: Rectangle { x, y, width: width.round() as i32, height: height.round() as i32 },
        maximized: tx.window_maximized(),
        full_screen: app.shell.window_full_screen,
    }
}

/// `screen.getDisplayMatching(bounds).workArea`.
fn work_area_for(app: &App, bounds: Rectangle) -> Rectangle {
    if let Some(area) = app.design_layout.work_area_override {
        return area;
    }
    let area = crate::quick_chat::window::work_area_at(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
    Rectangle { x: area.x, y: area.y, width: area.width, height: area.height }
}

fn can_widen(app: &App, tx: &Tx) -> bool {
    app.design_mode_enabled()
        && can_widen_for_design(Some(&main_window(app, tx)), |b| work_area_for(app, b), DESIGN_WIDEN_TARGET)
}

/// Copies the real sidebar, window width and stacked pane into the layout state.
fn sync_in(app: &mut App) {
    let split = *app.shell.split.state();
    let width = app.viewport().0;
    let open = app.open_chat_id().unwrap_or_default().to_owned();
    let pane = app.design_pane.stacked_pane(&open);
    let state = &mut app.design_layout.state;
    // The layout's own changes are applied before anything else runs, so a difference is the
    // person's (or a narrow window's) and reopening the sidebar takes it back from design mode.
    if state.sidebar.collapsed != split.collapsed {
        state.set_sidebar_collapsed_by_user(split.collapsed);
    }
    state.sidebar.overlaid = split.compact();
    state.sidebar.reserved_width = split.reserved_width();
    state.window_width = width;
    state.container_width = (width - beside_page(&split)).max(0.0);
    state.stacked_pane_by_chat.insert(open, pane);
}

/// What the shell lays out beside the page: the docked sidebar, and the point its divider keeps
/// in every state (`w-[7px]` with `-mx-[3px]`).
fn beside_page(split: &aiden_shell_core::split::SplitState) -> f32 {
    split.reserved_width() + 1.0
}

/// Applies the sidebar and preferences the layout state decided on.
fn sync_out(app: &mut App, tx: &mut Tx) {
    let collapsed = app.design_layout.state.sidebar.collapsed;
    if collapsed != app.shell.split.state().collapsed {
        aiden_shell::split::split_event(app, SplitEvent::SetCollapsed(collapsed), tx);
    }
    let split = *app.shell.split.state();
    let state = &mut app.design_layout.state;
    state.sidebar.reserved_width = split.reserved_width();
    state.container_width = (state.window_width - beside_page(&split)).max(0.0);
    // Histories the state keeps for its own checks; the desktop has no reader for them.
    state.saved_design_modes.clear();
    state.observed_canvas_chats.clear();
    for key in OWNED_KEYS {
        let next = app.design_layout.state.storage.get(key).cloned();
        if next.as_ref() == app.design_layout.saved.get(key) {
            continue;
        }
        match next {
            Some(value) => {
                crate::ui_state::persist(app, key, &value);
                app.design_layout.saved.insert(key.to_owned(), value);
            }
            None => {
                crate::ui_state::remove(app, key);
                app.design_layout.saved.remove(key);
            }
        }
    }
}

/// Runs `change` on the layout state between [`sync_in`] and [`sync_out`], and widens the window
/// when the change asked for that.
fn apply<R>(app: &mut App, tx: &mut Tx, change: impl FnOnce(&mut DesignLayoutState) -> R) -> R {
    sync_in(app);
    let widen = can_widen(app, tx);
    let state = &mut app.design_layout.state;
    state.widen_result = widen;
    let calls = state.widen_calls;
    let out = change(state);
    if state.widen_calls != calls && widen {
        let current = main_window(app, tx).bounds;
        if let Some(next) = widened_bounds(current, work_area_for(app, current), DESIGN_WIDEN_TARGET) {
            let size = (next.width as f32, next.height as f32);
            app.design_layout.requested_window_size = Some(size);
            if app.applied.reduce_motion {
                tx.resize_window_instant(size);
            } else {
                tx.resize_window(size);
            }
        }
    }
    sync_out(app, tx);
    out
}

/// The window resized: the layout re-checks itself once the size holds still.
pub fn window_resized(app: &mut App) {
    app.design_layout.settle_at = Some(app.now() + RESIZE_SETTLE_MS as i64);
}

/// Follows the open chat, design mode and the window. Returns whether to redraw.
pub fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let open = app.open_chat_id().unwrap_or_default().to_owned();
    let on = app.is_open_chat_design_mode_on();
    let mut changed = false;
    let known = &app.design_layout.state;
    let was_on = known.is_design_active();
    let same_chat = known.active_chat_id == open && known.chats.contains_key(&open);
    if !same_chat || was_on != on {
        let source = app.design_layout.pending_entry.take_if(|(chat, _)| *chat == open).map(|(_, source)| source);
        let workspace_id = crate::workspaces::chat_workspace_id(app, &open).unwrap_or_default();
        // Design mode closed the sidebar before the last quit: any other chat opens it again.
        let sidebar_is_owed = app.design_layout.saved.contains_key(SIDEBAR_COLLAPSED_BY_DESIGN_STORAGE_KEY);
        if !was_on && !on && !sidebar_is_owed {
            // Switching between two non-design chats never changes sidebar collapse, window size,
            // or persisted layout storage: record the chat directly without querying displays or
            // triggering a redundant full `App::sync()` + redraw.
            let state = &mut app.design_layout.state;
            state.design_mode_capability = true;
            state
                .chats
                .insert(open.clone(), LayoutChat { id: open.clone(), workspace_id, design_mode: false, bot_id: None });
            state.switch_chat(&open);
            state.can_widen = false;
            app.design_layout.scope_cleared.remove(&open);
        } else {
            apply(app, tx, |state| {
                state.design_mode_capability = true;
                if !same_chat {
                    // A person's entry on the way here still makes room; anything else resizes nothing.
                    let entering = on && source.is_some();
                    let chat =
                        LayoutChat { id: open.clone(), workspace_id, design_mode: on && !entering, bot_id: None };
                    state.chats.insert(open.clone(), chat);
                    state.switch_chat(&open);
                }
                if state.is_design_active() != on {
                    state.set_design_mode(&open, on, source.unwrap_or(DesignEntrySource::External));
                }
            });
            if !on {
                app.design_layout.scope_cleared.remove(&open);
            }
            if !on {
                app.design_layout.state.can_widen = false;
            } else if !was_on && !app.design_layout.state.recheck_sidebar_after_resize {
                app.design_layout.state.can_widen = can_widen(app, tx);
            }
            app.sync();
            changed = true;
        }
    } else if on {
        let collapsed = app.shell.split.state().collapsed;
        if app.design_layout.state.sidebar.collapsed != collapsed {
            apply(app, tx, |_| ());
            changed = true;
        }
    }
    if app.design_layout.pending_entry.as_ref().is_some_and(|(chat, _)| *chat == open && on) {
        // Already in design mode: nothing to make room for.
        app.design_layout.pending_entry = None;
    }
    if let Some(due) = app.design_layout.settle_at {
        let now = app.now();
        if now < due {
            tx.wake_after(std::time::Duration::from_millis((due - now).unsigned_abs().max(1)));
        } else {
            app.design_layout.settle_at = None;
            if on {
                apply(app, tx, |state| {
                    state.notify_resize(state.container_width);
                    state.advance_ms(RESIZE_SETTLE_MS);
                });
                app.design_layout.state.can_widen = can_widen(app, tx);
                changed = true;
            }
        }
    }
    changed
}

/// The split or stacked widths now, over the room beside the sidebar.
#[must_use]
pub fn resolved(app: &App) -> DesignCanvasLayout {
    let container = (app.viewport().0 - beside_page(app.shell.split.state())).max(0.0);
    if !app.is_open_chat_design_mode_on() {
        return DesignCanvasLayout { mode: DesignLayoutMode::Off, chat_width: container, canvas_width: 0.0 };
    }
    aiden_feature_design_mode::panels::layout::resolve_design_canvas_layout(
        Some(app.design_layout.state.preferred_chat_width),
        container,
    )
}

/// Whether the canvas is expanded, or `None` where there is nothing to expand into: outside design
/// mode, or while the sidebar slides over the content.
#[must_use]
pub fn expanded(app: &App) -> Option<bool> {
    let split = app.shell.split.state();
    (app.is_open_chat_design_mode_on() && !split.compact()).then_some(split.collapsed)
}

/// Expand or Minimize canvas (the button and ⇧⌘\).
pub fn toggle_expanded(app: &mut App, tx: &mut Tx) {
    if expanded(app).is_some() {
        apply(app, tx, DesignLayoutState::toggle_expanded);
    }
}

/// The wider-window banner, while the layout is stacked and widening can work.
pub fn banner(app: &App, p: &Pal, t: &Type) -> Option<El> {
    let state = &app.design_layout.state;
    let shown = resolved(app).mode == DesignLayoutMode::Stacked
        && state.can_widen
        && !state.banner_dismissed
        && !state.widen_failed;
    shown.then(|| {
        col().key(BANNER_SLOT_KEY).w_full().px(12.0).pb(8.0).fill(p.background).child(design_mode_banner_view::<App>(
            |app: &mut App, tx| apply(app, tx, DesignLayoutState::trigger_widen),
            |app: &mut App, _tx| app.design_layout.state.dismiss_banner(),
            p,
            t,
        ))
    })
}

/// The divider between the chat and the canvas. Its hit area straddles the edge and takes no
/// room from either side (`DesignChatDivider`).
pub fn divider(layout: DesignCanvasLayout, p: &Pal) -> El {
    let max = design_chat_max_width(layout.chat_width + layout.canvas_width);
    let line = divider_line(rune::Orientation::Vertical, 4.0, 0.0, p);
    resize_divider::<App>(
        LAYOUT_DIVIDER_KEY,
        "Resize chat",
        ResizeOptions::new(layout.chat_width, DESIGN_CHAT_MIN_WIDTH, max),
        |app| &mut app.design_layout.divider_drag,
        std::rc::Rc::new(|app: &mut App, event, tx| match event {
            ResizeEvent::Resize(width) => app.design_layout.state.preferred_chat_width = width,
            ResizeEvent::Commit(width) => apply(app, tx, |state| state.commit_chat_width(width.round())),
            ResizeEvent::Resizing(_) | ResizeEvent::ToggleCollapse => {}
        }),
        line,
    )
    .pin(Some(layout.chat_width - 4.0), Some(0.0), None, Some(0.0))
    .w(8.0)
    .paint_order(1)
}

/// The workspace the open design chat belongs to.
fn design_workspace(app: &App) -> Option<String> {
    let chat = app.open_chat_id().filter(|_| app.is_open_chat_design_mode_on())?;
    crate::workspaces::chat_workspace_id(app, chat)
}

fn scope_is_cleared(app: &App) -> bool {
    app.open_chat_id().is_some_and(|chat| app.design_layout.scope_cleared.contains(chat))
}

/// The workspace the sidebar is scoped to (`scopeWorkspaceId`).
#[must_use]
pub fn sidebar_scope(app: &App) -> Option<String> {
    if scope_is_cleared(app) { None } else { design_workspace(app) }
}

/// The workspace "Show only …" offers back (`restorableScopeWorkspaceId`).
#[must_use]
pub fn restorable_sidebar_scope(app: &App) -> Option<String> {
    if scope_is_cleared(app) { design_workspace(app) } else { None }
}

/// All workspaces (`true`) or only the design chat's (`false`), for this chat until design mode ends.
pub fn set_sidebar_scope_cleared(app: &mut App, cleared: bool) {
    let Some(chat) = app.open_chat_id().map(str::to_owned) else { return };
    if cleared {
        app.design_layout.scope_cleared.insert(chat);
    } else {
        app.design_layout.scope_cleared.remove(&chat);
    }
}

impl App {
    /// The chat column's width cap: the person's chat width, or none beside the canvas.
    #[must_use]
    pub fn chat_column_max_width(&self) -> Option<f32> {
        if self.is_open_chat_design_mode_on() {
            Some(DESIGN_COLUMN_MAX_WIDTH)
        } else {
            self.appearance.chat_width.max_width_px()
        }
    }

    /// The stacked layout shows the canvas in place of the conversation.
    #[must_use]
    pub fn design_canvas_covers_chat(&self) -> bool {
        resolved(self).mode == DesignLayoutMode::Stacked
            && self.open_chat_id().is_some_and(|chat| self.design_pane.stacked_pane(chat) == DesignPane::Canvas)
    }
}

impl aiden_feature_design_mode::canvas_shell::design_canvas_view::HasDesignCanvasShell for App {
    fn shell(&self) -> &aiden_feature_design_mode::canvas_shell::design_canvas_state::DesignCanvasShell {
        &self.design_pane.shell
    }

    fn shell_mut(&mut self) -> &mut aiden_feature_design_mode::canvas_shell::design_canvas_state::DesignCanvasShell {
        &mut self.design_pane.shell
    }

    fn app_chip(&self, pal: &aiden_ui::Pal, ty: &aiden_ui::Type) -> Option<rune::El> {
        crate::view::design_app_chip(self, pal, ty)
    }

    fn canvas_expanded(&self) -> Option<bool> {
        expanded(self)
    }

    fn toggle_canvas_expanded(&mut self, tx: &mut rune::Tx) {
        toggle_expanded(self, tx);
    }
}
