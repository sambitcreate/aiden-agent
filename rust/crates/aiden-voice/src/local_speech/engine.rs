//! On-device sherpa-onnx speech engine abstraction, recognizer config builder,
//! single-slot lifecycle, VAD trimming, and CJK-aware segment joining
//! (`main/services/local-speech-engine.ts`).

use std::path::Path;

use aiden_json::{Object, Value};
use thiserror::Error;

use crate::local_speech::catalog::{SpeechModelFamily, SpeechModelSpec};
use crate::local_speech::vad::{SampleRange, fixed_chunks, plan_segments};

const SAMPLE_RATE: usize = 16_000;

/// Minimum decode length (1.25 s at 16 kHz = 20,000 samples).
pub const MIN_DECODE_SAMPLES: usize = 20_000;

/// `atLeastOneSecond`: recognizers misbehave on sub-second input, so audio shorter than one
/// second is zero-padded to 1.25 s; longer audio is returned as is.
#[must_use]
pub fn at_least_one_second(samples: &[f32]) -> Vec<f32> {
    if samples.len() >= SAMPLE_RATE {
        return samples.to_vec();
    }
    let mut padded = vec![0.0f32; MIN_DECODE_SAMPLES];
    padded[..samples.len()].copy_from_slice(samples);
    padded
}

/// [`at_least_one_second`] without copying audio that is already long enough (TS's
/// `atLeastOneSecond` returns the same array, so a decoded window stays a view of the clip).
fn at_least_one_second_view(samples: &[f32]) -> std::borrow::Cow<'_, [f32]> {
    if samples.len() >= SAMPLE_RATE {
        std::borrow::Cow::Borrowed(samples)
    } else {
        std::borrow::Cow::Owned(at_least_one_second(samples))
    }
}

/// User-facing error when a model's files are missing from disk.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("The selected voice model isn't downloaded. Download it in Settings → Voice & Speech → Voice.")]
pub struct ModelMissingError;

/// Engine-level errors.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum SpeechEngineError {
    /// Required model files are missing on disk.
    #[error(transparent)]
    ModelMissing(#[from] ModelMissingError),
    /// Native engine runtime could not be loaded.
    #[error("{0}")]
    EngineUnavailable(String),
    /// Unsupported model family or bad configuration.
    #[error("{0}")]
    InvalidConfig(String),
    /// Decoding failed.
    #[error("{0}")]
    DecodeFailed(String),
}

/// Transcription task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechTask {
    /// Transcribe in the spoken language.
    Transcribe,
    /// Translate to English.
    Translate,
}

impl SpeechTask {
    /// Wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Transcribe => "transcribe",
            Self::Translate => "translate",
        }
    }
}

/// Options passed to [`build_recognizer_config`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecognizerConfigOptions<'a> {
    /// Optional language hint.
    pub language: Option<&'a str>,
    /// Transcribe or translate.
    pub task: SpeechTask,
}

/// Build the sherpa-onnx `OfflineRecognizer` configuration JSON for `spec`.
///
/// Rejects `ParakeetGguf` (which runs on `transcribe.cpp`).
pub fn build_recognizer_config(
    spec: &SpeechModelSpec,
    model_directory: &str,
    options: RecognizerConfigOptions<'_>,
) -> Result<Value, String> {
    if spec.family == SpeechModelFamily::ParakeetGguf {
        return Err("Parakeet GGUF models use transcribe.cpp, not sherpa-onnx.".to_string());
    }
    let dir = model_directory.trim_end_matches('/');
    let file_for = |role: &str| -> String {
        spec.files.iter().find(|(r, _)| *r == role).map(|(_, f)| format!("{dir}/{f}")).unwrap_or_default()
    };

    let mut model_config = Object::new();
    model_config.insert("numThreads", Value::from(2));
    model_config.insert("provider", Value::from("cpu"));
    model_config.insert("tokens", Value::from(file_for("tokens")));

    match spec.family {
        SpeechModelFamily::NemoTransducer => {
            let mut transducer = Object::new();
            transducer.insert("encoder", Value::from(file_for("encoder")));
            transducer.insert("decoder", Value::from(file_for("decoder")));
            transducer.insert("joiner", Value::from(file_for("joiner")));
            model_config.insert("transducer", Value::Object(transducer));
            model_config.insert("modelType", Value::from("nemo_transducer"));
        }
        SpeechModelFamily::NemoCanary => {
            let src_lang = options.language.unwrap_or("en");
            let tgt_lang = match options.task {
                SpeechTask::Translate => "en",
                SpeechTask::Transcribe => src_lang,
            };
            let mut canary = Object::new();
            canary.insert("encoder", Value::from(file_for("encoder")));
            canary.insert("decoder", Value::from(file_for("decoder")));
            canary.insert("srcLang", Value::from(src_lang));
            canary.insert("tgtLang", Value::from(tgt_lang));
            canary.insert("usePnc", Value::from(true));
            model_config.insert("canary", Value::Object(canary));
        }
        SpeechModelFamily::Whisper => {
            let mut whisper = Object::new();
            whisper.insert("encoder", Value::from(file_for("encoder")));
            whisper.insert("decoder", Value::from(file_for("decoder")));
            whisper.insert("language", Value::from(options.language.unwrap_or("")));
            whisper.insert("task", Value::from(options.task.as_str()));
            model_config.insert("whisper", Value::Object(whisper));
        }
        SpeechModelFamily::SenseVoice => {
            let mut sv = Object::new();
            sv.insert("model", Value::from(file_for("model")));
            sv.insert("language", Value::from(options.language.unwrap_or("auto")));
            sv.insert("useInverseTextNormalization", Value::from(true));
            model_config.insert("senseVoice", Value::Object(sv));
        }
        SpeechModelFamily::MoonshineV2 => {
            let mut moon = Object::new();
            moon.insert("encoder", Value::from(file_for("encoder")));
            moon.insert("mergedDecoder", Value::from(file_for("mergedDecoder")));
            model_config.insert("moonshine", Value::Object(moon));
        }
        SpeechModelFamily::ParakeetGguf => unreachable!(),
    }

    let mut root = Object::new();
    root.insert("modelConfig", Value::Object(model_config));
    Ok(Value::Object(root))
}

fn is_cjk_no_space_char(c: char) -> bool {
    matches!(
        c,
        '\u{3000}'..='\u{303F}' // CJK Symbols and Punctuation
            | '\u{3040}'..='\u{309F}' // Hiragana
            | '\u{30A0}'..='\u{30FF}' // Katakana
            | '\u{3400}'..='\u{4DBF}' // CJK Unified Ideographs Extension A
            | '\u{4E00}'..='\u{9FFF}' // CJK Unified Ideographs
            | '\u{F900}'..='\u{FAFF}' // CJK Compatibility Ideographs
            | '\u{FF01}'..='\u{FF60}' // Fullwidth ASCII variants / punctuation
    )
}

/// Join non-empty decoded segments: CJK (Han/Hiragana/Katakana + CJK punctuation)
/// boundaries join without a space; Hangul and Latin/other scripts join with one space.
#[must_use]
pub fn join_segment_texts(segments: &[&str]) -> String {
    let mut out = String::new();
    for seg in segments {
        let trimmed = seg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out.is_empty() {
            let prev_cjk = out.chars().next_back().is_some_and(is_cjk_no_space_char);
            let next_cjk = trimmed.chars().next().is_some_and(is_cjk_no_space_char);
            if !(prev_cjk && next_cjk) {
                out.push(' ');
            }
        }
        out.push_str(trimmed);
    }
    out
}

/// Strip sherpa-onnx angle-bracket language tokens such as `"<|de|>"` -> `"de"`.
#[must_use]
pub fn normalize_detected_language(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches("<|").trim_end_matches("|>").trim();
    if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
}

/// Raw recognizer decode result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecognizerOutput {
    /// Recognized text.
    pub text: String,
    /// Raw detected language tag (e.g. `"<|de|>"` or `""`).
    pub lang: String,
}

/// Backend recognizer handle (implemented by native sherpa-onnx or test fakes).
pub trait OfflineRecognizerHandle: Send {
    /// Attempt in-place reconfiguration (supported by Canary & Whisper).
    fn set_config(&mut self, config: &Value) -> Result<(), String>;
    /// Decode one 16 kHz mono float32 window.
    fn decode(&mut self, samples: &[f32]) -> Result<RecognizerOutput, String>;
}

/// Backend sherpa-onnx module factory.
pub trait SherpaBackend: Send {
    /// Create a new offline recognizer from `config`.
    fn create_recognizer(&mut self, config: &Value) -> Result<Box<dyn OfflineRecognizerHandle>, String>;
    /// Detect speech regions using Silero VAD.
    fn detect_vad_regions(&mut self, vad_model_path: &str, samples: &[f32]) -> Result<Vec<SampleRange>, String>;
}

/// Transcription request accepted by [`SpeechEngine::transcribe`].
#[derive(Clone, Debug)]
pub struct EngineTranscribeRequest {
    /// Model spec.
    pub spec: SpeechModelSpec,
    /// Installed model directory.
    pub model_directory: String,
    /// 16 kHz mono normalized `f32` PCM samples.
    pub samples: Vec<f32>,
    /// Optional language hint.
    pub language: Option<String>,
    /// Transcribe or translate.
    pub task: SpeechTask,
    /// Whether to trim silence using Silero VAD.
    pub trim_silence: bool,
    /// Path to `silero_vad.onnx`.
    pub vad_model_path: String,
    /// Optional vocabulary bias words.
    pub vocabulary: Vec<String>,
}

/// Transcription result returned by [`SpeechEngine::transcribe`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineTranscribeResult {
    /// Recognized text.
    pub text: String,
    /// Normalized detected language, if any.
    pub language: Option<String>,
    /// Decode duration in milliseconds.
    pub decode_ms: u64,
}

/// `configOptions`: what of a request reaches a family's recognizer config. Canary takes both the
/// language and the task; Whisper and SenseVoice take the language and always transcribe; every
/// other family takes neither.
fn config_options(family: SpeechModelFamily, language: Option<&str>, task: SpeechTask) -> (Option<&str>, SpeechTask) {
    match family {
        SpeechModelFamily::NemoCanary => (language, task),
        SpeechModelFamily::Whisper | SpeechModelFamily::SenseVoice => (language, SpeechTask::Transcribe),
        _ => (None, SpeechTask::Transcribe),
    }
}

struct LoadedSlot {
    model_id: String,
    model_directory: String,
    language: Option<String>,
    task: SpeechTask,
    recognizer: Box<dyn OfflineRecognizerHandle>,
}

/// Single-slot sherpa-onnx speech engine.
pub struct SpeechEngine {
    backend: Box<dyn SherpaBackend>,
    exists: Box<dyn Fn(&Path) -> bool + Send>,
    warn: Box<dyn Fn(&str) + Send>,
    slot: Option<LoadedSlot>,
}

impl SpeechEngine {
    /// Create a new engine with a backend and custom filesystem/warning hooks.
    #[must_use]
    pub fn new(
        backend: Box<dyn SherpaBackend>,
        exists: impl Fn(&Path) -> bool + Send + 'static,
        warn: impl Fn(&str) + Send + 'static,
    ) -> Self {
        Self { backend, exists: Box::new(exists), warn: Box::new(warn), slot: None }
    }

    /// Create an engine using real filesystem existence checks.
    #[must_use]
    pub fn with_real_fs(backend: Box<dyn SherpaBackend>) -> Self {
        Self::new(backend, Path::exists, |_| {})
    }

    /// Currently loaded model id, if any.
    #[must_use]
    pub fn loaded_model_id(&self) -> Option<&str> {
        self.slot.as_ref().map(|s| s.model_id.as_str())
    }

    /// Release the loaded recognizer.
    pub fn release(&mut self) {
        self.slot = None;
    }

    fn verify_files(&self, spec: &SpeechModelSpec, model_directory: &str) -> Result<(), SpeechEngineError> {
        let base = Path::new(model_directory);
        for (_, rel) in spec.files {
            if !(self.exists)(&base.join(rel)) {
                return Err(SpeechEngineError::ModelMissing(ModelMissingError));
            }
        }
        Ok(())
    }

    fn ensure_loaded(
        &mut self,
        spec: &SpeechModelSpec,
        model_directory: &str,
        language: Option<&str>,
        task: SpeechTask,
    ) -> Result<(), SpeechEngineError> {
        let (language, task) = config_options(spec.family, language, task);
        self.verify_files(spec, model_directory)?;

        let needs_rebuild = match &self.slot {
            None => true,
            Some(slot) => {
                if slot.model_id != spec.id || slot.model_directory != model_directory {
                    true
                } else if slot.language.as_deref() == language && slot.task == task {
                    return Ok(());
                } else {
                    match spec.family {
                        SpeechModelFamily::NemoCanary | SpeechModelFamily::Whisper => {
                            let cfg = build_recognizer_config(
                                spec,
                                model_directory,
                                RecognizerConfigOptions { language, task },
                            )
                            .map_err(SpeechEngineError::InvalidConfig)?;
                            if let Some(slot) = self.slot.as_mut()
                                && slot.recognizer.set_config(&cfg).is_ok()
                            {
                                slot.language = language.map(str::to_string);
                                slot.task = task;
                                return Ok(());
                            }
                            true
                        }
                        SpeechModelFamily::SenseVoice => true,
                        _ => return Ok(()),
                    }
                }
            }
        };

        if needs_rebuild {
            let cfg = build_recognizer_config(spec, model_directory, RecognizerConfigOptions { language, task })
                .map_err(SpeechEngineError::InvalidConfig)?;
            let recognizer = self.backend.create_recognizer(&cfg).map_err(SpeechEngineError::EngineUnavailable)?;
            self.slot = Some(LoadedSlot {
                model_id: spec.id.to_string(),
                model_directory: model_directory.to_string(),
                language: language.map(str::to_string),
                task,
                recognizer,
            });
        }
        Ok(())
    }

    /// Preload `spec` from `model_directory` with optional `language`.
    pub fn load(
        &mut self,
        spec: &SpeechModelSpec,
        model_directory: &str,
        language: Option<&str>,
    ) -> Result<u64, SpeechEngineError> {
        self.ensure_loaded(spec, model_directory, language, SpeechTask::Transcribe)?;
        Ok(0)
    }

    /// Transcribe audio samples with optional VAD trimming, windowing, and padding.
    pub fn transcribe(
        &mut self,
        request: &EngineTranscribeRequest,
    ) -> Result<EngineTranscribeResult, SpeechEngineError> {
        if request.samples.is_empty() {
            return Ok(EngineTranscribeResult { text: String::new(), language: None, decode_ms: 0 });
        }
        self.ensure_loaded(&request.spec, &request.model_directory, request.language.as_deref(), request.task)?;

        let samples = at_least_one_second_view(&request.samples);
        let total = samples.len();
        let max_window_secs = request.spec.capabilities.max_window_seconds.map(f64::from);

        let ranges: Vec<SampleRange> = if request.trim_silence {
            match self.backend.detect_vad_regions(&request.vad_model_path, &samples) {
                Ok(raw_regions) => {
                    if raw_regions.is_empty() {
                        return Ok(EngineTranscribeResult { text: String::new(), language: None, decode_ms: 0 });
                    }
                    plan_segments(&raw_regions, total, max_window_secs, SAMPLE_RATE)
                }
                Err(err) => {
                    (self.warn)(&format!("Voice activity detection failed; decoding the whole clip: {err}"));
                    fixed_chunks(total, max_window_secs, SAMPLE_RATE)
                }
            }
        } else {
            fixed_chunks(total, max_window_secs, SAMPLE_RATE)
        };

        let Some(slot) = self.slot.as_mut() else {
            return Err(SpeechEngineError::DecodeFailed("recognizer slot missing".into()));
        };
        let mut texts: Vec<String> = Vec::with_capacity(ranges.len());
        let mut detected_lang: Option<String> = None;

        for range in ranges {
            let window = at_least_one_second_view(&samples[range.start..range.end]);
            let output = slot.recognizer.decode(&window).map_err(SpeechEngineError::DecodeFailed)?;
            if detected_lang.is_none() {
                detected_lang = normalize_detected_language(&output.lang);
            }
            texts.push(output.text);
        }

        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let joined = join_segment_texts(&refs);
        Ok(EngineTranscribeResult { text: joined, language: detected_lang, decode_ms: 0 })
    }
}

/// Deterministic RMS energy VAD used when native Silero ONNX runtime is not
/// loaded in headless test environments.
#[must_use]
pub fn detect_energy_speech_regions(samples: &[f32], sample_rate: usize) -> Vec<SampleRange> {
    let frame = (sample_rate / 100).max(1); // 10 ms frames
    let min_silence_frames = 30usize; // 300 ms
    let threshold = 0.02f32;
    let mut regions: Vec<SampleRange> = Vec::new();
    let mut current_start: Option<usize> = None;
    let mut last_voice_end: usize = 0;
    let mut silent_frames: usize = 0;

    let mut pos = 0;
    while pos + frame <= samples.len() {
        let sum_sq: f32 = samples[pos..pos + frame].iter().map(|s| s * s).sum();
        #[allow(clippy::cast_precision_loss)]
        let rms = (sum_sq / frame as f32).sqrt();
        if rms > threshold {
            if current_start.is_none() {
                current_start = Some(pos);
            }
            last_voice_end = pos + frame;
            silent_frames = 0;
        } else if current_start.is_some() {
            silent_frames += 1;
            if silent_frames >= min_silence_frames {
                if let Some(start) = current_start.take() {
                    regions.push(SampleRange { start, end: last_voice_end });
                }
                silent_frames = 0;
            }
        }
        pos += frame;
    }
    if let Some(start) = current_start {
        regions.push(SampleRange { start, end: last_voice_end });
    }
    regions
}
