//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test fixtures fail loudly on malformed fixtures")]

mod app_update;
mod app_updater_controller;
#[cfg(unix)]
mod app_updater_linux;
#[cfg(unix)]
mod app_updater_linux_package;
mod linux_update_feed;
