//! Design Canvas submodule: app_server_a.
//!
//! Ports the first half of `main/services/design-canvas/app-server/`:
//! - `app_adopt_core` (`app-adopt-core.ts`)
//! - `app_attach` (`app-attach.ts`)
//! - `app_consent` (`app-consent.ts`)
//! - `app_detect` (`app-detect.ts`)
//! - `app_fingerprint` (`app-fingerprint.ts`)
//! - `app_launch_core` (`app-launch-core.ts`)
//! - `app_page_files_core` (`app-page-files-core.ts`)
//! - `app_page_files` (`app-page-files.ts`)
//! - `app_ports` (`app-ports.ts`)
//! - `app_records` (`app-records.ts`)
//! - `app_routes_core` (`app-routes-core.ts`)

pub mod app_adopt_core;
pub mod app_attach;
pub mod app_consent;
pub mod app_detect;
pub mod app_fingerprint;
pub mod app_launch_core;
pub mod app_page_files;
pub mod app_page_files_core;
pub mod app_ports;
pub mod app_records;
pub mod app_routes_core;
pub mod listening_ports;
pub mod route_fs;
pub mod server_core;
