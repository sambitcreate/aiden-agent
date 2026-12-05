//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]

mod aiden_app_navigation;
mod app_capabilities;
mod application_lifecycle_core;
mod chat_draft;
mod chat_draft_git_mode;
mod chat_row_context;
mod chat_title_reveal;
mod drafts_support;
mod guarded_history;
mod main_window_navigation;
mod main_window_state_core;
mod renderer_readiness_core;
mod sidebar_organization;
mod sidebar_workspace_groups;
mod startup_ipc_admission;
mod studio_capability_route;
mod studio_routes;
mod use_sidebar_view;
mod window_controls;
