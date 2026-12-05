//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

mod models;
mod onboarding_provider_validation;
mod provider_list_core;
mod provider_model_info_core;
mod provider_registry;
mod provider_registry_legacy_migration_core;
