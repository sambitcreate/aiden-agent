//! Provider registry, custom endpoints, discovery, auth coordinator, runtime resolution, the
//! pi.dev overlay, the manual models.dev refresh and failure classification.
//!
//! Network policy: nothing here fetches on its own except the pinned pi.dev overlay
//! ([`remote_catalog`]), at launch and hourly with 4-hour freshness. Discovery, the models.dev
//! refresh and onboarding validation run only when the caller (an explicit user action) asks.
//! A list price is display-only and never routes models.

#![forbid(unsafe_code)]

pub mod anthropic_provider;
pub mod api_key_login;
pub mod artwork;
pub mod auth_flow;
pub mod bundled_catalog;
pub mod catalog;
pub mod catalog_service;
pub mod codex_auth_failure;
pub mod codex_auth_session;
pub mod codex_auth_view_state;
pub mod codex_oauth;
pub mod codex_provider;
pub mod codex_transport;
pub mod concentrate_provider;
pub mod discovery;
pub mod generation_runtime;
pub mod google_provider;
pub mod http;
pub mod legacy_migration;
pub mod local_classifier;
pub mod local_runtime_status;
pub mod model_info;
pub mod models_dev;
pub mod oauth;
pub mod onboarding;
pub mod pi_auth;
pub mod pi_catalog_refresh;
pub mod pi_metadata;
pub mod pi_models_store;
pub mod pi_provider_compatibility;
pub mod pi_registry_hydration;
pub mod pi_remote_catalog;
pub mod portable_provider;
pub mod provider_cache;
pub mod provider_list;
pub mod provider_login_identity;
pub mod provider_payload;
pub mod registry;
pub mod remote_models;
pub mod retired_model_scoring;
pub mod runtime;
pub mod sign_ins;
pub mod thinking_selection;
pub mod window_owner;

/// Provider failure classification lives in `aiden-shared`; re-exported, never re-implemented.
pub use aiden_shared::provider_failure;
