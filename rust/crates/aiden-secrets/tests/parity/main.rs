//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod legacy_pi_credential_migration_core;
mod pi_credential_store;
mod pi_credential_store_core;
mod provider_credential_rotation_core;
mod provider_key_policy;
mod secret_map_core;
mod secrets;
mod secure_storage_core;
mod support;
