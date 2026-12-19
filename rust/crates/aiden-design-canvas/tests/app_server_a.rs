//! Ported TS parity tests for `aiden-design-canvas::app_server_a` (12 TS test files).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

static PORT_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) async fn port_test_guard() -> tokio::sync::MutexGuard<'static, ()> {
    PORT_TEST_LOCK.lock().await
}

#[path = "app_server_a/app_adopt_core.rs"]
mod app_adopt_core;
#[path = "app_server_a/app_attach.rs"]
mod app_attach;
#[path = "app_server_a/app_attach_process.rs"]
mod app_attach_process;
#[path = "app_server_a/app_consent.rs"]
mod app_consent;
#[path = "app_server_a/app_detect.rs"]
mod app_detect;
#[path = "app_server_a/app_fingerprint.rs"]
mod app_fingerprint;
#[path = "app_server_a/app_launch_core.rs"]
mod app_launch_core;
#[path = "app_server_a/app_page_files.rs"]
mod app_page_files;
#[path = "app_server_a/app_page_files_core.rs"]
mod app_page_files_core;
#[path = "app_server_a/app_ports.rs"]
mod app_ports;
#[path = "app_server_a/app_records.rs"]
mod app_records;
#[path = "app_server_a/app_routes_core.rs"]
mod app_routes_core;
