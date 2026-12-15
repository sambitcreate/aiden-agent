//! Local speech worker message handler, sherpa/GGUF engine router, and frame
//! validation dispatch (`main/services/local-speech-worker-core.ts`).

use aiden_json::{Object, Value};

use crate::local_speech::catalog::{SpeechModelFamily, SpeechModelSpec, speech_model};
use crate::local_speech::engine::{EngineTranscribeRequest, EngineTranscribeResult, SpeechTask};
use crate::local_speech::opus::OggOpusError;
use crate::local_speech::protocol::{
    LOCAL_SPEECH_PROTOCOL_VERSION, MAX_PCM_SAMPLES, ProtocolAudioPayload, is_local_speech_parent_message,
};
use crate::local_speech::transcribe_cpp::{StreamFeedText, StreamStartRequest};

/// Worker engine error with structured failure code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerEngineError {
    /// Failure code (`"model-missing"`, `"engine-unavailable"`, `"decode-failed"`, `"unsupported-audio"`, `"invalid-request"`).
    pub code: String,
    /// User-facing message.
    pub message: String,
}

impl WorkerEngineError {
    /// Create a structured worker engine error.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into() }
    }
}

/// Engine status returned by [`LocalSpeechWorkerEngine::status`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerEngineStatus {
    /// Whether the engine is ready.
    pub ready: bool,
    /// Optional error description.
    pub error: Option<String>,
}

/// Unified trait implemented by both sherpa-onnx and transcribe.cpp engines
/// inside the speech worker.
pub trait LocalSpeechWorkerEngine: Send {
    /// Report engine availability (optionally filtered by family).
    fn status(&mut self, family: Option<SpeechModelFamily>) -> WorkerEngineStatus;
    /// Load a model with an optional language hint.
    fn load(
        &mut self,
        spec: &SpeechModelSpec,
        model_directory: &str,
        language: Option<&str>,
    ) -> Result<u64, WorkerEngineError>;
    /// Transcribe normalized 16 kHz mono float32 PCM samples.
    fn transcribe(&mut self, request: &EngineTranscribeRequest) -> Result<EngineTranscribeResult, WorkerEngineError>;
    /// Release any loaded model.
    fn release(&mut self);
    /// Start a streaming session (only supported by streaming GGUF models).
    fn stream_start(&mut self, _request: &StreamStartRequest) -> Result<(), WorkerEngineError> {
        Err(WorkerEngineError::new("invalid-request", "Streaming is not supported by this model."))
    }
    /// Feed normalized float32 samples into an active stream.
    fn stream_feed(&mut self, _stream_id: &str, _samples: &[f32]) -> Result<StreamFeedText, WorkerEngineError> {
        Err(WorkerEngineError::new("invalid-request", "Streaming is not supported by this model."))
    }
    /// Finalize an active stream.
    fn stream_finalize(&mut self, _stream_id: &str) -> Result<EngineTranscribeResult, WorkerEngineError> {
        Err(WorkerEngineError::new("invalid-request", "Streaming is not supported by this model."))
    }
}

/// Routes `ParakeetGguf` models to `transcribe.cpp` and all other families to
/// `sherpa-onnx`, holding at most one engine loaded at a time.
pub struct RoutedSpeechEngine {
    sherpa: Box<dyn LocalSpeechWorkerEngine>,
    gguf: Option<Box<dyn LocalSpeechWorkerEngine>>,
}

impl RoutedSpeechEngine {
    /// Create a router over sherpa-onnx and optional transcribe.cpp engines.
    #[must_use]
    pub fn new(sherpa: Box<dyn LocalSpeechWorkerEngine>, gguf: Option<Box<dyn LocalSpeechWorkerEngine>>) -> Self {
        Self { sherpa, gguf }
    }
}

impl LocalSpeechWorkerEngine for RoutedSpeechEngine {
    fn status(&mut self, family: Option<SpeechModelFamily>) -> WorkerEngineStatus {
        if family == Some(SpeechModelFamily::ParakeetGguf) {
            match &mut self.gguf {
                Some(engine) => engine.status(family),
                None => WorkerEngineStatus {
                    ready: false,
                    error: Some("transcribe.cpp engine is unavailable on this host.".to_string()),
                },
            }
        } else {
            self.sherpa.status(family)
        }
    }

    fn load(
        &mut self,
        spec: &SpeechModelSpec,
        model_directory: &str,
        language: Option<&str>,
    ) -> Result<u64, WorkerEngineError> {
        if spec.family == SpeechModelFamily::ParakeetGguf {
            self.sherpa.release();
            let Some(gguf) = &mut self.gguf else {
                return Err(WorkerEngineError::new(
                    "engine-unavailable",
                    "transcribe.cpp engine is unavailable on this host.",
                ));
            };
            gguf.load(spec, model_directory, language)
        } else {
            if let Some(gguf) = &mut self.gguf {
                gguf.release();
            }
            self.sherpa.load(spec, model_directory, language)
        }
    }

    fn transcribe(&mut self, request: &EngineTranscribeRequest) -> Result<EngineTranscribeResult, WorkerEngineError> {
        if request.spec.family == SpeechModelFamily::ParakeetGguf {
            self.sherpa.release();
            let Some(gguf) = &mut self.gguf else {
                return Err(WorkerEngineError::new(
                    "engine-unavailable",
                    "transcribe.cpp engine is unavailable on this host.",
                ));
            };
            gguf.transcribe(request)
        } else {
            if let Some(gguf) = &mut self.gguf {
                gguf.release();
            }
            self.sherpa.transcribe(request)
        }
    }

    fn release(&mut self) {
        self.sherpa.release();
        if let Some(gguf) = &mut self.gguf {
            gguf.release();
        }
    }

    fn stream_start(&mut self, request: &StreamStartRequest) -> Result<(), WorkerEngineError> {
        if request.spec.family != SpeechModelFamily::ParakeetGguf || !request.spec.streaming {
            return Err(WorkerEngineError::new(
                "invalid-request",
                "Streaming is only supported by streaming GGUF models.",
            ));
        }
        self.sherpa.release();
        let Some(gguf) = &mut self.gguf else {
            return Err(WorkerEngineError::new(
                "engine-unavailable",
                "transcribe.cpp engine is unavailable on this host.",
            ));
        };
        gguf.stream_start(request)
    }

    fn stream_feed(&mut self, stream_id: &str, samples: &[f32]) -> Result<StreamFeedText, WorkerEngineError> {
        let Some(gguf) = &mut self.gguf else {
            return Err(WorkerEngineError::new(
                "engine-unavailable",
                "transcribe.cpp engine is unavailable on this host.",
            ));
        };
        gguf.stream_feed(stream_id, samples)
    }

    fn stream_finalize(&mut self, stream_id: &str) -> Result<EngineTranscribeResult, WorkerEngineError> {
        let Some(gguf) = &mut self.gguf else {
            return Err(WorkerEngineError::new(
                "engine-unavailable",
                "transcribe.cpp engine is unavailable on this host.",
            ));
        };
        gguf.stream_finalize(stream_id)
    }
}

/// Parent message decoded for [`LocalSpeechMessageHandler::handle`].
#[derive(Clone, Debug)]
pub enum WorkerRequest {
    /// Health check.
    Status {
        /// Request id.
        request_id: String,
        /// Optional family.
        family: Option<SpeechModelFamily>,
    },
    /// Load model.
    Load {
        /// Request id.
        request_id: String,
        /// Model directory.
        model_directory: String,
        /// Model spec.
        spec: SpeechModelSpec,
        /// Optional language hint.
        language: Option<String>,
    },
    /// Transcribe audio.
    Transcribe {
        /// Request id.
        request_id: String,
        /// Model directory.
        model_directory: String,
        /// Model spec.
        spec: SpeechModelSpec,
        /// PCM16 or Ogg/Opus payload.
        audio: WorkerAudioPayload,
        /// Optional language hint.
        language: Option<String>,
        /// Translate to English.
        translate: bool,
        /// Trim silence via VAD.
        trim_silence: bool,
        /// Path to Silero VAD ONNX.
        vad_model_path: String,
        /// Vocabulary bias words.
        vocabulary: Vec<String>,
    },
    /// Release loaded model.
    Release {
        /// Request id.
        request_id: String,
    },
    /// Start stream.
    StreamStart {
        /// Request id.
        request_id: String,
        /// Stream id.
        stream_id: String,
        /// Model directory.
        model_directory: String,
        /// Model spec.
        spec: SpeechModelSpec,
        /// Optional language hint.
        language: Option<String>,
        /// Vocabulary bias words.
        vocabulary: Vec<String>,
    },
    /// Feed stream.
    StreamFeed {
        /// Request id.
        request_id: String,
        /// Stream id.
        stream_id: String,
        /// PCM16 samples.
        pcm: Vec<i16>,
    },
    /// Finalize stream.
    StreamFinalize {
        /// Request id.
        request_id: String,
        /// Stream id.
        stream_id: String,
    },
}

/// Audio payload for [`WorkerRequest::Transcribe`].
#[derive(Clone, Debug)]
pub enum WorkerAudioPayload {
    /// 16 kHz mono signed 16-bit PCM.
    Pcm16(Vec<i16>),
    /// Ogg/Opus bytes.
    OggOpus(Vec<u8>),
}

/// Reply emitted by [`LocalSpeechMessageHandler`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkerReply {
    /// Status result.
    Status {
        /// Protocol version.
        version: u32,
        /// Request id.
        request_id: String,
        /// Ready flag.
        ready: bool,
        /// Optional error string.
        error: Option<String>,
    },
    /// Load result.
    Load {
        /// Protocol version.
        version: u32,
        /// Request id.
        request_id: String,
        /// Load duration in ms.
        load_ms: u64,
    },
    /// Transcribe / streamFinalize result.
    Transcribe {
        /// Protocol version.
        version: u32,
        /// Request id.
        request_id: String,
        /// Recognized text.
        text: String,
        /// Detected language.
        language: Option<String>,
        /// Decode duration in ms.
        decode_ms: u64,
    },
    /// Release / streamStart acknowledgement.
    Ack {
        /// Protocol version.
        version: u32,
        /// Request id.
        request_id: String,
    },
    /// Incremental streamFeed result.
    StreamFeed {
        /// Protocol version.
        version: u32,
        /// Request id.
        request_id: String,
        /// Committed text.
        committed: String,
        /// Tentative text.
        tentative: String,
    },
    /// Structured failure reply.
    Failure {
        /// Protocol version.
        version: u32,
        /// Request id.
        request_id: String,
        /// Failure message.
        message: String,
        /// Failure code.
        code: String,
    },
}

/// Optional Ogg/Opus decoder hook.
pub type OggOpusDecoder = Box<dyn FnMut(&[u8], usize) -> Result<Vec<f32>, OggOpusError> + Send>;

/// Handles validated worker requests against an engine.
pub struct LocalSpeechMessageHandler {
    engine: Box<dyn LocalSpeechWorkerEngine>,
    decode_ogg_opus: Option<OggOpusDecoder>,
}

impl LocalSpeechMessageHandler {
    /// Create a handler with an engine and optional Ogg/Opus decoder.
    #[must_use]
    pub fn new(engine: Box<dyn LocalSpeechWorkerEngine>, decode_ogg_opus: Option<OggOpusDecoder>) -> Self {
        Self { engine, decode_ogg_opus }
    }

    /// Normalize PCM16 samples to `[-1.0, 1.0)`.
    #[must_use]
    pub fn pcm16_to_f32(pcm: &[i16]) -> Vec<f32> {
        pcm.iter().map(|&s| f32::from(s) / 32_768.0).collect()
    }

    /// Process one [`WorkerRequest`].
    pub fn handle(&mut self, request: WorkerRequest) -> WorkerReply {
        match request {
            WorkerRequest::Status { request_id, family } => {
                let st = self.engine.status(family);
                WorkerReply::Status {
                    version: LOCAL_SPEECH_PROTOCOL_VERSION,
                    request_id,
                    ready: st.ready,
                    error: st.error,
                }
            }
            WorkerRequest::Load { request_id, model_directory, spec, language } => {
                match self.engine.load(&spec, &model_directory, language.as_deref()) {
                    Ok(load_ms) => WorkerReply::Load { version: LOCAL_SPEECH_PROTOCOL_VERSION, request_id, load_ms },
                    Err(err) => WorkerReply::Failure {
                        version: LOCAL_SPEECH_PROTOCOL_VERSION,
                        request_id,
                        message: err.message,
                        code: err.code,
                    },
                }
            }
            WorkerRequest::Release { request_id } => {
                self.engine.release();
                WorkerReply::Ack { version: LOCAL_SPEECH_PROTOCOL_VERSION, request_id }
            }
            WorkerRequest::Transcribe {
                request_id,
                model_directory,
                spec,
                audio,
                language,
                translate,
                trim_silence,
                vad_model_path,
                vocabulary,
            } => {
                let samples = match audio {
                    WorkerAudioPayload::Pcm16(pcm) => Self::pcm16_to_f32(&pcm),
                    WorkerAudioPayload::OggOpus(bytes) => {
                        let Some(decoder) = &mut self.decode_ogg_opus else {
                            return WorkerReply::Failure {
                                version: LOCAL_SPEECH_PROTOCOL_VERSION,
                                request_id,
                                message: "Ogg/Opus voice notes are not supported by this worker.".to_string(),
                                code: "unsupported-audio".to_string(),
                            };
                        };
                        match decoder(&bytes, MAX_PCM_SAMPLES) {
                            Ok(decoded) => {
                                if decoded.len() > MAX_PCM_SAMPLES {
                                    return WorkerReply::Failure {
                                        version: LOCAL_SPEECH_PROTOCOL_VERSION,
                                        request_id,
                                        message: "This voice note is too long for on-device transcription.".to_string(),
                                        code: "unsupported-audio".to_string(),
                                    };
                                }
                                decoded
                            }
                            Err(OggOpusError::TooLong) => {
                                return WorkerReply::Failure {
                                    version: LOCAL_SPEECH_PROTOCOL_VERSION,
                                    request_id,
                                    message: "This voice note is too long for on-device transcription.".to_string(),
                                    code: "unsupported-audio".to_string(),
                                };
                            }
                            Err(err) => {
                                return WorkerReply::Failure {
                                    version: LOCAL_SPEECH_PROTOCOL_VERSION,
                                    request_id,
                                    message: err.to_string(),
                                    code: "decode-failed".to_string(),
                                };
                            }
                        }
                    }
                };

                let task = if translate
                    && spec.capabilities.translate_to_english
                    && language.as_deref().is_some_and(|lang| !lang.is_empty() && lang != "en")
                {
                    SpeechTask::Translate
                } else {
                    SpeechTask::Transcribe
                };

                let req = EngineTranscribeRequest {
                    spec,
                    model_directory,
                    samples,
                    language,
                    task,
                    trim_silence,
                    vad_model_path,
                    vocabulary,
                };
                match self.engine.transcribe(&req) {
                    Ok(res) => WorkerReply::Transcribe {
                        version: LOCAL_SPEECH_PROTOCOL_VERSION,
                        request_id,
                        text: res.text,
                        language: res.language,
                        decode_ms: res.decode_ms,
                    },
                    Err(err) => WorkerReply::Failure {
                        version: LOCAL_SPEECH_PROTOCOL_VERSION,
                        request_id,
                        message: err.message,
                        code: err.code,
                    },
                }
            }
            WorkerRequest::StreamStart { request_id, stream_id, model_directory, spec, language, vocabulary } => {
                let req = StreamStartRequest { stream_id, spec, model_directory, language, vocabulary };
                match self.engine.stream_start(&req) {
                    Ok(()) => WorkerReply::Ack { version: LOCAL_SPEECH_PROTOCOL_VERSION, request_id },
                    Err(err) => WorkerReply::Failure {
                        version: LOCAL_SPEECH_PROTOCOL_VERSION,
                        request_id,
                        message: err.message,
                        code: err.code,
                    },
                }
            }
            WorkerRequest::StreamFeed { request_id, stream_id, pcm } => {
                let samples = Self::pcm16_to_f32(&pcm);
                match self.engine.stream_feed(&stream_id, &samples) {
                    Ok(text) => WorkerReply::StreamFeed {
                        version: LOCAL_SPEECH_PROTOCOL_VERSION,
                        request_id,
                        committed: text.committed,
                        tentative: text.tentative,
                    },
                    Err(err) => WorkerReply::Failure {
                        version: LOCAL_SPEECH_PROTOCOL_VERSION,
                        request_id,
                        message: err.message,
                        code: err.code,
                    },
                }
            }
            WorkerRequest::StreamFinalize { request_id, stream_id } => match self.engine.stream_finalize(&stream_id) {
                Ok(res) => WorkerReply::Transcribe {
                    version: LOCAL_SPEECH_PROTOCOL_VERSION,
                    request_id,
                    text: res.text,
                    language: res.language,
                    decode_ms: res.decode_ms,
                },
                Err(err) => WorkerReply::Failure {
                    version: LOCAL_SPEECH_PROTOCOL_VERSION,
                    request_id,
                    message: err.message,
                    code: err.code,
                },
            },
        }
    }
}

/// Validate a raw wire frame and dispatch it to `handler`.
///
/// - If the frame is not an object or has no non-empty `requestId`, returns `None`.
/// - If the frame fails protocol validation but carries a `requestId`, returns
///   an immediate `invalid-request` failure without invoking `handler`.
pub fn reply_to_worker_frame(
    frame: &Value,
    mut audio: Option<ProtocolAudioPayload>,
    handler: &mut LocalSpeechMessageHandler,
) -> Option<WorkerReply> {
    let obj: &Object = frame.as_object()?;
    let request_id = obj.get("requestId").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_string();

    if !is_local_speech_parent_message(obj, audio.as_mut()) {
        return Some(WorkerReply::Failure {
            version: LOCAL_SPEECH_PROTOCOL_VERSION,
            request_id,
            message: "Invalid on-device transcription request.".to_string(),
            code: "invalid-request".to_string(),
        });
    }

    let kind = obj.get("kind").and_then(Value::as_str)?;
    let req = match kind {
        "status" => WorkerRequest::Status {
            request_id,
            family: obj.get("family").and_then(Value::as_str).and_then(SpeechModelFamily::parse),
        },
        "release" => WorkerRequest::Release { request_id },
        "load" => {
            let model_id = obj.get("modelId").and_then(Value::as_str)?;
            let spec = *speech_model(model_id)?;
            WorkerRequest::Load {
                request_id,
                model_directory: obj.get("modelDirectory").and_then(Value::as_str)?.to_string(),
                spec,
                language: obj.get("language").and_then(Value::as_str).map(str::to_string),
            }
        }
        "transcribe" => {
            let model_id = obj.get("modelId").and_then(Value::as_str)?;
            let spec = *speech_model(model_id)?;
            let payload = match audio? {
                ProtocolAudioPayload::Pcm16(pcm) => WorkerAudioPayload::Pcm16(pcm),
                ProtocolAudioPayload::OggOpus(bytes) => WorkerAudioPayload::OggOpus(bytes),
                _ => return None,
            };
            let vocabulary = obj
                .get("vocabulary")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            WorkerRequest::Transcribe {
                request_id,
                model_directory: obj.get("modelDirectory").and_then(Value::as_str)?.to_string(),
                spec,
                audio: payload,
                language: obj.get("language").and_then(Value::as_str).map(str::to_string),
                translate: obj.get("translate").and_then(Value::as_bool).unwrap_or(false),
                trim_silence: obj.get("trimSilence").and_then(Value::as_bool).unwrap_or(false),
                vad_model_path: obj.get("vadModelPath").and_then(Value::as_str)?.to_string(),
                vocabulary,
            }
        }
        _ => return None,
    };
    Some(handler.handle(req))
}
