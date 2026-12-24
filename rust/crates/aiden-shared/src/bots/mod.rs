//! Renderer-safe Bot shared contracts (`renderer/shared/bot-*.ts` and `renderer/lib/bot-*.ts`).
//!
//! These modules are pure data, parsers, labels and state machines imported across the desktop,
//! phone clients, server and CLI. They never reach the network or touch a Bot's files.

pub mod access_requests;
pub mod activity;
pub mod bot_live;
pub mod bot_types;
pub mod capabilities;
pub mod computer_noun;
pub mod connections;
pub mod connector_catalog;
pub mod handoffs;
pub mod issues;
pub mod local_pending;
pub mod messages;
pub mod notifications_sync;
pub mod open_work;
pub mod peers;
pub mod peers_api;
pub mod plans;
pub mod presets;
pub mod proactive_read_scope;
pub mod redaction;
pub mod remote_bot_seen;
pub mod routes;
pub mod routine_failure;
pub mod routine_label;
pub mod routine_schedule;

pub use proactive_read_scope as routine_read_scope;
pub mod rules;
pub mod secret_service_errors;
pub mod sidebar_preferences;
pub mod sprite;
pub mod util;
