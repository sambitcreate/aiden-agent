//! `SettingsService`: `settings:get`, `settings:set`, the appearance state and preview, and the
//! special setters, persisted through aiden-config's `settings.json` store.
//!
//! The stored object is the source of truth: a write merges the accepted keys into it in place
//! (removing the ones a patch clears), so every key this build does not know survives, and
//! [`AppSettings`] is a typed read of it.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_config::{PortableConfigStores, SettingsWriteError};
use aiden_core::Platform;
use aiden_json::{Object, Value};
use aiden_settings_core::AppSettings;
use aiden_settings_core::effects::{SettingsEffect, settings_application_effects};
use aiden_settings_core::patch::{ParsedSettingsPatch, parse_settings_patch};
use aiden_theme::AppearanceConfig;

use crate::appearance::{AppearancePreviewSnapshot, AppearancePreviewState};
use crate::controls::{ControlsBroadcast, ControlsSnapshot};

/// Why a settings call failed. The message is what the UI shows.
#[derive(Debug, thiserror::Error)]
pub enum SettingsServiceError {
    /// The patch was refused (`parseSettingsPatch`).
    #[error("{0}")]
    Invalid(String),
    /// The store is read-only or the write failed.
    #[error(transparent)]
    Write(#[from] SettingsWriteError),
    /// Reading the store failed.
    #[error(transparent)]
    Store(#[from] aiden_fs::StoreError),
    /// Settings were persisted to disk, but a post-persistence side effect failed (#1141).
    #[error("{}", aiden_settings_core::settings_effects_failure_error(.0))]
    PartialApply(String),
}

/// The main-process side effects a saved patch triggers (`SettingsEffects` in
/// `settings-application-effects-core.ts`). v0.1 hosts implement the ones they have; the rest
/// keep their no-op default.
pub trait SettingsEffects: Send + Sync {
    fn invalidate_skills(&self) {}
    fn revoke_bot_skills(&self) {}
    fn refresh_commands(&self) {}
    fn reconfigure_idle_unload(&self) {}
    fn apply_dictation_history(&self) {}
    fn preload_local_voice(&self) {}
    fn stop_cache_warmers(&self) {}
    fn revoke_computer_use_grants(&self) {}
    fn stop_live_sessions(&self) {}
    fn publish_appearance(&self, _saved: &AppSettings) {}
    fn publish_controls(&self) {}
    /// `reportApprovalModeChanged("global", before, after)`: the person chose another approval mode.
    fn approval_mode_changed(&self, _mode: &str) {}
    /// Optional fallible hook run after the persisted write so a host can surface post-persist
    /// effect errors as [`SettingsServiceError::PartialApply`] (`AIDEN_SETTINGS_EFFECTS_FAILED:`).
    ///
    /// # Errors
    /// A human-readable detail message describing which post-persist effect failed.
    fn run_fallible_effects(&self, _effects: &[SettingsEffect], _saved: &AppSettings) -> Result<(), String> {
        Ok(())
    }
}

/// Effects that do nothing (tests, the server's settings calls).
#[derive(Debug, Default)]
pub struct NoEffects;

impl SettingsEffects for NoEffects {}

fn run_effect(effects: &dyn SettingsEffects, effect: SettingsEffect, saved: &AppSettings) {
    match effect {
        SettingsEffect::StopCacheWarmers => effects.stop_cache_warmers(),
        SettingsEffect::RevokeComputerUseGrants => effects.revoke_computer_use_grants(),
        SettingsEffect::StopLiveSessions => effects.stop_live_sessions(),
        SettingsEffect::ReconfigureIdleUnload => effects.reconfigure_idle_unload(),
        SettingsEffect::ApplyDictationHistory => effects.apply_dictation_history(),
        SettingsEffect::PreloadLocalVoice => effects.preload_local_voice(),
        SettingsEffect::InvalidateSkills => effects.invalidate_skills(),
        SettingsEffect::RevokeBotSkills => effects.revoke_bot_skills(),
        SettingsEffect::RefreshCommands => effects.refresh_commands(),
        SettingsEffect::PublishAppearance => effects.publish_appearance(saved),
        SettingsEffect::PublishControls => effects.publish_controls(),
    }
}

/// The settings service.
pub struct SettingsService {
    stores: Arc<PortableConfigStores>,
    platform: Platform,
    effects: Arc<dyn SettingsEffects>,
    preview: Mutex<AppearancePreviewState>,
    controls: ControlsBroadcast,
}

impl std::fmt::Debug for SettingsService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsService").field("platform", &self.platform).finish_non_exhaustive()
    }
}

/// The helper settings, which [`SettingsService::set`] leaves out: each has a settings call of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperSettings {
    /// `subagentModels`
    Models,
    /// `subagentWatchdog`
    Watchdog,
}

/// What a successful `set` returns.
#[derive(Clone, Debug, PartialEq)]
pub struct SetOutcome {
    /// The settings as saved.
    pub settings: AppSettings,
    /// The approval mode changed value.
    pub approval_mode_changed: bool,
}

impl SettingsService {
    /// A service over `stores` for `platform`.
    pub fn new(stores: Arc<PortableConfigStores>, platform: Platform, effects: Arc<dyn SettingsEffects>) -> Self {
        Self {
            stores,
            platform,
            effects,
            preview: Mutex::new(AppearancePreviewState::default()),
            controls: ControlsBroadcast::default(),
        }
    }

    /// The controls broadcast.
    #[must_use]
    pub fn controls(&self) -> &ControlsBroadcast {
        &self.controls
    }

    /// The stored `settings` object, verbatim.
    ///
    /// # Errors
    /// The store's read error.
    pub fn get_raw(&self) -> Result<Object, SettingsServiceError> {
        let document = self.stores.settings.load()?;
        Ok(document.get("settings").and_then(Value::as_object).cloned().unwrap_or_default())
    }

    /// `settings:get`.
    ///
    /// # Errors
    /// The store's read error.
    pub fn get(&self) -> Result<AppSettings, SettingsServiceError> {
        Ok(AppSettings::from_object(&self.get_raw()?))
    }

    /// `settings:set(patch)`: parse, merge, persist, then run the effects.
    ///
    /// # Errors
    /// The first invalid field, a read-only store, or the write error.
    pub fn set(&self, patch: &Value) -> Result<SetOutcome, SettingsServiceError> {
        let parsed =
            parse_settings_patch(Some(patch), self.platform).map_err(|e| SettingsServiceError::Invalid(e.0))?;
        self.apply(parsed)
    }

    /// Persists an already-parsed patch (config-store `setSettings` semantics: provider aliases
    /// resolved, a new-chat model sent without a level clears the level).
    ///
    /// # Errors
    /// A read-only store or the write error.
    pub fn apply(&self, parsed: ParsedSettingsPatch) -> Result<SetOutcome, SettingsServiceError> {
        if !self.stores.writable() {
            return Err(SettingsWriteError::ReadOnly.into());
        }
        let aliases = self
            .stores
            .portable
            .load()
            .ok()
            .and_then(|p| p.get("providerIdAliases").and_then(Value::as_object).cloned())
            .unwrap_or_default();
        let mut approval_mode_changed = false;
        let saved = self
            .stores
            .settings
            .mutate(|document| {
                let Some(root) = document.as_object_mut() else {
                    return Err(aiden_fs::StoreError::other("Invalid settings document."));
                };
                if !root.get("settings").is_some_and(Value::is_object) {
                    root.insert("settings", Value::Object(Object::new()));
                }
                let Some(settings) = root.get_mut("settings").and_then(Value::as_object_mut) else {
                    return Err(aiden_fs::StoreError::other("Invalid settings document."));
                };
                let mut patch = parsed.settings.clone();
                if let Some(id) = patch.get("lastProviderId").and_then(Value::as_str).map(str::to_owned) {
                    let resolved = aiden_config::guards::resolve_provider_alias(&aliases, &id).or_else(|| {
                        aiden_shared::google_provider::migrate_legacy_pi_provider_id(Some(&id)).map(str::to_owned)
                    });
                    if let Some(resolved) = resolved {
                        patch.insert("lastProviderId", Value::from(resolved.as_str()));
                    }
                }
                approval_mode_changed =
                    patch.get("approvalMode").is_some_and(|mode| settings.get("approvalMode") != Some(mode));
                let provider_changed =
                    patch.get("lastProviderId").is_some_and(|id| settings.get("lastProviderId") != Some(id));
                let model_changed = patch.get("lastModel").is_some_and(|m| settings.get("lastModel") != Some(m));
                let sets_level =
                    patch.get("lastThinkingLevel").is_some() || parsed.removed.contains(&"lastThinkingLevel");
                for (key, value) in patch.iter() {
                    let merged = if key == "appearance" {
                        aiden_theme::preserve_unknown_appearance_fields(settings.get("appearance"), value.clone())
                    } else {
                        value.clone()
                    };
                    settings.insert(key.clone(), merged);
                }
                for key in &parsed.removed {
                    settings.remove(key);
                }
                if (provider_changed || model_changed) && !sets_level {
                    settings.remove("lastThinkingLevel");
                }
                Ok(settings.clone())
            })
            .map_err(SettingsWriteError::from)?;
        let settings = AppSettings::from_object(&saved);
        if parsed.settings.get("appearance").is_some() {
            let persisted = settings.appearance_or_default();
            let effective = self.preview.lock().unwrap_or_else(PoisonError::into_inner).persisted(persisted);
            self.controls.publish(ControlsSnapshot::from_appearance(&effective));
        }
        let effects = settings_application_effects(&parsed);
        for &effect in &effects {
            run_effect(self.effects.as_ref(), effect, &settings);
        }
        if let Err(detail) = self.effects.run_fallible_effects(&effects, &settings) {
            return Err(SettingsServiceError::PartialApply(detail));
        }
        if approval_mode_changed && let Some(mode) = settings.approval_mode.as_deref() {
            self.effects.approval_mode_changed(mode);
        }
        Ok(SetOutcome { settings, approval_mode_changed })
    }

    /// `setSubagentModels` and `setSubagentWatchdog`: replaces the whole setting, or removes it when
    /// nothing is chosen. The caller has checked `chosen` with the setting's strict parser.
    ///
    /// # Errors
    /// A read-only store or the write error.
    pub fn replace_helper_settings(
        &self,
        setting: HelperSettings,
        chosen: Option<Object>,
    ) -> Result<(), SettingsServiceError> {
        if !self.stores.writable() {
            return Err(SettingsWriteError::ReadOnly.into());
        }
        let key = match setting {
            HelperSettings::Models => "subagentModels",
            HelperSettings::Watchdog => "subagentWatchdog",
        };
        let saved = self.stores.settings.mutate(|document| {
            let Some(root) = document.as_object_mut() else {
                return Err(aiden_fs::StoreError::other("Invalid settings document."));
            };
            if !root.get("settings").is_some_and(Value::is_object) {
                root.insert("settings", Value::Object(Object::new()));
            }
            if let Some(settings) = root.get_mut("settings").and_then(Value::as_object_mut) {
                match chosen.filter(|chosen| !chosen.is_empty()) {
                    Some(chosen) => drop(settings.insert(key, Value::Object(chosen))),
                    None => drop(settings.remove(key)),
                }
            }
            Ok(())
        });
        saved.map_err(|error| SettingsWriteError::from(error).into())
    }

    /// `appearance:get-state`: the effective appearance (a pending preview wins) and whether it
    /// is still a preview.
    ///
    /// # Errors
    /// The store's read error.
    pub fn get_appearance_state(&self) -> Result<AppearancePreviewSnapshot, SettingsServiceError> {
        let persisted = self.get()?.appearance_or_default();
        Ok(self.preview.lock().unwrap_or_else(PoisonError::into_inner).snapshot(&persisted))
    }

    /// `appearance:preview(config)`: validated, then broadcast without persisting.
    ///
    /// # Errors
    /// The appearance's validation error.
    pub fn preview_appearance(&self, config: &Value) -> Result<AppearanceConfig, SettingsServiceError> {
        let parsed = aiden_theme::parse_strict(config).map_err(|e| SettingsServiceError::Invalid(e.to_string()))?;
        let effective = self.preview.lock().unwrap_or_else(PoisonError::into_inner).preview(parsed);
        self.controls.publish(ControlsSnapshot::from_appearance(&effective));
        Ok(effective)
    }

    /// Persists an appearance (the Appearance page's debounced save).
    ///
    /// # Errors
    /// Validation, read-only store or write error.
    pub fn set_appearance(&self, config: &AppearanceConfig) -> Result<SetOutcome, SettingsServiceError> {
        let mut patch = Object::new();
        patch.insert("appearance", config.to_value());
        self.set(&Value::Object(patch))
    }

    /// Settings → Approvals: the mode.
    ///
    /// # Errors
    /// An unknown mode, read-only store or write error.
    pub fn set_approval_mode(&self, mode: &str) -> Result<SetOutcome, SettingsServiceError> {
        let mut patch = Object::new();
        patch.insert("approvalMode", Value::from(mode));
        self.set(&Value::Object(patch))
    }

    /// Settings → Approvals: the What changed note was seen.
    ///
    /// # Errors
    /// Read-only store or write error.
    pub fn mark_approval_changes_seen(&self) -> Result<SetOutcome, SettingsServiceError> {
        let mut patch = Object::new();
        patch.insert("approvalChangesSeen", Value::Bool(true));
        self.set(&Value::Object(patch))
    }

    /// Publishes the current controls (startup).
    ///
    /// # Errors
    /// The store's read error.
    pub fn publish_controls(&self) -> Result<ControlsSnapshot, SettingsServiceError> {
        let state = self.get_appearance_state()?;
        let snapshot = ControlsSnapshot::from_appearance(&state.appearance);
        self.controls.publish(snapshot);
        Ok(snapshot)
    }
}
