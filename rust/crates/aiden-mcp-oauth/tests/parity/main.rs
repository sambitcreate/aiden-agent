//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::bool_assert_comparison,
    clippy::type_complexity,
    reason = "test helpers fail loudly on malformed fixtures; `let _ =` documents ignored signals in fixtures"
)]

mod fake_oauth_server;
mod grant_fence;
mod mcp_credential_cleanup_core;
mod mcp_field_secrets_core;
mod mcp_oauth_client_metadata;
mod mcp_oauth_flow;
mod mcp_oauth_loopback;
mod mcp_oauth_operation;
mod mcp_oauth_session;
mod mcp_oauth_session_cache;
mod mcp_oauth_store_core;
mod mcp_provider_auth;
mod mcp_provider_auth_core;
mod mcp_remote_transport;
mod socket_inheritance;

mod support;
