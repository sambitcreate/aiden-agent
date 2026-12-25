#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use, clippy::type_complexity)]
#![allow(
    clippy::disallowed_methods,
    reason = "loopback/async tests poll real sockets and processes with wall-clock timeouts"
)]

mod computer_shell_tool;
mod computer_tool;
mod control;
mod guest_driver;
mod guest_driver_install;
mod handlers;
mod host;
mod integration;
mod keysyms;
mod linux;
mod lume_binary;
mod lume_cli;
mod lume_output;
mod packaged_acceptance_core;
mod packaged_acceptance_tools;
mod provision;
mod release;
mod resources;
mod restore_image_download;
mod rfb_client;
mod rfb_screen;
mod rfb_screen_main;
mod screen_tunnel;
mod shared_bot_computers;
mod ssh;
mod store;
mod viewer_hub;
mod viewer_main;
mod vnc_des;
mod vnc_exposure;
