//! Parity tests for `aiden-artifacts`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::regex_creation_in_loops,
    clippy::bool_assert_comparison,
    clippy::cloned_ref_to_slice_refs,
    reason = "parity test assertions"
)]

mod argv_runner;
mod check;
mod check_report;
mod data_shape;
mod file_policy_linux;
mod handlers;
mod runner;
mod store;
mod tool;
mod tool_run;
mod transfer;
mod workspace_artifacts;
mod workspace_artifacts_view;
