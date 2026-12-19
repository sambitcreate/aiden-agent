//! Ported TS parity tests for `aiden_feature_design_mode::canvas_core`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

#[path = "canvas_core/canvas_adapter_core.rs"]
mod canvas_adapter_core;
#[path = "canvas_core/canvas_controls.rs"]
mod canvas_controls;
#[path = "canvas_core/canvas_focus_requests.rs"]
mod canvas_focus_requests;
#[path = "canvas_core/canvas_history_core.rs"]
mod canvas_history_core;
#[path = "canvas_core/canvas_keymap_core.rs"]
mod canvas_keymap_core;
#[path = "canvas_core/comment_geometry.rs"]
mod comment_geometry;
#[path = "canvas_core/consistency_check.rs"]
mod consistency_check;
#[path = "canvas_core/copy_image.rs"]
mod copy_image;
#[path = "canvas_core/design_board_client.rs"]
mod design_board_client;
#[path = "canvas_core/design_canvas_keymap_core.rs"]
mod design_canvas_keymap_core;
#[path = "canvas_core/direction_chips.rs"]
mod direction_chips;
#[path = "canvas_core/element_chip_store.rs"]
mod element_chip_store;
#[path = "canvas_core/font_availability.rs"]
mod font_availability;
#[path = "canvas_core/handoff_chips.rs"]
mod handoff_chips;
#[path = "canvas_core/layers_core.rs"]
mod layers_core;
#[path = "canvas_core/live_set_core.rs"]
mod live_set_core;
#[path = "canvas_core/measure_geometry.rs"]
mod measure_geometry;
#[path = "canvas_core/rich_text_dom.rs"]
mod rich_text_dom;
