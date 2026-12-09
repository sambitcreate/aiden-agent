//! Local speech worker process client, deadlines, stderr tail, and single-retry
//! crash supervision (`main/services/local-speech-process-core.ts`).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use thiserror::Error;

use crate::local_speech::catalog::SpeechModelSpec;
use crate::local_speech::protocol::LOCAL_SPEECH_PROTOCOL_VERSION;

/// Maximum stderr lines retained for crash diagnostics.
pub const STDERR_TAIL_LIMIT: usize = 64;
/// Minimum transcription deadline (2 minutes).
pub const MIN_TRANSCRIBE_DEADLINE_MS: u64 = 120_000;
/// Maximum Ogg/Opus duration estimate (30 minutes).
pub const MAX_OGG_OPUS_SECONDS: f64 = 1_800.0;

/// Audio payload sent to the speech worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkerAudioInput {
    /// 16 kHz mono signed 16-bit PCM.
    Pcm16(Vec<i16>),
    /// Ogg/Opus container bytes.
    OggOpus(Vec<u8>),
}

/// Estimate audio duration in seconds for deadline calculation.
/// Ogg/Opus estimates at 16 kbps (2,000 B/s) capped at 30 minutes (1,800 s).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn audio_seconds(audio: &WorkerAudioInput) -> f64 {
    match audio {
        WorkerAudioInput::Pcm16(pcm) => pcm.len() as f64 / 16_000.0,
        WorkerAudioInput::OggOpus(bytes) => (bytes.len() as f64 / 2_000.0).min(MAX_OGG_OPUS_SECONDS),
    }
}

/// Transcription deadline in milliseconds: `max(120_000, ceil(seconds * 20_000))`.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn transcribe_deadline_ms(seconds: f64) -> u64 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return MIN_TRANSCRIBE_DEADLINE_MS;
    }
    let scaled = (seconds * 20_000.0).ceil() as u64;
    scaled.max(MIN_TRANSCRIBE_DEADLINE_MS)
}

/// Errors produced by [`LocalSpeechProcessClient`] and [`run_with_crash_retry`].
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ProcessClientError {
    /// Worker process exited unexpectedly or hung past its deadline.
    #[error("{0}")]
    Crash(String),
    /// Worker returned a structured failure frame.
    #[error("{message}")]
    WorkerFailure {
        /// Failure code (e.g. `"model-missing"`, `"engine-unavailable"`, `"invalid-request"`).
        code: String,
        /// User-facing failure message.
        message: String,
    },
    /// Client was already disposed.
    #[error("{0}")]
    Closed(String),
    /// Crash retry exhausted.
    #[error("On-device transcription couldn't finish (decode-failed). Please try again.")]
    DecodeFailed,
}

impl ProcessClientError {
    /// Whether this error represents a worker crash or hang.
    #[must_use]
    pub const fn is_crash(&self) -> bool {
        matches!(self, Self::Crash(_))
    }

    /// Worker failure code, if any.
    #[must_use]
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::WorkerFailure { code, .. } => Some(code.as_str()),
            Self::DecodeFailed => Some("decode-failed"),
            Self::Crash(_) | Self::Closed(_) => None,
        }
    }
}

/// Request sent from the process client to the worker.
#[derive(Clone, Debug)]
pub enum ProcessParentMessage {
    /// Engine health check.
    Status {
        /// Protocol version.
        version: u32,
        /// Request id.
        request_id: String,
        /// Optional family filter.
        family: Option<String>,
    },
    /// Load a model into the worker.
    Load {
        /// Protocol version.
        version: u32,
        /// Request id.
        request_id: String,
        /// Model id.
        model_id: String,
        /// Installed directory.
        model_directory: String,
        /// Model spec.
        spec: SpeechModelSpec,
        /// Optional language hint.
        language: Option<String>,
    },
    /// Transcribe audio.
    Transcribe {
        /// Protocol version.
        version: u32,
        /// Request id.
        request_id: String,
        /// Model id.
        model_id: String,
        /// Installed directory.
        model_directory: String,
        /// Model spec.
        spec: SpeechModelSpec,
        /// Audio payload.
        audio: WorkerAudioInput,
        /// Optional language hint.
        language: Option<String>,
        /// Translate to English.
        translate: bool,
        /// Trim silence via VAD.
        trim_silence: bool,
        /// Path to Silero VAD ONNX.
        vad_model_path: String,
    },
    /// Release loaded model.
    Release {
        /// Protocol version.
        version: u32,
        /// Request id.
        request_id: String,
    },
}

impl ProcessParentMessage {
    /// Request identifier.
    #[must_use]
    pub fn request_id(&self) -> &str {
        match self {
            Self::Status { request_id, .. }
            | Self::Load { request_id, .. }
            | Self::Transcribe { request_id, .. }
            | Self::Release { request_id, .. } => request_id,
        }
    }

    /// Wire kind string.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Status { .. } => "status",
            Self::Load { .. } => "load",
            Self::Transcribe { .. } => "transcribe",
            Self::Release { .. } => "release",
        }
    }
}

/// Reply frame sent from the worker back to the process client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessWorkerMessage {
    /// Successful status response.
    StatusResult {
        /// Request id.
        request_id: String,
        /// Whether engine is ready.
        ready: bool,
        /// Optional error string.
        error: Option<String>,
    },
    /// Successful load response.
    LoadResult {
        /// Request id.
        request_id: String,
        /// Load duration in ms.
        load_ms: u64,
    },
    /// Successful transcription response.
    TranscribeResult {
        /// Request id.
        request_id: String,
        /// Recognized text.
        text: String,
        /// Detected language, if any.
        language: Option<String>,
        /// Decode duration in ms.
        decode_ms: u64,
    },
    /// Successful release response.
    ReleaseResult {
        /// Request id.
        request_id: String,
    },
    /// Structured failure response.
    Failure {
        /// Request id.
        request_id: String,
        /// Failure message.
        message: String,
        /// Failure code.
        code: String,
    },
}

impl ProcessWorkerMessage {
    /// Request identifier.
    #[must_use]
    pub fn request_id(&self) -> &str {
        match self {
            Self::StatusResult { request_id, .. }
            | Self::LoadResult { request_id, .. }
            | Self::TranscribeResult { request_id, .. }
            | Self::ReleaseResult { request_id, .. }
            | Self::Failure { request_id, .. } => request_id,
        }
    }
}

/// Transcription result returned by [`LocalSpeechProcessClient`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessTranscribeResult {
    /// Recognized text.
    pub text: String,
    /// Detected language.
    pub language: Option<String>,
    /// Decode duration in ms.
    pub decode_ms: u64,
}

/// Status result returned by [`LocalSpeechProcessClient`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessStatusResult {
    /// Whether the engine is ready.
    pub ready: bool,
    /// Optional error detail.
    pub error: Option<String>,
}

/// Input for [`LocalSpeechProcessClient::start_transcribe`].
#[derive(Clone, Debug)]
pub struct ProcessTranscribeInput {
    /// Model id.
    pub model_id: String,
    /// Model directory.
    pub model_directory: String,
    /// Model spec.
    pub spec: SpeechModelSpec,
    /// Audio payload.
    pub audio: WorkerAudioInput,
    /// Optional language hint.
    pub language: Option<String>,
    /// Translate to English.
    pub translate: bool,
    /// Trim silence via VAD.
    pub trim_silence: bool,
    /// Path to Silero VAD ONNX.
    pub vad_model_path: String,
}

/// Transport port abstracting the child worker process.
pub trait LocalSpeechProcessPort: Send + Sync {
    /// Send a parent frame to the worker.
    fn post_message(&self, message: ProcessParentMessage);
    /// Terminate the worker.
    fn kill(&self);
}

/// Deadline overrides for [`LocalSpeechProcessClient`].
#[derive(Clone, Copy, Debug)]
pub struct ProcessDeadlines {
    /// Status request deadline in ms.
    pub status_ms: u64,
    /// Load request deadline in ms.
    pub load_ms: u64,
    /// Optional fixed transcribe deadline override (defaults to [`transcribe_deadline_ms`]).
    pub transcribe_override_ms: Option<u64>,
}

impl Default for ProcessDeadlines {
    fn default() -> Self {
        Self { status_ms: 15_000, load_ms: 120_000, transcribe_override_ms: None }
    }
}

struct PendingEntry {
    deadline_at_ms: u64,
    result: Option<Result<ProcessWorkerMessage, ProcessClientError>>,
}

struct ClientState {
    closed: bool,
    now_ms: u64,
    next_id: u64,
    pending: HashMap<String, PendingEntry>,
    stderr: VecDeque<String>,
}

/// Deterministic, synchronous/event-driven client for a single local speech
/// worker process. Works identically with real subprocesses and fake test ports.
pub struct LocalSpeechProcessClient {
    port: Arc<dyn LocalSpeechProcessPort>,
    deadlines: ProcessDeadlines,
    on_hang: Option<Arc<dyn Fn() + Send + Sync>>,
    state: Mutex<ClientState>,
}

impl LocalSpeechProcessClient {
    /// Create a new client bound to `port`.
    #[must_use]
    pub fn new(
        port: Arc<dyn LocalSpeechProcessPort>,
        deadlines: ProcessDeadlines,
        on_hang: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            port,
            deadlines,
            on_hang,
            state: Mutex::new(ClientState {
                closed: false,
                now_ms: 0,
                next_id: 1,
                pending: HashMap::new(),
                stderr: VecDeque::with_capacity(STDERR_TAIL_LIMIT),
            }),
        }
    }

    /// Record one stderr line from the worker, retaining the last 64 lines.
    pub fn push_stderr(&self, line: impl Into<String>) {
        if let Ok(mut st) = self.state.lock() {
            if st.stderr.len() == STDERR_TAIL_LIMIT {
                st.stderr.pop_front();
            }
            st.stderr.push_back(line.into());
        }
    }

    /// Snapshot of the last up to 64 stderr lines.
    #[must_use]
    pub fn stderr_tail(&self) -> Vec<String> {
        self.state.lock().map(|st| st.stderr.iter().cloned().collect()).unwrap_or_default()
    }

    fn enqueue(
        &self,
        deadline_ms: u64,
        build: impl FnOnce(String) -> ProcessParentMessage,
    ) -> Result<String, ProcessClientError> {
        let (req_id, msg) = {
            let mut st = self.state.lock().map_err(|_| ProcessClientError::Closed("lock poisoned".into()))?;
            if st.closed {
                return Err(ProcessClientError::Closed("Speech worker client is closed.".into()));
            }
            let id = format!("req-{}", st.next_id);
            st.next_id += 1;
            let deadline_at_ms = st.now_ms.saturating_add(deadline_ms);
            st.pending.insert(id.clone(), PendingEntry { deadline_at_ms, result: None });
            (id.clone(), build(id))
        };
        self.port.post_message(msg);
        Ok(req_id)
    }

    /// Start a `status` request and return its request id.
    pub fn start_status(&self, family: Option<String>) -> Result<String, ProcessClientError> {
        self.enqueue(self.deadlines.status_ms, |request_id| ProcessParentMessage::Status {
            version: LOCAL_SPEECH_PROTOCOL_VERSION,
            request_id,
            family,
        })
    }

    /// Start a `load` request and return its request id.
    pub fn start_load(
        &self,
        model_id: String,
        model_directory: String,
        spec: SpeechModelSpec,
        language: Option<String>,
    ) -> Result<String, ProcessClientError> {
        self.enqueue(self.deadlines.load_ms, |request_id| ProcessParentMessage::Load {
            version: LOCAL_SPEECH_PROTOCOL_VERSION,
            request_id,
            model_id,
            model_directory,
            spec,
            language,
        })
    }

    /// Start a `transcribe` request and return its request id.
    pub fn start_transcribe(&self, input: ProcessTranscribeInput) -> Result<String, ProcessClientError> {
        let deadline = self
            .deadlines
            .transcribe_override_ms
            .unwrap_or_else(|| transcribe_deadline_ms(audio_seconds(&input.audio)));
        self.enqueue(deadline, |request_id| ProcessParentMessage::Transcribe {
            version: LOCAL_SPEECH_PROTOCOL_VERSION,
            request_id,
            model_id: input.model_id,
            model_directory: input.model_directory,
            spec: input.spec,
            audio: input.audio,
            language: input.language,
            translate: input.translate,
            trim_silence: input.trim_silence,
            vad_model_path: input.vad_model_path,
        })
    }

    /// Deliver a worker reply frame.
    pub fn handle_message(&self, message: ProcessWorkerMessage) {
        let req_id = message.request_id().to_string();
        if let Ok(mut st) = self.state.lock()
            && let Some(entry) = st.pending.get_mut(&req_id)
            && entry.result.is_none()
        {
            entry.result = Some(match message {
                ProcessWorkerMessage::Failure { code, message, .. } => {
                    let friendly = if code == "engine-unavailable" {
                        "The on-device voice engine couldn't start. Restart Aiden and try again.".to_string()
                    } else {
                        message
                    };
                    Err(ProcessClientError::WorkerFailure { code, message: friendly })
                }
                other => Ok(other),
            });
        }
    }

    /// Notify the client that the worker exited with `code`.
    pub fn handle_exit(&self, code: i32) {
        if let Ok(mut st) = self.state.lock() {
            for entry in st.pending.values_mut() {
                if entry.result.is_none() {
                    entry.result = Some(Err(ProcessClientError::Crash(format!(
                        "Speech worker exited unexpectedly (exit {code})"
                    ))));
                }
            }
        }
    }

    /// Advance the client clock by `delta_ms` and trigger hang handling for any
    /// expired in-flight requests.
    pub fn advance_ms(&self, delta_ms: u64) {
        let mut hung = false;
        if let Ok(mut st) = self.state.lock() {
            st.now_ms = st.now_ms.saturating_add(delta_ms);
            let now = st.now_ms;
            for entry in st.pending.values_mut() {
                if entry.result.is_none() && now >= entry.deadline_at_ms {
                    entry.result = Some(Err(ProcessClientError::Crash("Speech worker hang timeout exceeded".into())));
                    hung = true;
                }
            }
        }
        if hung {
            self.port.kill();
            if let Some(cb) = &self.on_hang {
                cb();
            }
        }
    }

    /// Take the settled result for `request_id`, if ready.
    pub fn take_result(&self, request_id: &str) -> Option<Result<ProcessWorkerMessage, ProcessClientError>> {
        let mut st = self.state.lock().ok()?;
        let ready = st.pending.get(request_id)?.result.is_some();
        if ready { st.pending.remove(request_id)?.result } else { None }
    }

    /// Convenience: take a settled `transcribe` result.
    pub fn take_transcribe_result(
        &self,
        request_id: &str,
    ) -> Option<Result<ProcessTranscribeResult, ProcessClientError>> {
        self.take_result(request_id).map(|res| match res? {
            ProcessWorkerMessage::TranscribeResult { text, language, decode_ms, .. } => {
                Ok(ProcessTranscribeResult { text, language, decode_ms })
            }
            other => Err(ProcessClientError::Crash(format!("Unexpected worker reply: {other:?}"))),
        })
    }

    /// Convenience: take a settled `status` result.
    pub fn take_status_result(&self, request_id: &str) -> Option<Result<ProcessStatusResult, ProcessClientError>> {
        self.take_result(request_id).map(|res| match res? {
            ProcessWorkerMessage::StatusResult { ready, error, .. } => Ok(ProcessStatusResult { ready, error }),
            other => Err(ProcessClientError::Crash(format!("Unexpected worker reply: {other:?}"))),
        })
    }

    /// Dispose the client, killing the worker and rejecting any pending work.
    pub fn dispose(&self) {
        let should_kill = if let Ok(mut st) = self.state.lock() {
            if st.closed {
                false
            } else {
                st.closed = true;
                for entry in st.pending.values_mut() {
                    if entry.result.is_none() {
                        entry.result =
                            Some(Err(ProcessClientError::Closed("Speech worker client was disposed.".into())));
                    }
                }
                true
            }
        } else {
            false
        };
        if should_kill {
            self.port.kill();
        }
    }
}

/// Run `operation(attempt)` with at most one automatic retry after a worker crash.
///
/// Non-crash errors and cancelled requests are never retried. If both attempts
/// crash, returns [`ProcessClientError::DecodeFailed`].
pub fn run_with_crash_retry<T>(
    mut operation: impl FnMut(u32) -> Result<T, ProcessClientError>,
    is_cancelled: impl Fn() -> bool,
    mut on_crash: impl FnMut(&ProcessClientError, u32),
) -> Result<T, ProcessClientError> {
    match operation(1) {
        Ok(val) => Ok(val),
        Err(err) => {
            if !err.is_crash() || is_cancelled() {
                return Err(err);
            }
            on_crash(&err, 1);
            match operation(2) {
                Ok(val) => Ok(val),
                Err(err2) => {
                    if err2.is_crash() && !is_cancelled() {
                        on_crash(&err2, 2);
                        Err(ProcessClientError::DecodeFailed)
                    } else {
                        Err(err2)
                    }
                }
            }
        }
    }
}
