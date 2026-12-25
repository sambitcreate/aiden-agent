//! v0.6 `aiden serve` host parity integration tests:
//! - `packages/cli/tests/mcp-apps.test.mjs` (7 cases)
//! - `packages/cli/tests/inbox-host.test.mjs` (3 cases)
//! - `packages/cli/tests/workspace-folder-missing.test.mjs` (5 cases)
//! - `packages/cli/tests/background-subagents.test.mjs` (19 cases)

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

#[path = "../../../crates/aiden-remote-server/tests/parity/client.rs"]
mod client;

#[path = "../../../crates/aiden-remote-server/tests/parity/push/relay.rs"]
mod push_relay;

#[path = "serve_hosts/push.rs"]
mod push;

#[path = "serve_hosts/support.rs"]
mod support;

#[path = "serve_hosts/mcp_apps.rs"]
mod mcp_apps;

#[path = "serve_hosts/inbox_host.rs"]
mod inbox_host;

#[path = "serve_hosts/inbox_hints.rs"]
mod inbox_hints;

#[path = "serve_hosts/turn_features.rs"]
mod turn_features;

#[path = "serve_hosts/workspace_folder_missing.rs"]
mod workspace_folder_missing;

#[path = "serve_hosts/workspace_services.rs"]
mod workspace_services;

#[path = "serve_hosts/background_subagents.rs"]
mod background_subagents;

#[path = "serve_hosts/worktree_setup.rs"]
mod worktree_setup;
