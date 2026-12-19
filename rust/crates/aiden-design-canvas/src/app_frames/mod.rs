//! Live app frame security, network policy, bridge, inspection, export, source mapping, and save watcher
//! (`main/services/design-canvas/app-frames/`).

pub mod app_bridge_main;
pub mod app_bridge_source;
pub mod app_export_core;
pub mod app_frame_errors;
pub mod app_frame_guard;
pub mod app_frame_ref;
pub mod app_frame_registry;
pub mod app_frame_switches;
pub mod app_inspect;
pub mod app_inspect_core;
pub mod app_network_main;
pub mod app_network_policy;
pub mod app_save_watch;
pub mod app_sw_origins;
pub mod element_source;
pub mod react_source_walk;
pub mod running_app_origin;
pub mod scan_core_source;
pub mod sheet_walk_source;
pub mod support;
pub mod tokens_core_source;
