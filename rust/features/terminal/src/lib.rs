//! Rune terminal drawer and screen grid (`renderer/components/terminal-drawer.tsx`,
//! `integrations.md` §3.2, §3.5).

pub mod grid;
pub mod idle_detach;
pub mod retained;
pub mod view;

pub use grid::{
    DEFAULT_CELL_H, DEFAULT_CELL_W, GridRowCache, GridSource, RowPlan, TerminalColors, build_grid_rows, indexed_color,
    plan_row,
};
pub use idle_detach::{IDLE_DETACH_MS, IdleDetach, KEPT_HIDDEN_TABS, TabRowCaches};
pub use retained::{IME_SETTLE_MS, ImeSyncState, PaneDrawing, PaneIslands, TERMINAL_IME_KEY};
pub use view::{
    CLOSE_ANIMATION_MS, ContextMenuState, DEFAULT_DRAWER_HEIGHT, HEADER_HEIGHT, MAX_DRAWER_RATIO, MAX_TERMINAL_PANES,
    MENU_ADD_TO_CHAT, MENU_COPY, MENU_PASTE, MENU_SELECT_ALL, MIN_CHAT_HEIGHT, MIN_DRAWER_HEIGHT, PendingClose,
    SplitDirection, TERMINAL_ADD_TO_CHAT_KEY, TERMINAL_CLEAR_KEY, TERMINAL_CLOSE_DIALOG_KEY,
    TERMINAL_CONTEXT_MENU_ANCHOR_KEY, TERMINAL_CONTEXT_MENU_KEY, TERMINAL_DRAWER_KEY, TERMINAL_EMPTY_NEW_KEY,
    TERMINAL_FIND_BAR_KEY, TERMINAL_FIND_CLOSE_KEY, TERMINAL_FIND_COUNT_KEY, TERMINAL_FIND_INPUT_KEY,
    TERMINAL_FIND_NEXT_KEY, TERMINAL_FIND_PREV_KEY, TERMINAL_HEADER_KEY, TERMINAL_HEIGHT_STORAGE_KEY,
    TERMINAL_HIDE_KEY, TERMINAL_INPUT_KEY, TERMINAL_MOVE_PLACEMENT_KEY, TERMINAL_NEW_TAB_KEY, TERMINAL_OUTPUT_KEY,
    TERMINAL_PLACEMENT_STORAGE_KEY, TERMINAL_RESIZE_HANDLE_KEY, TERMINAL_SPLIT_H_KEY, TERMINAL_SPLIT_V_KEY,
    TerminalDrawerProps, TerminalFindProps, TerminalHost, TerminalPaneExtras, TerminalPaneView, TerminalPlacement,
    TerminalSelectDrag, clamp_drawer_height, context_menu_entries, max_drawer_height, terminal_drawer,
    terminal_drawer_with, terminal_overlay,
};
