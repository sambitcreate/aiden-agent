//! tokio + hyper 1 + tokio-rustls LAN listener, router, auth and revocation fence, ETag/gzip and the SSE cursor pump.
//!
//! Tier 3 headless crate. Stub written by the scaffold; owned and implemented by `w3-server`
//! (docs/plans/rust-rune-port-plan.md, section 2.2).

#![forbid(unsafe_code)]

pub mod access;
pub mod bonjour;
pub mod catalog;
pub mod chat_deletion;
pub mod chats;
pub mod devices;
pub mod fork_summary;
pub mod http;
pub mod loopback_ports;
pub mod router;
pub mod server;
pub mod sse;
pub mod turn_extensions;
pub mod turn_input;
pub mod turn_start;
