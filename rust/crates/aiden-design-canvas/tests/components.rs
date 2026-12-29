//! Ported TS parity tests for `aiden_design_canvas::components`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

#[path = "components/board_fingerprint.rs"]
mod board_fingerprint;
#[path = "components/board_runner.rs"]
mod board_runner;
#[path = "components/board_runtime.rs"]
mod board_runtime;
#[path = "components/board_server_main.rs"]
mod board_server_main;
#[path = "components/component_discovery.rs"]
mod component_discovery;
#[path = "components/component_discovery_core.rs"]
mod component_discovery_core;
#[path = "components/component_snapshot_queue.rs"]
mod component_snapshot_queue;
#[path = "components/design_board_runner_resources.rs"]
mod design_board_runner_resources;
#[path = "components/place_component_cards.rs"]
mod place_component_cards;
#[path = "components/statuses.rs"]
mod statuses;
#[path = "components/tsconfig_paths_core.rs"]
mod tsconfig_paths_core;
