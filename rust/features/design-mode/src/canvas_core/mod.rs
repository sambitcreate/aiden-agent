//! Core canvas controls, keymaps, adapters, history, geometry, chip stores, consistency checks,
//! font availability, board client, copy-image, live set, layers, and rich-text DOM modules for
//! `aiden-feature-design-mode`.

pub mod canvas_adapter;
pub mod canvas_controls;
pub mod canvas_focus_requests;
pub mod canvas_history;
pub mod canvas_keymap;
pub mod canvas_viewport;
pub mod comment_geometry;
pub mod consistency_check;
pub mod copy_image;
pub mod design_board_client;
pub mod design_canvas_keymap;
pub mod direction_chips;
pub mod element_chip_store;
pub mod font_availability;
pub mod handoff_chips;
pub mod item_names;
pub mod layers;
pub mod live_set;
pub mod measure_geometry;
pub mod rich_text_dom;
