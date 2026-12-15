//! Microphone capture → transcription core (`renderer/lib/voice-recorder-core.ts` & `use-voice-recorder.ts`).

use aiden_voice::budget::{VoiceProviderResolution, voice_setup_message};
use aiden_voice::transcription::{GEMINI_LIVE_TRANSCRIPTION_MODEL, GEMINI_TRANSCRIPTION_MODEL};
use aiden_voice::wav_audio::plan_cloud_chunks;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const MICROPHONE_PERMISSION_OFF_MESSAGE: &str =
    "Microphone access is off. Enable it in System Settings → Privacy & Security → Microphone, then restart Aiden.";

pub const CLOUD_CHUNK_SAMPLE_RATE: u32 = 16_000;

/// Who transcribes a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VoiceProviderChoice {
    OpenAi,
    Gemini,
    Local,
}

pub fn microphone_capture_error_message(error_name: Option<&str>) -> &'static str {
    match error_name {
        Some("NotAllowedError" | "SecurityError") => MICROPHONE_PERMISSION_OFF_MESSAGE,
        Some("NotFoundError") => "No microphone was found. Connect or enable an input device, then try again.",
        Some("NotReadableError") => {
            "Aiden could not read from the microphone. Close other apps using it, check the selected input device, and try again."
        }
        Some("AbortError") => "Microphone capture was interrupted. Try again.",
        _ => {
            "Aiden could not start microphone capture. Check the input device and microphone permission, then try again."
        }
    }
}

/// Float samples in [-1, 1] → signed 16-bit PCM (out-of-range samples clamp).
pub fn float32_to_pcm16(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|&s| {
            let clamped = s.clamp(-1.0, 1.0);
            (clamped * 32_767.0).round() as i16
        })
        .collect()
}

pub fn encode_mono_pcm16_wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let pcm = float32_to_pcm16(samples);
    let data_bytes = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for sample in pcm {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// `shouldUseGeminiLiveTranscription`: legacy selections are normalized at the recording boundary.
pub fn should_use_gemini_live_transcription(provider: Option<&str>, model: Option<&str>) -> bool {
    provider == Some("gemini")
        && aiden_voice::transcription::resolve_cloud_voice_model("gemini", model) == GEMINI_LIVE_TRANSCRIPTION_MODEL
}

/// `transcriptionBudgetMs`: the budget the desktop's dictation gives the same recording.
pub fn transcription_budget_ms(provider: VoiceProviderChoice, audio_seconds: Option<f64>) -> u64 {
    let provider = if provider == VoiceProviderChoice::Local { "local" } else { "cloud" };
    aiden_voice::operation_gate::transcription_budget_ms(provider, audio_seconds)
}

#[derive(Debug, Clone)]
pub struct TranscribeOptions {
    pub provider: VoiceProviderChoice,
    pub local_model: Option<String>,
    pub model: Option<String>,
    pub operation_id: String,
    pub audio_seconds: Option<f64>,
    pub aborted: Option<Arc<AtomicBool>>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TranscribeError {
    #[error("AbortError")]
    Aborted,
    #[error("Voice transcription took too long. Try a shorter recording.")]
    Timeout,
    #[error("{0}")]
    Other(String),
}

pub trait VoiceTranscriptionApi: Send + Sync {
    fn transcribe_cloud(
        &self,
        base64_audio: &str,
        mime_type: &str,
        provider: &str,
        model: Option<&str>,
        operation_id: &str,
    ) -> Result<String, String>;
    fn transcribe_local(&self, pcm16: &[i16], model_id: &str, operation_id: &str) -> Result<String, String>;
    fn cancel_cloud(&self, operation_id: &str);
    fn cancel_local(&self, operation_id: &str);
}

pub trait BlobConverter: Send + Sync {
    fn blob_to_base64(&self, blob: &[u8]) -> Result<String, String>;
    fn blob_to_mono_16k(&self, blob: &[u8]) -> Result<Vec<f32>, String>;
}

pub trait MonotonicClock: Send + Sync {
    fn now_ms(&self) -> f64;
}

pub fn transcribe_pcm16(
    pcm: &[i16],
    options: &TranscribeOptions,
    api: &dyn VoiceTranscriptionApi,
    clock: &dyn MonotonicClock,
) -> Result<String, TranscribeError> {
    if options.operation_id.is_empty() {
        return Err(TranscribeError::Other("Voice transcription operation identity is missing.".to_owned()));
    }
    if options.aborted.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(TranscribeError::Aborted);
    }
    let Some(local_model) = options.local_model.as_deref() else {
        return Err(TranscribeError::Other(
            "Download and select an on-device model in Settings → Voice & Speech.".to_owned(),
        ));
    };
    let start_ms = clock.now_ms();
    let budget = transcription_budget_ms(VoiceProviderChoice::Local, options.audio_seconds) as f64;
    if clock.now_ms() - start_ms >= budget {
        api.cancel_local(&options.operation_id);
        return Err(TranscribeError::Timeout);
    }
    let text = api.transcribe_local(pcm, local_model, &options.operation_id).map_err(TranscribeError::Other)?;
    if clock.now_ms() - start_ms >= budget {
        api.cancel_local(&options.operation_id);
        return Err(TranscribeError::Timeout);
    }
    Ok(text.trim().to_owned())
}

pub fn transcribe_blob(
    blob: &[u8],
    mime_type: &str,
    options: &TranscribeOptions,
    converter: &dyn BlobConverter,
    api: &dyn VoiceTranscriptionApi,
    clock: &dyn MonotonicClock,
) -> Result<String, TranscribeError> {
    if options.operation_id.is_empty() {
        return Err(TranscribeError::Other("Voice transcription operation identity is missing.".to_owned()));
    }
    let is_aborted = || options.aborted.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst));
    if is_aborted() {
        return Err(TranscribeError::Aborted);
    }
    let start_ms = clock.now_ms();
    let budget = transcription_budget_ms(options.provider, options.audio_seconds) as f64;

    let check_before_dispatch = || -> Result<(), TranscribeError> {
        if is_aborted() {
            return Err(TranscribeError::Aborted);
        }
        if clock.now_ms() - start_ms >= budget {
            match options.provider {
                VoiceProviderChoice::Local => api.cancel_local(&options.operation_id),
                VoiceProviderChoice::OpenAi | VoiceProviderChoice::Gemini => api.cancel_cloud(&options.operation_id),
            }
            return Err(TranscribeError::Timeout);
        }
        Ok(())
    };

    match options.provider {
        VoiceProviderChoice::Local => {
            let Some(local_model) = options.local_model.as_deref() else {
                return Err(TranscribeError::Other(
                    "Download and select an on-device model in Settings → Voice & Speech.".to_owned(),
                ));
            };
            let samples = converter.blob_to_mono_16k(blob).map_err(TranscribeError::Other)?;
            let pcm = float32_to_pcm16(&samples);
            check_before_dispatch()?;
            let text =
                api.transcribe_local(&pcm, local_model, &options.operation_id).map_err(TranscribeError::Other)?;
            if clock.now_ms() - start_ms >= budget {
                api.cancel_local(&options.operation_id);
                return Err(TranscribeError::Timeout);
            }
            Ok(text.trim().to_owned())
        }
        VoiceProviderChoice::OpenAi | VoiceProviderChoice::Gemini => {
            let provider_str = match options.provider {
                VoiceProviderChoice::OpenAi => "openai",
                VoiceProviderChoice::Gemini => "gemini",
                VoiceProviderChoice::Local => unreachable!(),
            };
            if options.audio_seconds.unwrap_or(0.0) > aiden_voice::budget::CLOUD_CHUNK_THRESHOLD_SECONDS {
                let samples = converter.blob_to_mono_16k(blob).map_err(TranscribeError::Other)?;
                if is_aborted() {
                    return Err(TranscribeError::Aborted);
                }
                let chunks = plan_cloud_chunks(&float32_to_pcm16(&samples), CLOUD_CHUNK_SAMPLE_RATE as usize);
                if chunks.len() > 1 {
                    check_before_dispatch()?;
                    let model = if options.provider == VoiceProviderChoice::Gemini {
                        Some(GEMINI_TRANSCRIPTION_MODEL)
                    } else {
                        options.model.as_deref()
                    };
                    let mut parts = Vec::with_capacity(chunks.len());
                    for (idx, span) in chunks.iter().enumerate() {
                        let wav = encode_mono_pcm16_wav(&samples[span.start..span.end], CLOUD_CHUNK_SAMPLE_RATE);
                        let b64 = BASE64.encode(&wav);
                        if is_aborted() {
                            return Err(TranscribeError::Aborted);
                        }
                        let chunk_id = format!("{}-c{idx}-0", options.operation_id);
                        let part = api
                            .transcribe_cloud(&b64, "audio/wav", provider_str, model, &chunk_id)
                            .map_err(TranscribeError::Other)?;
                        let trimmed = part.trim();
                        if !trimmed.is_empty() {
                            parts.push(trimmed.to_owned());
                        }
                    }
                    return Ok(parts.join(" "));
                }
            }

            if options.provider == VoiceProviderChoice::Gemini {
                let samples = converter.blob_to_mono_16k(blob).map_err(TranscribeError::Other)?;
                if is_aborted() {
                    return Err(TranscribeError::Aborted);
                }
                let wav = encode_mono_pcm16_wav(&samples, CLOUD_CHUNK_SAMPLE_RATE);
                let b64 = BASE64.encode(&wav);
                check_before_dispatch()?;
                let text = api
                    .transcribe_cloud(
                        &b64,
                        "audio/wav",
                        "gemini",
                        Some(GEMINI_TRANSCRIPTION_MODEL),
                        &options.operation_id,
                    )
                    .map_err(TranscribeError::Other)?;
                if clock.now_ms() - start_ms >= budget {
                    api.cancel_cloud(&options.operation_id);
                    return Err(TranscribeError::Timeout);
                }
                return Ok(text.trim().to_owned());
            }

            let b64 = converter.blob_to_base64(blob).map_err(TranscribeError::Other)?;
            check_before_dispatch()?;
            let text = api
                .transcribe_cloud(&b64, mime_type, "openai", options.model.as_deref(), &options.operation_id)
                .map_err(TranscribeError::Other)?;
            if clock.now_ms() - start_ms >= budget {
                api.cancel_cloud(&options.operation_id);
                return Err(TranscribeError::Timeout);
            }
            Ok(text.trim().to_owned())
        }
    }
}

// --- Composer Voice Recorder controller (`use-voice-recorder.ts`) -----------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveTranscriptSnapshot {
    pub committed: String,
    pub tentative: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalLiveSession {
    pub session_id: String,
    pub streaming: bool,
}

pub trait VoiceRecorderHost: Send + Sync {
    fn resolve_provider(&self) -> VoiceProviderResolution;
    fn warm_local_model(&self, model_id: &str);
    fn local_live_start(&self, model_id: &str) -> Option<LocalLiveSession>;
    fn local_live_push(&self, session_id: &str, pcm16: &[i16]);
    fn local_live_stop(&self, session_id: &str);
    fn transcribe_local(&self, pcm16: &[i16], model_id: &str) -> Result<String, String>;
    fn release_audio_graph(&self);
    fn stop_mic_tracks(&self);
    /// Ask the capture worklet to flush its final partial chunk (`port.postMessage({ type: "flush" })`)
    /// and return the samples it posts before `flushed`. A host without a capture graph has none.
    fn flush_capture(&self) -> Vec<f32> {
        Vec::new()
    }
}

#[derive(Debug, Clone, Default)]
pub struct VoiceRecorderState {
    pub recording: bool,
    pub transcribing: bool,
    pub last_error: Option<String>,
    pub live_transcript: LiveTranscriptSnapshot,
}

pub struct VoiceRecorderController {
    host: Arc<dyn VoiceRecorderHost>,
    max_recording_samples: Option<usize>,
    state: Mutex<VoiceRecorderState>,
    local_model: Mutex<Option<String>>,
    live_session: Mutex<Option<LocalLiveSession>>,
    buffered_pcm: Mutex<Vec<i16>>,
    pending_live_pcm: Mutex<Vec<i16>>,
    stopped_for_run: AtomicBool,
    on_transcript: Arc<dyn Fn(String) + Send + Sync>,
}

impl VoiceRecorderController {
    pub fn new(
        host: Arc<dyn VoiceRecorderHost>,
        max_recording_samples: Option<usize>,
        on_transcript: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        Self {
            host,
            max_recording_samples,
            state: Mutex::new(VoiceRecorderState::default()),
            local_model: Mutex::new(None),
            live_session: Mutex::new(None),
            buffered_pcm: Mutex::new(Vec::new()),
            pending_live_pcm: Mutex::new(Vec::new()),
            stopped_for_run: AtomicBool::new(false),
            on_transcript,
        }
    }

    pub fn state(&self) -> VoiceRecorderState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn start(&self) {
        if self.state.lock().unwrap_or_else(|e| e.into_inner()).recording {
            return;
        }
        self.stopped_for_run.store(false, Ordering::SeqCst);
        self.buffered_pcm.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.pending_live_pcm.lock().unwrap_or_else(|e| e.into_inner()).clear();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.last_error = None;
            st.live_transcript = LiveTranscriptSnapshot::default();
        }
        match self.host.resolve_provider() {
            VoiceProviderResolution::NeedsSetup { reason } => {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).last_error =
                    Some(voice_setup_message(reason).to_owned());
            }
            VoiceProviderResolution::ReadyLocal { model_id, .. } => {
                self.host.warm_local_model(&model_id);
                let live = self.host.local_live_start(&model_id);
                *self.live_session.lock().unwrap_or_else(|e| e.into_inner()) = live;
                *self.local_model.lock().unwrap_or_else(|e| e.into_inner()) = Some(model_id);
                self.state.lock().unwrap_or_else(|e| e.into_inner()).recording = true;
            }
            VoiceProviderResolution::ReadyCloud { .. } => {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).recording = true;
            }
        }
    }

    /// Deliver captured 16 kHz mono float samples from the capture worklet.
    pub fn push_samples(&self, samples: &[f32]) {
        if !self.state.lock().unwrap_or_else(|e| e.into_inner()).recording
            || self.stopped_for_run.load(Ordering::SeqCst)
        {
            return;
        }
        let pcm = float32_to_pcm16(samples);
        let hit_limit = {
            let mut buf = self.buffered_pcm.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(limit) = self.max_recording_samples {
                let remaining = limit.saturating_sub(buf.len());
                let take = pcm.len().min(remaining);
                buf.extend_from_slice(&pcm[..take]);
                buf.len() >= limit
            } else {
                buf.extend_from_slice(&pcm);
                false
            }
        };

        if let Some(session) = self.live_session.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            let to_push = {
                let mut pending = self.pending_live_pcm.lock().unwrap_or_else(|e| e.into_inner());
                pending.extend_from_slice(&pcm);
                if pending.len() >= 3_200 { Some(std::mem::take(&mut *pending)) } else { None }
            };
            if let Some(chunk) = to_push {
                self.host.local_live_push(&session.session_id, &chunk);
            }
        }

        if hit_limit {
            self.finish_recording(false);
        }
    }

    /// Receive a live stream-text notification from the local preview engine.
    pub fn handle_stream_text(&self, session_id: &str, committed: &str, tentative: &str) {
        let matches = self
            .live_session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|s| s.session_id == session_id);
        if matches {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).live_transcript =
                LiveTranscriptSnapshot { committed: committed.to_owned(), tentative: tentative.to_owned() };
        }
    }

    pub fn stop(&self) {
        self.finish_recording(true);
    }

    fn finish_recording(&self, flush_tail: bool) {
        if self.stopped_for_run.swap(true, Ordering::SeqCst) {
            return;
        }
        if !self.state.lock().unwrap_or_else(|e| e.into_inner()).recording {
            return;
        }
        if flush_tail {
            // The capture worklet's flush delivers its final partial chunk before the graph closes.
            let tail = float32_to_pcm16(&self.host.flush_capture());
            let mut buf = self.buffered_pcm.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(limit) = self.max_recording_samples {
                let remaining = limit.saturating_sub(buf.len());
                buf.extend_from_slice(&tail[..tail.len().min(remaining)]);
            } else {
                buf.extend_from_slice(&tail);
            }
        }

        if let Some(session) = self.live_session.lock().unwrap_or_else(|e| e.into_inner()).take() {
            // A streaming model's session is handed to the final transcription instead of stopped.
            if !session.streaming {
                self.host.local_live_stop(&session.session_id);
            }
        }

        self.host.release_audio_graph();
        self.host.stop_mic_tracks();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.recording = false;
            st.transcribing = true;
        }

        let pcm = std::mem::take(&mut *self.buffered_pcm.lock().unwrap_or_else(|e| e.into_inner()));
        let model = self.local_model.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(model_id) = model
            && !pcm.is_empty()
        {
            match self.host.transcribe_local(&pcm, &model_id) {
                Ok(text) => {
                    let trimmed = text.trim().to_owned();
                    if !trimmed.is_empty() {
                        (self.on_transcript)(trimmed);
                    }
                }
                Err(err) => {
                    self.state.lock().unwrap_or_else(|e| e.into_inner()).last_error = Some(err);
                }
            }
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.transcribing = false;
        st.live_transcript = LiveTranscriptSnapshot::default();
    }
}
