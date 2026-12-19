//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
#![allow(clippy::bool_assert_comparison, reason = "TS assert.equal(x, true/false) ports 1:1")]

mod skill_catalog_workspace;
mod skill_invocation_flow;
mod skill_invocation_turn;
mod skill_registry;
mod skill_registry_core;
mod skill_tools;
mod skills_discovery;
mod workspace_files_touched;
mod workspace_mutation_gate;
