//! Bot computers: provisioning, control, RFB/VNC, SSH, and tools (v0.5). The guests are
//! Debian virtual machines that Lume runs on an Apple silicon Mac.
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use, clippy::type_complexity)]

pub mod bounded_process;
pub mod cloud_init;
pub mod computer_shell_tool;
pub mod computer_tool;
pub mod control;
pub mod device_hub_proxy;
pub mod guest_driver;
pub mod guest_driver_install;
pub mod handlers;
pub mod host;
pub mod keysyms;
pub mod lease;
pub mod lume_binary;
pub mod lume_cli;
pub mod lume_output;
pub mod packaged_acceptance;
pub mod provision;
pub mod release;
pub mod resources;
pub mod restore_image_download;
pub mod rfb_client;
pub mod rfb_screen;
pub mod screen_tunnel;
pub mod sessions;
pub mod shared;
pub mod ssh;
pub mod store;
pub mod types;
pub mod viewer_hub;
pub mod viewer_main;
pub mod vm_names;
pub mod vnc_des;
pub mod vnc_exposure;
