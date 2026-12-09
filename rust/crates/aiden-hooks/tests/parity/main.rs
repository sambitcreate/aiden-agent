//! Parity tests for `aiden-hooks`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::needless_range_loop,
    reason = "parity test harness"
)]

mod agent_surface_hooks;
mod hook_blocked_prompt;
mod hook_config;
mod hook_dispatcher;
mod hook_handlers;
mod hook_matcher;
mod hook_merge;
mod hook_runner;
mod hook_script_files;
mod hook_service;
mod hooks_settings;
mod hooks_tool;
mod workspace_chat_hooks;
