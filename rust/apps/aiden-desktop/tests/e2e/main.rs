//! Ported Playwright specs (nextest `binary(e2e)`, `cargo xtask test --profile e2e`).
//!
//! Each module ports one `tests/e2e/*.spec.ts` file 1:1 over the in-process
//! [`aiden_e2e::AppHarness`]; cases the v0.1 app does not have yet are listed as excluded in
//! the desktop ledger shard with the milestone that owes them.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

mod accessibility;
#[path = "account/cloud_providers.rs"]
mod account_cloud_providers;
#[path = "account/legacy_keys.rs"]
mod account_legacy_keys;
#[path = "account/sign_in.rs"]
mod account_sign_in;
#[path = "account/spending.rs"]
mod account_spending;
mod acp_chat;
mod activity_files;
mod agent_flows;
mod agent_slider_settings;
mod aiden_mcp_settings;
mod app_commands;
mod app_controls;
mod approval_auto;
mod approval_rules_settings;
mod assistant_mcp_tool;
mod bot_access_requests;
mod bot_browser;
mod bot_computer_tab;
mod bot_computers;
mod bot_connect_card;
mod bot_connector_watches;
mod bot_handoff_own_screen;
mod bot_live_chat;
mod bot_messaging;
mod bot_open_work;
mod bot_peers;
mod bot_plans;
mod bot_routine_models;
mod bot_side_panel;
mod bot_sign_in;
mod bots_persistence;
mod bots_platform_contract;
mod bots_sidebar_panel;
mod bots_starter;
mod chat_copy_export;
mod chat_follow_bottom;
mod chat_fork;
mod chat_fork_journal;
mod chat_frozen_head;
mod chat_image_generation;
mod chat_message_queue;
mod chat_preferences_sticky;
mod chat_shell_interactions;
mod chat_titles;
mod chat_top_bar;
mod chat_top_bar_presence;
#[path = "account/codex_sign_in.rs"]
mod codex_sign_in;
#[path = "command/authorship.rs"]
mod command_authorship;
#[path = "command/output_live.rs"]
mod command_output_live;
mod command_palette;
mod command_palette_contract;
mod command_palette_modes;
// NOTE H1-live: Live voice and app control e2e.
mod compaction_preferences;
mod live_app_control;
mod live_voice;
// NOTE R-voice2: composer dictation guards (port of composer-dictation.test.tsx).
mod composer_dictation;
#[cfg(target_os = "macos")]
mod computer_use_status_probe;
#[path = "computer_use/turn_one.rs"]
mod computer_use_turn_one;
mod context_limits;
mod crash_reporting;
mod custom_model_options;
mod cut_off_reply;
mod desktop_flows;
mod diagnostics_production;
mod diagnostics_settings;
mod dialog_motion;
mod draft_agent_chats;
mod env_gaps;
mod environment_devices_agent;
mod environment_devices_android;
mod environment_devices_features;
mod environment_devices_stream;
mod environment_devices_support;
mod environment_devices_tab;
mod environment_focus;
mod environment_tools;
mod extensions_flows;
mod floating_chat;
mod follow_through_chips;
mod follow_through_lifecycle;
mod gemini_recorded_retry;
mod git_review;
mod git_visual_snaps;
mod github_and_check_backs;
mod goal_loop_wiring;
mod guided_setup;
mod helper_workspace;
mod hooks_and_goals;
mod inbox_sidebar;
mod inline_visuals;
mod interrupted_reply_resume;
mod keep_going_goals;
mod keep_going_goals_computer_use;
mod keyboard_shortcuts_dialog;
mod launch_env;
mod linux_window_controls;
mod lmstudio_chat_attachments;
mod look;
mod look_workbench;
mod managed_worktree;
mod managed_worktree_delete_restore;
mod mcp_credential_cleanup;
mod mcp_dependents;
mod mcp_oauth_sign_in;
mod mcp_provider_auth;
mod mcp_turn;
mod memory_list;
mod menu_and_window;
mod model_call_retry;
mod model_choice;
mod navigation_queue;
mod no_workspace_chat;
mod notice_delivery_wake;
mod onboarding_lmstudio;
mod open_files;
mod owed_turn_approval;
mod page_server;
mod pdf_attachments;
mod peer_project_clone;
mod peer_project_clone_stop;
mod peers_end_to_end;
mod peers_remote_chat;
mod peers_remote_chat_images;
mod peers_remote_new_chat;
mod peers_remote_turn;
mod provider_artwork;
mod provider_failure_actions;
mod providers_settings;
mod quick_view_cards;
mod quitting;
mod read_aloud;
mod read_marks_and_ui_errors;
mod remote_access_lifecycle;
#[path = "remote/chat_deletion.rs"]
mod remote_chat_deletion;
mod remote_connection_popover;
mod remote_desktop_host_feed;
mod remote_desktop_workspace;
#[path = "remote/input_while_starting.rs"]
mod remote_input_while_starting;
mod remote_keep_awake;
#[path = "remote/paired_computer_froze.rs"]
mod remote_paired_computer_froze;
#[path = "remote/person_turns.rs"]
mod remote_person_turns;
#[path = "remote/phone/features.rs"]
mod remote_phone_features;
#[path = "remote/phone/files.rs"]
mod remote_phone_files;
#[path = "remote/phone/forks.rs"]
mod remote_phone_forks;
#[path = "remote/phone/helpers.rs"]
mod remote_phone_helpers;
mod remote_provider_creation;
#[path = "remote/restart_and_media.rs"]
mod remote_restart_and_media;
mod remote_schedules;
mod remote_speech;
mod remote_window_approval;
mod remote_window_question;
mod rounds_off_screen;
#[path = "scheduled/app_default.rs"]
mod scheduled_app_default;
#[path = "scheduled/check_secrets.rs"]
mod scheduled_check_secrets;
#[path = "scheduled/checks.rs"]
mod scheduled_checks;
mod scheduled_storage_mcp;
#[path = "scheduled/trigger_book.rs"]
mod scheduled_trigger_book;
// NOTE H1-webhooks: a task's private link runs it on POST /hooks/tasks/<token>.
#[path = "scheduled/webhooks.rs"]
mod scheduled_webhooks;
mod search_and_read_ranges;
mod self_tools;
mod session_end_on_delete;
mod settings_connectors;
mod settings_simulator_ssh_hosts;
mod settings_unification;
mod shared_databases;
// NOTE H2F-desktop-settings-onboarding-wire: joined desktop ports for simulator-settings.test.tsx.
mod simulator_settings;
mod singleton;
mod skill_analytics;
// NOTE S-final3: the analytics desktop binding (analytics-save-events.test.ts).
mod analytics_save_events;
mod chat_transition_v0_3;
mod chats_that_run_chats;
mod quick_chat_approval;
mod subagent_background;
mod subagent_helper_chat;
mod subagent_pill;
mod subagent_workflows;
mod svg_code_preview;
mod terminal;
mod transcript_image_consent;
mod turn_admission;
mod turn_checkpoints;
mod usage_data;
mod usage_limit_wait;
mod voice_dictation;
mod voice_settings_gemini_setup;
mod web_search_settings;
mod window_waits;
mod workspace_approvals;
mod workspace_artifacts_e2e;
mod workspace_folder_missing;
mod workspace_panel;
mod workspace_settings;
mod worktree_dialog;
mod worktree_folder_deleted;
#[path = "worktree/slow_git.rs"]
mod worktree_slow_git;

/// A snapshot/debug switch (`AIDEN_SNAP_DIR`, `AIDEN_SNAP_DARK`) read through
/// [`aiden_core::EnvSnapshot`] rather than the ambient environment (`clippy.toml` disallows
/// `std::env::var*`).
pub(crate) fn snap_env(key: &str) -> Option<String> {
    aiden_core::EnvSnapshot::capture([key]).get(key).map(str::to_owned)
}

/// Navigates the real Settings UI to `section`: opens Settings if needed, scrolls and clicks its
/// sidebar page button (`nav_key(page.id)`), and clicks its tab (`role="tab"`) when the page has
/// multiple tabs (`UI-08`, #1140).
pub(crate) fn open_settings_section(app: &mut aiden_e2e::AppHarness, section: aiden_settings_core::SettingsSection) {
    use aiden_feature_settings::shell::nav_key;
    use aiden_settings_core::section::{available_settings_pages, page_for, settings_tab_for, settings_tab_label};

    if app.role("navigation", "Settings").is_none() {
        app.click_button("Settings");
        app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    }
    if app.button("Show sidebar").is_some() && app.role("navigation", "Settings").is_none_or(|n| n.info.rect[2] <= 0.5)
    {
        app.click_button("Show sidebar");
        app.pump();
    }
    let page_def = page_for(section);
    let nav_k = nav_key(page_def.id);
    if !app.h.by_key(&nav_k).is_some_and(|n| app.hittable(&n)) {
        let target = nav_k.clone();
        app.h.update(move |_, tx| tx.scroll_into_view(target));
        app.pump();
        app.h.settle();
    }
    app.click_key(&nav_k);
    app.pump();
    let caps = aiden_feature_settings::SettingsHost::settings_capabilities(app.state());
    let pages = available_settings_pages(&caps);
    if let Some(page) = pages.iter().find(|p| p.id == page_def.id)
        && page.tabs.len() > 1
    {
        let target_tab = settings_tab_for(&page.tabs, section);
        let tab_label = settings_tab_label(target_tab);
        app.wait_until(&format!("{tab_label} tab"), |a| a.role("tab", tab_label).is_some());
        app.click_role("tab", tab_label);
        app.pump();
    }
}

/// Whether the disclosure whose summary row is `key` is open.
pub(crate) fn is_expanded(app: &aiden_e2e::AppHarness, key: &str) -> bool {
    app.h.by_key(key).is_some_and(|node| node.info.expanded == Some(true))
}

/// Scrolls `key` into view, waits for the page to rest there and clicks it: a click on a page that
/// still moves only stops it.
pub(crate) fn click_into_view(app: &mut aiden_e2e::AppHarness, key: &str) {
    let target = key.to_owned();
    app.h.update(move |_, tx| tx.scroll_into_view(&target));
    app.pump();
    app.h.settle();
    app.click_key(key);
}

/// On Settings, opens the card whose summary row is `key` and waits for it.
pub(crate) fn open_settings_card(app: &mut aiden_e2e::AppHarness, key: &str) {
    let what = format!("the {key} card");
    app.wait_until(&what, |a| a.h.by_key(key).is_some());
    if !is_expanded(app, key) {
        click_into_view(app, key);
        app.wait_until(&what, |a| is_expanded(a, key));
    }
}

/// Opens Settings → About with its Diagnostics card open.
pub(crate) fn open_diagnostics(app: &mut aiden_e2e::AppHarness) {
    open_settings_section(app, aiden_settings_core::SettingsSection::About);
    open_settings_card(app, aiden_feature_settings::about::DIAGNOSTICS_KEY);
    app.wait_until("the diagnostics controls", |a| a.has_text_containing("Nothing is uploaded automatically."));
}

/// On Settings → Connectors, opens a saved connector's page and its Advanced card, which holds
/// Edit; Remove is under it.
pub(crate) fn open_connector_advanced(app: &mut aiden_e2e::AppHarness, server_id: &str) {
    use aiden_feature_settings::mcp::{detail::MCP_DETAIL_ADVANCED_KEY, view::connector_tile_key};

    let into_view = |app: &mut aiden_e2e::AppHarness, key: &str| {
        let target = key.to_owned();
        app.h.update(move |_, tx| tx.scroll_into_view(&target));
        app.pump();
        app.h.settle();
    };
    app.click_key(&connector_tile_key(server_id));
    app.wait_until("the connector's page", |a| a.h.by_key(MCP_DETAIL_ADVANCED_KEY).is_some());
    into_view(app, MCP_DETAIL_ADVANCED_KEY);
    app.click_key(MCP_DETAIL_ADVANCED_KEY);
    app.wait_until("Advanced to open", |a| is_expanded(a, MCP_DETAIL_ADVANCED_KEY));
    into_view(app, &format!("mcp-remove-{server_id}"));
}
mod assistant_scheduled_profile;
mod attachments_contract;
mod automation_runtime_contract;
mod browser;
#[cfg(target_os = "macos")]
mod browser_agent;
#[cfg(target_os = "macos")]
mod browser_agent_chat_scope;
mod browser_annotate;
#[cfg(target_os = "macos")]
mod browser_approval_recheck;
mod browser_cancellation;
mod browser_external_document;
mod browser_favicon;
#[cfg(target_os = "macos")]
mod browser_file_links;
mod browser_files_open_in_browser;
mod browser_floating;
mod browser_grab;
mod browser_grab_spec;
#[cfg(target_os = "macos")]
mod browser_guest_identity;
#[cfg(target_os = "macos")]
mod browser_guest_identity_workers;
mod browser_import_cookies;
mod browser_initial_crash;
mod browser_lifecycle;
mod browser_managed_previews;
mod browser_menus_over_page;
mod browser_navigation_commands;
mod browser_navigation_load;
mod browser_panel_grab;
mod browser_panel_hide;
#[cfg(target_os = "macos")]
mod browser_pip;
mod browser_pip_full_rate;
#[cfg(target_os = "macos")]
mod browser_private_session;
#[cfg(target_os = "macos")]
mod browser_recording;
mod browser_recording_mp4;
mod browser_restore_race;
mod browser_screenshot_saved;
mod browser_shared_sandbox;
#[cfg(target_os = "macos")]
mod browser_throttling;
mod browser_trust;
mod browser_trust_isolation;
mod browser_user_documents;
#[cfg(unix)]
mod browser_window_free;
mod browser_workspace_documents;
mod chat_activity_core;
mod chat_renderer_mutations;
mod chat_terminal_sync;
mod classifier_approval;
mod codemode_turn;
mod composer_chips;
mod composer_context_bar;
mod create_images;
mod design_app_server;
mod design_app_status;
mod design_canvas;
mod design_containment;
mod design_live_board_tools;
mod design_live_components;
mod design_live_consistency;
mod design_live_directions;
mod design_live_feedback;
mod design_live_frames;
mod design_live_inspect;
mod design_live_routes;
mod design_live_styles;
mod design_live_viewports;
mod design_mock_app;
mod design_mode;
mod design_page_host;
mod edit_approval_card;
mod editor_preference;
mod environment_docked_chat_column;
mod environment_overview;
mod focus_regions;
mod focus_rings;
mod helper_permissions;
#[cfg(target_os = "macos")]
mod html_guest_expand;
mod html_guest_worker;
mod idle_wakes;
mod interrupted_question_resume;
mod ipc_stream;
mod kernel_overlays;
mod link_menu_at_pointer;
mod local_host_adapter;
mod observed_local_run;
mod onboarding_reset;
mod online_signal;
mod panel_divider_edge;
mod pill_app;
mod quick_view_component_cards;
mod quick_view_section;
mod recovery_copy;
mod retained_regions;
mod review_links;
mod settings_model_picker;
mod shell_regions;
mod slash_commands;
mod studio_foundation;
mod subagent_custom_agent_background;
mod subagent_custom_agent_tools;
mod subagent_escalation;
mod subagent_model_selection;
mod subagent_nested_delegation;
mod subagent_outbound_approval;
mod subagent_turn_audience;
mod subagent_usage_limits;
#[path = "shared_databases/switch_from_electron.rs"]
mod switch_from_electron;
mod switch_to_auto;
mod terminal_close_request;
mod terminal_drawer;
mod terminal_sessions;
mod type_to_compose;
mod updates_ui;
mod visuals {
    mod connector_apps;
    mod guest_page_engine;
    pub(crate) mod mixed_colours;
    mod turns;
}
mod workspace_remove;
