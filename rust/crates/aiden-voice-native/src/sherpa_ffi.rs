//! sherpa-onnx through its C API: the same `libsherpa-onnx-c-api` (and its `libonnxruntime`) the
//! Electron speech worker loads through `sherpa-onnx-node` 1.13.8 (`sherpa-onnx-<platform>-<arch>`).
//! It runs the ONNX model families (`local-speech-engine.ts` `OfflineRecognizer`) and the Silero
//! voice-activity detector (`createSileroRegionDetector`'s `Vad`).
//!
//! The struct layouts are the 1.13.8 `c-api.h` ones. The C API has no struct-size query, so the
//! library's `SherpaOnnxGetVersionStr()` must be exactly [`SHERPA_VERSION`] before any struct is
//! built; a skewed library reports the engine unavailable instead of corrupting memory. Every
//! config is zero-initialised as the header asks, and only the fields the TS config sets are filled.

#![allow(unsafe_code, reason = "sherpa-onnx is a C library; every call is behind this module's safe types")]

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_json::Value;
use aiden_voice::local_speech::engine::{OfflineRecognizerHandle, RecognizerOutput, SherpaBackend};
use aiden_voice::local_speech::vad::SampleRange;
use libloading::Library;

/// The sherpa-onnx release whose struct layouts this module declares (`package.json` pin).
pub const SHERPA_VERSION: &str = "1.13.8";
const SAMPLE_RATE: i32 = 16_000;
/// `VAD_WINDOW` in `local-speech-engine.ts`.
const VAD_WINDOW: usize = 512;

type Ptr = *const c_char;

#[repr(C)]
#[derive(Clone, Copy)]
struct FeatureConfig {
    sample_rate: i32,
    feature_dim: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Transducer {
    encoder: Ptr,
    decoder: Ptr,
    joiner: Ptr,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct OneModel {
    model: Ptr,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Whisper {
    encoder: Ptr,
    decoder: Ptr,
    language: Ptr,
    task: Ptr,
    tail_paddings: i32,
    enable_token_timestamps: i32,
    enable_segment_timestamps: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SenseVoice {
    model: Ptr,
    language: Ptr,
    use_itn: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Moonshine {
    preprocessor: Ptr,
    encoder: Ptr,
    uncached_decoder: Ptr,
    cached_decoder: Ptr,
    merged_decoder: Ptr,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EncoderDecoder {
    encoder: Ptr,
    decoder: Ptr,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Canary {
    encoder: Ptr,
    decoder: Ptr,
    src_lang: Ptr,
    tgt_lang: Ptr,
    use_pnc: i32,
}

/// `SherpaOnnxOfflineModelConfig` up to `canary` (the last family Aiden uses), followed by the
/// zeroed remainder of the struct (wenet_ctc … cohere_transcribe) inside [`RecognizerConfig::tail`].
#[repr(C)]
#[derive(Clone, Copy)]
struct ModelConfigHead {
    transducer: Transducer,
    paraformer: OneModel,
    nemo_ctc: OneModel,
    whisper: Whisper,
    tdnn: OneModel,
    tokens: Ptr,
    num_threads: i32,
    debug: i32,
    provider: Ptr,
    model_type: Ptr,
    modeling_unit: Ptr,
    bpe_vocab: Ptr,
    telespeech_ctc: Ptr,
    sense_voice: SenseVoice,
    moonshine: Moonshine,
    fire_red_asr: EncoderDecoder,
    dolphin: OneModel,
    zipformer_ctc: OneModel,
    canary: Canary,
}

/// `SherpaOnnxOfflineRecognizerConfig`: the feature config, the model config head, and a zeroed
/// tail larger than everything after it (the rest of the model config, `lm_config`, the decoding
/// method — NULL means `greedy_search` — hotwords, rule FSTs, blank penalty and the homophone
/// replacer). Zero is the C API's documented default for every one of them.
#[repr(C)]
struct RecognizerConfig {
    feat_config: FeatureConfig,
    model: ModelConfigHead,
    tail: [u64; 128],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SileroVad {
    model: Ptr,
    threshold: f32,
    min_silence_duration: f32,
    min_speech_duration: f32,
    window_size: i32,
    max_speech_duration: f32,
}

/// `SherpaOnnxVadModelConfig` (the trailing `ten_vad` has the Silero layout and stays zeroed).
#[repr(C)]
struct VadConfig {
    silero_vad: SileroVad,
    sample_rate: i32,
    num_threads: i32,
    provider: Ptr,
    debug: i32,
    ten_vad: SileroVad,
}

#[repr(C)]
struct SpeechSegment {
    start: i32,
    samples: *mut f32,
    n: i32,
}

type Handle = *const c_void;

/// The library's entry points, resolved once; the `Library` stays loaded while any handle lives.
struct Api {
    _library: Library,
    create_recognizer: unsafe extern "C" fn(*const RecognizerConfig) -> Handle,
    set_config: unsafe extern "C" fn(Handle, *const RecognizerConfig),
    destroy_recognizer: unsafe extern "C" fn(Handle),
    create_stream: unsafe extern "C" fn(Handle) -> Handle,
    destroy_stream: unsafe extern "C" fn(Handle),
    accept_waveform: unsafe extern "C" fn(Handle, i32, *const f32, i32),
    decode: unsafe extern "C" fn(Handle, Handle),
    result_json: unsafe extern "C" fn(Handle) -> *const c_char,
    destroy_result_json: unsafe extern "C" fn(*const c_char),
    create_vad: unsafe extern "C" fn(*const VadConfig, f32) -> Handle,
    destroy_vad: unsafe extern "C" fn(Handle),
    vad_accept: unsafe extern "C" fn(Handle, *const f32, i32),
    vad_empty: unsafe extern "C" fn(Handle) -> i32,
    vad_front: unsafe extern "C" fn(Handle) -> *const SpeechSegment,
    vad_pop: unsafe extern "C" fn(Handle),
    vad_flush: unsafe extern "C" fn(Handle),
    destroy_segment: unsafe extern "C" fn(*const SpeechSegment),
}

macro_rules! symbol {
    ($library:expr, $name:literal) => {{
        // SAFETY: the symbol's type is the prototype the 1.13.8 `c-api.h` declares for it, and the
        // copied fn pointer never outlives the `Library`, which `Api` owns for as long as any copy
        // can be called.
        let symbol = unsafe { $library.get(concat!($name, "\0").as_bytes()) }
            .map_err(|e| format!("{} is missing from the native library: {e}", $name))?;
        *symbol
    }};
}

impl Api {
    fn load(path: &Path) -> Result<Self, String> {
        // SAFETY: loading runs the library's initializers; libsherpa-onnx-c-api is the vendored
        // sherpa-onnx build the Electron app also loads (its rpath finds libonnxruntime beside it).
        let library = unsafe { Library::new(path) }.map_err(|e| e.to_string())?;
        let version: unsafe extern "C" fn() -> *const c_char = symbol!(library, "SherpaOnnxGetVersionStr");
        // SAFETY: returns a static NUL-terminated string.
        let found = owned_text(unsafe { version() }).unwrap_or_default();
        if found != SHERPA_VERSION {
            return Err(format!(
                "sherpa-onnx {found} is not the pinned {SHERPA_VERSION}; its config layout cannot be trusted"
            ));
        }
        Ok(Self {
            create_recognizer: symbol!(library, "SherpaOnnxCreateOfflineRecognizer"),
            set_config: symbol!(library, "SherpaOnnxOfflineRecognizerSetConfig"),
            destroy_recognizer: symbol!(library, "SherpaOnnxDestroyOfflineRecognizer"),
            create_stream: symbol!(library, "SherpaOnnxCreateOfflineStream"),
            destroy_stream: symbol!(library, "SherpaOnnxDestroyOfflineStream"),
            accept_waveform: symbol!(library, "SherpaOnnxAcceptWaveformOffline"),
            decode: symbol!(library, "SherpaOnnxDecodeOfflineStream"),
            result_json: symbol!(library, "SherpaOnnxGetOfflineStreamResultAsJson"),
            destroy_result_json: symbol!(library, "SherpaOnnxDestroyOfflineStreamResultJson"),
            create_vad: symbol!(library, "SherpaOnnxCreateVoiceActivityDetector"),
            destroy_vad: symbol!(library, "SherpaOnnxDestroyVoiceActivityDetector"),
            vad_accept: symbol!(library, "SherpaOnnxVoiceActivityDetectorAcceptWaveform"),
            vad_empty: symbol!(library, "SherpaOnnxVoiceActivityDetectorEmpty"),
            vad_front: symbol!(library, "SherpaOnnxVoiceActivityDetectorFront"),
            vad_pop: symbol!(library, "SherpaOnnxVoiceActivityDetectorPop"),
            vad_flush: symbol!(library, "SherpaOnnxVoiceActivityDetectorFlush"),
            destroy_segment: symbol!(library, "SherpaOnnxDestroySpeechSegment"),
            _library: library,
        })
    }
}

fn owned_text(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the library returns NUL-terminated strings; they are copied out at once.
    Some(unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
}

/// C strings a config points at, kept alive while the config is in use.
#[derive(Default)]
struct Strings(Vec<CString>);

impl Strings {
    fn put(&mut self, value: &str) -> Result<Ptr, String> {
        let owned = CString::new(value).map_err(|_| format!("{value:?} must not contain NUL"))?;
        let ptr = owned.as_ptr();
        self.0.push(owned);
        Ok(ptr)
    }
}

fn text<'v>(object: &'v Value, key: &str) -> Option<&'v str> {
    object.as_object()?.get(key)?.as_str()
}

fn flag(object: &Value, key: &str) -> i32 {
    match object.as_object().and_then(|o| o.get(key)) {
        Some(value) => i32::from(value.as_bool().unwrap_or(false) || value.as_i64().is_some_and(|n| n != 0)),
        None => 0,
    }
}

fn int(object: &Value, key: &str, default: i32) -> i32 {
    object
        .as_object()
        .and_then(|o| o.get(key))
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(default)
}

/// Builds the C config from `build_recognizer_config`'s JSON (`buildRecognizerConfig`'s shape).
fn recognizer_config(config: &Value) -> Result<(Box<RecognizerConfig>, Strings), String> {
    let model = config
        .as_object()
        .and_then(|o| o.get("modelConfig"))
        .ok_or_else(|| "the recognizer config has no modelConfig".to_owned())?;
    let feat = config.as_object().and_then(|o| o.get("featConfig"));
    let mut strings = Strings::default();
    let null: Ptr = std::ptr::null();
    let mut opt = |object: &Value, key: &str| -> Result<Ptr, String> {
        match text(object, key) {
            Some(value) => strings.put(value),
            None => Ok(std::ptr::null()),
        }
    };
    let empty = Value::Null;
    let family = |key: &str| model.as_object().and_then(|o| o.get(key)).unwrap_or(&empty);

    let transducer = family("transducer");
    let whisper = family("whisper");
    let sense_voice = family("senseVoice");
    let moonshine = family("moonshine");
    let canary = family("canary");
    let head = ModelConfigHead {
        transducer: Transducer {
            encoder: opt(transducer, "encoder")?,
            decoder: opt(transducer, "decoder")?,
            joiner: opt(transducer, "joiner")?,
        },
        paraformer: OneModel { model: null },
        nemo_ctc: OneModel { model: null },
        whisper: Whisper {
            encoder: opt(whisper, "encoder")?,
            decoder: opt(whisper, "decoder")?,
            language: opt(whisper, "language")?,
            task: opt(whisper, "task")?,
            // Zero: the C API's "unset" (the model's own tail padding), as the Node binding sends.
            tail_paddings: int(whisper, "tailPaddings", 0),
            enable_token_timestamps: 0,
            enable_segment_timestamps: 0,
        },
        tdnn: OneModel { model: null },
        tokens: opt(model, "tokens")?,
        num_threads: int(model, "numThreads", 1),
        debug: flag(model, "debug"),
        provider: opt(model, "provider")?,
        model_type: opt(model, "modelType")?,
        modeling_unit: null,
        bpe_vocab: null,
        telespeech_ctc: null,
        sense_voice: SenseVoice {
            model: opt(sense_voice, "model")?,
            language: opt(sense_voice, "language")?,
            use_itn: flag(sense_voice, "useInverseTextNormalization"),
        },
        moonshine: Moonshine {
            preprocessor: opt(moonshine, "preprocessor")?,
            encoder: opt(moonshine, "encoder")?,
            uncached_decoder: opt(moonshine, "uncachedDecoder")?,
            cached_decoder: opt(moonshine, "cachedDecoder")?,
            merged_decoder: opt(moonshine, "mergedDecoder")?,
        },
        fire_red_asr: EncoderDecoder { encoder: null, decoder: null },
        dolphin: OneModel { model: null },
        zipformer_ctc: OneModel { model: null },
        canary: Canary {
            encoder: opt(canary, "encoder")?,
            decoder: opt(canary, "decoder")?,
            src_lang: opt(canary, "srcLang")?,
            tgt_lang: opt(canary, "tgtLang")?,
            use_pnc: flag(canary, "usePnc"),
        },
    };
    let feat_config = FeatureConfig {
        sample_rate: feat.map_or(SAMPLE_RATE, |f| int(f, "sampleRate", SAMPLE_RATE)),
        feature_dim: feat.map_or(80, |f| int(f, "featureDim", 80)),
    };
    Ok((Box::new(RecognizerConfig { feat_config, model: head, tail: [0; 128] }), strings))
}

/// The detected text and language in `SherpaOnnxGetOfflineStreamResultAsJson`'s answer.
fn parse_result(json: &str) -> RecognizerOutput {
    let parsed = aiden_json::parse(json).unwrap_or(Value::Null);
    RecognizerOutput {
        text: text(&parsed, "text").unwrap_or_default().to_owned(),
        lang: text(&parsed, "lang").unwrap_or_default().to_owned(),
    }
}

/// The `sherpa-onnx-node` module (`SherpaModule`): the C API library at `path`, loaded on first use.
pub struct NativeSherpa {
    path: Option<PathBuf>,
    api: Option<Arc<Api>>,
    error: Option<String>,
}

impl NativeSherpa {
    /// The module for the library at `path` (`None` where no build ships for this host).
    #[must_use]
    pub fn new(path: Option<PathBuf>) -> Self {
        Self { path, api: None, error: None }
    }

    /// `loadSherpa`: the loaded API, or why it failed (cached, as TS caches `sherpaError`).
    fn api(&mut self) -> Result<Arc<Api>, String> {
        if let Some(api) = &self.api {
            return Ok(Arc::clone(api));
        }
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        let loaded = match &self.path {
            Some(path) => Api::load(path),
            None => Err("no sherpa-onnx build ships for this platform".to_owned()),
        };
        match loaded {
            Ok(api) => {
                let api = Arc::new(api);
                self.api = Some(Arc::clone(&api));
                Ok(api)
            }
            Err(error) => {
                self.error = Some(error.clone());
                Err(error)
            }
        }
    }

    /// Whether the library loads (`speechEngine.status()`); `Err` carries the reason.
    pub fn status(&mut self) -> Result<(), String> {
        self.api().map(|_| ())
    }

    /// `createSileroRegionDetector`'s detector body: Silero speech regions of 16 kHz `samples`.
    pub fn speech_regions(&mut self, vad_model_path: &str, samples: &[f32]) -> Result<Vec<SampleRange>, String> {
        let api = self.api()?;
        let mut strings = Strings::default();
        let silero = SileroVad {
            model: strings.put(vad_model_path)?,
            threshold: 0.3,
            min_silence_duration: 0.45,
            min_speech_duration: 0.06,
            window_size: VAD_WINDOW as i32,
            max_speech_duration: 28.0,
        };
        let config = VadConfig {
            silero_vad: silero,
            sample_rate: SAMPLE_RATE,
            num_threads: 1,
            provider: strings.put("cpu")?,
            debug: 0,
            ten_vad: SileroVad {
                model: std::ptr::null(),
                threshold: 0.0,
                min_silence_duration: 0.0,
                min_speech_duration: 0.0,
                window_size: 0,
                max_speech_duration: 0.0,
            },
        };
        // SAFETY: `config` and the strings it points at live for the call; 60 s of buffer as TS.
        let vad = unsafe { (api.create_vad)(&raw const config, 60.0) };
        if vad.is_null() {
            return Err(format!("Silero VAD could not load {vad_model_path}"));
        }
        let mut regions = Vec::new();
        let drain = |regions: &mut Vec<SampleRange>| {
            // SAFETY: `vad` is a live detector; each front segment is destroyed after it is read.
            unsafe {
                while (api.vad_empty)(vad) == 0 {
                    let segment = (api.vad_front)(vad);
                    if !segment.is_null() {
                        let start = usize::try_from((*segment).start).unwrap_or(0);
                        let len = usize::try_from((*segment).n).unwrap_or(0);
                        regions.push(SampleRange { start, end: start + len });
                        (api.destroy_segment)(segment);
                    }
                    (api.vad_pop)(vad);
                }
            }
        };
        for window in samples.chunks(VAD_WINDOW) {
            let n = i32::try_from(window.len()).unwrap_or(0);
            // SAFETY: `window` is a live slice of `n` floats.
            unsafe { (api.vad_accept)(vad, window.as_ptr(), n) };
            drain(&mut regions);
        }
        // SAFETY: `vad` is live; flushing emits the trailing segment.
        unsafe { (api.vad_flush)(vad) };
        drain(&mut regions);
        // SAFETY: destroyed once, after its last use.
        unsafe { (api.destroy_vad)(vad) };
        Ok(regions)
    }
}

struct NativeRecognizer {
    api: Arc<Api>,
    handle: Handle,
}

// SAFETY: the recognizer is used from one thread at a time (the engine owns it behind `&mut`);
// sherpa-onnx recognizers are not tied to the creating thread.
unsafe impl Send for NativeRecognizer {}

impl Drop for NativeRecognizer {
    fn drop(&mut self) {
        // SAFETY: destroyed once; no stream outlives `decode`.
        unsafe { (self.api.destroy_recognizer)(self.handle) };
    }
}

impl OfflineRecognizerHandle for NativeRecognizer {
    fn set_config(&mut self, config: &Value) -> Result<(), String> {
        let (config, _strings) = recognizer_config(config)?;
        // SAFETY: the config and its strings live for the call; sherpa copies what it keeps.
        unsafe { (self.api.set_config)(self.handle, &raw const *config) };
        Ok(())
    }

    fn decode(&mut self, samples: &[f32]) -> Result<RecognizerOutput, String> {
        let n = i32::try_from(samples.len()).map_err(|_| "the audio window is too long".to_owned())?;
        // SAFETY: `handle` is a live recognizer; the stream is destroyed before returning, and the
        // result JSON is copied out and freed with its own destructor.
        unsafe {
            let stream = (self.api.create_stream)(self.handle);
            if stream.is_null() {
                return Err("sherpa-onnx could not create a stream".to_owned());
            }
            (self.api.accept_waveform)(stream, SAMPLE_RATE, samples.as_ptr(), n);
            (self.api.decode)(self.handle, stream);
            let json = (self.api.result_json)(stream);
            let out = owned_text(json)
                .map(|j| parse_result(&j))
                .unwrap_or(RecognizerOutput { text: String::new(), lang: String::new() });
            if !json.is_null() {
                (self.api.destroy_result_json)(json);
            }
            (self.api.destroy_stream)(stream);
            Ok(out)
        }
    }
}

impl SherpaBackend for NativeSherpa {
    fn create_recognizer(&mut self, config: &Value) -> Result<Box<dyn OfflineRecognizerHandle>, String> {
        let api = self.api()?;
        let (config, _strings) = recognizer_config(config)?;
        // SAFETY: the config and its strings live for the call; sherpa copies the paths it keeps.
        let handle = unsafe { (api.create_recognizer)(&raw const *config) };
        if handle.is_null() {
            return Err("sherpa-onnx could not build a recognizer from the model files".to_owned());
        }
        Ok(Box::new(NativeRecognizer { api, handle }))
    }

    fn detect_vad_regions(&mut self, vad_model_path: &str, samples: &[f32]) -> Result<Vec<SampleRange>, String> {
        self.speech_regions(vad_model_path, samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_result_json_gives_the_text_and_the_language_tag() {
        let out = parse_result(r#"{"lang":"<|en|>","emotion":"","event":"","text":"Hello there.","timestamps":[]}"#);
        assert_eq!(out.text, "Hello there.");
        assert_eq!(out.lang, "<|en|>");
    }

    #[test]
    fn a_library_that_is_missing_reports_why_and_caches_it() {
        let mut sherpa = NativeSherpa::new(Some(PathBuf::from("/nonexistent/libsherpa-onnx-c-api.dylib")));
        let first = sherpa.status().unwrap_err();
        assert_eq!(sherpa.status().unwrap_err(), first);
        assert!(NativeSherpa::new(None).status().unwrap_err().contains("no sherpa-onnx build"));
    }
}
