//! Parity tests ported 1:1 from the TypeScript approval and tool-approval suites.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod support;

mod app_tool_classes;
mod approval_analytics;
mod approval_card_model;
mod approval_judge;
mod approval_judge_replay;
mod approval_judge_spend;
mod approval_mode;
mod approval_rules_host;
mod approval_rules_page;
mod automation_runtime_contract;
mod decision_table;
mod gate;
mod gate_modes;
mod run_approval;
mod run_taint;
mod source_workspace;
mod tool_approval;
mod tool_approval_rules;
mod tool_classes;
mod workspace_tool_approval;
