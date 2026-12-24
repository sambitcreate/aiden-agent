#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::type_complexity,
    clippy::let_underscore_must_use,
    clippy::manual_range_contains
)]
//! Parity tests for `aiden-github`.

mod chat_pull_request_chip;
mod chat_pull_request_service;
mod chat_pull_request_store;
mod chat_pull_requests;
mod check_backs;
mod github_api;
mod github_credentials;
mod github_local_repository;
mod github_pause;
mod github_pull_request;
mod github_pull_request_reader;
mod github_replay;
mod github_request_gate;
mod pull_request_create_reconciliation;
mod pull_request_current_resolver;
mod pull_request_follow;
mod pull_request_follow_github;
mod pull_request_follows;
mod support;
mod workspace_pull_request;
