//! Parity suite for `aiden-peer`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::result_large_err,
    clippy::type_complexity,
    reason = "parity test assertions"
)]

mod aiden_remote_service_peer_routes;
mod chat_row;
mod chat_session_control;
mod failure_diagnostics;
mod host_resources;
mod new_chat_targets;
mod peer_bootstrap_transport;
mod peer_bot_sessions;
mod peer_connections;
mod peer_discovery;
mod peer_host_feed_cache;
mod peer_host_feed_state;
mod peer_host_live;
mod peer_host_manager;
mod peer_host_pairing;
mod peer_host_registry;
mod peer_intent_store;
mod peer_intents;
mod peer_lan_addresses;
mod peer_multi_host_acceptance;
mod peer_operation;
mod peer_pairing_client;
mod peer_pairing_handlers;
mod peer_project_clone_handlers;
mod peer_project_clone_shared;
mod peer_project_file_io;
mod peer_project_source;
mod peer_remote_chat_context;
mod peer_remote_chat_control;
mod peer_remote_chat_fork;
mod peer_remote_chat_view;
mod peer_remote_new_chat;
mod peer_run_subscriptions;
mod peer_transport;
mod remote_approval;
mod remote_chat_mapper;
mod remote_chat_support;
mod remote_new_chat;
mod remote_queue_fence;
mod remote_stream_translator;
mod remote_turn_selection;
mod sidebar_remote_groups;
mod support;
