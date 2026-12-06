//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test. `contract` holds the
//! port's own route-table and wire-contract tests (remote.md 4.6), which have no TS twin.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod aiden_remote_access_service;
mod aiden_remote_chat_http;
mod aiden_remote_chat_routes;
mod aiden_remote_chat_summaries_routes;
mod aiden_remote_chat_summaries_service;
mod aiden_remote_chats_fork;
mod aiden_remote_chats_service;
mod aiden_remote_platform_contract;
mod aiden_remote_router;
mod aiden_remote_service;
mod aiden_remote_streams;
mod chats_fixture;
mod client;
mod contract;
mod support;
