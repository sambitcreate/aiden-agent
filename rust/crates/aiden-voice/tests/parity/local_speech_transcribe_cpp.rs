//! Parity tests for `main/services/local-speech-transcribe-cpp.test.ts`.
//! port-of: main/services/local-speech-transcribe-cpp.test.ts

use std::sync::{Arc, Mutex};

use aiden_voice::local_speech::catalog::{SpeechModelSpec, speech_model};
use aiden_voice::local_speech::engine::{EngineTranscribeRequest, ModelMissingError, SpeechTask};
use aiden_voice::local_speech::transcribe_cpp::{
    StreamFeedText, StreamStartRequest, TranscribeCppEngine, TranscribeCppError, TranscribeCppModule,
    TranscribeModelHandle, TranscribeRunOptions, TranscribeRunOutput, TranscribeSessionHandle, TranscribeStreamHandle,
    TranscribeStreamOptions, transcribe_cpp_package, unpacked_transcribe_library,
};
use aiden_voice::local_speech::vad::SampleRange;

#[derive(Default)]
struct StreamRecord {
    options: TranscribeStreamOptions,
    fed: Vec<usize>,
    finalized: bool,
    reset: bool,
}

#[derive(Default)]
struct FakeCppState {
    loads: Vec<(String, String)>,
    runs: Vec<usize>,
    run_options: Vec<TranscribeRunOptions>,
    streams: Vec<StreamRecord>,
    disposed: Vec<String>,
    initialized: usize,
    fixed_text: Option<String>,
    language: Option<String>,
    features: Vec<String>,
    auto_backend: Option<String>,
    fail_load_auto: Option<TranscribeCppError>,
    fail_run_after_warmup: Option<(bool /*only_auto*/, TranscribeCppError)>,
    fail_feed_auto: Option<TranscribeCppError>,
}

struct FakeStream {
    idx: usize,
    backend: String,
    words: Vec<String>,
    state: Arc<Mutex<FakeCppState>>,
}

impl TranscribeStreamHandle for FakeStream {
    fn feed(&mut self, samples: &[f32]) -> Result<StreamFeedText, TranscribeCppError> {
        let mut st = self.state.lock().unwrap();
        if self.backend == "auto"
            && let Some(err) = &st.fail_feed_auto
        {
            return Err(err.clone());
        }
        st.streams[self.idx].fed.push(samples.len());
        let n = st.streams[self.idx].fed.len();
        self.words.push(format!("w{n}"));
        let committed = if self.words.len() > 1 { self.words[..self.words.len() - 1].join(" ") } else { String::new() };
        let tentative = self.words.last().cloned().unwrap_or_default();
        Ok(StreamFeedText { committed, tentative })
    }

    fn finalize(&mut self) -> Result<TranscribeRunOutput, TranscribeCppError> {
        let mut st = self.state.lock().unwrap();
        st.streams[self.idx].finalized = true;
        Ok(TranscribeRunOutput { text: self.words.join(" "), language: st.language.clone() })
    }

    fn reset(&mut self) {
        self.state.lock().unwrap().streams[self.idx].reset = true;
    }
}

struct FakeSession {
    file: String,
    backend: String,
    state: Arc<Mutex<FakeCppState>>,
}

impl TranscribeSessionHandle for FakeSession {
    fn run(
        &mut self,
        samples: &[f32],
        options: &TranscribeRunOptions,
    ) -> Result<TranscribeRunOutput, TranscribeCppError> {
        let mut st = self.state.lock().unwrap();
        st.runs.push(samples.len());
        st.run_options.push(options.clone());
        let run_num = st.runs.len();
        if run_num > 1
            && let Some((only_auto, err)) = &st.fail_run_after_warmup
            && (!*only_auto || self.backend == "auto")
        {
            return Err(err.clone());
        }
        let text = st.fixed_text.clone().unwrap_or_else(|| format!("part{run_num}"));
        Ok(TranscribeRunOutput { text, language: st.language.clone() })
    }

    fn stream(
        &mut self,
        options: &TranscribeStreamOptions,
    ) -> Result<Box<dyn TranscribeStreamHandle>, TranscribeCppError> {
        let mut st = self.state.lock().unwrap();
        let idx = st.streams.len();
        st.streams.push(StreamRecord { options: options.clone(), ..Default::default() });
        Ok(Box::new(FakeStream {
            idx,
            backend: self.backend.clone(),
            words: Vec::new(),
            state: Arc::clone(&self.state),
        }))
    }

    fn dispose(&mut self) {
        self.state.lock().unwrap().disposed.push(format!("session:{}", self.file));
    }
}

struct FakeModel {
    file: String,
    requested_backend: String,
    reported_backend: String,
    state: Arc<Mutex<FakeCppState>>,
}

impl TranscribeModelHandle for FakeModel {
    fn backend(&self) -> &str {
        &self.reported_backend
    }
    fn supports(&self, feature: &str) -> bool {
        self.state.lock().unwrap().features.iter().any(|f| f == feature)
    }
    fn create_session(&mut self) -> Box<dyn TranscribeSessionHandle> {
        Box::new(FakeSession {
            file: self.file.clone(),
            backend: self.requested_backend.clone(),
            state: Arc::clone(&self.state),
        })
    }
    fn dispose(&mut self) {
        self.state.lock().unwrap().disposed.push(format!("model:{}", self.file));
    }
}

struct FakeModule {
    state: Arc<Mutex<FakeCppState>>,
}

impl TranscribeCppModule for FakeModule {
    fn initialize(&mut self) -> Result<(), String> {
        self.state.lock().unwrap().initialized += 1;
        Ok(())
    }

    fn load_model(
        &mut self,
        file_path: &str,
        backend: &str,
    ) -> Result<Box<dyn TranscribeModelHandle>, TranscribeCppError> {
        let mut st = self.state.lock().unwrap();
        st.loads.push((file_path.to_string(), backend.to_string()));
        if backend == "auto"
            && let Some(err) = &st.fail_load_auto
        {
            return Err(err.clone());
        }
        let reported = if backend == "cpu" {
            "cpu".to_string()
        } else {
            st.auto_backend.clone().unwrap_or_else(|| "metal".to_string())
        };
        Ok(Box::new(FakeModel {
            file: file_path.to_string(),
            requested_backend: backend.to_string(),
            reported_backend: reported,
            state: Arc::clone(&self.state),
        }))
    }
}

fn metal_spec() -> SpeechModelSpec {
    *speech_model("parakeet-v3-metal").unwrap()
}

fn other_gguf_spec() -> SpeechModelSpec {
    let mut s = metal_spec();
    s.id = "other-gguf";
    s.files = &[("model", "other.gguf")];
    s
}

fn req(spec: SpeechModelSpec) -> EngineTranscribeRequest {
    EngineTranscribeRequest {
        spec,
        model_directory: "/models/metal".to_string(),
        samples: vec![0.0; 16_000 * 3],
        language: None,
        task: SpeechTask::Transcribe,
        trim_silence: false,
        vad_model_path: "/res/silero_vad.onnx".to_string(),
        vocabulary: Vec::new(),
    }
}

fn engine_with(state: FakeCppState) -> (TranscribeCppEngine, Arc<Mutex<FakeCppState>>, Arc<Mutex<Vec<String>>>) {
    let st = Arc::new(Mutex::new(state));
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let st_loader = Arc::clone(&st);
    let w_cb = Arc::clone(&warnings);
    let engine = TranscribeCppEngine::new(
        move || Ok(Box::new(FakeModule { state: Arc::clone(&st_loader) })),
        |_, _| None,
        |_| true,
        move |msg| w_cb.lock().unwrap().push(msg.to_string()),
    );
    (engine, st, warnings)
}

/// ts: loading pays the GPU warm-up once and later dictations reuse the session
#[test]
fn loading_pays_gpu_warmup_once_and_later_dictations_reuse_session() {
    let (mut engine, st, _) = engine_with(FakeCppState { language: Some("en".to_string()), ..Default::default() });
    let metal = metal_spec();
    engine.load(&metal, "/models/metal").unwrap();
    assert_eq!(
        st.lock().unwrap().loads,
        vec![("/models/metal/parakeet-tdt-0.6b-v3-Q8_0.gguf".to_string(), "auto".to_string())]
    );
    assert_eq!(st.lock().unwrap().runs, vec![16_000]);
    assert_eq!(engine.loaded_model_id(), Some(metal.id));

    let first = engine.transcribe(&req(metal)).unwrap();
    let mut r2 = req(metal);
    r2.samples = vec![0.0; 16_000 * 2];
    let second = engine.transcribe(&r2).unwrap();
    assert_eq!(st.lock().unwrap().loads.len(), 1);
    assert_eq!(st.lock().unwrap().initialized, 1);
    assert_eq!(st.lock().unwrap().runs, vec![16_000, 48_000, 32_000]);
    assert_eq!(first.text, "part2");
    assert_eq!(second.text, "part3");
    assert_eq!(first.language.as_deref(), Some("en"));
}

/// ts: trimming silence drops the quiet lead-in and tail before decoding
#[test]
fn trimming_silence_drops_quiet_lead_in_and_tail() {
    let st = Arc::new(Mutex::new(FakeCppState { fixed_text: Some("hello world".to_string()), ..Default::default() }));
    let st_l = Arc::clone(&st);
    let mut engine = TranscribeCppEngine::new(
        move || Ok(Box::new(FakeModule { state: Arc::clone(&st_l) })),
        |_, _| Some(vec![SampleRange { start: 32_000, end: 56_000 }, SampleRange { start: 96_000, end: 120_000 }]),
        |_| true,
        |_| {},
    );
    let mut r = req(metal_spec());
    r.samples = vec![0.0; 16_000 * 10];
    r.trim_silence = true;
    let res = engine.transcribe(&r).unwrap();
    assert_eq!(res.text, "hello world");
    let runs = st.lock().unwrap().runs.clone();
    assert_eq!(runs.len(), 2);
    assert!(runs[1] >= 120_000 - 32_000 && runs[1] < 16_000 * 7, "decoded {}", runs[1]);
}

/// ts: a missing GGUF file is model-missing and nothing is loaded
#[test]
fn a_missing_gguf_file_is_model_missing_and_nothing_is_loaded() {
    let st = Arc::new(Mutex::new(FakeCppState::default()));
    let st_l = Arc::clone(&st);
    let mut engine = TranscribeCppEngine::new(
        move || Ok(Box::new(FakeModule { state: Arc::clone(&st_l) })),
        |_, _| None,
        |_| false,
        |_| {},
    );
    let err = engine.transcribe(&req(metal_spec())).unwrap_err();
    assert_eq!(err, TranscribeCppError::ModelMissing(ModelMissingError));
    assert_eq!(st.lock().unwrap().loads.len(), 0);
}

/// ts: empty audio returns no text without loading the model
#[test]
fn empty_audio_returns_no_text_without_loading_the_model() {
    let (mut engine2, st2, _) = engine_with(FakeCppState::default());
    let mut empty = req(metal_spec());
    empty.samples = Vec::new();
    let res = engine2.transcribe(&empty).unwrap();
    assert_eq!(res.text, "");
    assert_eq!(res.language, None);
    assert_eq!(st2.lock().unwrap().loads.len(), 0);
}

/// ts: a native library that will not load makes the engine unavailable, with the reason
#[test]
fn native_library_load_failure_reports_engine_unavailable() {
    let mut engine = TranscribeCppEngine::new(
        || Err("dlopen(libtranscribe.dylib): image not found".to_string()),
        |_, _| None,
        |_| true,
        |_| {},
    );
    let err = engine.load(&metal_spec(), "/models/metal").unwrap_err();
    assert!(matches!(err, TranscribeCppError::EngineUnavailable(_)));
    assert!(err.to_string().contains("image not found"));
    let status = engine.status();
    assert!(!status.ready);
    assert!(status.error.unwrap_or_default().contains("transcribe.cpp voice engine failed to load"));
}

/// ts: switching GGUF models or releasing frees the GPU session and model
#[test]
fn switching_gguf_models_or_releasing_frees_gpu_session_and_model() {
    let (mut engine, st, _) = engine_with(FakeCppState::default());
    engine.load(&metal_spec(), "/models/metal").unwrap();
    engine.load(&other_gguf_spec(), "/models/other").unwrap();
    assert_eq!(
        st.lock().unwrap().disposed,
        vec![
            "session:/models/metal/parakeet-tdt-0.6b-v3-Q8_0.gguf",
            "model:/models/metal/parakeet-tdt-0.6b-v3-Q8_0.gguf",
        ]
    );
    engine.release();
    assert_eq!(engine.loaded_model_id(), None);
    assert_eq!(st.lock().unwrap().disposed.len(), 4);
}

/// ts: a packaged app loads the native library from app.asar.unpacked on Apple silicon and Linux
#[test]
fn packaged_app_resolves_unpacked_native_library_on_apple_silicon_and_linux() {
    let packaged = "/Applications/Aiden Agent.app/Contents/Resources/app.asar/node_modules/@transcribe-cpp/darwin-arm64-metal/package.json";
    assert_eq!(
        unpacked_transcribe_library(|_| Ok(packaged.to_string()), "darwin", "arm64", "/").as_deref(),
        Some(
            "/Applications/Aiden Agent.app/Contents/Resources/app.asar.unpacked/node_modules/@transcribe-cpp/darwin-arm64-metal/libtranscribe.dylib"
        )
    );
    for arch in ["x64", "arm64"] {
        let linux = format!(
            "/opt/Aiden Agent/resources/app.asar/node_modules/@transcribe-cpp/linux-{arch}-cpu-vulkan/package.json"
        );
        assert_eq!(
            unpacked_transcribe_library(|_| Ok(linux.clone()), "linux", arch, "/").as_deref(),
            Some(format!("/opt/Aiden Agent/resources/app.asar.unpacked/node_modules/@transcribe-cpp/linux-{arch}-cpu-vulkan/libtranscribe.so").as_str())
        );
        assert_eq!(
            transcribe_cpp_package("linux", arch).map(|p| p.name),
            Some(if arch == "x64" {
                "@transcribe-cpp/linux-x64-cpu-vulkan"
            } else {
                "@transcribe-cpp/linux-arm64-cpu-vulkan"
            })
        );
    }
    assert_eq!(
        unpacked_transcribe_library(
            |_| Ok("/src/aiden/node_modules/@transcribe-cpp/darwin-arm64-metal/package.json".to_string()),
            "darwin",
            "arm64",
            "/"
        ),
        None
    );
    assert_eq!(unpacked_transcribe_library(|_| Ok(packaged.to_string()), "darwin", "x64", "/"), None);
    assert_eq!(unpacked_transcribe_library(|_| Ok(packaged.to_string()), "linux", "ia32", "/"), None);
    assert_eq!(unpacked_transcribe_library(|_| Err("Cannot find module".to_string()), "darwin", "arm64", "/"), None);
}

/// ts: a model that fails to load on the GPU reloads on the CPU, and the engine stays there
#[test]
fn a_model_that_fails_to_load_on_the_gpu_reloads_on_the_cpu_and_the_engine_stays_there() {
    let (mut engine, st, warnings) = engine_with(FakeCppState {
        fail_load_auto: Some(TranscribeCppError::Backend("BackendError: Metal device lost".to_string())),
        ..Default::default()
    });
    engine.load(&metal_spec(), "/models/metal").unwrap();
    let backends: Vec<String> = st.lock().unwrap().loads.iter().map(|l| l.1.clone()).collect();
    assert_eq!(backends, vec!["auto", "cpu"]);
    assert_eq!(engine.backend(), "cpu");
    assert!(
        warnings
            .lock()
            .unwrap()
            .join("\n")
            .contains("loading the model failed on the GPU; reloading on the CPU: BackendError: Metal device lost")
    );
    engine.load(&other_gguf_spec(), "/models/other").unwrap();
    let backends2: Vec<String> = st.lock().unwrap().loads.iter().map(|l| l.1.clone()).collect();
    assert_eq!(backends2, vec!["auto", "cpu", "cpu"]);
}

/// ts: a decode that fails on the GPU is retried once on the CPU, without the transcript in the log
#[test]
fn a_decode_that_fails_on_the_gpu_is_retried_once_on_the_cpu_without_the_transcript_in_the_log() {
    let (mut eng_dec, st_dec, warn_dec) = engine_with(FakeCppState {
        fixed_text: Some("secret words".to_string()),
        fail_run_after_warmup: Some((
            true,
            TranscribeCppError::Backend("ggml_metal: command buffer failed".to_string()),
        )),
        ..Default::default()
    });
    eng_dec.load(&metal_spec(), "/models/metal").unwrap();
    let res = eng_dec.transcribe(&req(metal_spec())).unwrap();
    assert_eq!(res.text, "secret words");
    let backends: Vec<String> = st_dec.lock().unwrap().loads.iter().map(|l| l.1.clone()).collect();
    assert_eq!(backends, vec!["auto", "cpu"]);
    assert_eq!(eng_dec.backend(), "cpu");
    assert!(st_dec.lock().unwrap().disposed.iter().any(|d| d.starts_with("model:")));
    assert_eq!(warn_dec.lock().unwrap().len(), 1);
    assert!(!warn_dec.lock().unwrap()[0].contains("secret"));
}

/// ts: a CPU decode that fails is not retried, and neither is a cancelled one
#[test]
fn a_cpu_decode_that_fails_is_not_retried_and_neither_is_a_cancelled_one() {
    let (mut on_cpu, st_cpu, _) = engine_with(FakeCppState {
        auto_backend: Some("cpu".to_string()),
        fail_run_after_warmup: Some((false, TranscribeCppError::Backend("out of memory".to_string()))),
        ..Default::default()
    });
    assert!(on_cpu.transcribe(&req(metal_spec())).is_err());
    assert_eq!(st_cpu.lock().unwrap().loads.len(), 1);

    let (mut aborted_eng, st_ab, _) = engine_with(FakeCppState {
        fail_run_after_warmup: Some((false, TranscribeCppError::Aborted("aborted".to_string()))),
        ..Default::default()
    });
    assert!(aborted_eng.transcribe(&req(metal_spec())).is_err());
    assert_eq!(st_ab.lock().unwrap().loads.len(), 1);
    assert_eq!(aborted_eng.backend(), "auto");
}

fn unified() -> SpeechModelSpec {
    *speech_model("parakeet-unified-en-0.6b").unwrap()
}

fn nemotron() -> SpeechModelSpec {
    *speech_model("nemotron-3.5-asr-streaming-0.6b").unwrap()
}

/// ts: a streaming model streams: each feed returns committed and tentative words, and finalize the whole text
#[test]
fn a_streaming_model_streams_each_feed_returns_committed_and_tentative_words_and_finalize_the_whole_text() {
    let unified = unified();
    let (mut engine, st, _) = engine_with(FakeCppState::default());
    engine
        .stream_start(&StreamStartRequest {
            stream_id: "s1".to_string(),
            spec: unified,
            model_directory: "/models/unified".to_string(),
            language: Some("en".to_string()),
            vocabulary: Vec::new(),
        })
        .unwrap();
    assert_eq!(
        engine.stream_feed("s1", &vec![0.0; 1_600]).unwrap(),
        StreamFeedText { committed: String::new(), tentative: "w1".to_string() }
    );
    assert_eq!(
        engine.stream_feed("s1", &vec![0.0; 3_200]).unwrap(),
        StreamFeedText { committed: "w1".to_string(), tentative: "w2".to_string() }
    );
    let fin = engine.stream_finalize("s1").unwrap();
    assert_eq!(fin.text, "w1 w2");
    assert_eq!(st.lock().unwrap().streams[0].fed, vec![1_600, 3_200]);
    assert_eq!(st.lock().unwrap().streams[0].options, TranscribeStreamOptions::default());
    assert!(st.lock().unwrap().streams[0].reset);
    assert_eq!(engine.stream_feed("s1", &[0.0]).unwrap_err(), TranscribeCppError::StreamLost);
}

/// ts: Nemotron is told the locale for the chosen language, and nothing when it should detect
#[test]
fn nemotron_is_told_the_locale_for_the_chosen_language_and_nothing_when_it_should_detect() {
    let nemotron = nemotron();
    let (mut nem_eng, nem_st, _) =
        engine_with(FakeCppState { language: Some("de-DE".to_string()), ..Default::default() });
    nem_eng
        .stream_start(&StreamStartRequest {
            stream_id: "s1".to_string(),
            spec: nemotron,
            model_directory: "/models/nemotron".to_string(),
            language: Some("pt".to_string()),
            vocabulary: Vec::new(),
        })
        .unwrap();
    assert_eq!(nem_st.lock().unwrap().streams[0].options.language.as_deref(), Some("pt-BR"));
    nem_eng
        .stream_start(&StreamStartRequest {
            stream_id: "s2".to_string(),
            spec: nemotron,
            model_directory: "/models/nemotron".to_string(),
            language: None,
            vocabulary: Vec::new(),
        })
        .unwrap();
    assert_eq!(nem_st.lock().unwrap().streams[1].options.language, None);
    assert!(nem_st.lock().unwrap().streams[0].reset);
    let mut nr = req(nemotron);
    nr.model_directory = "/models/nemotron".to_string();
    nr.language = Some("no".to_string());
    let nres = nem_eng.transcribe(&nr).unwrap();
    assert_eq!(nem_st.lock().unwrap().run_options.last().unwrap().language.as_deref(), Some("nb-NO"));
    assert_eq!(nres.language.as_deref(), Some("de"));
}

/// ts: bias words go to models with vocabulary support, else as a context prompt, else nowhere
#[test]
fn bias_words_go_to_models_with_vocabulary_support_else_as_a_context_prompt_else_nowhere() {
    let unified = unified();
    let words = vec!["Aiden".to_string(), "transcribe.cpp".to_string()];
    let (mut vocab_eng, vocab_st, _) = engine_with(FakeCppState {
        features: vec!["vocabulary".to_string(), "context_prompt".to_string()],
        ..Default::default()
    });
    let mut vr = req(metal_spec());
    vr.vocabulary = words.clone();
    vocab_eng.transcribe(&vr).unwrap();
    assert_eq!(vocab_st.lock().unwrap().run_options.last().unwrap().vocabulary, Some(words.clone()));

    let (mut prompt_eng, prompt_st, _) =
        engine_with(FakeCppState { features: vec!["context_prompt".to_string()], ..Default::default() });
    prompt_eng
        .stream_start(&StreamStartRequest {
            stream_id: "s".to_string(),
            spec: unified,
            model_directory: "/m".to_string(),
            language: None,
            vocabulary: words.clone(),
        })
        .unwrap();
    assert_eq!(prompt_st.lock().unwrap().streams[0].options.prompt.as_deref(), Some("Aiden, transcribe.cpp"));

    let (mut neither_eng, neither_st, _) = engine_with(FakeCppState::default());
    let mut nr2 = req(metal_spec());
    nr2.vocabulary = words;
    neither_eng.transcribe(&nr2).unwrap();
    let last_opts = neither_st.lock().unwrap().run_options.last().unwrap().clone();
    assert_eq!(last_opts.vocabulary, None);
    assert_eq!(last_opts.prompt, None);
}

/// ts: a stream that fails on the GPU ends, and the engine moves to the CPU for the batch decode that follows
#[test]
fn a_stream_that_fails_on_the_gpu_ends_and_the_engine_moves_to_the_cpu_for_the_batch_decode_that_follows() {
    let unified = unified();
    let (mut fail_stream_eng, fail_st, fail_w) = engine_with(FakeCppState {
        fail_feed_auto: Some(TranscribeCppError::Backend("vk::DeviceLostError".to_string())),
        ..Default::default()
    });
    fail_stream_eng
        .stream_start(&StreamStartRequest {
            stream_id: "s1".to_string(),
            spec: unified,
            model_directory: "/models/unified".to_string(),
            language: None,
            vocabulary: Vec::new(),
        })
        .unwrap();
    assert!(fail_stream_eng.stream_feed("s1", &vec![0.0; 1_600]).is_err());
    assert_eq!(fail_stream_eng.stream_finalize("s1").unwrap_err(), TranscribeCppError::StreamLost);
    assert_eq!(fail_stream_eng.backend(), "cpu");
    let mut br = req(unified);
    br.model_directory = "/models/unified".to_string();
    assert!(!fail_stream_eng.transcribe(&br).unwrap().text.is_empty());
    let lb: Vec<String> = fail_st.lock().unwrap().loads.iter().map(|l| l.1.clone()).collect();
    assert_eq!(lb, vec!["auto", "cpu"]);
    assert_eq!(fail_w.lock().unwrap().len(), 1);
}

/// ts: a whole-clip decode ends a stream in progress, since the model runs one decode at a time
#[test]
fn a_whole_clip_decode_ends_a_stream_in_progress_since_the_model_runs_one_decode_at_a_time() {
    let unified = unified();
    let mut br = req(unified);
    br.model_directory = "/models/unified".to_string();
    let (mut clip_eng, clip_st, _) = engine_with(FakeCppState::default());
    clip_eng
        .stream_start(&StreamStartRequest {
            stream_id: "s1".to_string(),
            spec: unified,
            model_directory: "/models/unified".to_string(),
            language: None,
            vocabulary: Vec::new(),
        })
        .unwrap();
    clip_eng.transcribe(&br).unwrap();
    assert!(clip_st.lock().unwrap().streams[0].reset);
    assert_eq!(clip_eng.stream_feed("s1", &vec![0.0; 1_600]).unwrap_err(), TranscribeCppError::StreamLost);
}
