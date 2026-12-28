//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on unexpected values")]

mod app_controls_core;
mod appearance_controls;
mod appearance_preview_core;
mod assistant_parse;
mod config_store_core;
mod onboarding_reset_core;
mod onboarding_reset_lifecycle;
mod portable_config_core;
mod profile_share;
mod profile_share_core;
mod profile_share_files;
mod web_fetch_handlers;
mod web_fetch_settings;
