#![forbid(unsafe_code)]
#![allow(
    clippy::type_complexity,
    clippy::let_underscore_must_use,
    clippy::too_many_arguments,
    clippy::redundant_closure,
    clippy::collapsible_if,
    clippy::manual_let_else
)]
//! Bot runtime execution, session service, tool policy/assembly, approvals, handoffs, and harness host.
//!
//! Wave H2A: tool policy, approvals and tallies, access requests, allow-list, hand-offs, questions,
//! plans, sign-in, browser/computer hand-off and tools, and profile locks.

pub mod active_transcript_watch;
pub mod bot_access_authorization;
pub mod bot_access_request_tool;
pub mod bot_access_requests;
pub mod bot_access_target;
pub mod bot_activity;
pub mod bot_activity_detail;
pub mod bot_allow_list;
pub mod bot_allow_target;
pub mod bot_app_adapters;
pub mod bot_approval_judge;
pub mod bot_approval_tallies;
pub mod bot_approvals;
pub mod bot_attention;
pub mod bot_browser_approval;
pub mod bot_browser_handoff;
pub mod bot_browser_service;
pub mod bot_browser_tools;
pub mod bot_browser_types;
pub mod bot_call_decision;
pub mod bot_claim_check;
pub mod bot_command_output;
pub mod bot_compaction;
pub mod bot_computer_approval;
pub mod bot_computer_candidates;
pub mod bot_computer_handoff;
pub mod bot_execution;
pub mod bot_execution_issues;
pub mod bot_execution_scope;
pub mod bot_execution_spending;
pub mod bot_extension;
pub mod bot_file_candidates;
pub mod bot_handoff_notifications;
pub mod bot_handoff_open;
pub mod bot_handoff_tool;
pub mod bot_handoffs;
pub mod bot_input_entry;
pub mod bot_intro;
pub mod bot_legacy_chat_pause;
pub mod bot_linked_work;
pub mod bot_message_sessions;
pub mod bot_owner_request;
pub mod bot_pause_steps;
pub mod bot_peers_source;
pub mod bot_plan_tools;
pub mod bot_question_tool;
pub mod bot_questions;
pub mod bot_reply_silence;
pub mod bot_resume_operations;
pub mod bot_routine_sessions;
pub mod bot_routines_tool;
pub mod bot_run_access;
pub mod bot_run_watchdog;
pub mod bot_session_service;
pub mod bot_sign_in_tool;
pub mod bot_starter;
pub mod bot_suggestion_budget;
pub mod bot_tool_assembly;
pub mod bot_tool_policy;
pub mod connector_calendar_policy;
pub mod contracts;
pub mod durable_harness;
pub mod durable_jobs;
pub mod error;
pub mod harness_host;
pub mod live_projection;
pub mod mcp {
    pub mod apps;
    pub(crate) mod rule_facts;
}
pub mod model_requests;
mod pi_session;
pub mod proactive;
pub mod profile_lock;
pub mod tool_adapter;
pub mod tools;

pub use pi_session::{ServeSessionImport, import_serve_session};
pub use proactive::session_compaction;
pub use proactive::sqlite_preflight;
pub use proactive::tools as bot_proactive_tools;
