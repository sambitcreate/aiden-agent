//! `createSettingsApplicationEffects` (`main/services/settings-application-effects-core.ts`):
//! which side effects a saved patch triggers, in the TS order. The service runs them through
//! its `SettingsEffects` host; this list is the pure half.

use crate::patch::ParsedSettingsPatch;
use aiden_json::Value;

/// One effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsEffect {
    StopCacheWarmers,
    RevokeComputerUseGrants,
    StopLiveSessions,
    ReconfigureIdleUnload,
    ApplyDictationHistory,
    PreloadLocalVoice,
    InvalidateSkills,
    RevokeBotSkills,
    RefreshCommands,
    PublishAppearance,
    PublishControls,
}

impl SettingsEffect {
    /// The TS method name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::StopCacheWarmers => "stopCacheWarmers",
            Self::RevokeComputerUseGrants => "revokeComputerUseGrants",
            Self::StopLiveSessions => "stopLiveSessions",
            Self::ReconfigureIdleUnload => "reconfigureIdleUnload",
            Self::ApplyDictationHistory => "applyDictationHistory",
            Self::PreloadLocalVoice => "preloadLocalVoice",
            Self::InvalidateSkills => "invalidateSkills",
            Self::RevokeBotSkills => "revokeBotSkills",
            Self::RefreshCommands => "refreshCommands",
            Self::PublishAppearance => "publishAppearance",
            Self::PublishControls => "publishControls",
        }
    }
}

/// `localVoicePreloadRelevant`: a new on-device model, any voice provider change (Automatic
/// included) or turning Load in advance on.
#[must_use]
pub fn local_voice_preload_relevant(patch: &ParsedSettingsPatch) -> bool {
    patch.settings.get("localVoiceModel").is_some()
        || patch.settings.get("voiceProvider").is_some()
        || patch.removed.contains(&"voiceProvider")
        || patch.settings.get("localVoicePreload") == Some(&Value::Bool(true))
}

/// The effects a saved patch triggers, in order.
#[must_use]
pub fn settings_application_effects(patch: &ParsedSettingsPatch) -> Vec<SettingsEffect> {
    let s = &patch.settings;
    let mut out = Vec::new();
    if s.get("cacheWarmingEnabled") == Some(&Value::Bool(false)) {
        out.push(SettingsEffect::StopCacheWarmers);
    }
    if s.get("computerUseAlwaysAllow") == Some(&Value::Bool(false)) {
        out.push(SettingsEffect::RevokeComputerUseGrants);
    }
    if s.get("aidenLiveEnabled") == Some(&Value::Bool(false)) {
        out.push(SettingsEffect::StopLiveSessions);
    }
    if s.get("localVoiceIdleUnloadMinutes").is_some() {
        out.push(SettingsEffect::ReconfigureIdleUnload);
    }
    if s.get("dictationHistoryRetention").is_some() || s.get("dictationHistoryAudio").is_some() {
        out.push(SettingsEffect::ApplyDictationHistory);
    }
    if local_voice_preload_relevant(patch) {
        out.push(SettingsEffect::PreloadLocalVoice);
    }
    if s.get("skillsEnabled").is_some() {
        out.extend([
            SettingsEffect::InvalidateSkills,
            SettingsEffect::RevokeBotSkills,
            SettingsEffect::RefreshCommands,
        ]);
    }
    if s.get("appearance").is_some_and(|v| !matches!(v, Value::Null | Value::Bool(false))) {
        out.push(SettingsEffect::PublishAppearance);
    }
    out.push(SettingsEffect::PublishControls);
    out
}
