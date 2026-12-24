//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::bool_assert_comparison,
    clippy::type_complexity,
    reason = "test helpers fail loudly on malformed fixtures; `let _ =` documents ignored signals in fixtures"
)]

mod apps_store;
mod connector_catalog;
mod generation_bound_connection_cache;
mod mcp_admission_queue;
mod mcp_config_lease;
mod mcp_connector_client_boundary;
mod mcp_controls;
mod mcp_dependents;
mod mcp_exposure;
mod mcp_failure_diagnostics;
mod mcp_fetch_policy;
mod mcp_inventory_settling;
mod mcp_launch_review_core;
mod mcp_mac_apps;
mod mcp_preset_state;
mod mcp_preset_states;
mod mcp_presets;
mod mcp_resources;
mod mcp_selection;
mod mcp_status;
mod mcp_status_events;
mod mcp_stdio_approvals;
mod mcp_stdio_transport;
mod mcp_tool_assistant;
mod mcp_tool_discovery_core;
mod mcp_tool_identity;
mod mcp_tool_inventory;
mod mcp_tool_schema;
mod phase2_parse;
mod process_group;
mod secret_groups;
mod tool_catalog_cache;
