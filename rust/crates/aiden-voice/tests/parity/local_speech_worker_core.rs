//! Parity tests for `main/services/local-speech-worker-core.test.ts`.
//! port-of: main/services/local-speech-worker-core.test.ts

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_json::json;
use aiden_voice::local_speech::catalog::{SpeechModelFamily, SpeechModelSpec, speech_model};
use aiden_voice::local_speech::engine::{EngineTranscribeRequest, EngineTranscribeResult, SpeechTask};
use aiden_voice::local_speech::opus::{OggOpusError, decode_ogg_opus_to_pcm16k};
use aiden_voice::local_speech::protocol::MAX_PCM_SAMPLES;
use aiden_voice::local_speech::transcribe_cpp::{StreamFeedText, StreamStartRequest};
use aiden_voice::local_speech::worker_core::{
    LocalSpeechMessageHandler, LocalSpeechWorkerEngine, RoutedSpeechEngine, WorkerAudioPayload, WorkerEngineError,
    WorkerEngineStatus, WorkerReply, WorkerRequest, reply_to_worker_frame,
};

#[derive(Default)]
struct FakeWorkerState {
    requests: Vec<EngineTranscribeRequest>,
    loads: Vec<(String, String, Option<String>)>,
    releases: usize,
    started_streams: Vec<String>,
    fed_streams: Vec<Vec<f32>>,
    status_ready: bool,
    status_error: Option<String>,
    load_error: Option<WorkerEngineError>,
    transcribe_error: Option<WorkerEngineError>,
    transcribe_text: Option<String>,
    stream_feed_error: Option<WorkerEngineError>,
}

struct FakeWorkerEngine {
    state: Arc<Mutex<FakeWorkerState>>,
}

impl FakeWorkerEngine {
    fn new() -> (Box<dyn LocalSpeechWorkerEngine>, Arc<Mutex<FakeWorkerState>>) {
        let st = Arc::new(Mutex::new(FakeWorkerState { status_ready: true, ..Default::default() }));
        (Box::new(Self { state: Arc::clone(&st) }), st)
    }
}

impl LocalSpeechWorkerEngine for FakeWorkerEngine {
    fn status(&mut self, _family: Option<SpeechModelFamily>) -> WorkerEngineStatus {
        let st = self.state.lock().unwrap();
        WorkerEngineStatus { ready: st.status_ready, error: st.status_error.clone() }
    }

    fn load(
        &mut self,
        spec: &SpeechModelSpec,
        model_directory: &str,
        language: Option<&str>,
    ) -> Result<u64, WorkerEngineError> {
        let mut st = self.state.lock().unwrap();
        if let Some(err) = &st.load_error {
            return Err(err.clone());
        }
        st.loads.push((spec.id.to_string(), model_directory.to_string(), language.map(str::to_string)));
        Ok(42)
    }

    fn transcribe(&mut self, request: &EngineTranscribeRequest) -> Result<EngineTranscribeResult, WorkerEngineError> {
        let mut st = self.state.lock().unwrap();
        if let Some(err) = &st.transcribe_error {
            return Err(err.clone());
        }
        st.requests.push(request.clone());
        Ok(EngineTranscribeResult {
            text: st.transcribe_text.clone().unwrap_or_else(|| "hallo welt".to_string()),
            language: Some("de".to_string()),
            decode_ms: 7,
        })
    }

    fn release(&mut self) {
        self.state.lock().unwrap().releases += 1;
    }

    fn stream_start(&mut self, request: &StreamStartRequest) -> Result<(), WorkerEngineError> {
        let mut st = self.state.lock().unwrap();
        st.started_streams.push(format!(
            "{}:{}:{}",
            request.stream_id,
            request.spec.id,
            request.language.as_deref().unwrap_or("null")
        ));
        Ok(())
    }

    fn stream_feed(&mut self, _stream_id: &str, samples: &[f32]) -> Result<StreamFeedText, WorkerEngineError> {
        let mut st = self.state.lock().unwrap();
        if let Some(err) = &st.stream_feed_error {
            return Err(err.clone());
        }
        st.fed_streams.push(samples.to_vec());
        Ok(StreamFeedText { committed: "hello".to_string(), tentative: "there".to_string() })
    }

    fn stream_finalize(&mut self, _stream_id: &str) -> Result<EngineTranscribeResult, WorkerEngineError> {
        Ok(EngineTranscribeResult { text: "hello there".to_string(), language: None, decode_ms: 4 })
    }
}

fn transcribe_req(spec: SpeechModelSpec) -> WorkerRequest {
    transcribe_audio(spec, WorkerAudioPayload::Pcm16(vec![0, 16_384, -32_768, 32_767]))
}

fn transcribe_audio(spec: SpeechModelSpec, audio: WorkerAudioPayload) -> WorkerRequest {
    WorkerRequest::Transcribe {
        request_id: "t1".to_string(),
        model_directory: "/models/x".to_string(),
        spec,
        audio,
        language: None,
        translate: false,
        trim_silence: true,
        vad_model_path: "/res/silero_vad.onnx".to_string(),
        vocabulary: Vec::new(),
    }
}

/// ts: pcm16 audio reaches the engine as normalized float samples with request options
#[test]
fn pcm16_audio_reaches_engine_as_normalized_float_samples() {
    let parakeet = *speech_model("parakeet-v3").unwrap();
    let (engine, st) = FakeWorkerEngine::new();
    let mut handler = LocalSpeechMessageHandler::new(engine, None);
    let reply = handler.handle(transcribe_req(parakeet));
    assert_eq!(
        reply,
        WorkerReply::Transcribe {
            version: 2,
            request_id: "t1".to_string(),
            text: "hallo welt".to_string(),
            language: Some("de".to_string()),
            decode_ms: 7,
        }
    );
    let st = st.lock().unwrap();
    assert_eq!(st.requests.len(), 1);
    assert_eq!(st.requests[0].samples, vec![0.0, 0.5, -1.0, 32_767.0 / 32_768.0]);
    assert_eq!(st.requests[0].model_directory, "/models/x");
    assert!(st.requests[0].trim_silence);
    assert_eq!(st.requests[0].vad_model_path, "/res/silero_vad.onnx");
    assert_eq!(st.requests[0].language, None);
    assert_eq!(st.requests[0].task, SpeechTask::Transcribe);
}

/// ts: translate turns into a translate task only for a capable model and a non-English source
#[test]
fn translate_turns_into_translate_task_only_for_capable_non_english() {
    let parakeet = *speech_model("parakeet-v3").unwrap();
    let canary = *speech_model("canary-180m-flash").unwrap();
    let (engine, st) = FakeWorkerEngine::new();
    let mut handler = LocalSpeechMessageHandler::new(engine, None);

    let cases = [
        (canary, Some("de"), true, SpeechTask::Translate),
        (canary, Some("en"), true, SpeechTask::Transcribe),
        (parakeet, Some("de"), true, SpeechTask::Transcribe),
        (canary, Some("de"), false, SpeechTask::Transcribe),
    ];
    for (spec, lang, translate, _) in cases {
        let WorkerRequest::Transcribe {
            request_id,
            model_directory,
            audio,
            trim_silence,
            vad_model_path,
            vocabulary,
            ..
        } = transcribe_req(spec)
        else {
            unreachable!()
        };
        handler.handle(WorkerRequest::Transcribe {
            request_id,
            model_directory,
            spec,
            audio,
            language: lang.map(str::to_string),
            translate,
            trim_silence,
            vad_model_path,
            vocabulary,
        });
    }
    let tasks: Vec<SpeechTask> = st.lock().unwrap().requests.iter().map(|r| r.task).collect();
    assert_eq!(
        tasks,
        vec![SpeechTask::Translate, SpeechTask::Transcribe, SpeechTask::Transcribe, SpeechTask::Transcribe,]
    );
}

fn parakeet() -> SpeechModelSpec {
    *speech_model("parakeet-v3").unwrap()
}

fn ogg(bytes: Vec<u8>) -> WorkerRequest {
    transcribe_audio(parakeet(), WorkerAudioPayload::OggOpus(bytes))
}

fn failure_code(reply: &WorkerReply) -> Option<&str> {
    match reply {
        WorkerReply::Failure { code, .. } => Some(code.as_str()),
        _ => None,
    }
}

fn failure_message(reply: &WorkerReply) -> Option<&str> {
    match reply {
        WorkerReply::Failure { message, .. } => Some(message.as_str()),
        _ => None,
    }
}

fn load(request_id: &str, spec: SpeechModelSpec, dir: &str, language: Option<&str>) -> WorkerRequest {
    WorkerRequest::Load {
        request_id: request_id.to_string(),
        model_directory: dir.to_string(),
        spec,
        language: language.map(str::to_string),
    }
}

/// ts: missing model files reply with a model-missing failure
#[test]
fn missing_model_files_reply_with_a_model_missing_failure() {
    let (engine, st) = FakeWorkerEngine::new();
    st.lock().unwrap().transcribe_error = Some(WorkerEngineError::new(
        "model-missing",
        "The selected voice model isn't downloaded. Download it in Settings → Voice & Speech.",
    ));
    let reply = LocalSpeechMessageHandler::new(engine, None).handle(transcribe_req(parakeet()));
    assert_eq!(failure_code(&reply), Some("model-missing"));
    assert!(failure_message(&reply).unwrap().contains("isn't downloaded"));
}

/// ts: a load carries the requested language into the engine, so warm-up matches the transcription
#[test]
fn a_load_carries_the_requested_language_into_the_engine() {
    let (engine, st) = FakeWorkerEngine::new();
    let reply = LocalSpeechMessageHandler::new(engine, None).handle(load("l-de", parakeet(), "/models/x", Some("de")));
    assert!(matches!(reply, WorkerReply::Load { .. }));
    assert_eq!(st.lock().unwrap().loads[0].2.as_deref(), Some("de"));
}

/// ts: a load without a language builds the recognizer with no language, as before
#[test]
fn a_load_without_a_language_builds_the_recognizer_with_no_language() {
    let (engine, st) = FakeWorkerEngine::new();
    LocalSpeechMessageHandler::new(engine, None).handle(load("l-none", parakeet(), "/models/x", None));
    assert_eq!(st.lock().unwrap().loads[0].2, None);
}

/// ts: a load with a malformed language is refused before reaching the engine
#[test]
fn a_load_with_a_malformed_language_is_refused_before_reaching_the_engine() {
    let parakeet = parakeet();
    let (engine, st) = FakeWorkerEngine::new();
    let mut handler = LocalSpeechMessageHandler::new(engine, None);
    let bad_load = json!({
        "version": 2,
        "kind": "load",
        "requestId": "l-bad",
        "modelId": parakeet.id,
        "modelDirectory": "/models/x",
        "spec": { "id": parakeet.id, "family": "nemo-transducer", "files": { "tokens": "tokens.txt" } },
        "language": "not a language!"
    });
    let reply = reply_to_worker_frame(&bad_load, None, &mut handler);
    assert_eq!(reply.as_ref().and_then(failure_code), Some("invalid-request"));
    assert_eq!(st.lock().unwrap().loads.len(), 0);
}

/// ts: an engine that cannot load replies engine-unavailable
#[test]
fn an_engine_that_cannot_load_replies_engine_unavailable() {
    let (engine, st) = FakeWorkerEngine::new();
    {
        let mut st = st.lock().unwrap();
        st.status_ready = false;
        st.status_error = Some("On-device engine failed to load: dlopen".to_string());
        st.load_error = Some(WorkerEngineError::new("engine-unavailable", "On-device engine failed to load: dlopen"));
    }
    let reply = LocalSpeechMessageHandler::new(engine, None).handle(load("l1", parakeet(), "/models/x", None));
    assert_eq!(failure_code(&reply), Some("engine-unavailable"));
}

/// ts: without a decoder, ogg-opus audio is reported as unsupported
#[test]
fn without_a_decoder_ogg_opus_audio_is_reported_as_unsupported() {
    let (engine, st) = FakeWorkerEngine::new();
    let reply = LocalSpeechMessageHandler::new(engine, None).handle(ogg(vec![79, 103, 103, 83]));
    assert_eq!(failure_code(&reply), Some("unsupported-audio"));
    assert_eq!(st.lock().unwrap().requests.len(), 0);
}

/// ts: ogg-opus audio is decoded when a decoder is provided
#[test]
fn ogg_opus_audio_is_decoded_when_a_decoder_is_provided() {
    let (engine, st) = FakeWorkerEngine::new();
    let mut handler = LocalSpeechMessageHandler::new(engine, Some(Box::new(|_, _| Ok(vec![0.25, -0.25]))));
    let reply = handler.handle(ogg(vec![1]));
    assert!(matches!(reply, WorkerReply::Transcribe { .. }));
    assert_eq!(st.lock().unwrap().requests[0].samples, vec![0.25, -0.25]);
}

/// ts: the decoder is given the 30-minute cap and its too-long rejection maps to unsupported audio
#[test]
fn the_decoder_is_given_the_30_minute_cap_and_its_too_long_rejection_maps_to_unsupported_audio() {
    let (engine, st) = FakeWorkerEngine::new();
    let caps = Arc::new(Mutex::new(Vec::new()));
    let caps_cb = Arc::clone(&caps);
    let mut handler = LocalSpeechMessageHandler::new(
        engine,
        Some(Box::new(move |_, cap| {
            caps_cb.lock().unwrap().push(cap);
            Err(OggOpusError::TooLong)
        })),
    );
    let reply = handler.handle(ogg(vec![1]));
    assert_eq!(*caps.lock().unwrap(), vec![MAX_PCM_SAMPLES]);
    assert_eq!(failure_code(&reply), Some("unsupported-audio"));
    assert_eq!(failure_message(&reply), Some("This voice note is too long for on-device transcription."));
    assert_eq!(st.lock().unwrap().requests.len(), 0);
}

/// ts: an Ogg/Opus note that decodes past 30 minutes fails cleanly without reaching the engine
#[test]
fn an_ogg_opus_note_that_decodes_past_30_minutes_fails_cleanly_without_reaching_the_engine() {
    let (engine, st) = FakeWorkerEngine::new();
    let mut handler =
        LocalSpeechMessageHandler::new(engine, Some(Box::new(|_, _| Ok(vec![0.0; 16_000 * 60 * 30 + 1]))));
    let reply = handler.handle(ogg(vec![1]));
    assert!(matches!(reply, WorkerReply::Failure { .. }));
    assert_eq!(failure_message(&reply), Some("This voice note is too long for on-device transcription."));
    assert_eq!(failure_code(&reply), Some("unsupported-audio"));
    assert_eq!(st.lock().unwrap().requests.len(), 0);
}

/// ts: an Ogg/Opus note of exactly 30 minutes is still transcribed
#[test]
fn an_ogg_opus_note_of_exactly_30_minutes_is_still_transcribed() {
    let (engine, _) = FakeWorkerEngine::new();
    let mut handler = LocalSpeechMessageHandler::new(engine, Some(Box::new(|_, _| Ok(vec![0.0; 16_000 * 60 * 30]))));
    assert!(matches!(handler.handle(ogg(vec![1])), WorkerReply::Transcribe { .. }));
}

/// ts: status, load and release answer with engine results
#[test]
fn status_load_and_release_answer_with_engine_results() {
    let (engine, st) = FakeWorkerEngine::new();
    let mut handler = LocalSpeechMessageHandler::new(engine, None);
    assert_eq!(
        handler.handle(WorkerRequest::Status { request_id: "s1".to_string(), family: None }),
        WorkerReply::Status { version: 2, request_id: "s1".to_string(), ready: true, error: None }
    );
    assert_eq!(
        handler.handle(load("l1", parakeet(), "/m", None)),
        WorkerReply::Load { version: 2, request_id: "l1".to_string(), load_ms: 42 }
    );
    assert_eq!(st.lock().unwrap().loads[0].1, "/m");
    assert_eq!(
        handler.handle(WorkerRequest::Release { request_id: "r1".to_string() }),
        WorkerReply::Ack { version: 2, request_id: "r1".to_string() }
    );
    assert_eq!(st.lock().unwrap().releases, 1);
}

/// ts: a Telegram-style Ogg/Opus note reaches the engine as 16 kHz samples
#[test]
fn a_telegram_style_ogg_opus_note_reaches_the_engine_as_16_khz_samples() {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("main/services/fixtures/voice-note-440hz-left.ogg");
    let bytes = fs::read(fixture).unwrap();
    let (engine, st) = FakeWorkerEngine::new();
    let mut handler =
        LocalSpeechMessageHandler::new(engine, Some(Box::new(|b, cap| decode_ogg_opus_to_pcm16k(b, Some(cap)))));
    let reply = handler.handle(ogg(bytes));
    assert!(matches!(reply, WorkerReply::Transcribe { .. }));
    assert_eq!(st.lock().unwrap().requests[0].samples.len(), 16_000);
}

/// ts: corrupt Ogg/Opus fails the request as decode-failed
#[test]
fn corrupt_ogg_opus_fails_the_request_as_decode_failed() {
    let (engine, st) = FakeWorkerEngine::new();
    let mut handler =
        LocalSpeechMessageHandler::new(engine, Some(Box::new(|b, cap| decode_ogg_opus_to_pcm16k(b, Some(cap)))));
    let reply = handler.handle(ogg(vec![3u8; 512]));
    assert_eq!(failure_code(&reply), Some("decode-failed"));
    assert_eq!(st.lock().unwrap().requests.len(), 0);
}

/// ts: an invalid frame that names a request fails at once instead of timing out
#[test]
fn an_invalid_frame_that_names_a_request_fails_at_once_instead_of_timing_out() {
    let parakeet = parakeet();
    let (engine, st) = FakeWorkerEngine::new();
    let mut handler = LocalSpeechMessageHandler::new(engine, None);
    let invalid = json!({
        "version": 2,
        "kind": "transcribe",
        "requestId": "bad-1",
        "modelId": parakeet.id,
        "modelDirectory": "/models/x",
        "spec": { "id": parakeet.id, "family": "nemo-transducer", "files": { "tokens": "tokens.txt" } },
        "audio": { "kind": "pcm16", "pcm": [0, 16_384] },
        "language": "not a language",
        "translate": false,
        "trimSilence": true,
        "vadModelPath": "/res/silero_vad.onnx"
    });
    assert_eq!(
        reply_to_worker_frame(&invalid, None, &mut handler),
        Some(WorkerReply::Failure {
            version: 2,
            request_id: "bad-1".to_string(),
            message: "Invalid on-device transcription request.".to_string(),
            code: "invalid-request".to_string(),
        })
    );
    assert_eq!(st.lock().unwrap().requests.len(), 0);
    assert_eq!(reply_to_worker_frame(&json!({ "kind": "transcribe" }), None, &mut handler), None);
    assert_eq!(reply_to_worker_frame(&json!({ "requestId": "" }), None, &mut handler), None);
    assert_eq!(reply_to_worker_frame(&json!("noise"), None, &mut handler), None);
    let valid =
        reply_to_worker_frame(&json!({ "version": 2, "kind": "status", "requestId": "s9" }), None, &mut handler);
    assert!(matches!(valid, Some(WorkerReply::Status { .. })));
}

/// ts: GGUF models run on transcribe.cpp and every other model on sherpa-onnx, one engine held at a time
#[test]
fn gguf_models_run_on_transcribe_cpp_and_every_other_model_on_sherpa_onnx() {
    let metal = *speech_model("parakeet-v3-metal").unwrap();
    let (sherpa, sherpa_st) = FakeWorkerEngine::new();
    let (gguf, gguf_st) = FakeWorkerEngine::new();
    gguf_st.lock().unwrap().transcribe_text = Some("from metal".to_string());
    let mut handler = LocalSpeechMessageHandler::new(Box::new(RoutedSpeechEngine::new(sherpa, Some(gguf))), None);

    let r_metal = handler.handle(transcribe_req(metal));
    assert!(matches!(r_metal, WorkerReply::Transcribe { ref text, .. } if text == "from metal"));
    assert_eq!(sherpa_st.lock().unwrap().requests.len(), 0);
    assert_eq!(sherpa_st.lock().unwrap().releases, 1, "switching to the GPU engine frees the sherpa recognizer");

    let r_sherpa = handler.handle(transcribe_req(parakeet()));
    assert!(matches!(r_sherpa, WorkerReply::Transcribe { ref text, .. } if text == "hallo welt"));
    assert_eq!(gguf_st.lock().unwrap().requests.len(), 1);
    assert_eq!(gguf_st.lock().unwrap().releases, 1, "switching back frees the GPU model");
}

/// ts: a GGUF model on a worker without transcribe.cpp fails as engine-unavailable
#[test]
fn a_gguf_model_on_a_worker_without_transcribe_cpp_fails_as_engine_unavailable() {
    let metal = *speech_model("parakeet-v3-metal").unwrap();
    let (sherpa, sherpa_st) = FakeWorkerEngine::new();
    let mut handler = LocalSpeechMessageHandler::new(Box::new(RoutedSpeechEngine::new(sherpa, None)), None);
    let reply = handler.handle(transcribe_req(metal));
    assert_eq!(failure_code(&reply), Some("engine-unavailable"));
    assert_eq!(sherpa_st.lock().unwrap().requests.len(), 0);
    let status = handler
        .handle(WorkerRequest::Status { request_id: "s3".to_string(), family: Some(SpeechModelFamily::ParakeetGguf) });
    assert!(matches!(status, WorkerReply::Status { ready: false, .. }));
}

/// ts: a transcribe.cpp engine that fails to load reports unavailable for Metal models while sherpa stays ready
#[test]
fn a_transcribe_cpp_engine_that_fails_to_load_reports_unavailable_while_sherpa_stays_ready() {
    let metal = *speech_model("parakeet-v3-metal").unwrap();
    let (sherpa, _) = FakeWorkerEngine::new();
    let (gguf, gguf_st) = FakeWorkerEngine::new();
    {
        let mut st = gguf_st.lock().unwrap();
        st.status_ready = false;
        st.status_error = Some("The Metal voice engine failed to load: dlopen".to_string());
        st.load_error =
            Some(WorkerEngineError::new("engine-unavailable", "The Metal voice engine failed to load: dlopen"));
    }
    let mut handler = LocalSpeechMessageHandler::new(Box::new(RoutedSpeechEngine::new(sherpa, Some(gguf))), None);
    let reply = handler.handle(load("l2", metal, "/models/metal", None));
    assert_eq!(failure_code(&reply), Some("engine-unavailable"));

    let metal_status = handler
        .handle(WorkerRequest::Status { request_id: "s1".to_string(), family: Some(SpeechModelFamily::ParakeetGguf) });
    match metal_status {
        WorkerReply::Status { ready, error, .. } => {
            assert!(!ready);
            assert!(error.unwrap_or_default().contains("dlopen"));
        }
        other => panic!("expected a status, got {other:?}"),
    }
    let sherpa_status = handler.handle(WorkerRequest::Status {
        request_id: "s2".to_string(),
        family: Some(SpeechModelFamily::NemoTransducer),
    });
    assert!(matches!(sherpa_status, WorkerReply::Status { ready: true, .. }));
}

/// ts: stream frames reach the transcribe.cpp engine as float samples, and only streaming models stream
#[test]
fn stream_frames_reach_the_transcribe_cpp_engine_as_float_samples_and_only_streaming_models_stream() {
    let metal = *speech_model("parakeet-v3-metal").unwrap();
    let unified = *speech_model("parakeet-unified-en-0.6b").unwrap();
    let (sherpa, sherpa_st) = FakeWorkerEngine::new();
    let (gguf, gguf_st) = FakeWorkerEngine::new();
    let mut handler = LocalSpeechMessageHandler::new(Box::new(RoutedSpeechEngine::new(sherpa, Some(gguf))), None);

    let start = handler.handle(WorkerRequest::StreamStart {
        request_id: "q".to_string(),
        stream_id: "s1".to_string(),
        model_directory: "/m".to_string(),
        spec: unified,
        language: Some("en".to_string()),
        vocabulary: Vec::new(),
    });
    assert!(matches!(start, WorkerReply::Ack { .. }));
    assert_eq!(gguf_st.lock().unwrap().started_streams, vec!["s1:parakeet-unified-en-0.6b:en"]);
    assert_eq!(sherpa_st.lock().unwrap().releases, 1, "streaming frees the sherpa recognizer like any GGUF load");

    let feed = handler.handle(WorkerRequest::StreamFeed {
        request_id: "q".to_string(),
        stream_id: "s1".to_string(),
        pcm: vec![16_384, -32_768],
    });
    assert!(
        matches!(feed, WorkerReply::StreamFeed { ref committed, ref tentative, .. } if committed == "hello" && tentative == "there")
    );
    assert_eq!(gguf_st.lock().unwrap().fed_streams, vec![vec![0.5, -1.0]]);
    let fin =
        handler.handle(WorkerRequest::StreamFinalize { request_id: "q".to_string(), stream_id: "s1".to_string() });
    assert!(matches!(fin, WorkerReply::Transcribe { ref text, .. } if text == "hello there"));

    // Parakeet v3 on Metal re-decodes instead; it has no stream.
    let refused = handler.handle(WorkerRequest::StreamStart {
        request_id: "q".to_string(),
        stream_id: "s2".to_string(),
        model_directory: "/m".to_string(),
        spec: metal,
        language: None,
        vocabulary: Vec::new(),
    });
    assert_eq!(failure_code(&refused), Some("invalid-request"));
}

/// ts: a stream that fails in the worker is a decode failure, which the parent answers with a batch decode
#[test]
fn a_stream_that_fails_in_the_worker_is_a_decode_failure() {
    let unified = *speech_model("parakeet-unified-en-0.6b").unwrap();
    let (sherpa, _) = FakeWorkerEngine::new();
    let (gguf, gguf_st) = FakeWorkerEngine::new();
    gguf_st.lock().unwrap().stream_feed_error = Some(WorkerEngineError::new("decode-failed", "vk::DeviceLostError"));
    let mut handler = LocalSpeechMessageHandler::new(Box::new(RoutedSpeechEngine::new(sherpa, Some(gguf))), None);
    handler.handle(WorkerRequest::StreamStart {
        request_id: "q".to_string(),
        stream_id: "s1".to_string(),
        model_directory: "/m".to_string(),
        spec: unified,
        language: None,
        vocabulary: Vec::new(),
    });
    let reply = handler.handle(WorkerRequest::StreamFeed {
        request_id: "q".to_string(),
        stream_id: "s1".to_string(),
        pcm: vec![0; 4],
    });
    assert_eq!(failure_code(&reply), Some("decode-failed"));
}
