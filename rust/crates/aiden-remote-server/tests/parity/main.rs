//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test. `contract` holds the
//! port's own route-table and wire-contract tests (remote.md 4.6), which have no TS twin.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]
#![allow(
    clippy::type_complexity,
    clippy::too_many_arguments,
    clippy::let_underscore_must_use,
    clippy::derivable_impls,
    reason = "test fakes mirror the TS fixtures' callback seams and fire-and-forget gates"
)]

mod aiden_remote_access_service;
mod aiden_remote_chat_http;
mod aiden_remote_chat_routes;
mod aiden_remote_chat_summaries_routes;
mod aiden_remote_chat_summaries_service;
mod aiden_remote_chats_fork;
mod aiden_remote_chats_service;
mod aiden_remote_chats_v03;
mod aiden_remote_files_http;
mod aiden_remote_live_voice;
mod aiden_remote_models;
mod aiden_remote_pairing_requests_router;
mod aiden_remote_platform_contract;
mod aiden_remote_router;
mod aiden_remote_router_speech;
mod aiden_remote_router_v04;
mod aiden_remote_service;
mod aiden_remote_simulators;
mod aiden_remote_speech;
mod aiden_remote_streams;
mod aiden_remote_tailscale;
mod aiden_remote_tailscale_route;
mod aiden_remote_workspace_http;
mod chats_fixture;
mod client;
mod contract;
mod raw_chat_uploads;
mod support;
