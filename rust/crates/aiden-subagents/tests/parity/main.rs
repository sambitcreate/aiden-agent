//! Parity test suite for `aiden-subagents`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::too_many_arguments,
    reason = "parity test harness"
)]

mod agent_compatibility;
mod approval_v2;
mod authority_v2;
mod background_lifecycle_v2;
mod background_subagent_coordinator_v2;
mod background_subagent_notices_and_actions;
mod background_subagent_runtime;
mod capability_profile;
mod chat_activity;
mod chat_batch;
mod credential_forms;
#[path = "../../../aiden-shared/tests/parity/credential_table.rs"]
mod credential_table;
mod eligibility_harness;
mod forked_context;
mod forked_context_cached;
mod forked_context_pruned;
mod forked_context_supervisor;
mod helper_floor;
mod management_v2;
mod network_budget_v2;
mod outbound_approval_v2;
mod pending_chat_deletions;
mod request_capabilities_v2;
mod safe_text_escapes;
mod saved_text;
mod scripts_subagent_run_store;
mod subagent_acceptance;
mod subagent_child_runtime;
mod subagent_control_ipc_core;
mod subagent_control_main;
mod subagent_control_v2;
mod subagent_custom_agents;
mod subagent_effect_v2;
mod subagent_escalation_v2;
mod subagent_event_projector;
mod subagent_foreground_persistence_v2;
mod subagent_health_metrics_core;
mod subagent_history_read_core;
mod subagent_identifier_privacy;
mod subagent_inference_process_core;
mod subagent_management_v2_result;
mod subagent_memory_refinements;
mod subagent_model_selection;
mod subagent_model_verification;
mod subagent_nesting_core;
mod subagent_notifications;
mod subagent_run_store_core;
mod subagent_run_store_dispatcher;
mod subagent_run_store_io;
mod subagent_run_store_production;
mod subagent_run_store_v2_core;
mod subagent_run_store_v2_migration;
mod subagent_runs_v2;
mod subagent_semantic_preservation;
mod subagent_structured_output;
mod subagent_supervisor;
mod subagent_tool_schema;
mod subagent_transcript_recorder;
mod subagent_transcript_store;
mod subagent_worktree_and_hybrid_approvals;
