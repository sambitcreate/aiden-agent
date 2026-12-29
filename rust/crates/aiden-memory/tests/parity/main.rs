//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod fact_archive;
mod folder_memory_moves;
mod memory_context;
mod memory_policy;
mod memory_shared;
mod memory_store;
mod workspace_memory_facts;
