//! Parity test harness for `aiden-bot-runtime`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::bool_assert_comparison,
    clippy::manual_let_else,
    clippy::needless_return,
    reason = "parity test assertions"
)]

mod support;

mod active_transcript_watch;
mod approval_analytics;
mod bot_access_request_tool;
mod bot_access_requests;
mod bot_access_target;
mod bot_activity_detail;
mod bot_allow_list;
mod bot_allow_target;
mod bot_app_adapters;
mod bot_approval_judge;
mod bot_approval_tallies;
mod bot_approvals;
mod bot_attention;
mod bot_bridge_turns;
mod bot_browser_handoff;
mod bot_browser_tools;
mod bot_claim_check;
mod bot_computer_candidates;
mod bot_computer_handoff;
mod bot_computer_tools;
mod bot_delete;
mod bot_execution;
mod bot_execution_issues;
mod bot_extension;
mod bot_file_candidates;
mod bot_handoff_notifications;
mod bot_handoff_open;
mod bot_handoff_tool;
mod bot_handoffs;
mod bot_memory_compaction;
mod bot_messages_real_courier;
mod bot_open_work_host_origin;
mod bot_open_work_stop;
mod bot_owner_request;
mod bot_pause;
mod bot_plan_tools;
mod bot_question_tool;
mod bot_questions;
mod bot_reply_silence;
mod images {
    mod requests;
}
mod bot_routine_models_runtime;
mod bot_routine_proposals_tool;
mod bot_run_access;
mod bot_run_watchdog;
mod bot_session_service;
mod bot_settings_changes_tool;
mod bot_sign_in_tool;
mod bot_starter;
mod bot_suggestion_budget;
mod bot_tool_assembly;
mod bot_tool_policy;
mod durable_jobs_service;
mod durable_jobs_store;
mod durable_jobs_support;
mod durable_jobs_worker;
mod electron_session;
mod harness_host;
mod live_projection;
mod mcp {
    mod apps_bot;
}
mod profile_lock;
mod prompt_prefix_stability;
mod sessions {
    mod routine_files;
    mod serve_session_import;
}
mod subagent_bot_runtime;
mod tool_adapter;
mod vision_analysis_tool;
