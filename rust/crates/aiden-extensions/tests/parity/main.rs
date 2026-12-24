//! Ported TS tests for `aiden-extensions`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

mod advisor_attempt_store;
mod advisor_context;
mod advisor_integration;
mod advisor_runtime;
mod advisor_shared;
mod agents_instructions;
mod agents_instructions_notice;
mod aiden_ui_tool;
mod ask_user_question_coordinator;
mod ask_user_question_extension;
mod btw_shared;
mod chat_turn_tool_policy;
mod display_image_artifact_store;
mod display_image_extension;
mod generative_ui_extension;
mod pi_model_tools;
mod preview_visual_tool;
mod rpiv_btw_context;
mod rpiv_btw_integration_contract;
mod rpiv_btw_operation_registry;
mod rpiv_btw_service;
mod rpiv_todo_contract;
mod rpiv_todo_diagnostics;
mod rpiv_todo_extension;
mod rpiv_todo_harness_integration;
mod rpiv_todo_llm_integration;
mod rpiv_todo_reducer;
mod rpiv_todo_replay;
mod rpiv_todo_snapshot;
mod side_call_prefix_side_calls;
