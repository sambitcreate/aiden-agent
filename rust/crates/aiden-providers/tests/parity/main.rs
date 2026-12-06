//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

mod custom_model_options;
mod generation_runtime;
mod model_picker_data_artwork;
mod model_runtime_core;
mod models;
mod models_dev_cache_core;
mod models_dev_live_app_policy;
mod onboarding_provider_validation;
mod pi_credential_store_oauth;
mod pi_provider_contract;
mod pi_remote_catalog;
mod provider_list_core;
mod provider_model_info_core;
mod provider_registry;
mod provider_registry_legacy_migration_core;
