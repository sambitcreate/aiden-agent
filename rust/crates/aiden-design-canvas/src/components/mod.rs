//! Design Canvas submodule: component boards, discovery, snapshots, placement,
//! tsconfig path confinement, runtime install, Vite runner, and board server lifecycle.

pub mod board_fingerprint;
pub mod board_runner;
pub mod board_runtime;
pub mod board_runtime_install;
pub mod board_server_main;
pub mod common;
pub mod component_discovery;
pub mod component_discovery_core;
pub mod component_snapshot_queue;
pub mod place_component_cards;
pub mod tsconfig_paths;
