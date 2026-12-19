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
mod assistant_dock;
mod browser_environment_destination;
mod chat_draft;
mod chat_draft_git_mode;
mod chat_row_context;
mod chat_title_reveal;
mod close_guard_prompt;
mod command_palette_recent;
mod command_palette_results;
mod desktop_stream_handoff;
mod dock_icon;
mod draft_worktree_seed;
mod drafts_support;
mod environment_panel_layout;
mod environment_panel_state;
mod guarded_history;
mod inbox_dock_badge;
mod inbox_triage;
mod lifecycle_guard;
mod main_window_navigation;
mod main_window_state_core;
mod pill_window_platform;
mod quick_chat_handlers;
mod quick_chat_window_core;
mod quick_view_layout;
mod renderer_crash_recovery;
mod renderer_readiness_core;
mod search_fold;
mod sidebar_inbox;
mod sidebar_inbox_view;
mod sidebar_organization;
mod sidebar_workspace_groups;
mod startup_ipc_admission;
mod studio_capability_route;
mod studio_routes;
mod use_inbox_triage;
mod use_sidebar_view;
mod window_controls;
