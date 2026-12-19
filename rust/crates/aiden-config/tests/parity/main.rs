//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod config_store_core;
mod phase2_parse;
mod portable_config_core;
mod portable_config_core_roundtrip;
mod portable_config_migration;
mod portable_config_watch_core;
mod portable_credential_snapshot;
mod portable_protect_cache;
mod profile;
mod provider_config_migration_core;
mod support;
