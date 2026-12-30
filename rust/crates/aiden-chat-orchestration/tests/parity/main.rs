//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
// The generated admission sequences deliberately ignore a refused lease operation and keep going;
// `chat_generation_start` keeps `let _ =` for the same reason.
#![allow(clippy::let_underscore_must_use, reason = "ignored refusals are part of the generated sequence")]

mod answering_runs;
mod assistant_system_prompt;
mod background_job_tool;
mod background_jobs;
mod chat_generation_owner;
mod chat_generation_start;
mod chat_orchestration_audience;
mod chat_orchestration_child_chats;
mod chat_orchestration_completion_delivery;
mod chat_orchestration_links;
mod chat_orchestration_listening_ports;
mod chat_orchestration_result_schema;
mod chat_orchestration_run_core;
mod chat_owed_turn_prompts;
mod chat_owed_turns;
mod chat_parse;
mod chat_prompt_assembly;
mod chat_prompt_sections;
mod chat_run_input_admission;
mod chat_settlement;
mod chat_store_first_grab;
mod chat_turn_admission;
mod chat_turn_admission_lifecycle;
mod coding_tools_codemode;
mod compaction_cached_prefix;
mod context_lifecycle_service;
mod context_lifecycle_surface_matrix;
mod context_pressure_tools;
mod fake_timers;
mod generation_context;
mod context {
    mod reduction;
    mod working_context;
}
mod generation_emergency_outcome;
mod generation_initialization_terminal;
mod generation_messages_provenance;
mod mcp {
    mod apps_core;
}
mod mcp_exposure_codemode;
mod mcp_server_instructions;
mod mcp_tool_result;
mod memory_surface_matrix;
mod pi_cache_warming;
mod pi_thinking_disclosure_integration;
mod pi_turn_boundary;
mod prompt {
    mod computer_use_guidance;
}
mod prompt_prefix_stability;
mod tool_loop_guard;
mod vcc;
mod web_fetch_codemode;

mod app_controls_core;
mod app_tools;
mod attachment_contract;
mod attachments;
mod automation_runtime_contract;
mod chat_activity_core;
mod chat_create_params;
mod chat_frozen_state;
mod chat_input_source;
mod chat_message_contract;
mod chat_pending_attention;
mod chat_renderer_mutations;
mod chat_session_params;
mod chat_title_policy;
mod chats_append_contract;
mod desktop_stream_handoff;
mod first_message_worktree_parse;
mod fork_summary_service;
mod foundation_models_connection;
mod foundation_models_connection_core;
mod foundation_models_helper;
mod interrupted_reply;
mod notice_delivery;
mod on_demand_tools;
mod prompt_section_secret;
mod run_taint_child_chats;
mod screenshot_trimming;
mod subagent_packaged_soak_main;
