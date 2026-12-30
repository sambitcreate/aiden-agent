//! Audio-scaled transcription budgets (`renderer/shared/local-speech-budget.ts`,
//! `renderer/lib/cloud-transcription-chunks.ts`) and local-first voice provider resolution
//! (`renderer/shared/voice-provider.ts`).

/// Worker model load deadline (3 minutes).
pub const LOAD_DEADLINE_MS: u64 = 180_000;
/// Worker status ping deadline (30 seconds).
pub const STATUS_DEADLINE_MS: u64 = 30_000;
/// Maximum signed 32-bit timer delay in milliseconds.
pub const MAX_TIMER_DELAY_MS: u64 = 2_147_483_647;

/// Recordings up to 60 seconds go as one cloud request.
pub const CLOUD_CHUNK_THRESHOLD_SECONDS: f64 = 60.0;
const CLOUD_BASE_BUDGET_MS: u64 = 45_000;
const CLOUD_BUDGET_MS_PER_EXTRA_SECOND: f64 = 500.0;
const CLOUD_MAX_BUDGET_MS: u64 = 10 * 60_000;

/// Transcription gets at least two minutes, and 20× real time for long clips.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn transcribe_deadline_ms(audio_seconds: f64) -> u64 {
    let scaled = (20_000.0 * audio_seconds.max(0.0)).ceil();
    let scaled_u64 =
        if scaled.is_finite() && scaled >= 0.0 && scaled <= (u64::MAX as f64) { scaled as u64 } else { u64::MAX };
    scaled_u64.max(120_000)
}

/// Outer budget for one supervised on-device transcription:
/// `2 * (LOAD_DEADLINE_MS + transcribe_deadline_ms(audio_seconds)) + 15_000`, capped at `MAX_TIMER_DELAY_MS`.
#[must_use]
pub fn local_supervised_budget_ms(audio_seconds: f64) -> u64 {
    let seconds = if audio_seconds.is_finite() { audio_seconds.max(0.0) } else { 0.0 };
    let inner = LOAD_DEADLINE_MS.saturating_add(transcribe_deadline_ms(seconds));
    let total = inner.saturating_mul(2).saturating_add(15_000);
    total.min(MAX_TIMER_DELAY_MS)
}

/// Outer budget for a cloud transcription of `audio_seconds`.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn cloud_transcription_budget_ms(audio_seconds: Option<f64>) -> u64 {
    let seconds = audio_seconds.filter(|s| s.is_finite()).unwrap_or(0.0);
    let extra = (seconds - CLOUD_CHUNK_THRESHOLD_SECONDS).max(0.0);
    let added = (extra * CLOUD_BUDGET_MS_PER_EXTRA_SECOND).ceil();
    let added_u64 =
        if added.is_finite() && added >= 0.0 && added <= (u64::MAX as f64) { added as u64 } else { u64::MAX };
    CLOUD_BASE_BUDGET_MS.saturating_add(added_u64).min(CLOUD_MAX_BUDGET_MS)
}

/// Reason why voice input needs setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceSetupReason {
    /// Local selected, no local model installed.
    NoLocalModel,
    /// Automatic mode, no local model or cloud key available.
    NoProvider,
    /// Local model installed, but the local speech engine could not start.
    LocalEngineUnavailable,
}

/// Resolved voice provider for dictation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceProviderResolution {
    /// Local on-device speech engine.
    ReadyLocal {
        /// Catalog model id.
        model_id: String,
        /// Whether chosen automatically.
        automatic: bool,
    },
    /// Cloud provider (`"openai"` or `"gemini"`).
    ReadyCloud {
        /// `"openai"` or `"gemini"`.
        provider: &'static str,
        /// Whether chosen automatically.
        automatic: bool,
    },
    /// Setup required before dictation can run.
    NeedsSetup {
        /// Why setup is needed.
        reason: VoiceSetupReason,
    },
}

/// Inputs gathered by main for voice provider resolution.
#[derive(Clone, Debug, Default)]
pub struct VoiceProviderInputs {
    /// Explicit provider preference (`"openai"`, `"gemini"`, `"local"`), or `None` for Automatic.
    pub explicit: Option<String>,
    /// Explicitly chosen local model id.
    pub local_model_id: Option<String>,
    /// Installed on-device models in catalog order (recommended first).
    pub installed_local_models: Vec<String>,
    /// Whether the on-device speech engine is ready.
    pub engine_ready: bool,
    /// Whether an OpenAI API key is configured.
    pub has_openai_key: bool,
    /// Whether Gemini voice is configured.
    pub has_gemini_voice: bool,
}

/// The on-device model dictation uses: the chosen one when installed, else the
/// first installed model in catalog order.
#[must_use]
pub fn effective_local_model_id<'a>(
    local_model_id: Option<&'a str>,
    installed_local_models: &'a [String],
) -> Option<&'a str> {
    if let Some(id) = local_model_id
        && installed_local_models.iter().any(|m| m == id)
    {
        return Some(id);
    }
    installed_local_models.first().map(String::as_str)
}

/// Local-first voice provider resolution.
#[must_use]
pub fn resolve_voice_provider(input: &VoiceProviderInputs) -> VoiceProviderResolution {
    let local_model = effective_local_model_id(input.local_model_id.as_deref(), &input.installed_local_models);
    match input.explicit.as_deref() {
        Some("openai") => VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: false },
        Some("gemini") => VoiceProviderResolution::ReadyCloud { provider: "gemini", automatic: false },
        Some("local") => {
            let Some(model_id) = local_model else {
                return VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoLocalModel };
            };
            if !input.engine_ready {
                return VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::LocalEngineUnavailable };
            }
            VoiceProviderResolution::ReadyLocal { model_id: model_id.to_owned(), automatic: false }
        }
        _ => {
            if let Some(model_id) = local_model
                && input.engine_ready
            {
                return VoiceProviderResolution::ReadyLocal { model_id: model_id.to_owned(), automatic: true };
            }
            if input.has_openai_key {
                return VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: true };
            }
            if input.has_gemini_voice {
                return VoiceProviderResolution::ReadyCloud { provider: "gemini", automatic: true };
            }
            VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoProvider }
        }
    }
}

/// Setup message shown outside Settings → Voice & Speech.
#[must_use]
pub const fn voice_setup_message(reason: VoiceSetupReason) -> &'static str {
    match reason {
        VoiceSetupReason::NoLocalModel => "Download a voice model in Settings → Voice & Speech → Voice.",
        VoiceSetupReason::NoProvider => "Set up a voice provider in Settings → Voice & Speech → Voice.",
        VoiceSetupReason::LocalEngineUnavailable => {
            "On-device voice couldn't start. Restart Aiden, or choose a cloud provider in Settings → Voice & Speech → Voice."
        }
    }
}

/// Setup guidance phrased for Settings → Voice & Speech itself.
#[must_use]
pub const fn settings_setup_message(reason: VoiceSetupReason) -> &'static str {
    match reason {
        VoiceSetupReason::NoLocalModel => "Download an on-device model below.",
        VoiceSetupReason::NoProvider => {
            "No voice provider yet. Download an on-device model below or add an OpenAI or Gemini key."
        }
        VoiceSetupReason::LocalEngineUnavailable => {
            "On-device voice couldn't start. Restart Aiden, or choose a cloud provider."
        }
    }
}

/// Settings caption for the Automatic choice.
#[must_use]
pub fn automatic_voice_caption<F>(resolution: &VoiceProviderResolution, local_model_name: F) -> String
where
    F: Fn(&str) -> Option<String>,
{
    match resolution {
        VoiceProviderResolution::NeedsSetup { reason } => settings_setup_message(*reason).to_owned(),
        VoiceProviderResolution::ReadyLocal { model_id, .. } => {
            let name = local_model_name(model_id).unwrap_or_else(|| model_id.clone());
            format!("Automatic — using On-device ({name})")
        }
        VoiceProviderResolution::ReadyCloud { provider: "openai", .. } => "Automatic — using OpenAI".into(),
        VoiceProviderResolution::ReadyCloud { .. } => "Automatic — using Gemini".into(),
    }
}
