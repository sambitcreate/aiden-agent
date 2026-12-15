#![forbid(unsafe_code)]
//! Telegram Bot channel integration: bindings, Bot API, inbound/outbound, markdown, queue, and thread store.

pub mod activity;
pub mod agent_tools;
pub mod binding_authority;
pub mod binding_platform;
pub mod binding_reconciliation;
pub mod binding_store;
pub mod binding_validation;
pub mod bot_api;
pub mod bot_chat_lifecycle;
pub mod bot_reply_outbox;
pub mod bot_telegram_handler;
pub mod config;
pub mod controls;
pub mod direct_runtime;
pub mod extension_registry;
pub mod inbound;
pub mod markdown;
pub mod outbound;
pub mod ownership;
pub mod profile_config;
pub mod profile_mutation_fence;
pub mod queue;
pub mod service_core;
pub mod session;
pub mod telegram_service;
pub mod telegram_turn;
pub mod thread_store;
pub mod types;
pub mod workspace_core;
pub mod workspace_options;
