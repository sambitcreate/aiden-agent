//! `SettingsService`, `OnboardingService` and `ProfileService` over aiden-config's stores, plus
//! the side effects a saved patch runs ([`SettingsEffects`]), the appearance preview state and
//! publisher (`main/services/appearance-preview-core.ts`), and the controls broadcast that
//! carries the composer- and transcript-facing appearance choices (busy send mode, context
//! usage, work details) to the views that read them.

#![forbid(unsafe_code)]

pub mod app_controls;
pub mod app_controls_service;
pub mod app_help;
pub mod app_tools;
pub mod appearance;
pub mod config_store;
pub mod controls;
pub mod onboarding;
pub mod onboarding_reset;
pub mod profile;
pub mod profile_share;
pub mod runtime_settings;
pub mod settings;
pub mod web_fetch_commands;

pub use appearance::{AppearanceChangePublisher, AppearancePreviewSnapshot, AppearancePreviewState};
pub use config_store::{
    CompactionSettingsSnapshot, ConfigStore, ConfigStoreError, DeferredErrorReporter, KeyMigration, NoSecrets,
    SecretsPort, connection_snapshot, migrate_legacy_pi_provider_id,
};
pub use controls::{ControlsBroadcast, ControlsSnapshot};
pub use onboarding::OnboardingService;
pub use profile::ProfileService;
pub use runtime_settings::runtime_settings_from;
pub use settings::{NoEffects, SetOutcome, SettingsEffects, SettingsService, SettingsServiceError};
