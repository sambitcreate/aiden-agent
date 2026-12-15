//! Parity test harness for `aiden-bot-handlers`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::bool_assert_comparison,
    clippy::manual_let_else,
    reason = "parity test assertions"
)]

mod bot_access;
mod bot_access_requests;
mod bot_allowed;
mod bot_browser;
mod bot_bubbles;
mod bot_connector_watches;
mod bot_event_routines;
mod bot_files;
mod bot_handoffs;
mod bot_health;
mod bot_issues;
mod bot_live;
mod bot_memory;
mod bot_open_work;
mod bot_params;
mod bot_pause;
mod bot_peers;
mod bot_pending_changes;
mod bot_plans;
mod bot_questions;
mod bot_renderer_errors;
mod bot_routine_models;
mod bot_rules;
mod bots_contract;
mod bots_platform_contract;
