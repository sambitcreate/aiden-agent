//! Design canvas shell: host IPC contract (`ipc`), view controller (`useDesignView`),
//! sync reducer/runtime (`useDesignCanvas`), unified canvas state controller, and Rune
//! `DesignCanvas` UI view composing the canonical `canvas_core`, `frame_helpers`, `panels`,
//! `nodes`, `inspect`, and `app_actions` modules.

pub mod comments;
pub mod design_canvas_state;
pub mod design_canvas_sync;
pub mod design_canvas_view;
pub mod design_view;
pub mod drawing;
pub mod drawn_nodes;
pub mod format_bar;
pub mod frame_resize;
pub mod images;
pub mod ipc;
pub mod live_feedback;
pub mod page_text;
pub mod present;
pub mod save_notice;
pub mod text_editing;
pub mod tweaks;
