//! Shared Text-to-Speech (Read aloud) contracts (`renderer/shared/tts.ts`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const TTS_SETTINGS_VERSION: u32 = 1;

pub const TTS_MODEL_IDS: [&str; 2] = ["gemini-3.8-flash-tts", "gemini-3.8-flash-lite-tts"];

pub const TTS_PREVIEW_SENTENCE: &str = "This is a short preview of the selected voice.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TtsLimits {
    pub source_max_bytes: usize,
    pub transcript_max_bytes: usize,
    pub segment_target_min_chars: usize,
    pub segment_target_max_chars: usize,
    pub segment_max_bytes: usize,
    pub preview_max_chars: usize,
    pub delivery_note_max_chars: usize,
    pub design_description_max_chars: usize,
    pub segment_audio_max_bytes: usize,
    pub session_audio_max_bytes: usize,
    pub audio_read_max_bytes: usize,
    pub request_timeout_ms: u64,
    pub paused_job_expiry_ms: u64,
    pub recording_max_bytes: usize,
}

pub const TTS_LIMITS: TtsLimits = TtsLimits {
    source_max_bytes: 1024 * 1024,
    transcript_max_bytes: 128 * 1024,
    segment_target_min_chars: 600,
    segment_target_max_chars: 1200,
    segment_max_bytes: 4 * 1024,
    preview_max_chars: 400,
    delivery_note_max_chars: 240,
    design_description_max_chars: 1000,
    segment_audio_max_bytes: 8 * 1024 * 1024,
    session_audio_max_bytes: 32 * 1024 * 1024,
    audio_read_max_bytes: 64 * 1024,
    request_timeout_ms: 60_000,
    paused_job_expiry_ms: 10 * 60_000,
    recording_max_bytes: 8 * 1024 * 1024,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TtsModelId {
    #[serde(rename = "gemini-3.8-flash-tts")]
    Gemini38FlashTts,
    #[serde(rename = "gemini-3.8-flash-lite-tts")]
    Gemini38FlashLiteTts,
}

impl TtsModelId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gemini38FlashTts => "gemini-3.8-flash-tts",
            Self::Gemini38FlashLiteTts => "gemini-3.8-flash-lite-tts",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "gemini-3.8-flash-tts" => Some(Self::Gemini38FlashTts),
            "gemini-3.8-flash-lite-tts" => Some(Self::Gemini38FlashLiteTts),
            _ => None,
        }
    }
}

pub fn is_tts_model_id(value: &str) -> bool {
    TtsModelId::parse(value).is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TtsVoiceKind {
    Prebuilt,
    Prompted,
    Replicated,
}

impl TtsVoiceKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "prebuilt" => Some(Self::Prebuilt),
            "prompted" => Some(Self::Prompted),
            "replicated" => Some(Self::Replicated),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TtsDeliveryPreset {
    Neutral,
    Conversational,
    Calm,
}

impl TtsDeliveryPreset {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "neutral" => Some(Self::Neutral),
            "conversational" => Some(Self::Conversational),
            "calm" => Some(Self::Calm),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Conversational => "conversational",
            Self::Calm => "calm",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TtsCredentialSource {
    #[serde(rename = "saved-google")]
    SavedGoogle,
    #[serde(rename = "dedicated")]
    Dedicated,
}

impl TtsCredentialSource {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "saved-google" => Some(Self::SavedGoogle),
            "dedicated" => Some(Self::Dedicated),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SavedGoogle => "saved-google",
            Self::Dedicated => "dedicated",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsSelectedVoice {
    pub kind: TtsVoiceKind,
    pub local_voice_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsDeliveryPreferences {
    pub preset: TtsDeliveryPreset,
    pub note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsReadingPreferences {
    pub inline_code: bool,
    pub fenced_code: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TtsAudioRetention {
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsSettingsV1 {
    pub version: u32,
    pub enabled: bool,
    pub credential_source: TtsCredentialSource,
    pub model: TtsModelId,
    pub selected_voice: Option<TtsSelectedVoice>,
    pub delivery: TtsDeliveryPreferences,
    pub reading: TtsReadingPreferences,
    pub audio_retention: TtsAudioRetention,
}

impl Default for TtsSettingsV1 {
    fn default() -> Self {
        default_tts_settings()
    }
}

pub fn default_tts_settings() -> TtsSettingsV1 {
    TtsSettingsV1 {
        version: TTS_SETTINGS_VERSION,
        enabled: false,
        credential_source: TtsCredentialSource::SavedGoogle,
        model: TtsModelId::Gemini38FlashTts,
        selected_voice: None,
        delivery: TtsDeliveryPreferences { preset: TtsDeliveryPreset::Neutral, note: String::new() },
        reading: TtsReadingPreferences { inline_code: true, fenced_code: false },
        audio_retention: TtsAudioRetention::Session,
    }
}

fn truncate_utf16_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Canonicalize a persisted/patched settings document onto a valid v1 shape.
pub fn normalize_tts_settings(value: Option<&Value>) -> TtsSettingsV1 {
    let defaults = default_tts_settings();
    let Some(obj) = value.and_then(Value::as_object) else {
        return defaults;
    };
    let delivery_obj = obj.get("delivery").and_then(Value::as_object);
    let reading_obj = obj.get("reading").and_then(Value::as_object);
    let voice_obj = obj.get("selectedVoice").and_then(Value::as_object);

    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    let credential_source = obj
        .get("credentialSource")
        .and_then(Value::as_str)
        .and_then(TtsCredentialSource::parse)
        .unwrap_or(TtsCredentialSource::SavedGoogle);
    let model = obj.get("model").and_then(Value::as_str).and_then(TtsModelId::parse).unwrap_or(defaults.model);
    let selected_voice = voice_obj.and_then(|v| {
        let kind = v.get("kind").and_then(Value::as_str).and_then(TtsVoiceKind::parse)?;
        let id = v.get("localVoiceId").and_then(Value::as_str)?;
        if id.is_empty() {
            return None;
        }
        Some(TtsSelectedVoice { kind, local_voice_id: id.to_owned() })
    });
    let delivery = TtsDeliveryPreferences {
        preset: delivery_obj
            .and_then(|d| d.get("preset"))
            .and_then(Value::as_str)
            .and_then(TtsDeliveryPreset::parse)
            .unwrap_or(TtsDeliveryPreset::Neutral),
        note: delivery_obj
            .and_then(|d| d.get("note"))
            .and_then(Value::as_str)
            .map(|n| truncate_utf16_chars(n, TTS_LIMITS.delivery_note_max_chars))
            .unwrap_or_default(),
    };
    let reading = TtsReadingPreferences {
        inline_code: reading_obj.and_then(|r| r.get("inlineCode")).and_then(Value::as_bool).unwrap_or(true),
        fenced_code: reading_obj.and_then(|r| r.get("fencedCode")).and_then(Value::as_bool).unwrap_or(false),
    };

    TtsSettingsV1 {
        version: TTS_SETTINGS_VERSION,
        enabled,
        credential_source,
        model,
        selected_voice,
        delivery,
        reading,
        audio_retention: TtsAudioRetention::Session,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsSettingsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_source: Option<TtsCredentialSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<TtsModelId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_voice: Option<Option<TtsSelectedVoice>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<TtsDeliveryPreferences>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading: Option<TtsReadingPreferences>,
}

impl TtsSettingsPatch {
    pub fn apply_to(&self, current: &TtsSettingsV1) -> TtsSettingsV1 {
        let mut next = current.clone();
        if let Some(enabled) = self.enabled {
            next.enabled = enabled;
        }
        if let Some(cs) = self.credential_source {
            next.credential_source = cs;
        }
        if let Some(model) = self.model {
            next.model = model;
        }
        if let Some(voice) = &self.selected_voice {
            next.selected_voice = voice.clone();
        }
        if let Some(delivery) = &self.delivery {
            next.delivery = delivery.clone();
        }
        if let Some(reading) = self.reading {
            next.reading = reading;
        }
        next
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TtsValidationError(pub String);

fn has_only_allowed_keys(obj: &serde_json::Map<String, Value>, allowed: &[&str]) -> bool {
    obj.keys().all(|k| allowed.contains(&k.as_str()))
}

/// Strictly parse a settings patch from JSON.
pub fn parse_tts_settings_patch(value: &Value) -> Result<TtsSettingsPatch, TtsValidationError> {
    let Some(obj) = value.as_object() else {
        return Err(TtsValidationError("Invalid TTS settings patch.".into()));
    };
    const ALLOWED: &[&str] = &["enabled", "credentialSource", "model", "selectedVoice", "delivery", "reading"];
    if !has_only_allowed_keys(obj, ALLOWED) {
        return Err(TtsValidationError("Invalid TTS settings patch field.".into()));
    }
    let mut patch = TtsSettingsPatch::default();
    if let Some(v) = obj.get("enabled") {
        let Some(b) = v.as_bool() else {
            return Err(TtsValidationError("Invalid TTS enabled flag.".into()));
        };
        patch.enabled = Some(b);
    }
    if let Some(v) = obj.get("credentialSource") {
        let Some(cs) = v.as_str().and_then(TtsCredentialSource::parse) else {
            return Err(TtsValidationError("Invalid TTS credential source.".into()));
        };
        patch.credential_source = Some(cs);
    }
    if let Some(v) = obj.get("model") {
        let Some(model) = v.as_str().and_then(TtsModelId::parse) else {
            return Err(TtsValidationError("Invalid TTS model.".into()));
        };
        patch.model = Some(model);
    }
    if let Some(v) = obj.get("selectedVoice") {
        if v.is_null() {
            patch.selected_voice = Some(None);
        } else {
            let Some(voice) = v.as_object() else {
                return Err(TtsValidationError("Invalid TTS voice selection.".into()));
            };
            if !has_only_allowed_keys(voice, &["kind", "localVoiceId"]) {
                return Err(TtsValidationError("Invalid TTS voice selection.".into()));
            }
            let Some(kind) = voice.get("kind").and_then(Value::as_str).and_then(TtsVoiceKind::parse) else {
                return Err(TtsValidationError("Invalid TTS voice selection.".into()));
            };
            let Some(id) = voice.get("localVoiceId").and_then(Value::as_str) else {
                return Err(TtsValidationError("Invalid TTS voice selection.".into()));
            };
            if id.is_empty() || id.len() > 256 {
                return Err(TtsValidationError("Invalid TTS voice selection.".into()));
            }
            patch.selected_voice = Some(Some(TtsSelectedVoice { kind, local_voice_id: id.to_owned() }));
        }
    }
    if let Some(v) = obj.get("delivery") {
        let Some(delivery) = v.as_object() else {
            return Err(TtsValidationError("Invalid TTS delivery preference.".into()));
        };
        if !has_only_allowed_keys(delivery, &["preset", "note"]) {
            return Err(TtsValidationError("Invalid TTS delivery preference.".into()));
        }
        let Some(preset) = delivery.get("preset").and_then(Value::as_str).and_then(TtsDeliveryPreset::parse) else {
            return Err(TtsValidationError("Invalid TTS delivery preference.".into()));
        };
        let Some(note) = delivery.get("note").and_then(Value::as_str) else {
            return Err(TtsValidationError("Invalid TTS delivery preference.".into()));
        };
        if note.chars().count() > TTS_LIMITS.delivery_note_max_chars {
            return Err(TtsValidationError("Invalid TTS delivery preference.".into()));
        }
        patch.delivery = Some(TtsDeliveryPreferences { preset, note: note.to_owned() });
    }
    if let Some(v) = obj.get("reading") {
        let Some(reading) = v.as_object() else {
            return Err(TtsValidationError("Invalid TTS reading preference.".into()));
        };
        if !has_only_allowed_keys(reading, &["inlineCode", "fencedCode"]) {
            return Err(TtsValidationError("Invalid TTS reading preference.".into()));
        }
        let Some(inline_code) = reading.get("inlineCode").and_then(Value::as_bool) else {
            return Err(TtsValidationError("Invalid TTS reading preference.".into()));
        };
        let Some(fenced_code) = reading.get("fencedCode").and_then(Value::as_bool) else {
            return Err(TtsValidationError("Invalid TTS reading preference.".into()));
        };
        patch.reading = Some(TtsReadingPreferences { inline_code, fenced_code });
    }
    Ok(patch)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsSourceRef {
    pub chat_id: String,
    pub message_id: String,
    pub source_revision: String,
}

pub fn parse_tts_source_ref(value: &Value) -> Result<TtsSourceRef, TtsValidationError> {
    let Some(obj) = value.as_object() else {
        return Err(TtsValidationError("Invalid TTS source reference.".into()));
    };
    if !has_only_allowed_keys(obj, &["chatId", "messageId", "sourceRevision"]) {
        return Err(TtsValidationError("Invalid TTS source reference.".into()));
    }
    let Some(chat_id) = obj.get("chatId").and_then(Value::as_str) else {
        return Err(TtsValidationError("Invalid TTS source reference.".into()));
    };
    let Some(message_id) = obj.get("messageId").and_then(Value::as_str) else {
        return Err(TtsValidationError("Invalid TTS source reference.".into()));
    };
    let Some(source_revision) = obj.get("sourceRevision").and_then(Value::as_str) else {
        return Err(TtsValidationError("Invalid TTS source reference.".into()));
    };
    if chat_id.is_empty()
        || chat_id.len() > 200
        || message_id.is_empty()
        || message_id.len() > 200
        || source_revision.is_empty()
        || source_revision.len() > 200
    {
        return Err(TtsValidationError("Invalid TTS source reference.".into()));
    }
    Ok(TtsSourceRef {
        chat_id: chat_id.to_owned(),
        message_id: message_id.to_owned(),
        source_revision: source_revision.to_owned(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsStartRequest {
    pub request_id: String,
    pub source: TtsSourceRef,
    pub settings_revision: String,
}

pub fn parse_tts_start_request(value: &Value) -> Result<TtsStartRequest, TtsValidationError> {
    let Some(obj) = value.as_object() else {
        return Err(TtsValidationError("Invalid TTS start request.".into()));
    };
    if !has_only_allowed_keys(obj, &["requestId", "source", "settingsRevision"]) {
        return Err(TtsValidationError("Invalid TTS start request.".into()));
    }
    let Some(request_id) = obj.get("requestId").and_then(Value::as_str) else {
        return Err(TtsValidationError("Invalid TTS start request.".into()));
    };
    let Some(settings_revision) = obj.get("settingsRevision").and_then(Value::as_str) else {
        return Err(TtsValidationError("Invalid TTS start request.".into()));
    };
    if request_id.is_empty() || request_id.len() > 128 || settings_revision.is_empty() || settings_revision.len() > 128
    {
        return Err(TtsValidationError("Invalid TTS start request.".into()));
    }
    let Some(source_val) = obj.get("source") else {
        return Err(TtsValidationError("Invalid TTS start request.".into()));
    };
    let source = parse_tts_source_ref(source_val)?;
    Ok(TtsStartRequest { request_id: request_id.to_owned(), source, settings_revision: settings_revision.to_owned() })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TtsJobPhase {
    Preparing,
    Generating,
    Buffering,
    Playing,
    Paused,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TtsJobKind {
    #[serde(rename = "read-aloud")]
    ReadAloud,
    #[serde(rename = "preview")]
    Preview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsErrorCode {
    SetupRequired,
    SecureStorageUnavailable,
    InvalidCredential,
    ModelUnavailable,
    VoiceUnavailable,
    PermissionDenied,
    Quota,
    ProviderUnavailable,
    Network,
    InvalidResponse,
    SourceChanged,
    ResponseIncomplete,
    ResponseTooLarge,
    OwnerInvalidated,
    AudioBufferLimit,
    PlaybackUnavailable,
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsSafeError {
    pub code: TtsErrorCode,
    pub message: String,
    pub retryable: bool,
    pub generation_may_have_been_billed: bool,
}

impl TtsSafeError {
    pub fn new(
        code: TtsErrorCode,
        message: impl Into<String>,
        retryable: bool,
        generation_may_have_been_billed: bool,
    ) -> Self {
        Self { code, message: message.into(), retryable, generation_may_have_been_billed }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsJobSnapshot {
    pub job_id: String,
    pub chat_id: Option<String>,
    pub kind: TtsJobKind,
    pub phase: TtsJobPhase,
    pub total_segments: usize,
    pub ready_segments: usize,
    pub omissions: Vec<String>,
    pub error: Option<TtsSafeError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum TtsServiceEvent {
    Job { snapshot: TtsJobSnapshot },
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsStatusV1 {
    pub settings: TtsSettingsV1,
    pub settings_revision: String,
    pub credential_ready: bool,
    pub credential_source_label: String,
    pub synthesis_ready: bool,
}
