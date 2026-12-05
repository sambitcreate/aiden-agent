//! Parity tests ported 1:1 from the TypeScript approval and tool-approval suites.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod support;

mod approval_card_model;
mod approval_mode;
mod decision_table;
mod gate;
mod gate_modes;
mod run_approval;
mod tool_approval;
mod tool_approval_rules;
mod tool_classes;
mod workspace_tool_approval;
