//! Desktop wiring for the shared microphone-capture core (`aiden_tts::recorder`,
//! `renderer/lib/voice-recorder-core.ts` & `renderer/lib/use-voice-recorder.ts`):
//! - [`transcribe_recording_with_core`] sends a finished recording through the core's budgeted,
//!   cancelled transcription lane using this app's real providers and speech worker.
//! - [`ComposerVoiceRecorder`] drives the composer mic through [`VoiceRecorderController`],
//!   feeding it the captured PCM of Rune's recorder file and transcribing through this app's
//!   configured local or cloud provider.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::{Clock, SystemClock};
use aiden_json::Value;
use aiden_tts::{
    BlobConverter, LocalLiveSession, MonotonicClock, TranscribeError, TranscribeOptions, VoiceProviderChoice,
    VoiceRecorderController, VoiceRecorderHost, transcribe_blob, transcribe_pcm16,
};
use aiden_voice::budget::VoiceProviderResolution;
use aiden_voice::transcription::{
    CloudTranscriptionInput, GEMINI_TRANSCRIPTION_MODEL, OPENAI_DEFAULT_BASE_URL, resolve_cloud_voice_model,
    transcribe_gemini_with_usage, transcribe_openai_with_usage,
};
use aiden_voice::wav_audio::{WavStreamTail, decode_wav_to_pcm16_16k};
use aiden_voice_native::host::{LocalTranscribeRequest, NativeSpeechHost};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::providers::account_auth::RequestKey;
use crate::voice_usage::VoiceUsage;

/// Where a recording is transcribed: the app's real cloud or on-device lane.
#[derive(Clone)]
pub enum RecorderEngine {
    OpenAi { base_url: String, key: Option<RequestKey> },
    Gemini { endpoint: String, key: Option<RequestKey> },
    Local { host: Arc<NativeSpeechHost>, request: Option<Box<LocalTranscribeRequest>> },
}

/// One recording handed to the shared transcription core.
#[derive(Clone)]
pub struct RecordingTranscription {
    pub engine: RecorderEngine,
    pub model: Option<String>,
    pub language: Option<String>,
    pub vocabulary: Vec<String>,
    pub duration_seconds: f64,
    pub aborted: Option<Arc<AtomicBool>>,
    pub budget_ms: Option<u64>,
    /// Counts every request the recording takes.
    pub usage: VoiceUsage,
}

const LOCAL_MODEL_MISSING: &str =
    "The selected voice model isn't downloaded. Download it in Settings → Voice & Speech → Voice.";
const OPENAI_SETUP: &str = "Set up OpenAI in Settings → Models & Providers → Providers to use voice input.";
const GEMINI_SETUP: &str = "Set up Google Gemini in Settings → Models & Providers → Providers to use voice input.";

struct CoreClock {
    clock: SystemClock,
}

impl MonotonicClock for CoreClock {
    fn now_ms(&self) -> f64 {
        self.clock.now_ms() as f64
    }
}

fn next_operation_id(prefix: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let sequence = NEXT.fetch_add(1, Ordering::SeqCst);
    format!("{prefix}-{}-{sequence}", SystemClock::new().now_ms())
}

/// The blob converter over WAV recordings: base64 for OpenAI and 16 kHz mono Float32 for
/// on-device/Gemini (`blobToBase64` / `blobToMono16k`).
struct WavBlobConverter;

impl BlobConverter for WavBlobConverter {
    fn blob_to_base64(&self, blob: &[u8]) -> Result<String, String> {
        Ok(BASE64.encode(blob))
    }

    fn blob_to_mono_16k(&self, blob: &[u8]) -> Result<Vec<f32>, String> {
        let pcm = decode_wav_to_pcm16_16k(blob)?;
        Ok(pcm.into_iter().map(|sample| f32::from(sample) / 32_768.0).collect())
    }
}

/// Tracks one in-flight cloud request so cancellation or completion counts it exactly once.
struct InFlightCloud {
    model: String,
    counted: Arc<AtomicBool>,
}

/// This app's providers, speech worker and cancellation under [`aiden_tts::VoiceTranscriptionApi`].
struct DesktopTranscriptionApi {
    engine: RecorderEngine,
    language: Option<String>,
    vocabulary: Vec<String>,
    budget_ms: Option<u64>,
    /// Ends this request's on-device decode, queued or running, and no other.
    cancelled: Arc<AtomicBool>,
    /// The caller's abort flag, so a cloud answer racing cancellation never counts as completed.
    aborted: Option<Arc<AtomicBool>>,
    /// In-flight cloud requests keyed by `operation_id`, guarded against double counting.
    in_flight_cloud: Mutex<HashMap<String, InFlightCloud>>,
    usage: VoiceUsage,
}

impl DesktopTranscriptionApi {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst) || self.aborted.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    fn begin_cloud(&self, operation_id: &str, model: String) -> Arc<AtomicBool> {
        let counted = Arc::new(AtomicBool::new(false));
        self.in_flight_cloud
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(operation_id.to_owned(), InFlightCloud { model, counted: Arc::clone(&counted) });
        counted
    }

    fn end_cloud(&self, operation_id: &str) {
        self.in_flight_cloud.lock().unwrap_or_else(PoisonError::into_inner).remove(operation_id);
    }
}

impl aiden_tts::VoiceTranscriptionApi for DesktopTranscriptionApi {
    fn transcribe_cloud(
        &self,
        base64_audio: &str,
        mime_type: &str,
        _provider: &str,
        model: Option<&str>,
        operation_id: &str,
    ) -> Result<String, String> {
        let bytes = BASE64.decode(base64_audio).map_err(|_| "Invalid recording audio.".to_owned())?;
        match &self.engine {
            RecorderEngine::OpenAi { base_url, key } => {
                let Some(key) = key else {
                    return Err(OPENAI_SETUP.to_owned());
                };
                let key = key(&|| self.is_cancelled())?;
                let base_url = if base_url.trim().is_empty() { OPENAI_DEFAULT_BASE_URL } else { base_url.as_str() };
                let resolved_model = resolve_cloud_voice_model("openai", model);
                let counted = self.begin_cloud(operation_id, resolved_model.clone());
                let result = transcribe_openai_with_usage(
                    base_url,
                    &key,
                    &CloudTranscriptionInput {
                        bytes: &bytes,
                        mime_type,
                        model,
                        language: self.language.as_deref(),
                        vocabulary: &self.vocabulary,
                        budget_ms: self.budget_ms,
                    },
                );
                self.end_cloud(operation_id);
                if !counted.swap(true, Ordering::SeqCst) {
                    if self.is_cancelled() {
                        self.usage.record_cloud_failed(&resolved_model);
                        return Err("Transcription was cancelled.".to_owned());
                    }
                    self.usage.record_openai_result(&resolved_model, &result);
                } else {
                    return Err("Transcription was cancelled.".to_owned());
                }
                result.map(|done| done.text)
            }
            RecorderEngine::Gemini { endpoint, key } => {
                let Some(key) = key else {
                    return Err(GEMINI_SETUP.to_owned());
                };
                let key = key(&|| self.is_cancelled())?;
                let counted = self.begin_cloud(operation_id, GEMINI_TRANSCRIPTION_MODEL.to_owned());
                let result = transcribe_gemini_with_usage(
                    endpoint,
                    &key,
                    &CloudTranscriptionInput {
                        bytes: &bytes,
                        mime_type,
                        model,
                        language: self.language.as_deref(),
                        vocabulary: &self.vocabulary,
                        budget_ms: self.budget_ms,
                    },
                );
                self.end_cloud(operation_id);
                if !counted.swap(true, Ordering::SeqCst) {
                    if self.is_cancelled() {
                        self.usage.record_cloud_failed(GEMINI_TRANSCRIPTION_MODEL);
                        return Err("Transcription was cancelled.".to_owned());
                    }
                    self.usage.record_gemini_result(&result);
                } else {
                    return Err("Transcription was cancelled.".to_owned());
                }
                result.map(|done| done.text)
            }
            RecorderEngine::Local { .. } => Err(LOCAL_MODEL_MISSING.to_owned()),
        }
    }

    fn transcribe_local(&self, pcm16: &[i16], model_id: &str, _operation_id: &str) -> Result<String, String> {
        let result = match &self.engine {
            RecorderEngine::Local { host, request: Some(request) } if request.spec.id == model_id => host
                .transcribe_cancellable(request, pcm16.to_vec(), Some(Arc::clone(&self.cancelled)))
                .map(|transcript| transcript.text)
                .map_err(|e| e.to_string()),
            _ => Err(LOCAL_MODEL_MISSING.to_owned()),
        };
        self.usage.on_device(model_id, &result);
        result
    }

    /// Marks the in-flight cloud request as failed once (`transcription.ts` aborts `fetch` into its
    /// failed catch), so a late HTTP response never counts as completed after cancellation.
    fn cancel_cloud(&self, operation_id: &str) {
        self.cancelled.store(true, Ordering::SeqCst);
        let entry = self.in_flight_cloud.lock().unwrap_or_else(PoisonError::into_inner).remove(operation_id);
        if let Some(in_flight) = entry
            && !in_flight.counted.swap(true, Ordering::SeqCst)
        {
            self.usage.record_cloud_failed(&in_flight.model);
        }
    }

    fn cancel_local(&self, _operation_id: &str) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

/// Transcribe a finished 16 kHz WAV recording through [`aiden_tts::recorder`]: the same budget,
/// timeout cancellation and long-recording chunking the renderer's `voice-recorder-core` runs.
pub fn transcribe_recording_with_core(wav: &[u8], spec: &RecordingTranscription) -> Result<String, String> {
    let (provider, local_model) = match &spec.engine {
        RecorderEngine::OpenAi { .. } => (VoiceProviderChoice::OpenAi, None),
        RecorderEngine::Gemini { .. } => (VoiceProviderChoice::Gemini, None),
        RecorderEngine::Local { request: Some(request), .. } => {
            (VoiceProviderChoice::Local, Some(request.spec.id.to_owned()))
        }
        RecorderEngine::Local { request: None, .. } => return Err(LOCAL_MODEL_MISSING.to_owned()),
    };
    let budget_ms = spec.budget_ms.unwrap_or_else(|| {
        aiden_voice::operation_gate::transcription_budget_ms(
            if provider == VoiceProviderChoice::Local { "local" } else { "cloud" },
            Some(spec.duration_seconds),
        )
    });
    let api = Arc::new(DesktopTranscriptionApi {
        engine: spec.engine.clone(),
        language: spec.language.clone(),
        vocabulary: spec.vocabulary.clone(),
        budget_ms: Some(budget_ms),
        cancelled: Arc::default(),
        aborted: spec.aborted.clone(),
        in_flight_cloud: Mutex::default(),
        usage: spec.usage.clone(),
    });
    let options = TranscribeOptions {
        provider,
        local_model,
        model: spec.model.clone(),
        operation_id: next_operation_id("desktop-transcription"),
        audio_seconds: Some(spec.duration_seconds),
        aborted: spec.aborted.clone(),
    };
    let clock = CoreClock { clock: SystemClock::new() };
    transcribe_blob(wav, "audio/wav", &options, &WavBlobConverter, &api, &clock).map_err(error_message)
}

fn error_message(error: TranscribeError) -> String {
    match error {
        TranscribeError::Timeout => TranscribeError::Timeout.to_string(),
        TranscribeError::Aborted => "Transcription was cancelled.".to_owned(),
        TranscribeError::Other(message) => message,
    }
}

/// `transcribePcm16`: captured on-device samples go to the model as they are, under the same
/// budget and cancellation as a file.
fn transcribe_captured_pcm(
    engine: &RecorderEngine,
    pcm: &[i16],
    model_id: &str,
    duration_seconds: f64,
    usage: &VoiceUsage,
) -> Result<String, String> {
    let api = Arc::new(DesktopTranscriptionApi {
        engine: engine.clone(),
        language: None,
        vocabulary: Vec::new(),
        budget_ms: None,
        cancelled: Arc::default(),
        aborted: None,
        in_flight_cloud: Mutex::default(),
        usage: usage.clone(),
    });
    let options = TranscribeOptions {
        provider: VoiceProviderChoice::Local,
        local_model: Some(model_id.to_owned()),
        model: None,
        operation_id: next_operation_id("composer-transcription"),
        audio_seconds: Some(duration_seconds),
        aborted: None,
    };
    transcribe_pcm16(pcm, &options, &api, &CoreClock { clock: SystemClock::new() }).map_err(error_message)
}

/// Held while an on-device model decodes a recording, so the idle timer can't unload it.
pub type ModelHold = Box<dyn Fn() -> crate::dictation::ModelLease + Send + Sync>;
/// Warms the on-device model before capture begins.
pub type WarmLocalModel = Box<dyn Fn(&str) + Send + Sync>;
/// Runs one local transcription over 16 kHz PCM.
pub type TranscribeLocalPcm = Box<dyn Fn(&[i16], &str) -> Result<String, String> + Send + Sync>;
/// Runs one cloud transcription over WAV bytes.
pub type TranscribeCloudWav = Box<dyn Fn(&[u8], VoiceProviderChoice) -> Result<String, String> + Send + Sync>;

/// `PCM_MAX_RECORDING_SAMPLES`: half an hour at 16 kHz, which the on-device engine must accept.
pub const PCM_MAX_RECORDING_SAMPLES: usize = 16_000 * 60 * 30;
const _: () = assert!(PCM_MAX_RECORDING_SAMPLES <= aiden_voice::voice_codec::MAX_PCM_SAMPLES);

/// Options for one composer recording driven by [`VoiceRecorderController`].
pub struct ComposerVoiceRecorderOptions {
    pub resolution: VoiceProviderResolution,
    pub engine: RecorderEngine,
    pub model: Option<String>,
    pub language: Option<String>,
    pub vocabulary: Vec<String>,
    pub capture_path: PathBuf,
    pub warm: Option<WarmLocalModel>,
    pub hold_model: Option<ModelHold>,
    /// The longest on-device recording kept, in 16 kHz samples. Cloud recordings have no limit.
    pub max_recording_samples: Option<usize>,
    /// Counts every request the recording takes.
    pub usage: VoiceUsage,
}

/// The composer's microphone capture → transcription controller (`use-voice-recorder.ts`).
pub struct ComposerVoiceRecorder {
    host: Arc<DesktopRecorderHost>,
    controller: Arc<VoiceRecorderController>,
    feed: Mutex<CaptureFeed>,
    capture_path: PathBuf,
    max_recording_samples: Option<usize>,
    pushed_samples: AtomicUsize,
    duration_seconds: Arc<Mutex<f64>>,
    finished_text: Arc<Mutex<Option<String>>>,
    result: Arc<Mutex<Option<Result<String, String>>>>,
    finish_started: AtomicBool,
}

struct DesktopRecorderHost {
    resolution: VoiceProviderResolution,
    warm: Option<WarmLocalModel>,
    transcribe_local: TranscribeLocalPcm,
    transcribe_cloud: TranscribeCloudWav,
    flush_tail: Mutex<Vec<f32>>,
}

impl VoiceRecorderHost for DesktopRecorderHost {
    fn resolve_provider(&self) -> VoiceProviderResolution {
        self.resolution.clone()
    }

    fn warm_local_model(&self, model_id: &str) {
        if let Some(warm) = &self.warm {
            warm(model_id);
        }
    }

    /// Local live words are driven by the existing capture-file preview (`LivePreviewRunner`).
    fn local_live_start(&self, _model_id: &str) -> Option<LocalLiveSession> {
        None
    }

    fn local_live_push(&self, _session_id: &str, _pcm16: &[i16]) {}

    fn local_live_stop(&self, _session_id: &str) {}

    fn transcribe_local(&self, pcm16: &[i16], model_id: &str) -> Result<String, String> {
        (self.transcribe_local)(pcm16, model_id)
    }

    fn transcribe_cloud(&self, wav: &[u8], provider: VoiceProviderChoice) -> Result<String, String> {
        (self.transcribe_cloud)(wav, provider)
    }

    fn release_audio_graph(&self) {}

    fn stop_mic_tracks(&self) {}

    fn flush_capture(&self) -> Vec<f32> {
        std::mem::take(&mut *self.flush_tail.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Follows the recorder's WAV file while it is written, turning every newly written stretch into
/// 16 kHz mono PCM16 (`CaptureTail` / the capture worklet's chunks).
struct CaptureFeed {
    read_offset: u64,
    tail: WavStreamTail,
    failed: bool,
}

impl CaptureFeed {
    fn new() -> Self {
        Self { read_offset: 0, tail: WavStreamTail::new(), failed: false }
    }

    fn read_new(&mut self, path: &Path) -> Vec<i16> {
        if self.failed {
            return Vec::new();
        }
        let Ok(mut file) = std::fs::File::open(path) else {
            return Vec::new();
        };
        if file.seek(SeekFrom::Start(self.read_offset)).is_err() {
            return Vec::new();
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() || bytes.is_empty() {
            return Vec::new();
        }
        self.read_offset += bytes.len() as u64;
        match self.tail.push(&bytes) {
            Ok(pcm) => pcm,
            Err(_) => {
                self.failed = true;
                Vec::new()
            }
        }
    }
}

/// The inverse of the controller's `float32_to_pcm16`, so captured samples reach the model unchanged.
fn pcm_to_float(samples: &[i16]) -> Vec<f32> {
    samples.iter().map(|&sample| f32::from(sample) / 32_767.0).collect()
}

impl ComposerVoiceRecorder {
    /// Starts the controller against the app's resolved provider (warming an on-device model and
    /// resolving setup errors before the microphone opens).
    #[must_use]
    pub fn begin(options: ComposerVoiceRecorderOptions) -> Arc<Self> {
        let duration_seconds: Arc<Mutex<f64>> = Arc::new(Mutex::new(0.0));
        let local_engine = options.engine.clone();
        let cloud_engine = options.engine.clone();
        let cloud_model = options.model.clone();
        let cloud_language = options.language.clone();
        let cloud_vocabulary = options.vocabulary.clone();
        let cloud_duration = Arc::clone(&duration_seconds);
        let local_duration = Arc::clone(&duration_seconds);
        let hold_model = options.hold_model;
        let (local_usage, cloud_usage) = (options.usage.clone(), options.usage);
        let transcribe_local = Box::new(move |pcm: &[i16], model_id: &str| {
            let _hold = hold_model.as_ref().map(|hold| hold());
            let duration = *local_duration.lock().unwrap_or_else(PoisonError::into_inner);
            transcribe_captured_pcm(&local_engine, pcm, model_id, duration, &local_usage)
        });
        let transcribe_cloud = Box::new(move |wav: &[u8], _provider: VoiceProviderChoice| {
            let duration = *cloud_duration.lock().unwrap_or_else(PoisonError::into_inner);
            transcribe_recording_with_core(
                wav,
                &RecordingTranscription {
                    engine: cloud_engine.clone(),
                    model: cloud_model.clone(),
                    language: cloud_language.clone(),
                    vocabulary: cloud_vocabulary.clone(),
                    duration_seconds: duration,
                    aborted: None,
                    budget_ms: None,
                    usage: cloud_usage.clone(),
                },
            )
        });
        let host = Arc::new(DesktopRecorderHost {
            resolution: options.resolution,
            warm: options.warm,
            transcribe_local,
            transcribe_cloud,
            flush_tail: Mutex::new(Vec::new()),
        });
        let finished_text: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let callback_text = Arc::clone(&finished_text);
        let controller = Arc::new(VoiceRecorderController::new(
            Arc::clone(&host) as Arc<dyn VoiceRecorderHost>,
            None,
            Arc::new(move |text| {
                *callback_text.lock().unwrap_or_else(PoisonError::into_inner) = Some(text);
            }),
        ));
        let recorder = Arc::new(Self {
            host,
            controller,
            feed: Mutex::new(CaptureFeed::new()),
            capture_path: options.capture_path,
            max_recording_samples: options.max_recording_samples,
            pushed_samples: AtomicUsize::new(0),
            duration_seconds,
            finished_text,
            result: Arc::new(Mutex::new(None)),
            finish_started: AtomicBool::new(false),
        });
        recorder.controller.start();
        recorder
    }

    /// The setup error from the controller's start, if any (`lastError`).
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.controller.state().last_error
    }

    #[must_use]
    pub fn is_recording(&self) -> bool {
        self.controller.state().recording
    }

    fn keep_samples(&self, pcm: &[i16]) -> Vec<i16> {
        let Some(limit) = self.max_recording_samples else {
            self.pushed_samples.fetch_add(pcm.len(), Ordering::SeqCst);
            return pcm.to_vec();
        };
        let previous = self.pushed_samples.load(Ordering::SeqCst);
        let remaining = limit.saturating_sub(previous);
        let take = pcm.len().min(remaining);
        self.pushed_samples.fetch_add(take, Ordering::SeqCst);
        pcm[..take].to_vec()
    }

    /// Feeds newly captured PCM from the recorder file; returns `true` when the on-device limit
    /// was reached and the recording must stop and transcribe what was kept.
    pub fn feed_file(&self) -> bool {
        if !self.controller.state().recording {
            return false;
        }
        let pcm = self.feed.lock().unwrap_or_else(PoisonError::into_inner).read_new(&self.capture_path);
        if !pcm.is_empty() {
            let kept = self.keep_samples(&pcm);
            self.controller.push_samples(&pcm_to_float(&kept));
        }
        self.max_recording_samples.is_some_and(|limit| self.pushed_samples.load(Ordering::SeqCst) >= limit)
    }

    /// Hands the finished recording's remaining samples to the controller and stops it off the
    /// UI thread; the transcript or error settles in [`Self::take_result`].
    pub fn finish(self: &Arc<Self>, bytes: &[u8]) {
        if self.finish_started.swap(true, Ordering::SeqCst) {
            return;
        }
        // The finished file is decoded whole: it has its final header, and a recording the feed
        // could not follow while it was written is still heard.
        let recorded = match decode_wav_to_pcm16_16k(bytes) {
            Ok(recorded) => recorded,
            Err(error) => {
                *self.result.lock().unwrap_or_else(PoisonError::into_inner) = Some(Err(error));
                return;
            }
        };
        let fed = self.pushed_samples.load(Ordering::SeqCst);
        let kept = self.keep_samples(recorded.get(fed..).unwrap_or_default());
        *self.host.flush_tail.lock().unwrap_or_else(PoisonError::into_inner) = pcm_to_float(&kept);
        let total = self.pushed_samples.load(Ordering::SeqCst);
        *self.duration_seconds.lock().unwrap_or_else(PoisonError::into_inner) = total as f64 / 16_000.0;
        let (controller, finished_text, result) =
            (Arc::clone(&self.controller), Arc::clone(&self.finished_text), Arc::clone(&self.result));
        std::thread::spawn(move || {
            controller.stop();
            let state = controller.state();
            let outcome = if let Some(error) = state.last_error {
                Err(error)
            } else {
                Ok(finished_text.lock().unwrap_or_else(PoisonError::into_inner).take().unwrap_or_default())
            };
            *result.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
        });
    }

    /// The settled transcription once the controller finished, if it has.
    pub fn take_result(&self) -> Option<Result<String, String>> {
        self.result.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// The route from a saved settings snapshot to a transcription engine (`transcription.ts`).
#[must_use]
pub fn recorder_language_and_vocabulary(settings: &aiden_json::Object) -> (Option<String>, Vec<String>) {
    let language = settings.get("voiceLanguage").and_then(Value::as_str).map(str::to_owned);
    let vocabulary = aiden_voice::vocabulary::parse_dictation_vocabulary(
        settings.get("dictationVocabulary").unwrap_or(&Value::Null),
    );
    (language, vocabulary)
}

#[cfg(test)]
mod tests {
    use aiden_limits::usage_store::{UsageDatabase, UsagePersistence, UsageStore, UsageStoreOptions};

    use super::*;

    struct Unsaved;

    impl UsagePersistence for Unsaved {
        fn load(&self) -> Result<Option<aiden_json::Value>, String> {
            Ok(None)
        }
        fn save(&self, _database: &UsageDatabase) -> Result<(), String> {
            Ok(())
        }
    }

    fn wav(samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|sample| sample.to_le_bytes()).collect();
        let size = u32::try_from(data.len()).unwrap();
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((36 + size).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        bytes.extend([1_u16, 1].iter().flat_map(|v| v.to_le_bytes()));
        bytes.extend([16_000_u32, 32_000].iter().flat_map(|v| v.to_le_bytes()));
        bytes.extend([2_u16, 16].iter().flat_map(|v| v.to_le_bytes()));
        bytes.extend(b"data");
        bytes.extend(size.to_le_bytes());
        bytes.extend(data);
        bytes
    }

    /// `pcm-recorder.test.ts`: "a recording that reaches the on-device limit keeps exactly the limit
    /// and asks to stop once". The desktop polls [`ComposerVoiceRecorder::feed_file`] for that.
    #[test]
    fn a_recording_that_reaches_the_on_device_limit_keeps_exactly_the_limit() {
        let root = aiden_testkit::TempRoot::new();
        let capture_path = root.path().join("composer.wav");
        let usage = Arc::new(UsageStore::new(
            Arc::new(Unsaved),
            Arc::new(aiden_testkit::FakeClock::new(0)),
            Arc::new(aiden_limits::zone::UTC),
            UsageStoreOptions::default(),
        ));
        let recorder = ComposerVoiceRecorder::begin(ComposerVoiceRecorderOptions {
            resolution: VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: false },
            // Nothing listens on port 1, so the final transcription fails without leaving this Mac.
            engine: RecorderEngine::OpenAi { base_url: "http://127.0.0.1:1".to_owned(), key: None },
            model: None,
            language: None,
            vocabulary: Vec::new(),
            capture_path: capture_path.clone(),
            warm: None,
            hold_model: None,
            max_recording_samples: Some(4_000),
            usage: VoiceUsage::new(usage, None),
        });
        std::fs::write(&capture_path, wav(&[8_192; 3_200])).unwrap();
        assert!(!recorder.feed_file(), "the recording is still under its limit");
        std::fs::write(&capture_path, wav(&[8_192; 6_400])).unwrap();
        assert!(recorder.feed_file(), "the limit asks the caller to stop");
        assert_eq!(recorder.pushed_samples.load(Ordering::SeqCst), 4_000);

        // What the microphone wrote before it stopped is not added past the limit.
        recorder.finish(&wav(&[8_192; 8_000]));
        assert_eq!(*recorder.duration_seconds.lock().unwrap(), 0.25);
    }

    #[test]
    fn cancelling_an_in_flight_cloud_transcription_counts_failed_and_never_completed() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::mpsc;

        use aiden_limits::usage_accounting::AccountingProvider;

        struct MemoryPersistence {
            db: Mutex<Option<UsageDatabase>>,
            saved: mpsc::Sender<()>,
        }
        impl UsagePersistence for MemoryPersistence {
            fn load(&self) -> Result<Option<aiden_json::Value>, String> {
                Ok(None)
            }
            fn save(&self, database: &UsageDatabase) -> Result<(), String> {
                *self.db.lock().unwrap() = Some(database.clone());
                self.saved.send(()).ok();
                Ok(())
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (arrived_tx, arrived_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (replied_tx, replied_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
            }
            drop(reader.read_exact(&mut vec![0; length]));
            arrived_tx.send(()).unwrap();
            release_rx.recv().ok();
            let reply = r#"{"text":"late answer","usage":{"type":"tokens","input_tokens":14,"output_tokens":31,"total_tokens":45}}"#;
            drop(write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            ));
            replied_tx.send(()).ok();
        });

        let (saved_tx, saved_rx) = mpsc::channel();
        let persistence = Arc::new(MemoryPersistence { db: Mutex::new(None), saved: saved_tx });
        let store = Arc::new(UsageStore::new(
            Arc::clone(&persistence) as Arc<dyn UsagePersistence>,
            Arc::new(aiden_testkit::FakeClock::new(1_700_000_000_000)),
            Arc::new(aiden_limits::zone::UTC),
            UsageStoreOptions { save_delay_ms: 0, ..UsageStoreOptions::default() },
        ));
        let provider = AccountingProvider {
            id: "openai".to_owned(),
            label: "OpenAI".to_owned(),
            base_url: "https://api.openai.com/v1".to_owned(),
            deployment: Some("hosted".to_owned()),
        };
        let aborted = Arc::new(AtomicBool::new(false));
        let abort_for_call = Arc::clone(&aborted);
        let usage = VoiceUsage::new(store, Some(provider));
        let audio = wav(&[1_000; 1_600]);
        let handle = std::thread::spawn(move || {
            transcribe_recording_with_core(
                &audio,
                &RecordingTranscription {
                    engine: RecorderEngine::OpenAi {
                        base_url: format!("{origin}/v1"),
                        key: Some(Arc::new(|_| Ok("sk-test".to_owned()))),
                    },
                    model: Some("gpt-4o-transcribe".into()),
                    language: None,
                    vocabulary: Vec::new(),
                    duration_seconds: 0.1,
                    aborted: Some(abort_for_call),
                    budget_ms: Some(5_000),
                    usage,
                },
            )
        });

        arrived_rx.recv_timeout(std::time::Duration::from_secs(5)).expect("request reached loopback");
        aborted.store(true, Ordering::SeqCst);
        let err = handle.join().unwrap().unwrap_err();
        assert_eq!(err, "Transcription was cancelled.");

        // Let the loopback server return 200 with tokens after cancellation and confirm no
        // completed/token bucket or duplicate record is ever written.
        release_tx.send(()).unwrap();
        replied_rx.recv_timeout(std::time::Duration::from_secs(5)).expect("server replied");
        saved_rx.recv_timeout(std::time::Duration::from_secs(5)).expect("failed usage saved");
        assert!(
            saved_rx.recv_timeout(std::time::Duration::from_millis(50)).is_err(),
            "late HTTP 200 after cancellation must not record a second usage entry"
        );
        let db = persistence.db.lock().unwrap().clone().expect("usage saved");
        assert_eq!(db.buckets.len(), 1);
        let bucket = &db.buckets[0];
        assert_eq!(bucket.source, "voice-transcription");
        assert_eq!(bucket.provider_id, "openai");
        assert_eq!(bucket.model_id, "gpt-4o-transcribe");
        assert_eq!(bucket.requests, 1.0);
        assert_eq!(bucket.completed_requests, 0.0);
        assert_eq!(bucket.failed_requests, 1.0);
        assert_eq!(bucket.unmetered_requests, 1.0);
        assert_eq!(bucket.tokens.total, 0.0);
    }
}
