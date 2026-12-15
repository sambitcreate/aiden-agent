#![forbid(unsafe_code)]
//! Desktop IPC/command handlers for Bots.

pub mod bot_access;
pub mod bot_access_requests;
pub mod bot_approvals;
pub mod bot_browser;
pub mod bot_bubbles;
pub mod bot_connector_watches;
pub mod bot_event_routines;
pub mod bot_files;
pub mod bot_handoffs;
pub mod bot_health;
pub mod bot_issues;
pub mod bot_lazy_groups;
pub mod bot_live;
pub mod bot_memory;
pub mod bot_open_work;
pub mod bot_params;
pub mod bot_pause;
pub mod bot_peers;
pub mod bot_pending_changes;
pub mod bot_photo;
pub mod bot_plans;
pub mod bot_questions;
pub mod bot_renderer_errors;
pub mod bot_routine_models;
pub mod bot_rules;
pub mod ipc;
pub mod mount;

pub use aiden_telegram::bot_telegram_handler::AsyncBotMutationGate;
pub use mount::{BotHandlers, BotHandlersBuilder};
