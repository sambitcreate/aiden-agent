//! Parity tests for `main/services/local-speech-engine.test.ts`.
//! port-of: main/services/local-speech-engine.test.ts

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_voice::local_speech::catalog::{SPEECH_MODELS, SpeechModelFamily, speech_model};
use aiden_voice::local_speech::engine::{
    EngineTranscribeRequest, ModelMissingError, OfflineRecognizerHandle, RecognizerConfigOptions, RecognizerOutput,
    SherpaBackend, SpeechEngine, SpeechEngineError, SpeechTask, build_recognizer_config, detect_energy_speech_regions,
    join_segment_texts,
};
use aiden_voice::local_speech::vad::{SampleRange, VAD_PAD_SAMPLES};

#[derive(Default)]
struct FakeSherpaState {
    created: Vec<Value>,
    set_configs: Vec<Value>,
    decoded_lengths: Vec<usize>,
    decodes: usize,
    regions: Vec<SampleRange>,
    vad_error: Option<String>,
    set_config_throws: bool,
    fixed_text: Option<String>,
}

struct FakeRecognizer {
    family_is_reconfigurable: bool,
    state: Arc<Mutex<FakeSherpaState>>,
}

impl OfflineRecognizerHandle for FakeRecognizer {
    fn set_config(&mut self, config: &Value) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        if st.set_config_throws {
            return Err("unsupported".to_string());
        }
        if !self.family_is_reconfigurable {
            return Ok(());
        }
        st.set_configs.push(config.clone());
        Ok(())
    }

    fn decode(&mut self, samples: &[f32]) -> Result<RecognizerOutput, String> {
        let mut st = self.state.lock().unwrap();
        st.decodes += 1;
        st.decoded_lengths.push(samples.len());
        let text = st.fixed_text.clone().unwrap_or_else(|| format!(" part{} ", st.decodes));
        Ok(RecognizerOutput { text, lang: "<|de|>".to_string() })
    }
}

struct FakeSherpaBackend {
    state: Arc<Mutex<FakeSherpaState>>,
}

impl SherpaBackend for FakeSherpaBackend {
    fn create_recognizer(&mut self, config: &Value) -> Result<Box<dyn OfflineRecognizerHandle>, String> {
        let mut st = self.state.lock().unwrap();
        st.created.push(config.clone());
        let mc = config.get("modelConfig").and_then(Value::as_object);
        let reconf = mc.is_some_and(|o| o.contains_key("canary") || o.contains_key("whisper"));
        Ok(Box::new(FakeRecognizer { family_is_reconfigurable: reconf, state: Arc::clone(&self.state) }))
    }

    fn detect_vad_regions(&mut self, _vad: &str, _samples: &[f32]) -> Result<Vec<SampleRange>, String> {
        let st = self.state.lock().unwrap();
        if let Some(err) = &st.vad_error {
            return Err(err.clone());
        }
        Ok(st.regions.clone())
    }
}

fn new_fake(state: FakeSherpaState) -> (SpeechEngine, Arc<Mutex<FakeSherpaState>>) {
    let shared = Arc::new(Mutex::new(state));
    let engine = SpeechEngine::new(Box::new(FakeSherpaBackend { state: Arc::clone(&shared) }), |_| true, |_| {});
    (engine, shared)
}

fn req(model_id: &str) -> EngineTranscribeRequest {
    EngineTranscribeRequest {
        spec: *speech_model(model_id).unwrap(),
        model_directory: "/m".to_string(),
        samples: vec![0.0; 16_000 * 3],
        language: None,
        task: SpeechTask::Transcribe,
        trim_silence: false,
        vad_model_path: "/vad.onnx".to_string(),
        vocabulary: Vec::new(),
    }
}

fn get_path<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let mut cur = v;
    for k in keys {
        cur = cur.get(k)?;
    }
    Some(cur)
}

/// ts: every sherpa catalog family maps each file role into the recognizer config
#[test]
fn every_sherpa_catalog_family_maps_each_file_role_into_recognizer_config() {
    for spec in SPEECH_MODELS {
        if spec.family == SpeechModelFamily::ParakeetGguf {
            let err = build_recognizer_config(
                spec,
                "/dir",
                RecognizerConfigOptions { language: None, task: SpeechTask::Transcribe },
            )
            .unwrap_err();
            assert!(err.contains("transcribe.cpp"), "{err}");
            continue;
        }
        let cfg = build_recognizer_config(
            spec,
            "/dir",
            RecognizerConfigOptions { language: None, task: SpeechTask::Transcribe },
        )
        .unwrap();
        let json = aiden_json::to_string(&cfg);
        for (_, file) in spec.files {
            assert!(json.contains(&format!("/dir/{file}")), "{} missing {file}", spec.id);
        }
        assert!(json.contains("\"numThreads\":2") && json.contains("\"provider\":\"cpu\""));
    }
}

/// ts: canary translate targets English; transcribe keeps the source language
#[test]
fn canary_translate_targets_english_and_transcribe_keeps_source() {
    let canary = speech_model("canary-180m-flash").unwrap();
    let t = build_recognizer_config(
        canary,
        "/d",
        RecognizerConfigOptions { language: Some("de"), task: SpeechTask::Translate },
    )
    .unwrap();
    assert_eq!(get_path(&t, &["modelConfig", "canary", "srcLang"]).and_then(Value::as_str), Some("de"));
    assert_eq!(get_path(&t, &["modelConfig", "canary", "tgtLang"]).and_then(Value::as_str), Some("en"));

    let s = build_recognizer_config(
        canary,
        "/d",
        RecognizerConfigOptions { language: Some("fr"), task: SpeechTask::Transcribe },
    )
    .unwrap();
    assert_eq!(get_path(&s, &["modelConfig", "canary", "srcLang"]).and_then(Value::as_str), Some("fr"));
    assert_eq!(get_path(&s, &["modelConfig", "canary", "tgtLang"]).and_then(Value::as_str), Some("fr"));
}

/// ts: whisper auto passes an empty language and sense-voice uses auto
#[test]
fn whisper_auto_passes_empty_language_and_sense_voice_uses_auto() {
    let whisper = speech_model("whisper-turbo").unwrap();
    let sense = speech_model("sense-voice").unwrap();
    let moon = speech_model("moonshine-base-en").unwrap();

    let w = build_recognizer_config(
        whisper,
        "/d",
        RecognizerConfigOptions { language: None, task: SpeechTask::Transcribe },
    )
    .unwrap();
    assert_eq!(get_path(&w, &["modelConfig", "whisper", "language"]).and_then(Value::as_str), Some(""));

    let sv =
        build_recognizer_config(sense, "/d", RecognizerConfigOptions { language: None, task: SpeechTask::Transcribe })
            .unwrap();
    assert_eq!(get_path(&sv, &["modelConfig", "senseVoice", "language"]).and_then(Value::as_str), Some("auto"));

    let m =
        build_recognizer_config(moon, "/d", RecognizerConfigOptions { language: None, task: SpeechTask::Transcribe })
            .unwrap();
    let mut keys: Vec<String> =
        get_path(&m, &["modelConfig", "moonshine"]).and_then(Value::as_object).unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, vec!["encoder", "mergedDecoder"]);
}

/// ts: one model slot: loading another model replaces the recognizer
#[test]
fn one_model_slot_loading_another_model_replaces_the_recognizer() {
    let v3 = speech_model("parakeet-v3").unwrap();
    let canary = speech_model("canary-180m-flash").unwrap();
    let (mut engine, st) = new_fake(FakeSherpaState::default());

    engine.load(v3, "/a", None).unwrap();
    engine.load(v3, "/a", None).unwrap();
    assert_eq!(st.lock().unwrap().created.len(), 1);
    engine.load(canary, "/b", None).unwrap();
    assert_eq!(st.lock().unwrap().created.len(), 2);
    assert_eq!(engine.loaded_model_id(), Some("canary-180m-flash"));
}

/// ts: the slot is keyed on model and directory
#[test]
fn the_slot_is_keyed_on_model_and_directory() {
    let v3 = speech_model("parakeet-v3").unwrap();
    let (mut engine, st) = new_fake(FakeSherpaState::default());
    engine.load(v3, "/a", None).unwrap();
    engine.load(v3, "/b", None).unwrap();
    assert_eq!(st.lock().unwrap().created.len(), 2);
    assert!(aiden_json::to_string(&st.lock().unwrap().created[1]).contains("/b/"));
}

/// ts: canary applies a language or task change through setConfig
#[test]
fn canary_applies_a_language_or_task_change_through_set_config() {
    let (mut engine, st) = new_fake(FakeSherpaState::default());
    let mut r = req("canary-180m-flash");
    r.language = Some("de".to_string());
    engine.transcribe(&r).unwrap();
    r.language = Some("fr".to_string());
    r.task = SpeechTask::Translate;
    engine.transcribe(&r).unwrap();
    assert_eq!(st.lock().unwrap().created.len(), 1);
    assert_eq!(st.lock().unwrap().set_configs.len(), 1);
    assert_eq!(
        get_path(&st.lock().unwrap().set_configs[0], &["modelConfig", "canary", "srcLang"]).and_then(Value::as_str),
        Some("fr")
    );
    assert_eq!(
        get_path(&st.lock().unwrap().set_configs[0], &["modelConfig", "canary", "tgtLang"]).and_then(Value::as_str),
        Some("en")
    );
}

/// ts: a setConfig that throws falls back to rebuilding the recognizer
#[test]
fn a_set_config_that_throws_falls_back_to_rebuilding_the_recognizer() {
    let (mut broken, st_broken) = new_fake(FakeSherpaState { set_config_throws: true, ..Default::default() });
    let mut r2 = req("canary-180m-flash");
    r2.language = Some("de".to_string());
    broken.transcribe(&r2).unwrap();
    r2.language = Some("fr".to_string());
    broken.transcribe(&r2).unwrap();
    assert_eq!(st_broken.lock().unwrap().created.len(), 2);
    assert_eq!(
        get_path(&st_broken.lock().unwrap().created[1], &["modelConfig", "canary", "srcLang"]).and_then(Value::as_str),
        Some("fr")
    );
}

/// ts: whisper returns to auto-detect after a language hint
#[test]
fn whisper_returns_to_auto_detect_after_a_language_hint() {
    let (mut w_eng, st_w) = new_fake(FakeSherpaState::default());
    let mut rw = req("whisper-turbo");
    rw.language = Some("de".to_string());
    w_eng.transcribe(&rw).unwrap();
    assert_eq!(
        get_path(&st_w.lock().unwrap().created[0], &["modelConfig", "whisper", "language"]).and_then(Value::as_str),
        Some("de")
    );
    rw.language = None;
    w_eng.transcribe(&rw).unwrap();
    assert_eq!(st_w.lock().unwrap().created.len(), 1);
    assert_eq!(
        get_path(st_w.lock().unwrap().set_configs.last().unwrap(), &["modelConfig", "whisper", "language"])
            .and_then(Value::as_str),
        Some("")
    );
}

/// Rust-only (TS `configOptions`): whisper is always built to transcribe, so a translate request
/// neither reaches its config nor reconfigures it; families without a language option never
/// rebuild for a language.
#[test]
fn whisper_ignores_translate_and_families_without_a_language_option_ignore_it() {
    let (mut engine, st) = new_fake(FakeSherpaState::default());
    let mut r = req("whisper-turbo");
    r.task = SpeechTask::Translate;
    engine.transcribe(&r).unwrap();
    assert_eq!(
        get_path(&st.lock().unwrap().created[0], &["modelConfig", "whisper", "task"]).and_then(Value::as_str),
        Some("transcribe")
    );
    r.task = SpeechTask::Transcribe;
    engine.transcribe(&r).unwrap();
    assert_eq!(st.lock().unwrap().set_configs.len(), 0);
    assert_eq!(st.lock().unwrap().created.len(), 1);

    let (mut moon, st_m) = new_fake(FakeSherpaState::default());
    let mut rm = req("moonshine-base-en");
    moon.transcribe(&rm).unwrap();
    rm.language = Some("de".to_string());
    rm.task = SpeechTask::Translate;
    moon.transcribe(&rm).unwrap();
    assert_eq!(st_m.lock().unwrap().created.len(), 1);
}

/// ts: sense-voice rebuilds on a language change because its setConfig is a no-op
#[test]
fn sense_voice_rebuilds_on_language_change() {
    let (mut engine, st) = new_fake(FakeSherpaState::default());
    let mut r = req("sense-voice");
    r.language = Some("ja".to_string());
    engine.transcribe(&r).unwrap();
    engine.transcribe(&r).unwrap();
    assert_eq!(st.lock().unwrap().created.len(), 1);
    r.language = Some("ko".to_string());
    engine.transcribe(&r).unwrap();
    assert_eq!(st.lock().unwrap().created.len(), 2);
    assert_eq!(
        get_path(&st.lock().unwrap().created[1], &["modelConfig", "senseVoice", "language"]).and_then(Value::as_str),
        Some("ko")
    );
}

/// ts: missing model files fail with a friendly, mappable error
#[test]
fn missing_model_files_fail_with_model_missing_error() {
    let dir = tempfile::tempdir().unwrap();
    let v3 = speech_model("parakeet-v3").unwrap();
    for (_, file) in &v3.files[1..] {
        fs::write(dir.path().join(file), b"").unwrap();
    }
    let st = Arc::new(Mutex::new(FakeSherpaState::default()));
    let mut engine = SpeechEngine::with_real_fs(Box::new(FakeSherpaBackend { state: Arc::clone(&st) }));
    let err = engine.load(v3, dir.path().to_str().unwrap(), None).unwrap_err();
    assert_eq!(err, SpeechEngineError::ModelMissing(ModelMissingError));
    assert_eq!(
        err.to_string(),
        "The selected voice model isn't downloaded. Download it in Settings → Voice & Speech → Voice."
    );
    assert_eq!(st.lock().unwrap().created.len(), 0);

    fs::write(dir.path().join(v3.files[0].1), b"").unwrap();
    engine.load(v3, dir.path().to_str().unwrap(), None).unwrap();
    assert_eq!(engine.loaded_model_id(), Some("parakeet-v3"));
}

/// ts: a sub-second tail window is padded to 1.25 s before decode
#[test]
fn a_sub_second_tail_window_is_padded_to_1_25_s_before_decode() {
    let (mut eng, st) = new_fake(FakeSherpaState::default());
    let mut r = req("whisper-turbo");
    r.samples = vec![0.0; 16_000 * 28 + 1_600];
    eng.transcribe(&r).unwrap();
    assert_eq!(st.lock().unwrap().decoded_lengths, vec![16_000 * 28, 20_000]);
}

/// Rust-only (TS `atLeastOneSecond`): only windows under one second are padded; a 1.1 s clip is
/// decoded as it is.
#[test]
fn a_window_of_at_least_one_second_is_decoded_unpadded() {
    let (mut eng, st) = new_fake(FakeSherpaState::default());
    let mut r = req("parakeet-v3");
    r.samples = vec![0.0; 17_600];
    eng.transcribe(&r).unwrap();
    assert_eq!(st.lock().unwrap().decoded_lengths, vec![17_600]);
}

/// ts: trimmed silence decodes nothing and returns empty text
#[test]
fn trimmed_silence_decodes_nothing_and_returns_empty_text() {
    let (mut eng2, st2) = new_fake(FakeSherpaState { regions: Vec::new(), ..Default::default() });
    let mut r2 = req("whisper-turbo");
    r2.trim_silence = true;
    let res2 = eng2.transcribe(&r2).unwrap();
    assert_eq!(res2.text, "");
    assert_eq!(st2.lock().unwrap().decodes, 0);
}

/// ts: short clips are padded to 1.25 s before decode
#[test]
fn short_clips_are_padded_to_1_25_s_before_decode() {
    let (mut eng3, st3) = new_fake(FakeSherpaState { fixed_text: Some("hi".to_string()), ..Default::default() });
    let mut r3 = req("parakeet-v3");
    r3.samples = vec![0.0; 4_000];
    let res3 = eng3.transcribe(&r3).unwrap();
    assert_eq!(res3.text, "hi");
    assert_eq!(st3.lock().unwrap().decoded_lengths, vec![20_000]);
}

/// ts: long whisper audio is decoded in ≤28 s windows and joined
#[test]
fn long_whisper_audio_decodes_in_28s_windows_and_joins() {
    let (mut eng, st) = new_fake(FakeSherpaState {
        regions: vec![
            SampleRange { start: 0, end: 16_000 * 25 },
            SampleRange { start: 16_000 * 30, end: 16_000 * 55 },
            SampleRange { start: 16_000 * 60, end: 16_000 * 85 },
        ],
        ..Default::default()
    });
    let mut r = req("whisper-turbo");
    r.trim_silence = true;
    r.samples = vec![0.0; 16_000 * 90];
    let res = eng.transcribe(&r).unwrap();
    assert_eq!(st.lock().unwrap().decodes, 3);
    assert_eq!(res.text, "part1 part2 part3");
    assert_eq!(res.language.as_deref(), Some("de"));
}

/// ts: CJK segments join without spaces; others with one space
#[test]
fn cjk_segments_join_without_spaces_and_others_with_one_space() {
    assert_eq!(join_segment_texts(&["你好", "世界"]), "你好世界");
    assert_eq!(join_segment_texts(&["hello", "world"]), "hello world");
    assert_eq!(join_segment_texts(&["hello", "", "  world "]), "hello world");
    assert_eq!(join_segment_texts(&["안녕하세요", "세계"]), "안녕하세요 세계");
    assert_eq!(join_segment_texts(&["你好。", "世界"]), "你好。世界");
    assert_eq!(join_segment_texts(&["こんにちは！", "「世界」"]), "こんにちは！「世界」");
}

/// ts: VAD failure fails open to decoding the clip
#[test]
fn vad_failure_fails_open_to_decoding_the_clip() {
    let warnings: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let w_cb = Arc::clone(&warnings);
    let st = Arc::new(Mutex::new(FakeSherpaState { vad_error: Some("no vad".to_string()), ..Default::default() }));
    let mut eng = SpeechEngine::new(
        Box::new(FakeSherpaBackend { state: Arc::clone(&st) }),
        |_| true,
        move |msg| w_cb.lock().unwrap().push(msg.to_string()),
    );
    let mut r = req("parakeet-v3");
    r.trim_silence = true;
    let res = eng.transcribe(&r).unwrap();
    assert_eq!(st.lock().unwrap().decodes, 1);
    assert!(!res.text.is_empty());
    assert_eq!(warnings.lock().unwrap().len(), 1);
    assert!(warnings.lock().unwrap()[0].contains("no vad"));
}

#[test]
fn speech_vad_finds_recorded_speech_after_leading_silence_and_ignores_pure_silence() {
    let wav_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("main/services/fixtures/speech-librispeech-1089-134686-0000-2s.wav");
    let bytes = fs::read(wav_path).unwrap();
    let mut offset = 12usize;
    let mut speech = Vec::new();
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        if id == b"data" {
            for chunk in bytes[offset + 8..offset + 8 + size].chunks_exact(2) {
                speech.push(f32::from(i16::from_le_bytes([chunk[0], chunk[1]])) / 32_768.0);
            }
            break;
        }
        offset += 8 + size + (size & 1);
    }
    assert!(!speech.is_empty());

    let sr = 16_000usize;
    let mut padded = vec![0.0f32; sr + speech.len() + sr];
    padded[sr..sr + speech.len()].copy_from_slice(&speech);

    let regions = detect_energy_speech_regions(&padded, sr);
    assert!(!regions.is_empty());
    let first_start = regions[0].start;
    let last_end = regions.last().unwrap().end;
    assert!(first_start >= sr - VAD_PAD_SAMPLES, "start {first_start}");
    assert!(last_end >= sr + speech.len() - sr / 2, "end {last_end}");

    let silent = detect_energy_speech_regions(&vec![0.0f32; sr * 3], sr);
    assert!(silent.is_empty());
}
