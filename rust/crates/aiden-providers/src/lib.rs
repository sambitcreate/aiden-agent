//! Provider registry, custom endpoints, discovery, auth coordinator, runtime resolution, the
//! pi.dev overlay, the manual models.dev refresh and failure classification.
//!
//! Network policy: nothing here fetches on its own except the pinned pi.dev overlay
//! ([`remote_catalog`]), at launch and hourly with 4-hour freshness. Discovery, the models.dev
//! refresh and onboarding validation run only when the caller (an explicit user action) asks.
//! A list price is display-only and never routes models.

#![forbid(unsafe_code)]

pub mod artwork;
pub mod catalog;
pub mod catalog_service;
pub mod discovery;
pub mod generation_runtime;
pub mod http;
pub mod legacy_migration;
pub mod model_info;
pub mod models_dev;
pub mod onboarding;
pub mod pi_auth;
pub mod pi_catalog_refresh;
pub mod pi_metadata;
pub mod pi_models_store;
pub mod pi_provider_compatibility;
pub mod pi_registry_hydration;
pub mod pi_remote_catalog;
pub mod portable_provider;
pub mod provider_list;
pub mod registry;
pub mod remote_models;
pub mod runtime;

/// Provider failure classification lives in `aiden-shared`; re-exported, never re-implemented.
pub use aiden_shared::provider_failure;
