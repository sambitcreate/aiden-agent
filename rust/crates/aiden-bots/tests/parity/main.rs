//! Parity tests for `aiden-bots`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::bool_assert_comparison,
    clippy::manual_let_else,
    reason = "parity test assertions"
)]

mod bot_application_service;
mod bot_avatar_store;
mod bot_capability_bindings;
mod bot_capability_catalog_core;
mod bot_capability_incarnation_store;
mod bot_capability_inventory_ports;
mod bot_capability_key_store;
mod bot_capability_keychain_anchor;
mod bot_capability_lease;
mod bot_capability_migration_seal;
mod bot_capability_production_shape;
mod bot_capability_secret_service_anchor;
mod bot_capability_state_checkpoint;
mod bot_capability_store;
mod bot_capability_store_core;
mod bot_chat_store;
mod bot_commitments_proposer;
mod bot_connection_dismissals;
mod bot_connection_setup_core;
mod bot_delivery_funnel;
mod bot_delivery_gate;
mod bot_file_tool_router;
mod bot_generation_preparation;
mod bot_health_checks;
mod bot_health_preflight;
mod bot_inbox_projection;
mod bot_issues_service;
mod bot_learning;
mod bot_lifecycle_journal_core;
mod bot_managed_workspace_core;
mod bot_mcp_inventory;
mod bot_memory_recall;
mod bot_memory_review;
mod bot_memory_scan;
mod bot_memory_store;
mod bot_memory_tool;
mod bot_messages_courier;
mod bot_messages_framing;
mod bot_messages_ledger;
mod bot_messages_lifecycle;
mod bot_messages_roster;
mod bot_messages_tool;
mod bot_mutation_gate;
mod bot_open_work_provenance;
mod bot_open_work_service;
mod bot_open_work_store;
mod bot_open_work_tool;
mod bot_pause_store;
mod bot_peers_actor;
mod bot_peers_runtime;
mod bot_peers_service;
mod bot_plans_authority;
mod bot_plans_lifecycle;
mod bot_plans_plans;
mod bot_plans_validate;
mod bot_routine_models;
mod bot_routine_notes;
mod bot_routine_notifications;
mod bot_routine_proposals;
mod bot_routine_recovery;
mod bot_rules_classify;
mod bot_rules_decide;
mod bot_rules_mcp_action;
mod bot_rules_prompt;
mod bot_rules_store;
#[path = "bot_rules/tool.rs"]
mod bot_rules_tool;
mod bot_runtime_authority;
mod bot_runtime_inventory_lease;
mod bot_runtime_inventory_publication;
mod bot_runtime_tools_suggest_connection;
mod bot_settings_changes_computer;
mod bot_settings_changes_ports;
mod bot_settings_changes_service;
mod bot_settings_changes_tool;
mod bot_share_image_tool;
mod bot_skill_content_watcher;
#[path = "bot_skills/grants_from_electron.rs"]
mod bot_skill_grants_from_electron;
mod bot_skill_inventory;
mod bot_skills;
mod bot_store_core;
mod bot_system_prompt;
mod bot_tool_authority;
mod bot_wake_ups;
mod bot_workspace_chats_places;
mod bot_workspace_chats_tool;
mod browser_bot_profile;
mod capability_support;
mod listeners {
    mod issues;
}
mod routine_replays;
mod scheduled_bot_routines;
