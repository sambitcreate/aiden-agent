//! Aiden Remote host library: device state and pairing, idempotent operations, run streams and
//! their journal, and the phone projections of chats, workspaces, models and usage. Headless; the
//! HTTP surface lives in `aiden-remote-server`, which talks to the app through the port traits.

#![forbid(unsafe_code)]

pub mod app_proposals;
pub mod approval_card;
pub mod approval_details;
pub mod approved_roots;
pub mod attachments;
pub mod browser;
pub mod chat_progress;
pub mod chat_progress_agents;
pub mod chat_progress_authorize;
pub mod chats;
pub mod client_capabilities;
pub mod error;
pub mod files;
pub mod git;
pub mod handles;
pub mod host_feed;
pub mod host_runs;
pub mod inbox_hints;
pub mod lan_hostname;
pub mod lan_ports;
pub mod memory_settings;
pub mod operations;
pub mod pairing;
pub mod pairing_requests;
pub mod peer_lan_interfaces;
pub mod ports;
pub mod progress_events;
pub mod recaps;
pub mod revocation;
pub mod run_prompt;
pub mod scratch_workspace;
pub mod state;
pub mod streams;
pub mod util;
pub mod visuals;
pub mod workspace_application;
pub mod workspace_files;
pub mod workspace_intake;
pub mod workspace_service;
pub mod workspaces;

/// The pinned-directory environment-file I/O both the host (clone writes) and the peer client
/// (source reads) use (`main/services/peer-project-file-io.ts`).
pub use aiden_worktrees::peer_project_file_io;

/// The credential-free repository identity hosts share (`main/services/repository-identity.ts`).
pub use aiden_git::repository_identity;

pub use error::{HostError, HostResult, ServiceError};
