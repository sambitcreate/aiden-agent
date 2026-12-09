//! Ported Playwright specs (nextest `binary(e2e)`, `cargo xtask test --profile e2e`).
//!
//! Each module ports one `tests/e2e/*.spec.ts` file 1:1 over the in-process
//! [`aiden_e2e::AppHarness`]; cases the v0.1 app does not have yet are listed as excluded in
//! the desktop ledger shard with the milestone that owes them.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

mod accessibility;
mod agent_flows;
mod agent_slider_settings;
mod app_controls;
mod approval_auto;
mod approval_rules_settings;
mod assistant_mcp_tool;
mod chat_copy_export;
mod chat_follow_bottom;
mod chat_fork;
mod chat_fork_journal;
mod chat_frozen_head;
mod chat_message_queue;
mod chat_preferences_sticky;
mod chat_shell_interactions;
mod chat_titles;
mod chat_top_bar;
mod chat_top_bar_presence;
mod command_palette;
mod command_palette_contract;
// NOTE R-voice2: composer dictation guards (port of composer-dictation.test.tsx).
mod composer_dictation;
mod crash_reporting;
mod custom_model_options;
mod cut_off_reply;
mod desktop_flows;
mod diagnostics_production;
mod diagnostics_settings;
mod dialog_motion;
mod draft_agent_chats;
mod env_gaps;
mod environment_focus;
mod extensions_flows;
mod floating_chat;
mod follow_through_lifecycle;
mod git_review;
mod git_visual_snaps;
mod github_and_check_backs;
mod goal_loop_wiring;
mod guided_setup;
mod hooks_and_goals;
mod inbox_sidebar;
mod inline_visuals;
mod interrupted_reply_resume;
mod keep_going_goals;
mod keyboard_shortcuts_dialog;
mod linux_window_controls;
mod lmstudio_chat_attachments;
mod managed_worktree_delete_restore;
mod mcp_credential_cleanup;
mod mcp_dependents;
mod mcp_oauth_sign_in;
mod mcp_provider_auth;
mod mcp_turn;
mod memory_list;
mod menu_and_window;
mod model_call_retry;
mod no_workspace_chat;
mod onboarding_lmstudio;
mod owed_turn_approval;
mod provider_artwork;
mod provider_failure_actions;
mod providers_settings;
mod quick_view_cards;
mod read_marks_and_ui_errors;
mod remote_access_lifecycle;
mod remote_desktop_host_feed;
mod remote_desktop_workspace;
mod remote_keep_awake;
mod remote_provider_creation;
mod remote_schedules;
mod remote_window_approval;
mod remote_window_question;
mod scheduled_storage_mcp;
mod scheduled_trigger_book;
mod session_end_on_delete;
mod settings_connectors;
mod settings_unification;
mod skill_analytics;
// NOTE S-final3: the analytics desktop binding (analytics-save-events.test.ts).
mod analytics_save_events;
mod chat_transition_v0_3;
mod quick_chat_approval;
mod svg_code_preview;
mod terminal;
mod transcript_image_consent;
mod turn_admission;
mod usage_data;
mod usage_limit_wait;
mod voice_dictation;
mod voice_settings_gemini_setup;
mod web_search_settings;
mod workspace_approvals;
mod workspace_folder_missing;
mod workspace_panel;
mod workspace_settings;
mod worktree_dialog;
mod worktree_folder_deleted;

/// A snapshot/debug switch (`AIDEN_SNAP_DIR`, `AIDEN_SNAP_DARK`) read through
/// [`aiden_core::EnvSnapshot`] rather than the ambient environment (`clippy.toml` disallows
/// `std::env::var*`).
pub(crate) fn snap_env(key: &str) -> Option<String> {
    aiden_core::EnvSnapshot::capture([key]).get(key).map(str::to_owned)
}
