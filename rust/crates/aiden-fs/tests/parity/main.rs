//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod data_store;
mod data_store_resilience;
mod durable_fs;
mod path_containment;
mod portable_private_storage;
mod sqlite_reclamation;
mod support;
