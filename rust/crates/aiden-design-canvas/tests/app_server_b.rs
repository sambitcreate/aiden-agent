//! Integration parity tests for `aiden_design_canvas::app_server_b`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

mod app_server_b {
    pub mod app_routes;
    pub mod app_server_core;
    pub mod app_server_main;
    pub mod app_server_process;
    pub mod app_tool;
    pub mod app_toolchain;
    pub mod background_jobs;
    pub mod design_app_handler;
    pub mod design_app_template;
    pub mod main_harness;
    pub mod mock_app;
    pub mod mock_app_core;
    pub mod mock_route_path;
    pub mod mutation_gate;
    pub mod server_idle;
    pub mod statuses;
}
