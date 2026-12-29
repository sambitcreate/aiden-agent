//! Headless Design Canvas runtime: store, DESIGN.md, app frames, app server, component boards, tools, and handlers.

#![forbid(unsafe_code)]

pub mod app_frames;
pub mod app_server_a;
pub mod app_server_b;
pub mod canvas_store;
pub mod canvas_tools;
pub mod components;
pub mod design_md;
mod file_change;
mod status_outbox;
