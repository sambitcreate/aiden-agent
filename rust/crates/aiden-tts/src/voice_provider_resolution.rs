//! Main-process voice provider resolution (`main/services/voice-provider-resolution.ts`).

use aiden_voice::budget::{
    VoiceProviderInputs, VoiceProviderResolution, effective_local_model_id, resolve_voice_provider,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoiceProviderSettings {
    /// `"openai"`, `"gemini"`, `"local"`, or `None` for Automatic.
    pub voice_provider: Option<String>,
    pub local_voice_model: Option<String>,
    pub gemini_usage_scope: Option<String>,
}

/// `isGeminiUsageScope` (`renderer/shared/gemini-usage-scope.ts`).
pub fn is_gemini_usage_scope(value: Option<&str>) -> bool {
    matches!(value, Some("transcription_only" | "models_and_transcription"))
}

/// `defaultGeminiUsageScope`: existing configured users keep the chat-model access they had before
/// scopes existed.
pub fn default_gemini_usage_scope(stored: Option<&str>, has_key: bool) -> &str {
    stored.unwrap_or(if has_key { "models_and_transcription" } else { "transcription_only" })
}

pub trait VoiceProviderResolverDeps {
    fn settings(&self) -> VoiceProviderSettings;
    fn installed_models(&self) -> Result<Vec<String>, String>;
    fn engine_ready(&self, model_id: &str) -> Result<bool, String>;
    fn has_openai_key(&self) -> Result<bool, String>;
    fn has_google_key(&self) -> Result<bool, String>;
}

/// The installed models dictation can use: a chosen model stands or falls with its own engine;
/// without a usable choice, models whose engine cannot load are skipped.
fn usable_local_models(
    installed: &[String],
    chosen: Option<&str>,
    deps: &dyn VoiceProviderResolverDeps,
) -> (Vec<String>, bool) {
    let Some(effective) = effective_local_model_id(chosen, installed) else {
        return (installed.to_vec(), false);
    };
    if deps.engine_ready(effective).unwrap_or(false) {
        return (installed.to_vec(), true);
    }
    if Some(effective) == chosen {
        return (installed.to_vec(), false);
    }
    let mut usable = Vec::new();
    for model_id in installed {
        if model_id != effective && deps.engine_ready(model_id).unwrap_or(false) {
            usable.push(model_id.clone());
        }
    }
    if !usable.is_empty() { (usable, true) } else { (installed.to_vec(), false) }
}

pub fn resolve_voice_provider_with_deps(deps: &dyn VoiceProviderResolverDeps) -> VoiceProviderResolution {
    let settings = deps.settings();
    let installed = deps.installed_models().unwrap_or_default();
    let explicit_cloud = matches!(settings.voice_provider.as_deref(), Some("openai" | "gemini"));
    let chosen = settings.local_voice_model.as_deref().filter(|s| !s.is_empty());
    let (local_installed, engine_ready) =
        if explicit_cloud { (installed, false) } else { usable_local_models(&installed, chosen, deps) };
    let has_openai_key = deps.has_openai_key().unwrap_or(false);
    let has_google_key = deps.has_google_key().unwrap_or(false);

    resolve_voice_provider(&VoiceProviderInputs {
        explicit: settings.voice_provider.clone(),
        local_model_id: chosen.map(str::to_owned),
        installed_local_models: local_installed,
        engine_ready,
        has_openai_key,
        has_gemini_voice: has_google_key && is_gemini_usage_scope(settings.gemini_usage_scope.as_deref()),
    })
}
