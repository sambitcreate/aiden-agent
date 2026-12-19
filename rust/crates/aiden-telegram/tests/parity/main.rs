//! Parity test harness for `aiden-telegram`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::field_reassign_with_default,
    reason = "parity tests fail loudly on unexpected Err/None and use concise test structs"
)]

mod bot_reply_outbox;
mod bot_telegram;
mod context_lifecycle_surface_matrix;
mod telegram_activity;
mod telegram_agent_tools;
mod telegram_bot_api;
mod telegram_bot_binding_authority;
mod telegram_bot_binding_platform;
mod telegram_bot_binding_reconciliation;
mod telegram_bot_binding_store;
mod telegram_bot_binding_validation;
mod telegram_bot_chat_lifecycle;
mod telegram_controls;
mod telegram_extension_registry;
mod telegram_inbound;
mod telegram_markdown;
mod telegram_outbound;
mod telegram_ownership;
mod telegram_profile_config;
mod telegram_profile_mutation_fence;
mod telegram_queue;
mod telegram_service_core;
mod telegram_session;
mod telegram_thread_store;
mod telegram_turn;
mod telegram_workspace_core;
mod telegram_workspace_options;
mod transcription_routing;
