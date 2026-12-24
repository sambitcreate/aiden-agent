//! Parity suite for `aiden-devices`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::result_large_err,
    clippy::type_complexity,
    reason = "parity test assertions"
)]

mod android_device_actions;
mod android_device_features;
mod d3_android_fold_scene;
mod d3_bundled_models;
mod d3_device_3d;
mod d3_device_models;
mod d3_device_motion;
mod d3_duo;
mod d3_duo_viewer;
mod d3_hardware_models;
mod d3_phone_viewer;
mod device_3d_test_support;
mod device_actions;
mod device_feature_actions;
mod device_feature_ipc;
mod device_features;
mod device_hub_proxy;
mod device_ipc;
mod device_recording;
mod device_save_path;
mod device_service;
mod device_service_ssh;
mod device_tool_maintenance;
mod device_toolchain;
mod device_tools;
mod feature_flag;
mod lib_device_ax;
mod lib_device_clipboard;
mod lib_device_controls;
mod lib_device_display_rotation;
mod lib_device_duo_control;
mod lib_device_duo_stream;
mod lib_device_event_log;
mod lib_device_fold;
mod lib_device_foreground;
mod lib_device_grant;
mod lib_device_mini_player_layout;
mod lib_device_multitouch;
mod lib_device_stream;
mod lib_device_stream_descriptors;
mod lib_device_stream_mobile_fixture;
mod lib_device_tabs;
mod local_device_host;
mod local_ssh_target;
mod mjpeg_still_frame;
mod node_toolchain;
mod peer_devices;
mod shared_device_features;
mod shared_device_ssh_hosts;
mod shared_devices;
mod ssh_device_host;
mod ssh_device_script;
mod ssh_host_store;
mod stream_test_support;
mod trackpad_scroll_end;
