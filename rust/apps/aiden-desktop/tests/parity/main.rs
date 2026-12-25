//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

mod acp_generation_host_feed;
mod agent_approval_card;
mod app_controls_panel;
mod attach_workspace_dialog;
mod chat_first_message_commit;
mod chat_preferences;
mod chat_sidebar_scope;
mod chat_transition;
mod desktop_cli_core;
mod draft_git_menu;
mod early_stop;
mod environment_panel_focus;
mod environment_subagents_contract;
mod external_editors;
mod files_panel;
mod floating_chat_app;
mod git_branch_picker_draft;
mod ipc_stream;
mod main_window_navigation;
mod main_window_options;
mod native_ipc_core;
mod new_chat_workspaces;
mod no_workspace_send;
mod reveal_in_folder;
mod shortcut_registration_core;
mod shortcut_transaction_core;
mod sidebar_view_picker;
mod terminal_context;
mod transcript_images;
mod web_search_key_pool;
mod workspace_application_service;
mod workspace_chip;
mod workspace_file_open_error;
mod workspace_files_sync;
mod workspace_folder_missing_notice;
mod workspace_folder_presence;
mod workspace_menu;
mod workspace_path_display;
