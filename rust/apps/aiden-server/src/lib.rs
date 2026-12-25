//! Headless Remote API server over the Aiden profile: `serve`, `pair` and `status`.
//!
//! Tier 4 app. Serves the v0.1 phone core loop (`aiden-remote-server`) over a profile Electron
//! is not running, with turns on `aiden-chat-orchestration`. See `README.md`.

#![forbid(unsafe_code)]

mod active_bot_turns;
mod bot {
    pub(crate) mod hooks;
}
pub mod bot_routines_proactive;
mod bot_sessions;
pub mod catalog;
pub mod cli;
mod daemon_memory;
pub mod daemon_turns;
pub mod extensions;
mod generation_watchdog;
pub mod guard;
pub mod host;
pub mod one_shot;
pub mod provider_sign_in;
pub mod reachability;
pub mod remote_extensions;
pub mod run_command;
pub mod runtime;
pub mod schedule_cli;
pub mod serve_analytics;
pub mod serve_hosts;
pub mod serve_lifetime;
pub mod serve_parity;
pub mod serve_startup;
pub mod service;
pub mod step_recaps;
mod stopping;
pub mod turns;
