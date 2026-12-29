//! Integration tests for the headless server: the phone core loop over real TLS against the
//! fake provider, an Electron-paired device, the profile lease, the do-no-harm write check and
//! the Electron `SingletonLock` hand-off (Rust-only), plus the listener port and TLS renewal
//! cases ported from `main/services/aiden-remote-service.test.ts` (`remote_service`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

#[path = "../../../../crates/aiden-remote-server/tests/parity/client.rs"]
mod client;
mod core_flow;
mod hooks_on_phone;
mod lease;
mod mcp_turn;
mod newer_electron_chat;
mod prompt;
mod push;
#[path = "../../../../crates/aiden-remote-server/tests/parity/push/relay.rs"]
mod push_relay;
mod remote_restart;
mod remote_service;
mod revocation;
mod startup_reaping;
mod stuck_reads;
mod support;
mod turn_admission;
mod usage_and_models;
