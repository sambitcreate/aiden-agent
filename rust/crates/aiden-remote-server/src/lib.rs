//! tokio + hyper 1 + tokio-rustls LAN listener, router, auth and revocation fence, ETag/gzip and the SSE cursor pump.
//!
//! Tier 3 headless crate. Stub written by the scaffold; owned and implemented by `w3-server`
//! (docs/plans/rust-rune-port-plan.md, section 2.2).

#![forbid(unsafe_code)]

pub mod access;
mod agent_routes;
mod app_cards;
pub mod approval_settings;
pub mod background_jobs;
pub mod bonjour;
pub mod bots;
mod capability_refusals;
pub mod catalog;
pub mod chat_deletion;
pub mod chats;
pub mod devices;
pub mod features;
pub mod fork_summary;
pub mod http;
pub mod live_voice;
pub mod loopback_ports;
pub mod progress_events_sse;
pub mod providers;
pub mod push;
pub mod read_aloud;
pub mod router;
pub mod run_events;
pub mod run_records;
pub mod schedules;
pub mod seamless_sync;
pub mod server;
pub mod simulators;
pub mod speech;
pub mod sse;
pub mod tailscale;
pub mod turn_extensions;
pub mod turn_input;
pub mod turn_start;
pub mod workspace_artifacts;
