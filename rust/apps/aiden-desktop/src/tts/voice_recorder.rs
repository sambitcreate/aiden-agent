//! Desktop wiring for the shared microphone-capture core (`aiden_tts::recorder`,
//! `renderer/lib/voice-recorder-core.ts` & `renderer/lib/use-voice-recorder.ts`):
//! - [`transcribe_recording_with_core`] sends a finished recording through the core's budgeted,
//!   cancelled transcription lane using this app's real providers and speech worker.
//! - [`ComposerVoiceRecorder`] drives the composer mic through [`VoiceRecorderController`],
//!   feeding it the captured PCM of Rune's recorder file and transcribing through this app's
//!   configured local or cloud provider.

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
    CloudTranscriptionInput, OPENAI_DEFAULT_BASE_URL, transcribe_gemini, transcribe_openai,
};
use aiden_voice::wav_audio::{WavStreamTail, decode_wav_to_pcm16_16k};
use aiden_voice_native::host::{LocalTranscribeRequest, NativeSpeechHost};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

/// Where a recording is transcribed: the app's real cloud or on-device lane.
#[derive(Clone)]
pub enum RecorderEngine {
    OpenAi { base_url: String, key: Option<String> },
    Gemini { endpoint: String, key: Option<String> },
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
}

const LOCAL_MODEL_MISSING: &str =
    "The selected voice model isn't downloaded. Download it in Settings → Voice & Speech.";
const OPENAI_SETUP: &str = "Set up OpenAI in Settings → Providers to use voice input.";
const GEMINI_SETUP: &str = "Set up Google Gemini in Settings → Providers to use voice input.";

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

/// This app's providers, speech worker and cancellation under [`aiden_tts::VoiceTranscriptionApi`].
struct DesktopTranscriptionApi {
    engine: RecorderEngine,
    language: Option<String>,
    vocabulary: Vec<String>,
    budget_ms: Option<u64>,
    /// Ends this request's on-device decode, queued or running, and no other.
    cancelled: Arc<AtomicBool>,
}

impl aiden_tts::VoiceTranscriptionApi for DesktopTranscriptionApi {
    fn transcribe_cloud(
        &self,
        base64_audio: &str,
        mime_type: &str,
        _provider: &str,
        model: Option<&str>,
        _operation_id: &str,
    ) -> Result<String, String> {
        let bytes = BASE64.decode(base64_audio).map_err(|_| "Invalid recording audio.".to_owned())?;
        match &self.engine {
            RecorderEngine::OpenAi { base_url, key } => {
                let Some(key) = key.as_deref() else {
                    return Err(OPENAI_SETUP.to_owned());
                };
                let base_url = if base_url.trim().is_empty() { OPENAI_DEFAULT_BASE_URL } else { base_url.as_str() };
                transcribe_openai(
                    base_url,
                    key,
                    &CloudTranscriptionInput {
                        bytes: &bytes,
                        mime_type,
                        model,
                        language: self.language.as_deref(),
                        vocabulary: &self.vocabulary,
                        budget_ms: self.budget_ms,
                    },
                )
            }
            RecorderEngine::Gemini { endpoint, key } => {
                let Some(key) = key.as_deref() else {
                    return Err(GEMINI_SETUP.to_owned());
                };
                transcribe_gemini(
                    endpoint,
                    key,
                    &CloudTranscriptionInput {
                        bytes: &bytes,
                        mime_type,
                        model,
                        language: self.language.as_deref(),
                        vocabulary: &self.vocabulary,
                        budget_ms: self.budget_ms,
                    },
                )
            }
            RecorderEngine::Local { .. } => Err(LOCAL_MODEL_MISSING.to_owned()),
        }
    }

    fn transcribe_local(&self, pcm16: &[i16], model_id: &str, _operation_id: &str) -> Result<String, String> {
        let RecorderEngine::Local { host, request: Some(request) } = &self.engine else {
            return Err(LOCAL_MODEL_MISSING.to_owned());
        };
        if request.spec.id != model_id {
            return Err(LOCAL_MODEL_MISSING.to_owned());
        }
        host.transcribe_cancellable(request, pcm16.to_vec(), Some(Arc::clone(&self.cancelled)))
            .map(|transcript| transcript.text)
            .map_err(|e| e.to_string())
    }

    /// A blocking HTTP request ends by itself at `budget_ms`; its answer is already ignored.
    fn cancel_cloud(&self, _operation_id: &str) {}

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
) -> Result<String, String> {
    let api = Arc::new(DesktopTranscriptionApi {
        engine: engine.clone(),
        language: None,
        vocabulary: Vec::new(),
        budget_ms: None,
        cancelled: Arc::default(),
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
        let transcribe_local = Box::new(move |pcm: &[i16], model_id: &str| {
            let _hold = hold_model.as_ref().map(|hold| hold());
            let duration = *local_duration.lock().unwrap_or_else(PoisonError::into_inner);
            transcribe_captured_pcm(&local_engine, pcm, model_id, duration)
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
    use super::*;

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
}
