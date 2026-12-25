//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]
#![allow(
    clippy::type_complexity,
    clippy::too_many_arguments,
    clippy::let_underscore_must_use,
    clippy::derivable_impls,
    reason = "test fakes mirror the TS fixtures' callback seams and fire-and-forget gates"
)]

mod aiden_remote_approval_plain_words;
mod aiden_remote_approved_roots;
mod aiden_remote_chat_progress;
mod aiden_remote_chat_progress_agents;
mod aiden_remote_chat_progress_authorize;
mod aiden_remote_chat_summaries;
mod aiden_remote_chats;
mod aiden_remote_chats_attachments;
mod aiden_remote_durable_operation;
mod aiden_remote_files;
mod aiden_remote_git;
mod aiden_remote_host_feed;
mod aiden_remote_host_runs;
mod aiden_remote_lan_hostname;
mod aiden_remote_memory_settings;
mod aiden_remote_opaque_handles;
mod aiden_remote_operation_contract;
mod aiden_remote_pairing;
mod aiden_remote_pairing_request_host;
mod aiden_remote_pairing_requests;
mod aiden_remote_ports;
mod aiden_remote_protocol_host_signals;
mod aiden_remote_revocation;
mod aiden_remote_state;
mod aiden_remote_streams;
mod aiden_remote_workspace_browser;
mod aiden_remote_workspaces;
mod app_proposals;
mod assistant;
mod chat_application_attachments;
mod chat_attach_workspace;
mod chat_input_source;
mod git_clone_held_errors;
mod host_run_registry;
mod host_runs;
mod newer_remote_state;
mod peer_project_clone_host_limits;
mod profile_operations;
mod run_event_projection;
mod scratch_workspace;
mod server_visuals;
mod stream_persistence;
mod support;
mod workspace_application_service;
mod workspace_environment_application_service;
mod workspace_files;
mod workspace_intake;
mod workspace_intake_handlers;
mod workspace_intake_shared;
mod workspace_record_removal;
mod workspace_service_support;

/// Contract revision 74.
mod seamless_sync {
    mod inbox_hints;
    mod run_prompt;
}
