//! Microphone capture → transcription core (`renderer/lib/voice-recorder-core.ts` & `use-voice-recorder.ts`).

use aiden_voice::budget::{VoiceProviderResolution, voice_setup_message};
use aiden_voice::transcription::{GEMINI_LIVE_TRANSCRIPTION_MODEL, GEMINI_TRANSCRIPTION_MODEL};
use aiden_voice::wav_audio::{is_retryable_cloud_failure, plan_cloud_chunks};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    encode_pcm16_mono_wav(&float32_to_pcm16(samples), sample_rate)
}

fn encode_pcm16_mono_wav(pcm: &[i16], sample_rate: u32) -> Vec<u8> {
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
    #[error("Transcription took too long. Try again with a shorter recording.")]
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

pub fn transcribe_pcm16<A: VoiceTranscriptionApi + 'static>(
    pcm: &[i16],
    options: &TranscribeOptions,
    api: &Arc<A>,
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
            "Download and select an on-device model in Settings → Voice & Speech → Voice.".to_owned(),
        ));
    };
    let start_ms = clock.now_ms();
    let budget_ms = transcription_budget_ms(VoiceProviderChoice::Local, options.audio_seconds) as f64;
    if clock.now_ms() - start_ms >= budget_ms {
        fire_cancel({
            let api = Arc::clone(api) as Arc<dyn VoiceTranscriptionApi>;
            let operation_id = options.operation_id.clone();
            move || api.cancel_local(&operation_id)
        });
        return Err(TranscribeError::Timeout);
    }
    let is_aborted = || options.aborted.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst));
    let run = {
        let api = Arc::clone(api) as Arc<dyn VoiceTranscriptionApi>;
        let operation_id = options.operation_id.clone();
        let model = local_model.to_owned();
        let pcm = pcm.to_vec();
        move || api.transcribe_local(&pcm, &model, &operation_id)
    };
    let cancel = {
        let api = Arc::clone(api) as Arc<dyn VoiceTranscriptionApi>;
        let operation_id = options.operation_id.clone();
        move || api.cancel_local(&operation_id)
    };
    let text = call_with_deadline(clock, start_ms, budget_ms, &is_aborted, run, cancel)?;
    Ok(text.trim().to_owned())
}

fn fire_cancel(cancel: impl FnOnce() + Send + 'static) {
    drop(std::thread::Builder::new().name("aiden-transcribe-cancel".to_owned()).spawn(cancel));
}

/// Runs one provider call off the caller's thread and cuts it off at the recording's deadline
/// without waiting for a stuck request or a stuck cancellation (`withTranscriptionDeadline`).
fn call_with_deadline(
    clock: &dyn MonotonicClock,
    start_ms: f64,
    budget_ms: f64,
    is_aborted: &dyn Fn() -> bool,
    run: impl FnOnce() -> Result<String, String> + Send + 'static,
    cancel: impl FnOnce() + Send + 'static,
) -> Result<String, TranscribeError> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("aiden-voice-transcribe".to_owned()).spawn(move || {
        let result = run();
        tx.send(result).ok();
    });
    if spawned.is_err() {
        return Err(TranscribeError::Other("Voice transcription could not start.".to_owned()));
    }
    let mut cancel: Option<Box<dyn FnOnce() + Send>> = Some(Box::new(cancel));
    loop {
        if is_aborted() {
            if let Some(cancel) = cancel.take() {
                fire_cancel(cancel);
            }
            return Err(TranscribeError::Aborted);
        }
        if clock.now_ms() - start_ms >= budget_ms {
            if let Some(cancel) = cancel.take() {
                fire_cancel(cancel);
            }
            return Err(TranscribeError::Timeout);
        }
        match rx.recv_timeout(std::time::Duration::from_millis(5)) {
            Ok(Ok(text)) => {
                if clock.now_ms() - start_ms >= budget_ms {
                    if let Some(cancel) = cancel.take() {
                        fire_cancel(cancel);
                    }
                    return Err(TranscribeError::Timeout);
                }
                return Ok(text);
            }
            Ok(Err(error)) => return Err(TranscribeError::Other(error)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(TranscribeError::Other("Voice transcription ended unexpectedly.".to_owned()));
            }
        }
    }
}

struct CloudCall {
    audio: String,
    mime_type: String,
    provider: &'static str,
    model: Option<String>,
    operation_id: String,
}

fn cloud_call<A: VoiceTranscriptionApi + 'static>(
    api: &Arc<A>,
    call: CloudCall,
    clock: &dyn MonotonicClock,
    start_ms: f64,
    budget_ms: f64,
    is_aborted: &dyn Fn() -> bool,
) -> Result<String, TranscribeError> {
    if clock.now_ms() - start_ms >= budget_ms {
        fire_cancel({
            let api = Arc::clone(api) as Arc<dyn VoiceTranscriptionApi>;
            let operation_id = call.operation_id.clone();
            move || api.cancel_cloud(&operation_id)
        });
        return Err(TranscribeError::Timeout);
    }
    let CloudCall { audio, mime_type, provider, model, operation_id } = call;
    let run = {
        let api = Arc::clone(api) as Arc<dyn VoiceTranscriptionApi>;
        let operation_id = operation_id.clone();
        move || api.transcribe_cloud(&audio, &mime_type, provider, model.as_deref(), &operation_id)
    };
    let cancel = {
        let api = Arc::clone(api) as Arc<dyn VoiceTranscriptionApi>;
        move || api.cancel_cloud(&operation_id)
    };
    call_with_deadline(clock, start_ms, budget_ms, is_aborted, run, cancel)
}

/// The most chunk requests in flight at once (`CLOUD_CHUNK_CONCURRENCY`).
pub const CLOUD_CHUNK_CONCURRENCY: usize = 3;

/// `ChunkRunOptions`.
#[derive(Debug, Clone, Copy)]
pub struct ChunkRunOptions<'a> {
    /// The caller's cancellation.
    pub aborted: Option<&'a Arc<AtomicBool>>,
    /// Requests in flight at once.
    pub concurrency: usize,
}

impl Default for ChunkRunOptions<'_> {
    fn default() -> Self {
        Self { aborted: None, concurrency: CLOUD_CHUNK_CONCURRENCY }
    }
}

/// `transcribeCloudChunks`: every chunk with a few requests in flight and one retry per
/// chunk on a rate limit, server error or network failure; the texts join in order. The first
/// final failure stops the rest and is the one reported.
pub fn transcribe_cloud_chunks(
    count: usize,
    options: ChunkRunOptions<'_>,
    transcribe_one: impl Fn(usize, usize, &dyn Fn() -> bool) -> Result<String, TranscribeError> + Sync,
) -> Result<String, TranscribeError> {
    let next = AtomicUsize::new(0);
    let failure: Mutex<Option<TranscribeError>> = Mutex::new(None);
    let texts = Mutex::new(vec![String::new(); count]);
    let is_aborted = || {
        options.aborted.is_some_and(|flag| flag.load(Ordering::SeqCst))
            || failure.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    };
    let run_one = |index: usize| {
        let mut attempt = 0;
        loop {
            if is_aborted() {
                return Err(TranscribeError::Aborted);
            }
            match transcribe_one(index, attempt, &is_aborted) {
                Err(TranscribeError::Other(message))
                    if attempt == 0 && !is_aborted() && is_retryable_cloud_failure(&message) =>
                {
                    attempt += 1;
                }
                outcome => return outcome,
            }
        }
    };
    let worker = || {
        loop {
            let index = next.fetch_add(1, Ordering::SeqCst);
            if index >= count {
                return;
            }
            match run_one(index) {
                Ok(text) => {
                    text.trim().clone_into(&mut texts.lock().unwrap_or_else(|e| e.into_inner())[index]);
                }
                Err(error) => {
                    failure.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(error);
                    return;
                }
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..options.concurrency.min(count).max(1) {
            scope.spawn(worker);
        }
    });
    if let Some(error) = failure.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(error);
    }
    let mut texts = texts.into_inner().unwrap_or_else(|e| e.into_inner());
    texts.retain(|text| !text.is_empty());
    Ok(texts.join(" "))
}

pub fn transcribe_blob<A: VoiceTranscriptionApi + 'static>(
    blob: &[u8],
    mime_type: &str,
    options: &TranscribeOptions,
    converter: &dyn BlobConverter,
    api: &Arc<A>,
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
    let budget_ms = transcription_budget_ms(options.provider, options.audio_seconds) as f64;

    let check_before_dispatch = || -> Result<(), TranscribeError> {
        if is_aborted() {
            return Err(TranscribeError::Aborted);
        }
        if clock.now_ms() - start_ms >= budget_ms {
            let operation_id = options.operation_id.clone();
            match options.provider {
                VoiceProviderChoice::Local => fire_cancel({
                    let api = Arc::clone(api) as Arc<dyn VoiceTranscriptionApi>;
                    move || api.cancel_local(&operation_id)
                }),
                VoiceProviderChoice::OpenAi | VoiceProviderChoice::Gemini => fire_cancel({
                    let api = Arc::clone(api) as Arc<dyn VoiceTranscriptionApi>;
                    move || api.cancel_cloud(&operation_id)
                }),
            }
            return Err(TranscribeError::Timeout);
        }
        Ok(())
    };

    match options.provider {
        VoiceProviderChoice::Local => {
            let Some(local_model) = options.local_model.as_deref() else {
                return Err(TranscribeError::Other(
                    "Download and select an on-device model in Settings → Voice & Speech → Voice.".to_owned(),
                ));
            };
            let samples = converter.blob_to_mono_16k(blob).map_err(TranscribeError::Other)?;
            let pcm = float32_to_pcm16(&samples);
            check_before_dispatch()?;
            let run = {
                let api = Arc::clone(api) as Arc<dyn VoiceTranscriptionApi>;
                let operation_id = options.operation_id.clone();
                let model = local_model.to_owned();
                move || api.transcribe_local(&pcm, &model, &operation_id)
            };
            let cancel = {
                let api = Arc::clone(api) as Arc<dyn VoiceTranscriptionApi>;
                let operation_id = options.operation_id.clone();
                move || api.cancel_local(&operation_id)
            };
            let text = call_with_deadline(clock, start_ms, budget_ms, &is_aborted, run, cancel)?;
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
                        Some(GEMINI_TRANSCRIPTION_MODEL.to_owned())
                    } else {
                        options.model.clone()
                    };
                    let aborted = options.aborted.clone();
                    let run = ChunkRunOptions { aborted: aborted.as_ref(), ..ChunkRunOptions::default() };
                    return transcribe_cloud_chunks(chunks.len(), run, |index, attempt, is_aborted| {
                        let span = &chunks[index];
                        let wav = encode_mono_pcm16_wav(&samples[span.start..span.end], CLOUD_CHUNK_SAMPLE_RATE);
                        let audio = BASE64.encode(&wav);
                        if is_aborted() {
                            return Err(TranscribeError::Aborted);
                        }
                        cloud_call(
                            api,
                            CloudCall {
                                audio,
                                mime_type: "audio/wav".to_owned(),
                                provider: provider_str,
                                model: model.clone(),
                                // Each request has its own identity, so a cancel reaches every one in flight.
                                operation_id: format!("{}-c{index}-{attempt}", options.operation_id),
                            },
                            clock,
                            start_ms,
                            budget_ms,
                            is_aborted,
                        )
                    });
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
                let text = cloud_call(
                    api,
                    CloudCall {
                        audio: b64,
                        mime_type: "audio/wav".to_owned(),
                        provider: "gemini",
                        model: Some(GEMINI_TRANSCRIPTION_MODEL.to_owned()),
                        operation_id: options.operation_id.clone(),
                    },
                    clock,
                    start_ms,
                    budget_ms,
                    &is_aborted,
                )?;
                return Ok(text.trim().to_owned());
            }

            let b64 = converter.blob_to_base64(blob).map_err(TranscribeError::Other)?;
            check_before_dispatch()?;
            let text = cloud_call(
                api,
                CloudCall {
                    audio: b64,
                    mime_type: mime_type.to_owned(),
                    provider: "openai",
                    model: options.model.clone(),
                    operation_id: options.operation_id.clone(),
                },
                clock,
                start_ms,
                budget_ms,
                &is_aborted,
            )?;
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
    /// Transcribe a cloud recording encoded as a 16 kHz mono WAV (`transcribeBlob`).
    fn transcribe_cloud(&self, _wav: &[u8], _provider: VoiceProviderChoice) -> Result<String, String> {
        Err("Cloud transcription is unavailable.".to_owned())
    }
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
    provider: Mutex<Option<VoiceProviderResolution>>,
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
            provider: Mutex::new(None),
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
        *self.provider.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.local_model.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.live_session.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let resolution = self.host.resolve_provider();
        match &resolution {
            VoiceProviderResolution::NeedsSetup { reason } => {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).last_error =
                    Some(voice_setup_message(*reason).to_owned());
            }
            VoiceProviderResolution::ReadyLocal { model_id, .. } => {
                self.host.warm_local_model(model_id);
                let live = self.host.local_live_start(model_id);
                *self.live_session.lock().unwrap_or_else(|e| e.into_inner()) = live;
                *self.local_model.lock().unwrap_or_else(|e| e.into_inner()) = Some(model_id.clone());
                *self.provider.lock().unwrap_or_else(|e| e.into_inner()) = Some(resolution);
                self.state.lock().unwrap_or_else(|e| e.into_inner()).recording = true;
            }
            VoiceProviderResolution::ReadyCloud { .. } => {
                *self.provider.lock().unwrap_or_else(|e| e.into_inner()) = Some(resolution);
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
        let model = self.local_model.lock().unwrap_or_else(|e| e.into_inner()).take();
        let provider = self.provider.lock().unwrap_or_else(|e| e.into_inner()).take();
        let outcome = match provider {
            Some(VoiceProviderResolution::ReadyLocal { model_id, .. }) if !pcm.is_empty() => {
                let model_id = model.unwrap_or(model_id);
                Some(self.host.transcribe_local(&pcm, &model_id))
            }
            Some(VoiceProviderResolution::ReadyCloud { provider, .. }) if !pcm.is_empty() => {
                let choice =
                    if provider == "openai" { VoiceProviderChoice::OpenAi } else { VoiceProviderChoice::Gemini };
                let wav = encode_pcm16_mono_wav(&pcm, 16_000);
                Some(self.host.transcribe_cloud(&wav, choice))
            }
            _ => None,
        };
        match outcome {
            Some(Ok(text)) => {
                let trimmed = text.trim().to_owned();
                if !trimmed.is_empty() {
                    (self.on_transcript)(trimmed);
                }
            }
            Some(Err(err)) => {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).last_error = Some(err);
            }
            None => {}
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.transcribing = false;
        st.live_transcript = LiveTranscriptSnapshot::default();
    }
}
