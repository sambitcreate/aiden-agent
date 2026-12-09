//! The speech worker's pipe transport. Electron posts structured-clone frames to its utility
//! process (`local-speech-worker.ts` `parentPort`); the Rust app runs the worker as a child
//! process and carries the same protocol frames as JSON lines on its stdin/stdout, with the
//! binary audio of a `transcribe` frame base64-encoded beside the frame
//! (`{"frame": {...}, "audio": "<base64>", "audioKind": "pcm16" | "ogg-opus"}`).

use std::io::{BufRead, Write};

use aiden_json::{Object, Value};
use base64::Engine as _;

use crate::local_speech::catalog::SpeechModelSpec;
use crate::local_speech::process_core::ProcessWorkerMessage;
use crate::local_speech::protocol::{
    LOCAL_SPEECH_PROTOCOL_VERSION, ProtocolAudioPayload, is_local_speech_worker_message,
};
use crate::local_speech::worker_core::{LocalSpeechMessageHandler, WorkerReply, reply_to_worker_frame};

/// The `spec` a frame carries: `{ id, family, files }`, what `isSpecFor` validates.
#[must_use]
pub fn spec_value(spec: &SpeechModelSpec) -> Value {
    let mut files = Object::new();
    for (role, path) in spec.files {
        files.insert(*role, Value::from(*path));
    }
    let mut out = Object::new();
    out.insert("id", Value::from(spec.id));
    out.insert("family", Value::from(spec.family.as_str()));
    out.insert("files", Value::Object(files));
    Value::Object(out)
}

fn base(kind: &str, request_id: &str) -> Object {
    let mut frame = Object::new();
    frame.insert("version", Value::from(LOCAL_SPEECH_PROTOCOL_VERSION));
    frame.insert("kind", Value::from(kind));
    frame.insert("requestId", Value::from(request_id));
    frame
}

fn language_value(language: Option<&str>) -> Value {
    language.map_or(Value::Null, Value::from)
}

/// A `status` frame (`family` names the engine to probe).
#[must_use]
pub fn status_frame(request_id: &str, family: Option<&str>) -> Object {
    let mut frame = base("status", request_id);
    if let Some(family) = family {
        frame.insert("family", Value::from(family));
    }
    frame
}

/// A `load` frame.
#[must_use]
pub fn load_frame(request_id: &str, spec: &SpeechModelSpec, model_directory: &str, language: Option<&str>) -> Object {
    let mut frame = base("load", request_id);
    frame.insert("modelId", Value::from(spec.id));
    frame.insert("modelDirectory", Value::from(model_directory));
    frame.insert("spec", spec_value(spec));
    frame.insert("language", language_value(language));
    frame
}

/// The non-audio fields of a `transcribe` frame (`LocalSpeechTranscribeInput`).
#[derive(Clone, Debug)]
pub struct TranscribeFrameInput<'a> {
    /// Model spec.
    pub spec: &'a SpeechModelSpec,
    /// Installed model directory.
    pub model_directory: &'a str,
    /// Effective language (`effectiveLanguage(spec, voiceLanguage)`), or detect.
    pub language: Option<&'a str>,
    /// `voiceTranslateToEnglish`.
    pub translate: bool,
    /// `voiceTrimSilenceEnabled(voiceTrimSilence)`.
    pub trim_silence: bool,
    /// The bundled Silero VAD model.
    pub vad_model_path: &'a str,
    /// `dictationVocabularyFromSettings`.
    pub vocabulary: &'a [String],
}

/// A `transcribe` frame; its PCM travels as the line's `audio`.
#[must_use]
pub fn transcribe_frame(request_id: &str, input: &TranscribeFrameInput<'_>) -> Object {
    let mut frame = base("transcribe", request_id);
    frame.insert("modelId", Value::from(input.spec.id));
    frame.insert("modelDirectory", Value::from(input.model_directory));
    frame.insert("spec", spec_value(input.spec));
    frame.insert("language", language_value(input.language));
    frame.insert("translate", Value::from(input.translate));
    frame.insert("trimSilence", Value::from(input.trim_silence));
    frame.insert("vadModelPath", Value::from(input.vad_model_path));
    if !input.vocabulary.is_empty() {
        frame.insert("vocabulary", Value::Array(input.vocabulary.iter().map(|w| Value::from(w.as_str())).collect()));
    }
    frame
}

/// A `release` frame.
#[must_use]
pub fn release_frame(request_id: &str) -> Object {
    base("release", request_id)
}

/// The binary payload beside a frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireAudio {
    /// 16 kHz mono PCM16.
    Pcm16(Vec<i16>),
    /// An Ogg/Opus voice note.
    OggOpus(Vec<u8>),
}

/// One parent → worker line (no trailing newline).
#[must_use]
pub fn encode_parent_line(frame: Object, audio: Option<&WireAudio>) -> String {
    let mut line = Object::new();
    line.insert("frame", Value::Object(frame));
    match audio {
        Some(WireAudio::Pcm16(pcm)) => {
            let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
            line.insert("audio", Value::from(base64::engine::general_purpose::STANDARD.encode(bytes)));
            line.insert("audioKind", Value::from("pcm16"));
        }
        Some(WireAudio::OggOpus(bytes)) => {
            line.insert("audio", Value::from(base64::engine::general_purpose::STANDARD.encode(bytes)));
            line.insert("audioKind", Value::from("ogg-opus"));
        }
        None => {}
    }
    aiden_json::to_string(&Value::Object(line))
}

/// Splits one parent line into its frame and audio; `None` when the line is not a frame.
#[must_use]
pub fn decode_parent_line(line: &str) -> Option<(Value, Option<ProtocolAudioPayload>)> {
    let Value::Object(mut line) = aiden_json::parse(line).ok()? else { return None };
    let frame = line.remove("frame")?;
    let audio = match (line.get("audio").and_then(Value::as_str), line.get("audioKind").and_then(Value::as_str)) {
        (None, _) => None,
        (Some(encoded), kind) => {
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
                return Some((frame, Some(ProtocolAudioPayload::Invalid)));
            };
            Some(match kind {
                Some("pcm16") if bytes.len() % 2 == 0 => ProtocolAudioPayload::Pcm16(
                    bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect(),
                ),
                Some("ogg-opus") => ProtocolAudioPayload::OggOpus(bytes),
                _ => ProtocolAudioPayload::Invalid,
            })
        }
    };
    Some((frame, audio))
}

/// The worker's reply as a protocol frame (`kind: "result" | "failure"`).
#[must_use]
pub fn reply_frame(reply: &WorkerReply) -> Object {
    let (request_id, kind) = match reply {
        WorkerReply::Failure { request_id, .. } => (request_id, "failure"),
        WorkerReply::Status { request_id, .. }
        | WorkerReply::Load { request_id, .. }
        | WorkerReply::Transcribe { request_id, .. }
        | WorkerReply::Ack { request_id, .. }
        | WorkerReply::StreamFeed { request_id, .. } => (request_id, "result"),
    };
    let mut frame = base(kind, request_id);
    match reply {
        WorkerReply::Status { ready, error, .. } => {
            frame.insert("ready", Value::from(*ready));
            frame.insert("error", error.as_deref().map_or(Value::Null, Value::from));
        }
        WorkerReply::Load { load_ms, .. } => {
            frame.insert("loadMs", Value::from(u32::try_from(*load_ms).unwrap_or(u32::MAX)));
        }
        WorkerReply::Transcribe { text, language, decode_ms, .. } => {
            frame.insert("text", Value::from(text.as_str()));
            frame.insert("language", language.as_deref().map_or(Value::Null, Value::from));
            frame.insert("decodeMs", Value::from(u32::try_from(*decode_ms).unwrap_or(u32::MAX)));
        }
        WorkerReply::StreamFeed { committed, tentative, .. } => {
            frame.insert("committed", Value::from(committed.as_str()));
            frame.insert("tentative", Value::from(tentative.as_str()));
        }
        WorkerReply::Ack { .. } => {}
        WorkerReply::Failure { message, code, .. } => {
            frame.insert("message", Value::from(message.as_str()));
            // `code` is optional on the wire: a failure that is none of the known codes has none.
            if !code.is_empty() {
                frame.insert("code", Value::from(code.as_str()));
            }
        }
    }
    frame
}

/// Reads one worker line into the message the parent's client handles. `kind` is the request
/// kind that `requestId` was sent as, since a `result` frame does not repeat it.
#[must_use]
pub fn decode_worker_line(line: &str, request_kind: &str) -> Option<ProcessWorkerMessage> {
    let Value::Object(frame) = aiden_json::parse(line).ok()? else { return None };
    if !is_local_speech_worker_message(&frame) {
        return None;
    }
    let request_id = frame.get("requestId").and_then(Value::as_str)?.to_owned();
    let text = |key: &str| frame.get(key).and_then(Value::as_str).map(str::to_owned);
    let millis = |key: &str| frame.get(key).and_then(Value::as_f64).map_or(0, |v| v.max(0.0).round() as u64);
    if frame.get("kind").and_then(Value::as_str) == Some("failure") {
        return Some(ProcessWorkerMessage::Failure {
            request_id,
            message: text("message").unwrap_or_default(),
            code: text("code").unwrap_or_default(),
        });
    }
    Some(match request_kind {
        "status" => ProcessWorkerMessage::StatusResult {
            request_id,
            ready: frame.get("ready").and_then(Value::as_bool).unwrap_or(false),
            error: text("error"),
        },
        "load" => ProcessWorkerMessage::LoadResult { request_id, load_ms: millis("loadMs") },
        "release" => ProcessWorkerMessage::ReleaseResult { request_id },
        _ => ProcessWorkerMessage::TranscribeResult {
            request_id,
            text: text("text").unwrap_or_default(),
            language: text("language"),
            decode_ms: millis("decodeMs"),
        },
    })
}

/// The worker's main loop (`parentPort.on("message", …)`): one reply line per request line,
/// until the parent closes stdin. Lines that are not frames are ignored, like frames without a
/// `requestId`.
///
/// # Errors
/// A failed read or write on the pipes (the parent is gone).
pub fn serve_worker(
    input: impl BufRead,
    mut output: impl Write,
    handler: &mut LocalSpeechMessageHandler,
) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        let Some((frame, audio)) = decode_parent_line(&line) else { continue };
        let Some(reply) = reply_to_worker_frame(&frame, audio, handler) else { continue };
        let encoded = aiden_json::to_string(&Value::Object(reply_frame(&reply)));
        output.write_all(encoded.as_bytes())?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}
