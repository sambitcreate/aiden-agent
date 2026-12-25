//! Parity test suite for `aiden-computer-use`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::assertions_on_constants,
    reason = "ported TS parity tests fail loudly and mirror TS structure"
)]

mod access_gate;
mod accessibility_permission_core;
mod accessibility_refresh;
mod computer_use_foundation;
mod computer_use_tool;
mod controller_form_fill;
mod decision_table_cu;
mod form_fill_artifacts;
mod form_fill_batch;
mod form_fill_eval_fixtures;
mod form_fill_extract;
mod form_fill_helper_client;
mod form_fill_planner;
mod form_fill_service;
mod generation_gate;
mod platform;
mod safety;
mod settings_core;
mod state_machine;
mod status_core;
mod vendor_cua_driver;
