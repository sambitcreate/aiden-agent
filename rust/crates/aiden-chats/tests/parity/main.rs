//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod chat_image_storage;
mod chat_read_markers;
mod chat_store_core;
mod chat_triage;
mod data_store_resilience;
mod support;
