//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

mod anthropic_provider;
mod codex_auth_session;
mod codex_auth_view_state;
mod codex_oauth;
mod codex_provider;
mod codex_provider_cache;
mod concentrate_provider;
mod custom_model_options;
mod generation_runtime;
mod google_provider;
mod local_runtime_status;
mod model_picker_data_artwork;
mod model_runtime_core;
mod models;
mod models_dev_cache_core;
mod models_dev_live_app_policy;
mod oauth;
mod onboarding_provider_validation;
mod opencode_session_attribution;
mod pdf_models;
mod pi_credential_store_oauth;
mod pi_local_classifier;
mod pi_provider_contract;
mod pi_remote_catalog;
mod provider_artwork;
mod provider_artwork_core;
mod provider_auth_flow_core;
mod provider_auth_owner;
mod provider_list_core;
mod provider_model_info_core;
mod provider_registry;
mod provider_registry_legacy_migration_core;
mod retired_model_scoring_cleanup_core;
mod working_limits;
