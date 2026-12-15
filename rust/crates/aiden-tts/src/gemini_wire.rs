//! Google Gemini TTS wire helpers (`main/services/tts/gemini-wire.ts`).

use crate::settings::{TTS_LIMITS, TtsErrorCode, TtsModelId, TtsVoiceKind};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::OnceLock;

pub const TTS_AUDIO_SAMPLE_RATE: u32 = 24_000;
pub const TTS_AUDIO_CHANNELS: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TtsWireAudioMime {
    #[serde(rename = "audio/wav")]
    AudioWav,
    #[serde(rename = "audio/l16")]
    AudioL16,
}

impl TtsWireAudioMime {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AudioWav => "audio/wav",
            Self::AudioL16 => "audio/l16",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsSynthesisWireRequest {
    pub model: TtsModelId,
    pub transcript: String,
    pub voice: String,
    pub style: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechMetadataAnnotation {
    #[serde(rename = "type")]
    pub kind: String,
    pub style: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractionTextContent {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Vec<SpeechMetadataAnnotation>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractionInputStep {
    #[serde(rename = "type")]
    pub kind: String,
    pub content: Vec<InteractionTextContent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractionResponseFormat {
    #[serde(rename = "type")]
    pub kind: String,
    pub mime_type: String,
    pub sample_rate: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractionSpeaker {
    pub voice: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractionSpeechConfig {
    pub speakers: Vec<InteractionSpeaker>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractionGenerationConfig {
    pub speech_config: InteractionSpeechConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TtsInteractionBody {
    pub model: TtsModelId,
    pub store: bool,
    pub stream: bool,
    pub input: Vec<InteractionInputStep>,
    pub response_format: InteractionResponseFormat,
    pub generation_config: InteractionGenerationConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TtsWireError {
    pub code: TtsErrorCode,
    pub message: String,
    pub retryable: bool,
    pub generation_may_have_been_billed: bool,
}

impl TtsWireError {
    pub fn new(
        code: TtsErrorCode,
        message: impl Into<String>,
        retryable: bool,
        generation_may_have_been_billed: bool,
    ) -> Self {
        Self { code, message: message.into(), retryable, generation_may_have_been_billed }
    }
}

pub fn build_tts_interaction_body(request: &TtsSynthesisWireRequest) -> Result<TtsInteractionBody, TtsWireError> {
    if request.transcript.trim().is_empty() {
        return Err(TtsWireError::new(TtsErrorCode::InvalidResponse, "Nothing to synthesize.", false, false));
    }
    if request.transcript.len() > TTS_LIMITS.segment_max_bytes {
        return Err(TtsWireError::new(TtsErrorCode::ResponseTooLarge, "Segment exceeds the size limit.", false, false));
    }
    if request.voice.is_empty() {
        return Err(TtsWireError::new(TtsErrorCode::VoiceUnavailable, "No voice selected.", false, false));
    }
    let annotations = if request.style.is_empty() {
        None
    } else {
        Some(vec![SpeechMetadataAnnotation { kind: "speech_metadata".to_owned(), style: request.style.clone() }])
    };
    Ok(TtsInteractionBody {
        model: request.model,
        store: false,
        stream: false,
        input: vec![InteractionInputStep {
            kind: "user_input".to_owned(),
            content: vec![InteractionTextContent {
                kind: "text".to_owned(),
                text: request.transcript.clone(),
                annotations,
            }],
        }],
        response_format: InteractionResponseFormat {
            kind: "audio".to_owned(),
            mime_type: "audio/wav".to_owned(),
            sample_rate: TTS_AUDIO_SAMPLE_RATE,
        },
        generation_config: InteractionGenerationConfig {
            speech_config: InteractionSpeechConfig {
                speakers: vec![InteractionSpeaker { voice: request.voice.clone() }],
            },
        },
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsSynthesizedAudio {
    pub bytes: Vec<u8>,
    pub mime_type: TtsWireAudioMime,
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TtsSynthesisUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsUnarySynthesisResult {
    pub audio: TtsSynthesizedAudio,
    pub usage: TtsSynthesisUsage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub data_bytes: u32,
}

fn decode_base64_strict(data: &str) -> Result<Vec<u8>, TtsWireError> {
    if data.is_empty() {
        return Err(TtsWireError::new(TtsErrorCode::InvalidResponse, "Audio payload is empty.", false, false));
    }
    let bytes = BASE64.decode(data).map_err(|_| {
        TtsWireError::new(TtsErrorCode::InvalidResponse, "Audio payload could not be decoded.", false, false)
    })?;
    if bytes.is_empty() {
        return Err(TtsWireError::new(
            TtsErrorCode::InvalidResponse,
            "Audio payload could not be decoded.",
            false,
            false,
        ));
    }
    Ok(bytes)
}

/// Validate a RIFF/WAVE container by parsing its chunks.
pub fn validate_wav_container(bytes: &[u8]) -> Result<WavInfo, TtsWireError> {
    if bytes.len() < 12 {
        return Err(TtsWireError::new(TtsErrorCode::InvalidResponse, "Audio container is truncated.", false, false));
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(TtsWireError::new(TtsErrorCode::InvalidResponse, "Audio container is not WAV.", false, false));
    }
    let mut offset = 12usize;
    let mut fmt: Option<(u32, u16, u16)> = None;
    let mut data_bytes: u32 = 0;

    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size =
            u32::from_le_bytes([bytes[offset + 4], bytes[offset + 5], bytes[offset + 6], bytes[offset + 7]]) as usize;
        let body = offset + 8;
        if body.saturating_add(chunk_size) > bytes.len() {
            return Err(TtsWireError::new(
                TtsErrorCode::InvalidResponse,
                "Audio chunk exceeds container.",
                false,
                false,
            ));
        }
        if chunk_id == b"fmt " && chunk_size >= 16 {
            let audio_format = u16::from_le_bytes([bytes[body], bytes[body + 1]]);
            let channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
            let sample_rate = u32::from_le_bytes([bytes[body + 4], bytes[body + 5], bytes[body + 6], bytes[body + 7]]);
            let bits_per_sample = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
            if audio_format != 1 || bits_per_sample != 16 {
                return Err(TtsWireError::new(
                    TtsErrorCode::InvalidResponse,
                    "Audio format is not 16-bit PCM.",
                    false,
                    false,
                ));
            }
            fmt = Some((sample_rate, channels, bits_per_sample));
        } else if chunk_id == b"data" {
            data_bytes = chunk_size as u32;
        }
        offset = body + chunk_size + (chunk_size % 2);
    }

    let Some((sample_rate, channels, bits_per_sample)) = fmt else {
        return Err(TtsWireError::new(
            TtsErrorCode::InvalidResponse,
            "Audio container is missing PCM data.",
            false,
            false,
        ));
    };
    if data_bytes == 0 {
        return Err(TtsWireError::new(
            TtsErrorCode::InvalidResponse,
            "Audio container is missing PCM data.",
            false,
            false,
        ));
    }
    Ok(WavInfo { sample_rate, channels, bits_per_sample, data_bytes })
}

fn parse_audio_content(content: &Value) -> Result<TtsSynthesizedAudio, TtsWireError> {
    let Some(obj) = content.as_object() else {
        return Err(TtsWireError::new(TtsErrorCode::InvalidResponse, "Audio content is malformed.", false, false));
    };
    let mime_type = obj.get("mime_type").and_then(Value::as_str);
    if mime_type != Some("audio/wav") {
        return Err(TtsWireError::new(TtsErrorCode::InvalidResponse, "Unexpected audio format.", false, false));
    }
    let data = obj.get("data").and_then(Value::as_str).unwrap_or_default();
    let bytes = decode_base64_strict(data)?;
    if bytes.len() > TTS_LIMITS.segment_audio_max_bytes {
        return Err(TtsWireError::new(
            TtsErrorCode::ResponseTooLarge,
            "Audio segment exceeds the size limit.",
            false,
            false,
        ));
    }
    let info = validate_wav_container(&bytes)?;
    if info.sample_rate != TTS_AUDIO_SAMPLE_RATE || info.channels != TTS_AUDIO_CHANNELS {
        return Err(TtsWireError::new(TtsErrorCode::InvalidResponse, "Expected 24 kHz mono WAV audio.", false, true));
    }
    Ok(TtsSynthesizedAudio {
        bytes,
        mime_type: TtsWireAudioMime::AudioWav,
        sample_rate: info.sample_rate,
        channels: info.channels,
    })
}

const JS_MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn parse_safe_nonneg_int(value: Option<&Value>) -> Option<u64> {
    let v = value?;
    if let Some(u) = v.as_u64() {
        return (u <= JS_MAX_SAFE_INTEGER).then_some(u);
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f.fract() == 0.0
        && f <= JS_MAX_SAFE_INTEGER as f64
    {
        return Some(f as u64);
    }
    None
}

fn parse_usage(usage: Option<&Value>) -> TtsSynthesisUsage {
    let Some(obj) = usage.and_then(Value::as_object) else {
        return TtsSynthesisUsage::default();
    };
    TtsSynthesisUsage {
        input_tokens: parse_safe_nonneg_int(obj.get("total_input_tokens")),
        output_tokens: parse_safe_nonneg_int(obj.get("total_output_tokens")),
    }
}

pub fn parse_unary_synthesis_response(response: &Value) -> Result<TtsUnarySynthesisResult, TtsWireError> {
    let Some(obj) = response.as_object() else {
        return Err(TtsWireError::new(TtsErrorCode::InvalidResponse, "Provider response is malformed.", false, false));
    };
    let status = obj.get("status").and_then(Value::as_str);
    if status != Some("completed") {
        let has_errors = obj.get("errors").is_some_and(|e| e.is_object() || e.is_array());
        if status == Some("failed") || has_errors {
            return Err(TtsWireError::new(
                TtsErrorCode::ProviderUnavailable,
                "The model could not generate speech.",
                false,
                false,
            ));
        }
        return Err(TtsWireError::new(
            TtsErrorCode::ResponseIncomplete,
            "Speech generation did not complete.",
            true,
            true,
        ));
    }
    if let Some(steps) = obj.get("steps").and_then(Value::as_array) {
        for step in steps {
            let Some(step_obj) = step.as_object() else {
                continue;
            };
            if step_obj.get("type").and_then(Value::as_str) != Some("model_output") {
                continue;
            }
            if let Some(contents) = step_obj.get("content").and_then(Value::as_array) {
                for content in contents {
                    if content.get("type").and_then(Value::as_str) != Some("audio") {
                        continue;
                    }
                    return Ok(TtsUnarySynthesisResult {
                        audio: parse_audio_content(content)?,
                        usage: parse_usage(obj.get("usage")),
                    });
                }
            }
        }
    }
    if let Some(output_audio) = obj.get("output_audio").filter(|v| v.is_object()) {
        return Ok(TtsUnarySynthesisResult {
            audio: parse_audio_content(output_audio)?,
            usage: parse_usage(obj.get("usage")),
        });
    }
    Err(TtsWireError::new(TtsErrorCode::InvalidResponse, "No audio in the provider response.", false, false))
}

#[allow(clippy::expect_used, reason = "compile-time constant regex")]
fn status_code_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:\b|^)([45]\d\d)(?:\b|$)").expect("valid regex"))
}

pub fn classify_tts_provider_error(raw: &str) -> TtsWireError {
    let status = status_code_re().captures(raw).and_then(|c| c.get(1)).and_then(|m| m.as_str().parse::<u16>().ok());

    if raw.contains("API key") || raw.contains("api key") || status == Some(401) {
        return TtsWireError::new(TtsErrorCode::InvalidCredential, "The Google API key was rejected.", false, false);
    }
    if status == Some(403) || raw.contains("PERMISSION_DENIED") {
        return TtsWireError::new(
            TtsErrorCode::PermissionDenied,
            "Google denied access to this operation.",
            false,
            false,
        );
    }
    if status == Some(404) || raw.contains("NOT_FOUND") {
        return TtsWireError::new(TtsErrorCode::NotFound, "The requested model or voice is unavailable.", false, false);
    }
    if status == Some(429) || raw.contains("RESOURCE_EXHAUSTED") || raw.contains("quota") {
        return TtsWireError::new(TtsErrorCode::Quota, "Google usage limits were reached.", true, false);
    }
    if status.is_some_and(|s| s >= 500) {
        return TtsWireError::new(TtsErrorCode::ProviderUnavailable, "Google is temporarily unavailable.", true, true);
    }
    if raw.contains("ENOTFOUND")
        || raw.contains("ETIMEDOUT")
        || raw.contains("ECONNRESET")
        || raw.contains("fetch failed")
        || raw.contains("AbortError")
        || raw.contains("timed out")
        || raw.contains("timeout")
    {
        return TtsWireError::new(TtsErrorCode::Network, "The network request to Google did not complete.", true, true);
    }
    TtsWireError::new(TtsErrorCode::ProviderUnavailable, "Speech generation failed.", false, true)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsVoiceSummary {
    pub provider_voice_id: String,
    pub name: String,
    pub kind: TtsVoiceKind,
}

pub fn tts_starter_prebuilt_voices() -> Vec<TtsVoiceSummary> {
    ["Kore", "Puck", "Charon", "Aoede"]
        .into_iter()
        .map(|name| TtsVoiceSummary {
            provider_voice_id: name.to_owned(),
            name: name.to_owned(),
            kind: TtsVoiceKind::Prebuilt,
        })
        .collect()
}
