//! Ported Playwright specs (nextest `binary(e2e)`, `cargo xtask test --profile e2e`).
//!
//! Each module ports one `tests/e2e/*.spec.ts` file 1:1 over the in-process
//! [`aiden_e2e::AppHarness`]; cases the v0.1 app does not have yet are listed as excluded in
//! the desktop ledger shard with the milestone that owes them.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

mod accessibility;
mod agent_flows;
mod app_controls;
mod chat_follow_bottom;
mod chat_fork;
mod chat_message_queue;
mod chat_shell_interactions;
mod chat_top_bar;
mod chat_top_bar_presence;
mod custom_model_options;
mod cut_off_reply;
mod desktop_flows;
mod diagnostics_production;
mod dialog_motion;
mod draft_agent_chats;
mod environment_focus;
mod extensions_flows;
mod follow_through_lifecycle;
mod guided_setup;
mod interrupted_reply_resume;
mod keep_going_goals;
mod linux_window_controls;
mod lmstudio_chat_attachments;
mod mcp_credential_cleanup;
mod mcp_oauth_sign_in;
mod mcp_provider_auth;
mod mcp_turn;
mod memory_list;
mod menu_and_window;
mod model_call_retry;
mod no_workspace_chat;
mod onboarding_lmstudio;
mod provider_artwork;
mod provider_failure_actions;
mod providers_settings;
mod quick_view_cards;
mod remote_access_lifecycle;
mod remote_desktop_workspace;
mod settings_unification;
mod svg_code_preview;
mod terminal;
mod transcript_image_consent;
mod turn_admission;
mod usage_data;
mod usage_limit_wait;
mod web_search_settings;
mod workspace_approvals;
mod workspace_folder_missing;
mod workspace_panel;
mod worktree_folder_deleted;
