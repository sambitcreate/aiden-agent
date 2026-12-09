//! Versioned parent ↔ local speech worker protocol validation
//! (`main/services/local-speech-protocol.ts`).

use aiden_json::{Object, Value};

use crate::local_speech::catalog::SpeechModelFamily;

/// Current wire protocol version.
pub const LOCAL_SPEECH_PROTOCOL_VERSION: u32 = 2;
/// 30 minutes of 16 kHz mono audio.
pub const MAX_PCM_SAMPLES: usize = 16_000 * 60 * 30;
/// 64 MiB bound for Ogg/Opus payloads.
pub const MAX_OGG_OPUS_BYTES: usize = 64 * 1024 * 1024;
/// 30 s bound for a single stream feed frame.
pub const MAX_STREAM_FEED_SAMPLES: usize = 16_000 * 30;
/// Maximum vocabulary bias words per request.
pub const MAX_VOCABULARY_WORDS: usize = 100;
/// Maximum UTF-16 code units per vocabulary bias word.
pub const MAX_VOCABULARY_WORD_LENGTH: usize = 48;

/// Failure codes emitted by the worker.
pub const FAILURE_CODES: [&str; 5] =
    ["model-missing", "engine-unavailable", "decode-failed", "unsupported-audio", "invalid-request"];

/// Binary audio payload passed alongside a protocol frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtocolAudioPayload {
    /// Already an aligned `Vec<i16>`.
    Pcm16(Vec<i16>),
    /// Raw native-endian bytes representing PCM16 (e.g. `Buffer` / `Uint8Array`).
    RawPcmBytes(Vec<u8>),
    /// Raw Ogg/Opus container bytes.
    OggOpus(Vec<u8>),
    /// Invalid non-binary payload (array, string, etc.).
    Invalid,
}

fn is_non_empty_str(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

fn is_language_code(s: &str) -> bool {
    (2..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase())
}

fn is_stream_id(v: Option<&Value>) -> bool {
    let Some(s) = v.and_then(Value::as_str) else { return false };
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_spec_for(spec: Option<&Value>, model_id: Option<&Value>) -> bool {
    let Some(id) = model_id.and_then(Value::as_str).filter(|s| !s.is_empty()) else { return false };
    let Some(obj) = spec.and_then(Value::as_object) else { return false };
    if obj.get("id").and_then(Value::as_str) != Some(id) {
        return false;
    }
    if obj.get("family").and_then(Value::as_str).and_then(SpeechModelFamily::parse).is_none() {
        return false;
    }
    let Some(files) = obj.get("files").and_then(Value::as_object) else { return false };
    files.iter().all(|(_, v)| v.as_str().is_some())
}

fn is_vocabulary(v: Option<&Value>) -> bool {
    let Some(v) = v else { return true };
    let Some(arr) = v.as_array() else { return false };
    arr.len() <= MAX_VOCABULARY_WORDS
        && arr.iter().all(|item| {
            item.as_str().is_some_and(|w| !w.is_empty() && w.encode_utf16().count() <= MAX_VOCABULARY_WORD_LENGTH)
        })
}

/// Normalize a binary audio payload into an aligned `Vec<i16>` when valid.
#[must_use]
pub fn normalize_pcm16(payload: &ProtocolAudioPayload) -> Option<Vec<i16>> {
    match payload {
        ProtocolAudioPayload::Pcm16(samples) => Some(samples.clone()),
        ProtocolAudioPayload::RawPcmBytes(bytes) => {
            if !bytes.len().is_multiple_of(2) {
                return None;
            }
            Some(bytes.as_chunks::<2>().0.iter().map(|c| i16::from_ne_bytes(*c)).collect())
        }
        ProtocolAudioPayload::OggOpus(_) | ProtocolAudioPayload::Invalid => None,
    }
}

/// Validate a parent → worker frame (with optional binary audio payload).
/// When `audio` is `Some(RawPcmBytes)` and valid, normalizes it in place to `Pcm16`.
pub fn is_local_speech_parent_message(frame: &Object, audio: Option<&mut ProtocolAudioPayload>) -> bool {
    if frame.get("version").and_then(Value::as_f64) != Some(f64::from(LOCAL_SPEECH_PROTOCOL_VERSION)) {
        return false;
    }
    if !is_non_empty_str(frame.get("requestId")) {
        return false;
    }
    match frame.get("kind").and_then(Value::as_str) {
        Some("status") => frame.get("family").is_none_or(|f| f.as_str().and_then(SpeechModelFamily::parse).is_some()),
        Some("release") => true,
        Some("load") => {
            is_non_empty_str(frame.get("modelDirectory"))
                && is_spec_for(frame.get("spec"), frame.get("modelId"))
                && match frame.get("language") {
                    None | Some(Value::Null) => true,
                    Some(v) => v.as_str().is_some_and(is_language_code),
                }
        }
        Some("transcribe") => {
            if !is_non_empty_str(frame.get("modelDirectory"))
                || !is_spec_for(frame.get("spec"), frame.get("modelId"))
                || !match frame.get("language") {
                    Some(Value::Null) => true,
                    Some(v) => v.as_str().is_some_and(is_language_code),
                    None => false,
                }
                || frame.get("translate").and_then(Value::as_bool).is_none()
                || frame.get("trimSilence").and_then(Value::as_bool).is_none()
                || frame.get("vadModelPath").and_then(Value::as_str).is_none()
                || !is_vocabulary(frame.get("vocabulary"))
            {
                return false;
            }
            let Some(audio) = audio else { return false };
            match audio {
                ProtocolAudioPayload::Pcm16(s) => s.len() <= MAX_PCM_SAMPLES,
                ProtocolAudioPayload::RawPcmBytes(_) => {
                    let Some(samples) = normalize_pcm16(audio) else { return false };
                    if samples.len() > MAX_PCM_SAMPLES {
                        return false;
                    }
                    *audio = ProtocolAudioPayload::Pcm16(samples);
                    true
                }
                ProtocolAudioPayload::OggOpus(bytes) => !bytes.is_empty() && bytes.len() <= MAX_OGG_OPUS_BYTES,
                ProtocolAudioPayload::Invalid => false,
            }
        }
        Some("streamStart") => {
            is_stream_id(frame.get("streamId"))
                && is_non_empty_str(frame.get("modelDirectory"))
                && is_spec_for(frame.get("spec"), frame.get("modelId"))
                && match frame.get("language") {
                    Some(Value::Null) => true,
                    Some(v) => v.as_str().is_some_and(is_language_code),
                    None => false,
                }
                && is_vocabulary(frame.get("vocabulary"))
        }
        Some("streamFeed") => {
            if !is_stream_id(frame.get("streamId")) {
                return false;
            }
            let Some(audio) = audio else { return false };
            let Some(samples) = normalize_pcm16(audio) else { return false };
            if samples.is_empty() || samples.len() > MAX_STREAM_FEED_SAMPLES {
                return false;
            }
            *audio = ProtocolAudioPayload::Pcm16(samples);
            true
        }
        Some("streamFinalize" | "streamCancel") => is_stream_id(frame.get("streamId")),
        _ => false,
    }
}

/// Validate a worker → parent message frame.
#[must_use]
pub fn is_local_speech_worker_message(frame: &Object) -> bool {
    if frame.get("version").and_then(Value::as_f64) != Some(f64::from(LOCAL_SPEECH_PROTOCOL_VERSION)) {
        return false;
    }
    if !is_non_empty_str(frame.get("requestId")) {
        return false;
    }
    match frame.get("kind").and_then(Value::as_str) {
        Some("failure") => {
            frame.get("message").and_then(Value::as_str).is_some()
                && frame.get("code").is_none_or(|c| c.as_str().is_some_and(|s| FAILURE_CODES.contains(&s)))
        }
        Some("result") => {
            frame.get("ready").is_none_or(|v| v.as_bool().is_some())
                && frame.get("error").is_none_or(|v| v.is_null() || v.as_str().is_some())
                && frame.get("text").is_none_or(|v| v.as_str().is_some())
                && frame.get("language").is_none_or(|v| v.is_null() || v.as_str().is_some())
                && frame.get("decodeMs").is_none_or(|v| v.as_f64().is_some())
                && frame.get("loadMs").is_none_or(|v| v.as_f64().is_some())
                && frame.get("committed").is_none_or(|v| v.as_str().is_some())
                && frame.get("tentative").is_none_or(|v| v.as_str().is_some())
        }
        _ => false,
    }
}
