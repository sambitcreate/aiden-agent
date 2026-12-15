//! Simulators and mobile device control cores (v0.5).
#![forbid(unsafe_code)]

pub mod android_device_actions;
pub mod android_device_feature_actions;
pub mod client;
pub mod device_3d;
pub mod device_actions;
pub mod device_feature_ipc;
pub mod device_features;
pub mod device_hub_proxy;
pub mod device_ipc;
pub mod device_recording;
pub mod device_runtime;
pub mod device_save_path;
pub mod device_service;
pub mod device_stream;
pub mod device_tool_maintenance;
pub mod device_toolchain;
pub mod device_tools;
pub mod feature_flag;
pub mod local_device_host;
pub mod local_ssh_target;
pub mod mjpeg_still_frame;
pub mod peer_devices;
pub mod shared;
pub mod ssh_device_host;
pub mod ssh_device_script;
pub mod ssh_host_store;
pub mod trackpad_scroll_end;

pub use shared::*;
