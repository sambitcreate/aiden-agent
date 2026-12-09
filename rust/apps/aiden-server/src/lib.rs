//! Headless Remote API server over the Aiden profile: `serve`, `pair` and `status`.
//!
//! Tier 4 app. Serves the v0.1 phone core loop (`aiden-remote-server`) over a profile Electron
//! is not running, with turns on `aiden-chat-orchestration`. See `README.md`.

#![forbid(unsafe_code)]

pub mod catalog;
pub mod cli;
pub mod extensions;
pub mod guard;
pub mod host;
pub mod remote_extensions;
pub mod runtime;
pub mod turns;
