//! Integration parity tests for `aiden_design_canvas::canvas_store`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

#[path = "canvas_store/canvas_config.rs"]
mod canvas_config;
#[path = "canvas_store/canvas_snapshots.rs"]
mod canvas_snapshots;
#[path = "canvas_store/carry.rs"]
mod carry;
#[path = "canvas_store/cleanup.rs"]
mod cleanup;
#[path = "canvas_store/grants.rs"]
mod grants;
#[path = "canvas_store/liveness.rs"]
mod liveness;
#[path = "canvas_store/offer_log.rs"]
mod offer_log;
#[path = "canvas_store/protocol.rs"]
mod protocol;
#[path = "canvas_store/resolve_core.rs"]
mod resolve_core;
#[path = "canvas_store/retired_design_system_offers.rs"]
mod retired_design_system_offers;
#[path = "canvas_store/store.rs"]
mod store;
#[path = "canvas_store/title_follow.rs"]
mod title_follow;
#[path = "canvas_store/views.rs"]
mod views;
#[path = "canvas_store/watch.rs"]
mod watch;
#[path = "canvas_store/written_pages.rs"]
mod written_pages;
#[path = "canvas_store/zoom_gate.rs"]
mod zoom_gate;
