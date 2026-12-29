//! Integration tests for `aiden_design_canvas::app_frames` porting all 18 TS test suites under
//! `main/services/design-canvas/app-frames/*.test.ts`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

#[path = "app_frames/app_bridge_main.rs"]
mod app_bridge_main;
#[path = "app_frames/app_bridge_source.rs"]
mod app_bridge_source;
#[path = "app_frames/app_export_core.rs"]
mod app_export_core;
#[path = "app_frames/app_frame_errors.rs"]
mod app_frame_errors;
#[path = "app_frames/app_frame_guard.rs"]
mod app_frame_guard;
#[path = "app_frames/app_frame_registry.rs"]
mod app_frame_registry;
#[path = "app_frames/app_frame_switches.rs"]
mod app_frame_switches;
#[path = "app_frames/app_inspect.rs"]
mod app_inspect;
#[path = "app_frames/app_inspect_core.rs"]
mod app_inspect_core;
#[path = "app_frames/app_network_main.rs"]
mod app_network_main;
#[path = "app_frames/app_network_policy.rs"]
mod app_network_policy;
#[path = "app_frames/app_save_watch.rs"]
mod app_save_watch;
#[path = "app_frames/app_sw_origins.rs"]
mod app_sw_origins;
#[path = "app_frames/element_source.rs"]
mod element_source;
#[path = "app_frames/js_dom.rs"]
mod js_dom;
#[path = "app_frames/react_source_walk.rs"]
mod react_source_walk;
#[path = "app_frames/running_app_origin.rs"]
mod running_app_origin;
#[path = "app_frames/scan_core_source.rs"]
mod scan_core_source;
#[path = "app_frames/tokens_core_source.rs"]
mod tokens_core_source;

/// Waits for work on another thread (a file write, a folder read), which takes real time.
async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..5_000 {
        if done() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    panic!("{what} did not happen in 10 s");
}
