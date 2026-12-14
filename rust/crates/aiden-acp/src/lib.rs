#![forbid(unsafe_code)]
//! ACP harness runtime (Google Antigravity) — Wave G (v0.4).

pub mod activity;
pub mod antigravity;
pub mod antigravity_auth;
pub mod client_files;
pub mod connection;
pub mod environment;
pub mod errors;
pub mod generation_host;
pub mod harness;
pub mod host;
pub mod installer;
pub mod launcher;
pub mod mcp_bridge;
pub mod permissions;
pub mod pi_events;
pub mod pid_ledger;
pub mod process;
pub mod prompt;
pub mod protocol;
pub mod provider;
pub mod runtime;
pub mod scratch_directory;
pub mod session_store;
pub mod shared;
pub mod status;
pub mod usage;
