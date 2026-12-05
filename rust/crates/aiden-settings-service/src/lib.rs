//! `SettingsService`, `OnboardingService` and `ProfileService` over aiden-config's stores, plus
//! the side effects a saved patch runs ([`SettingsEffects`]), the appearance preview state and
//! publisher (`main/services/appearance-preview-core.ts`), and the controls broadcast that
//! carries the composer- and transcript-facing appearance choices (busy send mode, context
//! usage, work details) to the views that read them.

#![forbid(unsafe_code)]

pub mod appearance;
pub mod controls;
pub mod onboarding;
pub mod profile;
pub mod settings;

pub use appearance::{AppearanceChangePublisher, AppearancePreviewSnapshot, AppearancePreviewState};
pub use controls::{ControlsBroadcast, ControlsSnapshot};
pub use onboarding::OnboardingService;
pub use profile::ProfileService;
pub use settings::{NoEffects, SetOutcome, SettingsEffects, SettingsService, SettingsServiceError};
