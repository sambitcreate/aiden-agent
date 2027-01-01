//! Terminal drawer, split panes, right-click menu, selection action, and close-running dialog.

use std::collections::BTreeMap;

use aiden_icons::lucide;
use aiden_shell::resize::{DragLens, PanelSide, ResizeEvent, ResizeOptions, ResizeOrientation, resize_divider};
use aiden_terminal::{DragPointer, PromptMarkKind, SelectionRange};
use aiden_theme::generated::RADII;
use aiden_ui::FocusExt;
use aiden_ui::Type;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::hover_border;
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, DialogState, MenuEntry, MenuHandlers, MenuItem, alert_dialog,
    dialog_footer, menu as menu_view,
};
use aiden_ui::components::shell::divider_line;
use aiden_ui::motion::Motion;
use aiden_ui::pal::{CLEAR, Pal};
use rune::{
    Anim, Cursor, Drag, El, Key, KeyEvent, Mods, Phase, PointerButton, TextEdit, Tx, col, el, grid, icon, row, text,
    text_input,
};

use crate::grid::{DEFAULT_CELL_H, DEFAULT_CELL_W, TerminalColors};
use crate::retained::{PaneDrawing, PaneIslands, ime_caret};

/// Element keys.
pub const TERMINAL_DRAWER_KEY: &str = "terminal-drawer";
pub const TERMINAL_HEADER_KEY: &str = "terminal-header";
pub const TERMINAL_INPUT_KEY: &str = "terminal-input";
pub const TERMINAL_OUTPUT_KEY: &str = "terminal-output";
pub const TERMINAL_NEW_TAB_KEY: &str = "terminal-new-tab";
pub const TERMINAL_SPLIT_H_KEY: &str = "terminal-split-horizontal";
pub const TERMINAL_SPLIT_V_KEY: &str = "terminal-split-vertical";
pub const TERMINAL_CLEAR_KEY: &str = "terminal-clear";
pub const TERMINAL_MOVE_PLACEMENT_KEY: &str = "terminal-move-placement";
pub const TERMINAL_HIDE_KEY: &str = "terminal-hide";
pub const TERMINAL_EMPTY_NEW_KEY: &str = "terminal-empty-new";
pub const TERMINAL_ADD_TO_CHAT_KEY: &str = "terminal-add-to-chat";
pub const TERMINAL_CONTEXT_MENU_KEY: &str = "terminal-context-menu";
/// The zero-size point the context menu opens from.
pub const TERMINAL_CONTEXT_MENU_ANCHOR_KEY: &str = "terminal-context-menu-anchor";
/// Context menu item ids (`{TERMINAL_CONTEXT_MENU_KEY}-{id}` keys).
pub const MENU_ADD_TO_CHAT: &str = "add-to-chat";
pub const MENU_COPY: &str = "copy";
pub const MENU_PASTE: &str = "paste";
pub const MENU_SELECT_ALL: &str = "select-all";
pub const TERMINAL_CLOSE_DIALOG_KEY: &str = "terminal-close-dialog";
/// Bottom drawer top resize handle (`aria-label="Resize terminal drawer"`).
pub const TERMINAL_RESIZE_HANDLE_KEY: &str = "terminal-resize-handle";
/// Storage key for persisted bottom drawer height (`HEIGHT_STORAGE_KEY`).
pub const TERMINAL_HEIGHT_STORAGE_KEY: &str = "aiden-agent.terminal-height-v2";
/// Preference key for where the terminal shows, `side` or `bottom` (`PLACEMENT_KEY`).
pub const TERMINAL_PLACEMENT_STORAGE_KEY: &str = "aiden-agent.terminal-placement";
/// Find bar element keys.
pub const TERMINAL_FIND_BAR_KEY: &str = "terminal-find-bar";
pub const TERMINAL_FIND_INPUT_KEY: &str = "terminal-find-input";
pub const TERMINAL_FIND_PREV_KEY: &str = "terminal-find-prev";
pub const TERMINAL_FIND_NEXT_KEY: &str = "terminal-find-next";
pub const TERMINAL_FIND_CLOSE_KEY: &str = "terminal-find-close";
pub const TERMINAL_FIND_COUNT_KEY: &str = "terminal-find-count";

/// Minimum bottom drawer height (`MIN_DRAWER_HEIGHT`).
pub const MIN_DRAWER_HEIGHT: f32 = 152.0;
/// Default bottom drawer height (`DEFAULT_DRAWER_HEIGHT`).
pub const DEFAULT_DRAWER_HEIGHT: f32 = 232.0;
/// Maximum fraction of the window height the bottom drawer can occupy (`MAX_DRAWER_RATIO`).
pub const MAX_DRAWER_RATIO: f32 = 0.5;
/// Minimum height reserved for the chat column above the drawer (`MIN_CHAT_HEIGHT`).
pub const MIN_CHAT_HEIGHT: f32 = 320.0;
/// Header bar height (`h-11` = 44 px).
pub const HEADER_HEIGHT: f32 = 44.0;
/// Close exit animation duration (`TERMINAL_DRAWER_EXIT_MS`).
pub const CLOSE_ANIMATION_MS: i64 = 120;
/// Maximum panes in a split group (`MAX_TERMINAL_PANES`).
pub const MAX_TERMINAL_PANES: usize = 4;

/// Maximum bottom drawer height for a given window height (`maxDrawerHeight` in `terminal-drawer.tsx`).
pub fn max_drawer_height(window_height: f32) -> f32 {
    MIN_DRAWER_HEIGHT.max((window_height * MAX_DRAWER_RATIO).floor().min(window_height - MIN_CHAT_HEIGHT))
}

/// Clamps `height` to `[MIN_DRAWER_HEIGHT, max_drawer_height(window_height)]` (`clampHeight`).
pub fn clamp_drawer_height(height: f32, window_height: f32) -> f32 {
    let max = max_drawer_height(window_height);
    if !height.is_finite() {
        return DEFAULT_DRAWER_HEIGHT.clamp(MIN_DRAWER_HEIGHT, max);
    }
    height.round().clamp(MIN_DRAWER_HEIGHT, max)
}

/// Where the terminal drawer is docked (`TerminalPlacement`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerminalPlacement {
    #[default]
    Bottom,
    Side,
}

impl TerminalPlacement {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bottom => "bottom",
            Self::Side => "side",
        }
    }
}

/// Split layout direction (`TerminalSplitDirection`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitDirection {
    #[default]
    Single,
    Horizontal,
    Vertical,
}

/// Context menu state when right-clicking a terminal pane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContextMenuState {
    pub pane_id: usize,
    pub x: f32,
    pub y: f32,
    pub has_selection: bool,
    /// The highlighted row (keyboard or pointer), as `MenuState::highlighted`.
    pub highlighted: Option<usize>,
}

/// The context menu's rows (`terminal-drawer.tsx` `ContextMenuContent`).
pub fn context_menu_entries(has_selection: bool) -> Vec<MenuEntry> {
    vec![
        MenuItem::new(MENU_ADD_TO_CHAT, "Add to chat").disabled(!has_selection).into(),
        MenuItem::new(MENU_COPY, "Copy").disabled(!has_selection).into(),
        MenuItem::new(MENU_PASTE, "Paste").into(),
        MenuEntry::Separator,
        MenuItem::new(MENU_SELECT_ALL, "Select all").into(),
    ]
}

/// Pending close confirmation when a foreground program is running (`TerminalCloseRequest`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingClose {
    pub pane_id: usize,
    pub label: String,
    pub command: String,
}

/// Snapshot of the terminal find bar for rendering.
pub struct TerminalFindProps<'a> {
    pub open: bool,
    pub edit: &'a TextEdit,
    pub match_count_label: String,
    pub has_matches: bool,
}

/// Snapshot of one terminal pane for rendering.
pub struct TerminalPaneView {
    pub id: usize,
    pub label: String,
    pub foreground_command: Option<String>,
    pub cols: u16,
    /// The screen's rows, built by [`crate::GridRowCache`] (unchanged rows keep their `Rc`).
    pub rows: Vec<std::rc::Rc<rune::GridRow>>,
    pub visible_cursor: Option<(u16, u16)>,
    pub visible_text: String,
    pub first_abs_row: usize,
    pub selection: Option<SelectionRange>,
    pub selection_action_visible: bool,
    pub is_mouse_tracking: bool,
    /// Visible OSC 133 prompt marks `(viewport_row_index, kind)`.
    pub visible_marks: Vec<(usize, PromptMarkKind)>,
    /// True when the pointer is over an activatable link with the platform modifier held.
    pub hovered_link_cursor: bool,
}

/// View props for the terminal drawer.
pub struct TerminalDrawerProps<'a> {
    pub placement: TerminalPlacement,
    /// `--terminal-*` colours of the applied appearance.
    pub colors: TerminalColors,
    /// The `terminal.toggle` shortcut as the platform writes it (`⌘J`), if bound.
    pub hide_shortcut: Option<String>,
    pub height: f32,
    /// Current window height (used to clamp the bottom drawer resize handle's max height).
    pub window_height: f32,
    pub closing: bool,
    pub can_open: bool,
    pub split_direction: SplitDirection,
    /// All open tabs (shown in the header tab strip).
    pub tabs: Vec<(usize, String, Option<String>)>,
    /// Visible panes in the current layout (1..=4).
    pub panes: Vec<TerminalPaneView>,
    pub active_pane_id: Option<usize>,
    /// Find bar state for the active terminal.
    pub find: TerminalFindProps<'a>,
}

/// Host trait implemented by `aiden-desktop`'s `App` to handle terminal interactions.
pub trait TerminalHost: Sized + 'static {
    fn terminal_select_pane(&mut self, pane_id: usize, tx: &mut Tx);
    fn terminal_new_tab(&mut self, tx: &mut Tx);
    fn terminal_request_close_pane(&mut self, pane_id: usize, label: String, tx: &mut Tx);
    fn terminal_confirm_close(&mut self, tx: &mut Tx);
    fn terminal_dismiss_close(&mut self, tx: &mut Tx);
    fn terminal_split(&mut self, direction: SplitDirection, tx: &mut Tx);
    fn terminal_clear_active(&mut self, tx: &mut Tx);
    fn terminal_move_placement(&mut self, next: TerminalPlacement, tx: &mut Tx);
    fn terminal_hide(&mut self, tx: &mut Tx);
    fn terminal_handle_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool;
    fn terminal_open_context_menu(&mut self, pane_id: usize, x: f32, y: f32, tx: &mut Tx);
    fn terminal_close_context_menu(&mut self, tx: &mut Tx);
    fn terminal_select_all(&mut self, pane_id: usize, tx: &mut Tx);
    fn terminal_copy_selection(&mut self, pane_id: usize, tx: &mut Tx);
    fn terminal_paste(&mut self, pane_id: usize, tx: &mut Tx);
    fn terminal_add_selection_to_chat(&mut self, pane_id: usize, tx: &mut Tx);
    /// The pane's screen was laid out at `width` x `height` points: fit the terminal to it.
    fn terminal_resize_pane(&mut self, pane_id: usize, width: f32, height: f32, tx: &mut Tx);
    /// A context menu row was chosen (`MENU_*` id).
    fn terminal_menu_select(&mut self, id: &str, tx: &mut Tx);
    /// The pointer entered (`Some`) or left (`None`) a context menu row.
    fn terminal_menu_highlight(&mut self, row: Option<usize>);
    /// A key inside the open context menu (arrows, typeahead, Enter, Escape).
    fn terminal_menu_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool;
    /// Lens into the bottom drawer's active resize drag.
    fn terminal_resize_drag_lens() -> DragLens<Self>;
    /// Handles a resize event from the bottom drawer's top separator handle.
    fn terminal_resize_event(&mut self, event: ResizeEvent, tx: &mut Tx);
    /// Mutable access to the find bar's `TextEdit` buffer.
    fn terminal_find_edit_mut(&mut self) -> &mut TextEdit;
    /// Called after the find input's text changes.
    fn terminal_find_changed(&mut self, tx: &mut Tx);
    /// Advances to the next find match.
    fn terminal_find_next(&mut self, tx: &mut Tx);
    /// Moves to the previous find match.
    fn terminal_find_prev(&mut self, tx: &mut Tx);
    /// Closes the find bar and returns focus to the terminal input.
    fn terminal_find_close(&mut self, tx: &mut Tx);
    /// Primary-button click at grid cell `(col, row)` with keyboard modifiers (link activation).
    fn terminal_click_cell(&mut self, pane_id: usize, col: usize, row: usize, mods: Mods, tx: &mut Tx);
    /// Pointer hovered over grid cell `Some((col, row))` or left the pane (`None`).
    fn terminal_hover_cell(&mut self, pane_id: usize, cell: Option<(usize, usize)>, mods: Mods);
    /// A primary-button drag over the pane's grid, from press to release (text selection).
    fn terminal_select_drag(&mut self, _pane_id: usize, _drag: TerminalSelectDrag, _tx: &mut Tx) {}
    /// A pane's screen as it is now, for [`PaneIslands`]. `None` draws an empty pane.
    fn terminal_pane_drawing(&self, _pane_id: usize) -> Option<PaneDrawing> {
        None
    }
}

/// One step of selecting terminal text with the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TerminalSelectDrag {
    Begin { pointer: DragPointer, clicks: u32 },
    Move(DragPointer),
    End,
}

/// A pane's screen, front to back: the grid, the output log and the prompt marks.
pub(crate) fn pane_screen<H: TerminalHost>(pane: TerminalPaneView, colors: &TerminalColors) -> Vec<El> {
    let pane_id = pane.id;
    let mut screen_el = grid(pane.cols, DEFAULT_CELL_W, DEFAULT_CELL_H, pane.rows)
        .key(format!("terminal-screen-{pane_id}"))
        .w_full()
        .h_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .fill(colors.background)
        // Cells in the default colour have no colour of their own (`grid::row_plan`).
        .color(colors.foreground)
        .on_layout_tx(move |h: &mut H, [_, _, w, hgt], tx| h.terminal_resize_pane(pane_id, w, hgt, tx))
        .on_pointer_move_local(move |h: &mut H, ev, tx| {
            let col = (ev.x.max(0.0) / DEFAULT_CELL_W).floor() as usize;
            let row = (ev.y.max(0.0) / DEFAULT_CELL_H).floor() as usize;
            h.terminal_hover_cell(pane_id, Some((col, row)), tx.mods());
        })
        .on_hover_change(move |h: &mut H, inside, tx| {
            if !inside {
                h.terminal_hover_cell(pane_id, None, tx.mods());
            }
        })
        .on_drag(move |h: &mut H, drag: &mut Drag, tx: &mut Tx| {
            let cell = |at: f32, size: f32| (at.max(0.0) / size).floor() as usize;
            let pointer = DragPointer {
                col: cell(drag.x, DEFAULT_CELL_W),
                row: cell(drag.y, DEFAULT_CELL_H),
                y: drag.y,
                height: drag.h,
            };
            h.terminal_select_drag(
                pane_id,
                match drag.phase {
                    Phase::Down => TerminalSelectDrag::Begin { pointer, clicks: drag.clicks },
                    Phase::Move => TerminalSelectDrag::Move(pointer),
                    Phase::Up => TerminalSelectDrag::End,
                },
                tx,
            );
        })
        .on_any_press(move |h: &mut H, btn: PointerButton, ev, tx| match btn {
            PointerButton::Primary => {
                h.terminal_close_context_menu(tx);
                h.terminal_select_pane(pane_id, tx);
                let col = (ev.x.max(0.0) / DEFAULT_CELL_W).floor() as usize;
                let row = (ev.y.max(0.0) / DEFAULT_CELL_H).floor() as usize;
                h.terminal_click_cell(pane_id, col, row, tx.mods(), tx);
            }
            PointerButton::Secondary => {
                h.terminal_select_pane(pane_id, tx);
                let pos = ev.window();
                h.terminal_open_context_menu(pane_id, pos.x, pos.y, tx);
            }
            _ => {}
        });
    if pane.hovered_link_cursor {
        screen_el = screen_el.cursor(Cursor::Pointer);
    }
    if let Some((col, row)) = pane.visible_cursor {
        screen_el = screen_el.grid_caret(col, row);
    }

    // Zero-size accessible log node so `role("log", "Terminal output")` exposes the exact
    // visible screen text without altering the grid's flush edge geometry.
    let log_el = text(pane.visible_text)
        .key(format!("terminal-output-{pane_id}"))
        .role("log")
        .label("Terminal output")
        .absolute(0.0, 0.0)
        .w(0.0)
        .h(0.0)
        .opacity(0.0);

    let mut children = vec![screen_el, log_el];

    // Subtle 2 px semantic gutter bar on rows with OSC 133 prompt marks. A row that ends one
    // command and prompts for the next shows the later mark. Marks move with their lines, so they
    // come and go at once instead of fading where the line used to be.
    let mut marks = BTreeMap::new();
    for (row_idx, kind) in pane.visible_marks {
        let color = match kind {
            PromptMarkKind::CommandEnd { exit_code: Some(0) } => colors.ansi[2],
            PromptMarkKind::CommandEnd { exit_code: Some(_) } => colors.ansi[1],
            PromptMarkKind::PromptStart => colors.cursor,
            _ => continue,
        };
        marks.insert(row_idx, color);
    }
    children.extend(marks.into_iter().map(|(row_idx, color)| {
        el().key(format!("terminal-mark-{pane_id}-{row_idx}"))
            .absolute(0.0, (row_idx as f32) * DEFAULT_CELL_H)
            .w(2.0)
            .h(DEFAULT_CELL_H)
            .fill(color)
            .a11y_hidden()
            .transition_motion(Anim::INSTANT, Anim::INSTANT)
    }));
    children
}

/// How a drawer's panes are drawn beyond [`TerminalDrawerProps`].
#[derive(Clone, Copy, Debug, Default)]
pub struct TerminalPaneExtras<'a> {
    /// Draws every screen in its own island ([`TerminalHost::terminal_pane_drawing`]) and reads
    /// only the ids and the selection action from [`TerminalDrawerProps::panes`]. Without them the
    /// screens are part of the drawer, which is how a screen reader gets them.
    pub islands: Option<&'a PaneIslands>,
    /// The active pane's cell where the input method composes, if it may.
    pub ime_cell: Option<(u16, u16)>,
}

/// Renders the terminal drawer (`terminal-drawer.tsx`).
pub fn terminal_drawer<H: TerminalHost>(props: TerminalDrawerProps<'_>, p: &Pal, t: &Type, m: &Motion) -> El {
    terminal_drawer_with::<H>(props, TerminalPaneExtras::default(), p, t, m)
}

/// [`terminal_drawer`] with its panes drawn as `extras` say.
pub fn terminal_drawer_with<H: TerminalHost>(
    props: TerminalDrawerProps<'_>,
    extras: TerminalPaneExtras<'_>,
    p: &Pal,
    t: &Type,
    m: &Motion,
) -> El {
    let closing = props.closing;
    let can_split = props.can_open && props.panes.len() < MAX_TERMINAL_PANES && !props.tabs.is_empty();
    let has_active = props.active_pane_id.is_some();

    // `-mx-1 p-1 overflow-x-auto`: the row scrolls sideways, with room for the focus ring.
    let mut tabs_row = row()
        .key("terminal-tabs")
        .role("tablist")
        .label("Terminal tabs")
        .grow(1.0)
        .min_w(0.0)
        .mx(-4.0)
        .padding(4.0)
        .items_center()
        .gap(6.0)
        .scroll_x();

    for (pane_id, label, fg_cmd) in &props.tabs {
        let selected = props.active_pane_id == Some(*pane_id);
        let id = *pane_id;
        let close_id = *pane_id;
        let close_label = label.clone();
        let tab_aria = match fg_cmd {
            Some(cmd) => format!("{label} {cmd}"),
            None => label.clone(),
        };

        let mut tab_btn = row()
            .key(format!("terminal-tab-btn-{id}"))
            .role("button")
            .label(tab_aria)
            .focusable(!closing)
            .items_center()
            .gap(6.0)
            .on_press(move |h: &mut H, tx: &mut Tx| h.terminal_select_pane(id, tx))
            .child(icon(&lucide::SQUARE_TERMINAL, 14.0).color(if selected { p.text } else { p.text2 }).a11y_hidden())
            .child(
                text(label.clone())
                    .font(t.small)
                    .color(if selected { p.text } else { p.text2 })
                    .max_w(112.0)
                    .truncate(),
            );

        // NOTE O-subui7: `aria-current={selected ? "page" : undefined}` (terminal-drawer.tsx).
        if selected {
            tab_btn = tab_btn.current(rune::Current::Page);
        }
        if let Some(cmd) = fg_cmd {
            tab_btn = tab_btn.child(
                row()
                    .items_center()
                    .gap(4.0)
                    .min_w(0.0)
                    .help(format!("Running {cmd}"))
                    .child(el().w(6.0).h(6.0).radius(RADII.pill).fill(p.accent).a11y_hidden())
                    .child(text(cmd.clone()).font(t.small).color(p.text3).max_w(80.0).truncate()),
            );
        }

        let close_btn = Button::<H>::new(format!("terminal-close-tab-{close_id}"), format!("Close {label}"))
            .icon(&lucide::X)
            .icon_only()
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(m.reduced)
            .on_press(move |h: &mut H, tx| h.terminal_request_close_pane(close_id, close_label.clone(), tx))
            .build(p, t);

        let tab_wrap = row()
            .key(format!("terminal-tab-{id}"))
            .items_center()
            .gap(4.0)
            .px(6.0)
            .min_h(28.0)
            .radius(RADII.menu)
            .fill(if selected { p.list_selection } else { CLEAR })
            .child(tab_btn)
            .child(close_btn);

        tabs_row = tabs_row.child(tab_wrap);
    }

    tabs_row = tabs_row.child(
        Button::<H>::new(TERMINAL_NEW_TAB_KEY, "New terminal tab")
            .icon(&lucide::PLUS)
            .icon_only()
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(!props.can_open)
            .reduced(m.reduced)
            .on_press(|h: &mut H, tx| h.terminal_new_tab(tx))
            .build(p, t)
            .help("New terminal tab"),
    );

    let next_placement = match props.placement {
        TerminalPlacement::Bottom => TerminalPlacement::Side,
        TerminalPlacement::Side => TerminalPlacement::Bottom,
    };
    let (move_label, move_title) = match props.placement {
        TerminalPlacement::Bottom => ("Move terminal to side panel", "Move to side panel"),
        TerminalPlacement::Side => ("Move terminal to bottom", "Move to bottom"),
    };
    let hide_title = match &props.hide_shortcut {
        Some(label) => format!("Hide terminal ({label})"),
        None => "Hide terminal".to_owned(),
    };

    let actions = row()
        .key("terminal-actions")
        .items_center()
        .gap(2.0)
        .pl(8.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], p.separator)
        .border_layout()
        .child(
            Button::<H>::new(TERMINAL_SPLIT_H_KEY, "Split terminal horizontally")
                .icon(&lucide::SQUARE_SPLIT_HORIZONTAL)
                .icon_only()
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(!can_split)
                .reduced(m.reduced)
                .on_press(|h: &mut H, tx| h.terminal_split(SplitDirection::Horizontal, tx))
                .build(p, t)
                .help("Split terminal horizontally"),
        )
        .child(
            Button::<H>::new(TERMINAL_SPLIT_V_KEY, "Split terminal vertically")
                .icon(&lucide::SQUARE_SPLIT_VERTICAL)
                .icon_only()
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(!can_split)
                .reduced(m.reduced)
                .on_press(|h: &mut H, tx| h.terminal_split(SplitDirection::Vertical, tx))
                .build(p, t)
                .help("Split terminal vertically"),
        )
        .child(
            Button::<H>::new(TERMINAL_CLEAR_KEY, "Clear terminal view")
                .icon(&lucide::MINUS)
                .icon_only()
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(!has_active)
                .reduced(m.reduced)
                .on_press(|h: &mut H, tx| h.terminal_clear_active(tx))
                .build(p, t)
                .help("Clear terminal view"),
        )
        .child(
            Button::<H>::new(TERMINAL_MOVE_PLACEMENT_KEY, move_label)
                .icon(&lucide::PANEL_RIGHT_OPEN)
                .icon_only()
                .variant(Variant::Transparent)
                .size(Size::Small)
                .reduced(m.reduced)
                .on_press(move |h: &mut H, tx| h.terminal_move_placement(next_placement, tx))
                .build(p, t)
                .help(move_title),
        )
        .child({
            let hide = Button::<H>::new(TERMINAL_HIDE_KEY, "Hide terminal")
                .icon(&lucide::PANEL_BOTTOM_CLOSE)
                .icon_only()
                .variant(Variant::Transparent)
                .size(Size::Small)
                .reduced(m.reduced)
                .on_press(|h: &mut H, tx| h.terminal_hide(tx))
                .build(p, t)
                .help(hide_title);
            match &props.hide_shortcut {
                Some(label) => hide.shortcut_hint(label.clone()),
                None => hide,
            }
        });

    let header = row()
        .key(TERMINAL_HEADER_KEY)
        .w_full()
        .h(HEADER_HEIGHT)
        .shrink()
        .px(12.0)
        .gap(8.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .border_layout()
        .child(tabs_row)
        .child(actions);

    let body = if props.panes.is_empty() {
        col()
            .key("terminal-empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .items_center()
            .justify_center()
            .gap(12.0)
            .px(16.0)
            .child(text("Open a terminal tab to work in this workspace.").font(t.small).color(p.text2))
            .child(
                Button::<H>::new(TERMINAL_EMPTY_NEW_KEY, "New terminal")
                    .icon(&lucide::PLUS)
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .disabled(!props.can_open)
                    .reduced(m.reduced)
                    .on_press(|h: &mut H, tx| h.terminal_new_tab(tx))
                    .build(p, t),
            )
    } else {
        let mut panes_box = match props.split_direction {
            SplitDirection::Vertical => col(),
            SplitDirection::Single | SplitDirection::Horizontal => row(),
        }
        .key("terminal-panes")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(if props.panes.len() > 1 { 1.0 } else { 0.0 })
        .fill(p.separator);

        let multi = props.panes.len() > 1;
        let colors = props.colors;
        for pane in props.panes {
            let pane_id = pane.id;
            let is_active = props.active_pane_id == Some(pane_id);
            let selection_action = pane.selection_action_visible;
            let mut pane_box = el()
                .key(format!("terminal-pane-{pane_id}"))
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .h_full()
                .w_full()
                .fill(colors.background)
                .children(match extras.islands {
                    Some(islands) => vec![islands.view::<H>(pane_id)],
                    None => pane_screen::<H>(pane, &colors),
                });

            // With more than one pane, the active one shows a 2 px focus-ring bar along its top.
            if multi && is_active {
                pane_box = pane_box.child(
                    el().key(format!("terminal-pane-active-{pane_id}"))
                        .absolute(0.0, 0.0)
                        .w_full()
                        .h(2.0)
                        .fill(p.focus_ring)
                        .a11y_hidden(),
                );
            }

            if is_active {
                let input = el()
                    .key(TERMINAL_INPUT_KEY)
                    .role("textbox")
                    .label("Terminal input")
                    .focusable(!closing)
                    .absolute(0.0, 0.0)
                    .w(1.0)
                    .h(1.0)
                    .fill(CLEAR)
                    .focus_default(p)
                    .on_key(|h: &mut H, ev, tx| h.terminal_handle_key(ev, tx));
                pane_box = pane_box.child(input).children(extras.ime_cell.map(ime_caret));
            }

            if selection_action {
                let add_btn = Button::<H>::new(TERMINAL_ADD_TO_CHAT_KEY, "Add to chat")
                    .icon(&lucide::MESSAGE_SQUARE_PLUS)
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .reduced(m.reduced)
                    .on_press(move |h: &mut H, tx| h.terminal_add_selection_to_chat(pane_id, tx))
                    .build(p, t);
                pane_box = pane_box.child(el().absolute(12.0, 12.0).child(add_btn));
            }

            panes_box = panes_box.child(pane_box);
        }
        panes_box
    };

    let mut drawer_el = col()
        .key(TERMINAL_DRAWER_KEY)
        .role("region")
        .label("Terminal")
        .description(props.placement.as_str())
        .w_full()
        .fill(p.popover)
        .child(header);

    if props.find.open {
        let find_input = text_input(props.find.edit, t.small)
            .key(TERMINAL_FIND_INPUT_KEY)
            .label("Find in terminal")
            .single_line()
            .placeholder("Find in terminal", p.text2)
            .caret(p.text, p.list_selection)
            .color(p.text)
            .grow(1.0)
            .on_edit(|h: &mut H| h.terminal_find_edit_mut())
            .on_input_change(|h: &mut H, tx| h.terminal_find_changed(tx))
            .on_input_key(|h: &mut H, ev, tx| match ev.key {
                Key::Escape => {
                    h.terminal_find_close(tx);
                    true
                }
                Key::Enter => {
                    if ev.mods.shift {
                        h.terminal_find_prev(tx);
                    } else {
                        h.terminal_find_next(tx);
                    }
                    true
                }
                _ => false,
            });
        let find_shell = row()
            .key("terminal-find-input-shell")
            .items_center()
            .gap(6.0)
            .h(28.0)
            .w(240.0)
            .px(8.0)
            .radius(RADII.control)
            .border(1.0, p.border_field)
            .hover_border(hover_border(p))
            .fill(p.input)
            .focus_within_flat()
            .child(icon(&lucide::SEARCH, 14.0).color(p.text2).a11y_hidden())
            .child(find_input);

        let mut find_bar = row()
            .key(TERMINAL_FIND_BAR_KEY)
            .role("search")
            .label("Find in terminal")
            .w_full()
            .h(36.0)
            .shrink()
            .px(12.0)
            .gap(6.0)
            .items_center()
            .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
            .border_layout()
            .child(find_shell);

        if !props.find.match_count_label.is_empty() {
            find_bar = find_bar
                .child(text(props.find.match_count_label).key(TERMINAL_FIND_COUNT_KEY).font(t.small).color(p.text2));
        }

        find_bar = find_bar
            .child(
                Button::<H>::new(TERMINAL_FIND_PREV_KEY, "Previous match")
                    .icon(&lucide::CHEVRON_UP)
                    .icon_only()
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(!props.find.has_matches)
                    .reduced(m.reduced)
                    .on_press(|h: &mut H, tx| h.terminal_find_prev(tx))
                    .build(p, t)
                    .help("Previous match"),
            )
            .child(
                Button::<H>::new(TERMINAL_FIND_NEXT_KEY, "Next match")
                    .icon(&lucide::CHEVRON_DOWN)
                    .icon_only()
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(!props.find.has_matches)
                    .reduced(m.reduced)
                    .on_press(|h: &mut H, tx| h.terminal_find_next(tx))
                    .build(p, t)
                    .help("Next match"),
            )
            .child(
                Button::<H>::new(TERMINAL_FIND_CLOSE_KEY, "Close find")
                    .icon(&lucide::X)
                    .icon_only()
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .reduced(m.reduced)
                    .on_press(|h: &mut H, tx| h.terminal_find_close(tx))
                    .build(p, t)
                    .help("Close find"),
            );

        drawer_el = drawer_el.child(find_bar);
    }

    drawer_el = drawer_el.child(body);

    drawer_el = match props.placement {
        TerminalPlacement::Bottom => {
            let max_h = max_drawer_height(props.window_height);
            let opts = ResizeOptions {
                orientation: ResizeOrientation::Horizontal,
                panel: PanelSide::End,
                value: props.height,
                min: MIN_DRAWER_HEIGHT,
                max: max_h,
                disabled: closing,
                collapsible: true,
                rtl: false,
            };
            let line = divider_line(rune::Orientation::Horizontal, 0.0, 0.0, p);
            let handle = resize_divider::<H>(
                TERMINAL_RESIZE_HANDLE_KEY,
                "Resize terminal drawer",
                opts,
                H::terminal_resize_drag_lens(),
                std::rc::Rc::new(|h: &mut H, ev, tx| h.terminal_resize_event(ev, tx)),
                line,
            )
            .absolute(0.0, 0.0)
            .w_full()
            .h(8.0);
            drawer_el
                .h(props.height)
                .shrink()
                .border_sides([1.0, 0.0, 0.0, 0.0], p.separator)
                .border_layout()
                .child(handle)
        }
        TerminalPlacement::Side => drawer_el.grow(1.0).min_h(0.0).h_full(),
    };

    if closing {
        drawer_el = drawer_el.inert();
    }

    drawer_el
}

/// Renders terminal overlays (right-click context menu + close-running confirmation alertdialog).
pub fn terminal_overlay<H: TerminalHost>(
    menu: Option<ContextMenuState>,
    pending_close: Option<&PendingClose>,
    close_dialog_state: &DialogState,
    viewport: (f32, f32),
    p: &Pal,
    t: &Type,
    m: &Motion,
) -> Option<El> {
    if let Some(pending) = pending_close {
        let title = format!("Close {}?", pending.label);
        let desc = format!("{} is still running. Closing the terminal stops it.", pending.command);
        let footer = dialog_footer::<H>(
            DialogActions {
                key: TERMINAL_CLOSE_DIALOG_KEY,
                cancel_label: Some("Cancel"),
                confirm_label: Some("Close terminal"),
                confirm_hidden: false,
                confirm_disabled: false,
                confirm_destructive: true,
                on_cancel: Box::new(|h: &mut H, tx| h.terminal_dismiss_close(tx)),
                on_confirm: Box::new(|h: &mut H, tx| h.terminal_confirm_close(tx)),
            },
            close_dialog_state,
            p,
            t,
        );
        return Some(alert_dialog::<H>(
            AlertFrame {
                key: TERMINAL_CLOSE_DIALOG_KEY,
                title: &title,
                description: Some(&desc),
                layer: DialogLayer::Modal,
                viewport,
            },
            close_dialog_state,
            None,
            footer,
            |h: &mut H, tx| h.terminal_dismiss_close(tx),
            m,
            p,
            t,
        ));
    }

    if let Some(ctx) = menu {
        let entries = context_menu_entries(ctx.has_selection);
        let handlers = MenuHandlers {
            select: std::rc::Rc::new(|h: &mut H, id: &str, tx: &mut Tx| h.terminal_menu_select(id, tx)),
            highlight: std::rc::Rc::new(|h: &mut H, row: Option<usize>| h.terminal_menu_highlight(row)),
            dismiss: Box::new(|h: &mut H, tx: &mut Tx| h.terminal_close_context_menu(tx)),
        };
        let menu_el = menu_view::<H>(
            TERMINAL_CONTEXT_MENU_KEY,
            TERMINAL_CONTEXT_MENU_ANCHOR_KEY,
            &entries,
            ctx.highlighted,
            handlers,
            m,
            p,
            t,
        )
        .label("Terminal menu")
        .focusable(true)
        .no_focus_ring()
        .on_key(|h: &mut H, ev, tx| h.terminal_menu_key(ev, tx));
        // The menu opens at the pointer: a zero-size anchor there, clamped into the window.
        let left = ctx.x.clamp(0.0, viewport.0.max(0.0));
        let top = ctx.y.clamp(0.0, viewport.1.max(0.0));
        return Some(
            el().key("terminal-context-menu-layer")
                .absolute(0.0, 0.0)
                .size(viewport.0, viewport.1)
                .child(el().key(TERMINAL_CONTEXT_MENU_ANCHOR_KEY).absolute(left, top).size(0.0, 0.0))
                .child(menu_el),
        );
    }

    None
}
