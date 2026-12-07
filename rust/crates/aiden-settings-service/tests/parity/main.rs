//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on unexpected values")]

mod appearance_preview_core;
mod config_store_core;
mod portable_config_core;
mod web_fetch_handlers;
mod web_fetch_settings;
