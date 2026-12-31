//! Ported TS parity tests for `aiden-feature-design-mode::canvas_shell`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

#[path = "canvas_shell/support.rs"]
mod support;

#[path = "canvas_shell/async_ipc.rs"]
mod async_ipc;
#[path = "canvas_shell/canvas_controls.rs"]
mod canvas_controls;
#[path = "canvas_shell/design_canvas.rs"]
mod design_canvas;
#[path = "canvas_shell/discard_unsaved.rs"]
mod discard_unsaved;
#[path = "canvas_shell/frame_presses.rs"]
mod frame_presses;
#[path = "canvas_shell/resize_and_overview.rs"]
mod resize_and_overview;
#[path = "canvas_shell/unification_fixes.rs"]
mod unification_fixes;
#[path = "canvas_shell/use_design_canvas.rs"]
mod use_design_canvas;
#[path = "canvas_shell/use_design_view.rs"]
mod use_design_view;
