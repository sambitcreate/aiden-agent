//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test. `contract` holds the
//! port's own route-table and wire-contract tests (remote.md 4.6), which have no TS twin.

#![allow(
    unused_imports,
    unused_variables,
    unused_mut,
    dead_code,
    clippy::len_zero,
    clippy::clone_on_copy,
    clippy::redundant_closure,
    clippy::redundant_async_block,
    clippy::disallowed_methods,
    clippy::needless_borrows_for_generic_args,
    reason = "parity test helpers mirror the TS suite's callback seams and use wall-clock deadlines for async test streams"
)]
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]
#![allow(
    clippy::type_complexity,
    clippy::too_many_arguments,
    clippy::let_underscore_must_use,
    clippy::derivable_impls,
    reason = "test fakes mirror the TS fixtures' callback seams and fire-and-forget gates"
)]

mod aiden_remote_access_service;
mod aiden_remote_bot_allowed;
mod aiden_remote_bot_files;
mod aiden_remote_bot_handoffs;
mod aiden_remote_bot_open_work;
mod aiden_remote_bot_peers;
mod aiden_remote_bot_routine_models;
mod aiden_remote_bot_session_a;
mod aiden_remote_bot_session_b;
mod aiden_remote_bot_session_c;
mod aiden_remote_bot_session_d;
mod aiden_remote_bot_session_e;
mod aiden_remote_bot_session_f;
mod aiden_remote_bot_session_g;
mod aiden_remote_bot_session_h;
mod aiden_remote_bot_session_i;
mod aiden_remote_bot_session_j;
mod aiden_remote_bot_session_k;
mod aiden_remote_bot_session_review;
mod aiden_remote_bot_session_support;
mod aiden_remote_bot_ux;
mod aiden_remote_bot_watches;
mod aiden_remote_bots;
mod aiden_remote_chat_http;
mod aiden_remote_chat_progress;
mod aiden_remote_chat_routes;
mod aiden_remote_chat_summaries_routes;
mod aiden_remote_chat_summaries_service;
mod aiden_remote_chats_fork;
mod aiden_remote_chats_service;
mod aiden_remote_chats_v03;
mod aiden_remote_chats_v05;
mod aiden_remote_files_http;
mod aiden_remote_live_voice;
mod aiden_remote_models;
mod aiden_remote_pairing_requests_router;
mod aiden_remote_platform_contract;
mod aiden_remote_router;
mod aiden_remote_router_speech;
mod aiden_remote_router_v04;
mod aiden_remote_router_v05;
mod aiden_remote_router_v05_bots;
mod aiden_remote_router_v05_hosts;
mod aiden_remote_service;
mod aiden_remote_simulators;
mod aiden_remote_speech;
mod aiden_remote_streams;
mod aiden_remote_tailscale;
mod aiden_remote_tailscale_route;
mod aiden_remote_workspace_http;
mod app_proposals;
mod bots_fixture;
mod chats_fixture;
mod client;
mod contract;
mod raw_chat_uploads;
mod schedule_triggers_router;
mod spending_handlers;
mod support;

/// Contract revision 74.
mod seamless_sync {
    mod bot_session_replay;
    mod bot_session_stream;
    mod chats_conditional;
    mod router;
}

/// What a phone does with a running chat's helpers, questions and background jobs.
mod phone_control {
    mod agent_routes;
    pub mod background_jobs;
    mod grants;
}

/// The time and connection limits of the Remote server.
mod server_guards {
    mod http_server;
}

/// What a restart of the host keeps.
mod restart {
    mod requests;
}

/// Contract revision 76: alerts on paired phones.
mod push {
    mod client;
    mod events;
    pub mod host;
    pub mod relay;
    pub mod router;
    mod service;
}
