//! `transcribe.cpp` GGUF speech engine: GPU warm-up, GPU→CPU fallback,
//! true streaming, vocabulary/context prompt routing, and packaged library
//! resolution (`main/services/local-speech-transcribe-cpp.ts`).

use std::path::Path;

use thiserror::Error;

use crate::local_speech::catalog::SpeechModelSpec;
use crate::local_speech::engine::{EngineTranscribeRequest, EngineTranscribeResult, ModelMissingError};
use crate::local_speech::engine::{at_least_one_second, join_segment_texts};
use crate::local_speech::vad::{SampleRange, fixed_chunks, plan_segments};

/// Packaged native library info for a supported host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscribeCppPackage {
    /// Scoped npm package name.
    pub name: &'static str,
    /// Shared library file name.
    pub library: &'static str,
}

/// Return the `transcribe.cpp` native package for `(platform, arch)`, if shipped.
#[must_use]
pub fn transcribe_cpp_package(platform: &str, arch: &str) -> Option<TranscribeCppPackage> {
    match (platform, arch) {
        ("darwin", "arm64") => {
            Some(TranscribeCppPackage { name: "@transcribe-cpp/darwin-arm64-metal", library: "libtranscribe.dylib" })
        }
        ("linux", "x64") => {
            Some(TranscribeCppPackage { name: "@transcribe-cpp/linux-x64-cpu-vulkan", library: "libtranscribe.so" })
        }
        ("linux", "arm64") => {
            Some(TranscribeCppPackage { name: "@transcribe-cpp/linux-arm64-cpu-vulkan", library: "libtranscribe.so" })
        }
        _ => None,
    }
}

/// Resolve the `app.asar.unpacked` native library path for a packaged desktop app.
/// Returns `None` in development checkouts or on unsupported hosts.
#[must_use]
pub fn unpacked_transcribe_library(
    resolve_pkg_json: impl FnOnce(&str) -> Result<String, String>,
    platform: &str,
    arch: &str,
    sep: &str,
) -> Option<String> {
    let pkg = transcribe_cpp_package(platform, arch)?;
    let resolved = resolve_pkg_json(&format!("{}/package.json", pkg.name)).ok()?;
    let marker = format!("app.asar{sep}");
    if !resolved.contains(&marker) {
        return None;
    }
    let unpacked = resolved.replacen(&marker, &format!("app.asar.unpacked{sep}"), 1);
    let prefix = unpacked.strip_suffix("package.json")?;
    Some(format!("{prefix}{}", pkg.library))
}

/// Errors emitted by [`TranscribeCppEngine`].
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum TranscribeCppError {
    /// GGUF model file is missing from disk.
    #[error(transparent)]
    ModelMissing(#[from] ModelMissingError),
    /// Native `transcribe.cpp` library could not be loaded.
    #[error("transcribe.cpp voice engine failed to load: {0}")]
    EngineUnavailable(String),
    /// Referenced stream id is no longer active.
    #[error("Active speech stream was lost or ended.")]
    StreamLost,
    /// Operation was aborted/cancelled (never retried on CPU).
    #[error("{0}")]
    Aborted(String),
    /// Backend/decode error.
    #[error("{0}")]
    Backend(String),
    /// A named native failure (`BackendError`, `ModelLoadError`, `InputTooShort`, ...), as the
    /// transcribe-cpp binding maps a C status to an error class.
    #[error("{message}")]
    Native {
        /// The error class name (`STATUS_TO_EXC` in transcribe-cpp `errors.js`).
        name: String,
        /// The message (`<context>: <status string> (status <n>)`).
        message: String,
    },
}

/// Failures that say nothing about the GPU: a retry on the CPU would fail the same way
/// (`NOT_A_BACKEND_FAILURE`).
const NOT_A_BACKEND_FAILURE: [&str; 13] = [
    "ModelMissingError",
    "EngineUnavailableError",
    "StreamLostError",
    "Aborted",
    "AbortError",
    "Busy",
    "InvalidArgument",
    "InputTooLong",
    "InputTooShort",
    "UnsupportedRequest",
    "UnsupportedRole",
    "NotImplementedByModel",
    "ModelFileNotFound",
];

impl TranscribeCppError {
    /// The error class name, as the TS engine reads `error.name`.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::ModelMissing(_) => "ModelMissingError",
            Self::EngineUnavailable(_) => "EngineUnavailableError",
            Self::StreamLost => "StreamLostError",
            Self::Aborted(_) => "Aborted",
            Self::Backend(_) => "Error",
            Self::Native { name, .. } => name,
        }
    }

    /// `errorText`: `<name>: <message>` for diagnostics (never the transcript).
    #[must_use]
    pub fn log_text(&self) -> String {
        match self {
            // A plain failure already carries its own wording.
            Self::Backend(message) => message.clone(),
            other => format!("{}: {other}", other.name()),
        }
    }

    /// Whether this failure is not about the GPU (`NOT_A_BACKEND_FAILURE`).
    #[must_use]
    pub fn is_backend_neutral(&self) -> bool {
        NOT_A_BACKEND_FAILURE.contains(&self.name())
    }
}

/// Options passed to `session.run(...)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscribeRunOptions {
    /// Timestamp mode (`"none"`).
    pub timestamps: String,
    /// Optional engine-specific language code.
    pub language: Option<String>,
    /// Optional vocabulary bias list (when model supports `"vocabulary"`).
    pub vocabulary: Option<Vec<String>>,
    /// Optional context prompt (when model supports `"context_prompt"` only).
    pub prompt: Option<String>,
}

/// Options passed to `session.stream(...)`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TranscribeStreamOptions {
    /// Optional engine-specific language code.
    pub language: Option<String>,
    /// Optional vocabulary bias list.
    pub vocabulary: Option<Vec<String>>,
    /// Optional context prompt.
    pub prompt: Option<String>,
}

/// Incremental text state from a streaming feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamFeedText {
    /// Committed text so far.
    pub committed: String,
    /// Tentative trailing text.
    pub tentative: String,
}

/// Result of `session.run(...)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscribeRunOutput {
    /// Recognized text.
    pub text: String,
    /// Optional detected language/locale.
    pub language: Option<String>,
}

/// Active native stream handle.
pub trait TranscribeStreamHandle: Send {
    /// Feed normalized float32 samples and return incremental text.
    fn feed(&mut self, samples: &[f32]) -> Result<StreamFeedText, TranscribeCppError>;
    /// Finalize the stream and return full text + optional language.
    fn finalize(&mut self) -> Result<TranscribeRunOutput, TranscribeCppError>;
    /// Reset the stream back to idle.
    fn reset(&mut self);
}

/// Native session handle.
pub trait TranscribeSessionHandle: Send {
    /// Run a batch decode.
    fn run(
        &mut self,
        samples: &[f32],
        options: &TranscribeRunOptions,
    ) -> Result<TranscribeRunOutput, TranscribeCppError>;
    /// Open a streaming decode.
    fn stream(
        &mut self,
        options: &TranscribeStreamOptions,
    ) -> Result<Box<dyn TranscribeStreamHandle>, TranscribeCppError>;
    /// Dispose GPU/native session resources.
    fn dispose(&mut self);
}

/// Loaded native model handle.
pub trait TranscribeModelHandle: Send {
    /// Active backend reported by the native runtime (`"metal"`, `"vulkan"`, `"cpu"`).
    fn backend(&self) -> &str;
    /// Whether the loaded model supports a named feature (`"vocabulary"`, `"context_prompt"`).
    fn supports(&self, feature: &str) -> bool;
    /// Create a decode session.
    fn create_session(&mut self) -> Box<dyn TranscribeSessionHandle>;
    /// Dispose model resources.
    fn dispose(&mut self);
}

/// Native `transcribe.cpp` module factory.
pub trait TranscribeCppModule: Send {
    /// Initialize the native runtime once.
    fn initialize(&mut self) -> Result<(), String>;
    /// Load a GGUF file on the requested backend (`"auto"` or `"cpu"`).
    fn load_model(
        &mut self,
        file_path: &str,
        backend: &str,
    ) -> Result<Box<dyn TranscribeModelHandle>, TranscribeCppError>;
}

/// Stream start request.
#[derive(Clone, Debug)]
pub struct StreamStartRequest {
    /// Unique stream id.
    pub stream_id: String,
    /// Model spec.
    pub spec: SpeechModelSpec,
    /// Model directory.
    pub model_directory: String,
    /// Optional base language hint.
    pub language: Option<String>,
    /// Optional vocabulary bias words.
    pub vocabulary: Vec<String>,
}

/// Status snapshot for [`TranscribeCppEngine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscribeCppStatus {
    /// Whether the native module is available.
    pub ready: bool,
    /// Error detail if unavailable.
    pub error: Option<String>,
}

struct LoadedGguf {
    model_id: String,
    file_path: String,
    loaded_backend: String,
    model: Box<dyn TranscribeModelHandle>,
    session: Box<dyn TranscribeSessionHandle>,
}

struct ActiveStream {
    stream_id: String,
    handle: Box<dyn TranscribeStreamHandle>,
}

type ModuleLoader = Box<dyn FnMut() -> Result<Box<dyn TranscribeCppModule>, String> + Send>;
type RegionDetector = Box<dyn FnMut(&str, &[f32]) -> Option<Vec<SampleRange>> + Send>;

/// Engine wrapping `transcribe.cpp` with warm-up, GPU→CPU fallback, and streaming.
pub struct TranscribeCppEngine {
    loader: ModuleLoader,
    module: Option<Box<dyn TranscribeCppModule>>,
    load_error: Option<String>,
    detect_regions: RegionDetector,
    exists: Box<dyn Fn(&Path) -> bool + Send>,
    warn: Box<dyn Fn(&str) + Send>,
    preferred_backend: String,
    loaded: Option<LoadedGguf>,
    active_stream: Option<ActiveStream>,
}

impl TranscribeCppEngine {
    /// Create a new `transcribe.cpp` engine.
    #[must_use]
    pub fn new(
        loader: impl FnMut() -> Result<Box<dyn TranscribeCppModule>, String> + Send + 'static,
        detect_regions: impl FnMut(&str, &[f32]) -> Option<Vec<SampleRange>> + Send + 'static,
        exists: impl Fn(&Path) -> bool + Send + 'static,
        warn: impl Fn(&str) + Send + 'static,
    ) -> Self {
        Self {
            loader: Box::new(loader),
            module: None,
            load_error: None,
            detect_regions: Box::new(detect_regions),
            exists: Box::new(exists),
            warn: Box::new(warn),
            preferred_backend: "auto".to_string(),
            loaded: None,
            active_stream: None,
        }
    }

    /// Preferred backend (`"auto"` until a GPU failure pins it to `"cpu"`).
    #[must_use]
    pub fn backend(&self) -> &str {
        &self.preferred_backend
    }

    /// Currently loaded model id, if any.
    #[must_use]
    pub fn loaded_model_id(&self) -> Option<&str> {
        self.loaded.as_ref().map(|l| l.model_id.as_str())
    }

    /// Engine availability status.
    pub fn status(&mut self) -> TranscribeCppStatus {
        if let Some(err) = &self.load_error {
            return TranscribeCppStatus { ready: false, error: Some(err.clone()) };
        }
        match self.ensure_module() {
            Ok(()) => TranscribeCppStatus { ready: true, error: None },
            Err(err) => TranscribeCppStatus { ready: false, error: Some(err.to_string()) },
        }
    }

    fn ensure_module(&mut self) -> Result<(), TranscribeCppError> {
        if self.module.is_some() {
            return Ok(());
        }
        if let Some(err) = &self.load_error {
            return Err(TranscribeCppError::EngineUnavailable(err.clone()));
        }
        match (self.loader)() {
            Ok(mut m) => {
                if let Err(err) = m.initialize() {
                    let msg = format!("transcribe.cpp voice engine failed to load: {err}");
                    self.load_error = Some(msg.clone());
                    return Err(TranscribeCppError::EngineUnavailable(err));
                }
                self.module = Some(m);
                Ok(())
            }
            Err(err) => {
                let msg = format!("transcribe.cpp voice engine failed to load: {err}");
                self.load_error = Some(msg);
                Err(TranscribeCppError::EngineUnavailable(err))
            }
        }
    }

    fn reset_active_stream(&mut self) {
        if let Some(mut stream) = self.active_stream.take() {
            stream.handle.reset();
        }
    }

    /// Release any loaded session and model.
    pub fn release(&mut self) {
        self.reset_active_stream();
        if let Some(mut loaded) = self.loaded.take() {
            loaded.session.dispose();
            loaded.model.dispose();
        }
    }

    fn model_file_path(spec: &SpeechModelSpec, model_directory: &str) -> Result<String, TranscribeCppError> {
        let (_, rel) = spec.files.first().ok_or(TranscribeCppError::ModelMissing(ModelMissingError))?;
        let dir = model_directory.trim_end_matches('/');
        Ok(format!("{dir}/{rel}"))
    }

    fn load_on_backend(
        &mut self,
        spec: &SpeechModelSpec,
        file_path: &str,
        backend: &str,
    ) -> Result<(), TranscribeCppError> {
        let Some(module) = self.module.as_mut() else {
            return Err(TranscribeCppError::EngineUnavailable("module not initialized".into()));
        };
        let mut model = module.load_model(file_path, backend)?;
        let loaded_backend = model.backend().to_string();
        let mut session = model.create_session();
        // Warm up GPU pipelines with 1 second of silence.
        let warmup = vec![0.0f32; 16_000];
        let warmup_opts =
            TranscribeRunOptions { timestamps: "none".to_string(), language: None, vocabulary: None, prompt: None };
        if let Err(err) = session.run(&warmup, &warmup_opts) {
            session.dispose();
            model.dispose();
            return Err(err);
        }
        self.loaded = Some(LoadedGguf {
            model_id: spec.id.to_string(),
            file_path: file_path.to_string(),
            loaded_backend,
            model,
            session,
        });
        Ok(())
    }

    /// Load `spec` from `model_directory`, falling back from GPU to CPU on load error.
    pub fn load(&mut self, spec: &SpeechModelSpec, model_directory: &str) -> Result<u64, TranscribeCppError> {
        let file_path = Self::model_file_path(spec, model_directory)?;
        if !(self.exists)(Path::new(&file_path)) {
            return Err(TranscribeCppError::ModelMissing(ModelMissingError));
        }
        if let Some(loaded) = &self.loaded
            && loaded.model_id == spec.id
            && loaded.file_path == file_path
        {
            return Ok(0);
        }

        self.ensure_module()?;
        self.release();

        let requested_backend = self.preferred_backend.clone();
        match self.load_on_backend(spec, &file_path, &requested_backend) {
            Ok(()) => {}
            Err(err) if requested_backend != "cpu" && !err.is_backend_neutral() => {
                self.switch_to_cpu("loading the model", &err);
                self.load_on_backend(spec, &file_path, "cpu")?;
            }
            Err(err) => return Err(err),
        }

        Ok(0)
    }

    fn resolve_engine_language(spec: &SpeechModelSpec, language: Option<&str>) -> Option<String> {
        if !spec.capabilities.language_hint {
            return None;
        }
        let lang = language?;
        for (base, mapped) in spec.engine_languages {
            if *base == lang {
                return Some((*mapped).to_string());
            }
        }
        Some(lang.to_string())
    }

    fn normalize_base_language(raw: Option<String>) -> Option<String> {
        let s = raw?;
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        let base = trimmed.split(['-', '_']).next().unwrap_or(trimmed);
        Some(base.to_ascii_lowercase())
    }

    fn build_bias(model: &dyn TranscribeModelHandle, vocabulary: &[String]) -> (Option<Vec<String>>, Option<String>) {
        let words: Vec<String> = vocabulary.iter().filter(|w| !w.trim().is_empty()).cloned().collect();
        if words.is_empty() {
            return (None, None);
        }
        if model.supports("vocabulary") {
            (Some(words), None)
        } else if model.supports("context_prompt") {
            (None, Some(words.join(", ")))
        } else {
            (None, None)
        }
    }

    /// Run a whole-clip batch transcription. Resets any active stream first.
    pub fn transcribe(
        &mut self,
        request: &EngineTranscribeRequest,
    ) -> Result<EngineTranscribeResult, TranscribeCppError> {
        if request.samples.is_empty() {
            return Ok(EngineTranscribeResult { text: String::new(), language: None, decode_ms: 0 });
        }
        self.reset_active_stream();
        self.load(&request.spec, &request.model_directory)?;

        // decodeRanges: speech regions when trimming silence (null = VAD failed, decode it all),
        // else fixed windows; each range is padded to at least one second.
        let samples = at_least_one_second(&request.samples);
        let max_window = request.spec.capabilities.max_window_seconds.map(f64::from);
        let regions =
            if request.trim_silence { (self.detect_regions)(&request.vad_model_path, &samples) } else { None };
        let ranges = match regions {
            Some(regions) => plan_segments(&regions, samples.len(), max_window, 16_000),
            None => fixed_chunks(samples.len(), max_window, 16_000),
        };

        let eng_lang = Self::resolve_engine_language(&request.spec, request.language.as_deref());
        let (vocabulary, prompt) = {
            let Some(loaded) = self.loaded.as_ref() else {
                return Err(TranscribeCppError::Backend("model not loaded".into()));
            };
            Self::build_bias(loaded.model.as_ref(), &request.vocabulary)
        };
        let run_opts = TranscribeRunOptions { timestamps: "none".to_string(), language: eng_lang, vocabulary, prompt };

        match self.decode(&ranges, &samples, &run_opts) {
            Ok(result) => Ok(result),
            Err(err) if self.on_gpu() && !err.is_backend_neutral() => {
                self.switch_to_cpu("decoding", &err);
                self.load(&request.spec, &request.model_directory)?;
                self.decode(&ranges, &samples, &run_opts)
            }
            Err(err) => Err(err),
        }
    }

    /// One `session.run` per decode range, joined like the sherpa engine (`decode`).
    fn decode(
        &mut self,
        ranges: &[SampleRange],
        samples: &[f32],
        options: &TranscribeRunOptions,
    ) -> Result<EngineTranscribeResult, TranscribeCppError> {
        let Some(loaded) = self.loaded.as_mut() else {
            return Err(TranscribeCppError::Backend("model not loaded".into()));
        };
        let mut texts = Vec::with_capacity(ranges.len());
        let mut detected = None;
        for range in ranges {
            let output = loaded.session.run(&at_least_one_second(&samples[range.start..range.end]), options)?;
            texts.push(output.text);
            if detected.is_none() {
                detected = Self::normalize_base_language(output.language);
            }
        }
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        Ok(EngineTranscribeResult { text: join_segment_texts(&refs), language: detected, decode_ms: 0 })
    }

    /// Whether the held model (or the next load) runs on a GPU (`onGpu`).
    fn on_gpu(&self) -> bool {
        if self.preferred_backend == "cpu" {
            return false;
        }
        self.loaded.as_ref().is_none_or(|l| !l.loaded_backend.to_ascii_lowercase().starts_with("cpu"))
    }

    /// `switchToCpu`: warn with the failure (never the transcript) and drop the slot.
    fn switch_to_cpu(&mut self, what: &str, err: &TranscribeCppError) {
        (self.warn)(&format!("transcribe.cpp {what} failed on the GPU; reloading on the CPU: {}", err.log_text()));
        self.preferred_backend = "cpu".to_string();
        self.release();
    }

    /// Start a live streaming session. Replaces any previous active stream.
    pub fn stream_start(&mut self, request: &StreamStartRequest) -> Result<(), TranscribeCppError> {
        self.reset_active_stream();
        self.load(&request.spec, &request.model_directory)?;
        let eng_lang = Self::resolve_engine_language(&request.spec, request.language.as_deref());
        let Some(loaded) = self.loaded.as_mut() else {
            return Err(TranscribeCppError::Backend("model not loaded".into()));
        };
        let (vocabulary, prompt) = Self::build_bias(loaded.model.as_ref(), &request.vocabulary);
        let opts = TranscribeStreamOptions { language: eng_lang, vocabulary, prompt };
        let handle = loaded.session.stream(&opts)?;
        self.active_stream = Some(ActiveStream { stream_id: request.stream_id.clone(), handle });
        Ok(())
    }

    /// Feed 16 kHz mono float32 samples into an active stream.
    pub fn stream_feed(&mut self, stream_id: &str, samples: &[f32]) -> Result<StreamFeedText, TranscribeCppError> {
        let is_gpu = self.on_gpu();
        let Some(active) = self.active_stream.as_mut().filter(|s| s.stream_id == stream_id) else {
            return Err(TranscribeCppError::StreamLost);
        };
        let res = active.handle.feed(samples);
        match res {
            Ok(text) => Ok(text),
            Err(err) => {
                self.reset_active_stream();
                if is_gpu && !err.is_backend_neutral() {
                    self.switch_to_cpu("streaming", &err);
                }
                Err(err)
            }
        }
    }

    /// Finalize an active stream and reset the session back to idle.
    pub fn stream_finalize(&mut self, stream_id: &str) -> Result<EngineTranscribeResult, TranscribeCppError> {
        let matches_id = self.active_stream.as_ref().is_some_and(|s| s.stream_id == stream_id);
        if !matches_id {
            return Err(TranscribeCppError::StreamLost);
        }
        let Some(mut active) = self.active_stream.take() else {
            return Err(TranscribeCppError::StreamLost);
        };
        let out = active.handle.finalize();
        active.handle.reset();
        let output = out?;
        Ok(EngineTranscribeResult {
            text: output.text.trim().to_string(),
            language: Self::normalize_base_language(output.language),
            decode_ms: 0,
        })
    }
}
