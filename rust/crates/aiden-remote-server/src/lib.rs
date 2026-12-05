//! tokio + hyper 1 + tokio-rustls LAN listener, router, auth and revocation fence, ETag/gzip and the SSE cursor pump.
//!
//! Tier 3 headless crate. Stub written by the scaffold; owned and implemented by `w3-server`
//! (docs/plans/rust-rune-port-plan.md, section 2.2).

#![forbid(unsafe_code)]

pub mod chats;
pub mod devices;
pub mod http;
pub mod router;
pub mod server;
pub mod sse;
