//! Ported TS parity tests for `aiden-design-canvas::canvas_tools`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::field_reassign_with_default
)]

pub(crate) static ANALYTICS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[path = "canvas_tools/app_labels.rs"]
mod app_labels;
#[path = "canvas_tools/app_page_ledger.rs"]
mod app_page_ledger;
#[path = "canvas_tools/artifact_frames.rs"]
mod artifact_frames;
#[path = "canvas_tools/bridge_source.rs"]
mod bridge_source;
#[path = "canvas_tools/canvas_tools_a.rs"]
mod canvas_tools_a;
#[path = "canvas_tools/canvas_tools_b.rs"]
mod canvas_tools_b;
#[path = "canvas_tools/canvas_tools_c.rs"]
mod canvas_tools_c;
#[path = "canvas_tools/canvas_tools_harness.rs"]
mod canvas_tools_harness;
#[path = "canvas_tools/design_canvas_handlers_a.rs"]
mod design_canvas_handlers_a;
#[path = "canvas_tools/design_canvas_handlers_b.rs"]
mod design_canvas_handlers_b;
#[path = "canvas_tools/design_canvas_handlers_c.rs"]
mod design_canvas_handlers_c;
#[path = "canvas_tools/design_canvas_handlers_harness.rs"]
mod design_canvas_handlers_harness;
#[path = "canvas_tools/design_mode_exit.rs"]
mod design_mode_exit;
#[path = "canvas_tools/design_mode_tool.rs"]
mod design_mode_tool;
#[path = "canvas_tools/design_window_core.rs"]
mod design_window_core;
#[path = "canvas_tools/frame_navigation.rs"]
mod frame_navigation;
#[path = "canvas_tools/inspect.rs"]
mod inspect;
#[path = "canvas_tools/js_dom.rs"]
mod js_dom;
#[path = "canvas_tools/mock_home.rs"]
mod mock_home;
#[path = "canvas_tools/sender_resets.rs"]
mod sender_resets;
#[path = "canvas_tools/skill.rs"]
mod skill;
#[path = "canvas_tools/styles_frames.rs"]
mod styles_frames;
#[path = "canvas_tools/text_write.rs"]
mod text_write;
#[path = "canvas_tools/unlisted_chats.rs"]
mod unlisted_chats;
