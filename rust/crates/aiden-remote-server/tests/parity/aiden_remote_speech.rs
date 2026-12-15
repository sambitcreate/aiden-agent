//! port-of: main/services/aiden-remote-speech.test.ts

use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::speech::{
    AIDEN_REMOTE_MAX_PCM16_BASE64_LENGTH, AIDEN_REMOTE_MAX_PCM16_BYTES, AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES,
    AIDEN_REMOTE_MAX_SPEECH_SECONDS, AIDEN_REMOTE_SPEECH_SAMPLE_RATE, AidenRemoteSpeechDependencies,
    AidenRemoteSpeechLane, AidenRemoteSpeechServiceCore, RemoteSpeechCapabilities, RemoteSpeechDownloadState,
    RemoteSpeechEngineStatus, RemoteSpeechInputSpec, RemoteSpeechLicense, RemoteSpeechModel, RemoteSpeechTranscript,
    RemoteSpeechUsageRecord, complete_aiden_remote_speech_transcription, decode_aiden_remote_pcm16_to_int16,
};
use aiden_voice::local_speech::catalog::{
    SpeechModelHost, SpeechModelSpec, languages_label, speech_model, speech_models_for_host,
};
use aiden_voice::local_speech::downloads::{
    DownloadModelSpec, ListedSpeechModel, SpeechModelManager, SpeechModelManagerOptions,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

pub(crate) fn make_model(id: &str, installed: bool) -> RemoteSpeechModel {
    RemoteSpeechModel {
        id: id.to_owned(),
        name: id.to_owned(),
        description: String::new(),
        size_label: String::new(),
        quant: "int8".to_owned(),
        languages_label: String::new(),
        accuracy: 1.0,
        speed: 1.0,
        recommended: false,
        installed,
        languages: vec!["en".to_owned()],
        capabilities: RemoteSpeechCapabilities {
            auto_detect: true,
            language_hint: false,
            translate_to_english: false,
            max_window_seconds: None,
        },
        license: RemoteSpeechLicense {
            name: "CC-BY-4.0".to_owned(),
            url: "https://creativecommons.org/licenses/by/4.0/".to_owned(),
            attribution: None,
        },
        download: None,
    }
}

/// What the real model manager lists for `catalog` with nothing installed. `None` is the portable
/// catalog it defaults to.
fn listed_models(catalog: Option<Vec<&SpeechModelSpec>>) -> Vec<RemoteSpeechModel> {
    let root = tempfile::tempdir().unwrap();
    let manager = SpeechModelManager::new(SpeechModelManagerOptions {
        catalog: catalog.map(|specs| specs.into_iter().map(DownloadModelSpec::from).collect()),
        ..SpeechModelManagerOptions::new(root.path().to_owned())
    });
    manager.list_models().into_iter().map(listed_model).collect()
}

fn listed_model(model: ListedSpeechModel) -> RemoteSpeechModel {
    let spec = speech_model(&model.id).unwrap();
    let languages: Vec<&str> = model.languages.iter().map(String::as_str).collect();
    RemoteSpeechModel {
        languages_label: languages_label(&languages),
        id: model.id,
        name: model.name,
        description: model.description,
        size_label: model.size_label,
        quant: model.quant,
        accuracy: spec.accuracy,
        speed: spec.speed,
        recommended: model.recommended,
        installed: model.installed,
        languages: model.languages,
        capabilities: RemoteSpeechCapabilities {
            auto_detect: model.capabilities.auto_detect,
            language_hint: model.capabilities.language_hint,
            translate_to_english: model.capabilities.translate_to_english,
            max_window_seconds: model.capabilities.max_window_seconds,
        },
        license: RemoteSpeechLicense {
            name: spec.license.name.to_owned(),
            url: spec.license.url.to_owned(),
            attribution: spec.license.attribution.map(str::to_owned),
        },
        download: None,
    }
}

pub(crate) struct MockDeps {
    pub(crate) selected: Mutex<String>,
    pub(crate) models: Mutex<Vec<RemoteSpeechModel>>,
    pub(crate) downloads: Mutex<Vec<RemoteSpeechDownloadState>>,
    pub(crate) calls: AtomicUsize,
    pub(crate) released: AtomicBool,
    pub(crate) transcribe_result: Mutex<Result<String, String>>,
    pub(crate) analytics: Mutex<Vec<(String, String, String)>>,
}

impl MockDeps {
    pub(crate) fn new(models: Vec<RemoteSpeechModel>) -> Arc<Self> {
        Arc::new(Self {
            selected: Mutex::new(String::new()),
            models: Mutex::new(models),
            downloads: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
            released: AtomicBool::new(false),
            transcribe_result: Mutex::new(Ok("Hello".to_owned())),
            analytics: Mutex::new(Vec::new()),
        })
    }
}

impl AidenRemoteSpeechDependencies for MockDeps {
    fn get_local_voice_model(&self) -> BoxFut<'_, HostResult<String>> {
        let val = self.selected.lock().unwrap().clone();
        Box::pin(async move { Ok(val) })
    }
    fn set_local_voice_model(&self, model_id: String) -> BoxFut<'_, HostResult<()>> {
        *self.selected.lock().unwrap() = model_id;
        Box::pin(async { Ok(()) })
    }
    fn list_models(&self) -> Vec<RemoteSpeechModel> {
        self.models.lock().unwrap().clone()
    }
    fn local_model_download_states(&self) -> BoxFut<'_, Vec<RemoteSpeechDownloadState>> {
        let states = self.downloads.lock().unwrap().clone();
        Box::pin(async move { states })
    }
    fn download_model(&self, id: String) -> BoxFut<'_, HostResult<()>> {
        for m in self.models.lock().unwrap().iter_mut() {
            if m.id == id {
                m.installed = true;
            }
        }
        Box::pin(async { Ok(()) })
    }
    fn cancel_download(&self, _id: &str) -> bool {
        false
    }
    fn delete_model(&self, id: String) -> BoxFut<'_, HostResult<()>> {
        assert_eq!(self.released.load(Ordering::SeqCst), true);
        for m in self.models.lock().unwrap().iter_mut() {
            if m.id == id {
                m.installed = false;
            }
        }
        Box::pin(async { Ok(()) })
    }
    fn engine_status(&self) -> BoxFut<'_, HostResult<RemoteSpeechEngineStatus>> {
        Box::pin(async { Ok(RemoteSpeechEngineStatus { ready: true, error: None }) })
    }
    fn release_recognizer(&self, _id: String) -> BoxFut<'_, HostResult<()>> {
        self.released.store(true, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
    fn transcribe_pcm16_base64(&self, _pcm_base64: String, _id: String) -> BoxFut<'_, HostResult<String>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let res = self.transcribe_result.lock().unwrap().clone();
        Box::pin(async move { res.map_err(HostError::msg) })
    }
    fn record_usage(&self, _record: RemoteSpeechUsageRecord) -> BoxFut<'_, HostResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn record_analytics(&self, event: &str, mode: &str, engine: &str) {
        self.analytics.lock().unwrap().push((event.to_owned(), mode.to_owned(), engine.to_owned()));
    }
}

/// ts: speech service DI preserves selection, wire bounds and serialized model lifecycle
#[tokio::test]
async fn speech_service_di_preserves_selection_wire_bounds_and_serialized_model_lifecycle() {
    let mut m = make_model("parakeet-v3", false);
    m.name = "Parakeet".into();
    m.recommended = true;
    let deps = MockDeps::new(vec![m]);
    let service = AidenRemoteSpeechServiceCore::new(Arc::clone(&deps) as Arc<dyn AidenRemoteSpeechDependencies>);

    let err = service.select(&json!({ "modelId": "parakeet-v3" })).await.unwrap_err();
    assert!(err.to_string().contains("Download"));

    service.start_download("parakeet-v3").await.unwrap();
    let status = service.select(&json!({ "modelId": "parakeet-v3" })).await.unwrap();
    assert_eq!(
        status.input,
        RemoteSpeechInputSpec {
            encoding: "pcm_s16le".into(),
            sample_rate: 16_000,
            channels: 1,
            maximum_seconds: 60,
            partial_results: false,
        }
    );

    let req = json!({
        "encoding": "pcm_s16le",
        "sampleRate": 16000,
        "channels": 1,
        "modelId": "parakeet-v3",
        "pcmBase64": "AAA=",
    });
    let mut bad_rate = req.clone();
    bad_rate["sampleRate"] = json!(8000);
    assert!(service.transcribe(&bad_rate).await.unwrap_err().to_string().contains("16 kHz"));

    let mut bad_b64 = req.clone();
    bad_b64["pcmBase64"] = json!("invalid");
    assert!(service.transcribe(&bad_b64).await.unwrap_err().to_string().contains("base64"));
    assert_eq!(deps.calls.load(Ordering::SeqCst), 0);

    assert_eq!(
        service.transcribe(&req).await.unwrap(),
        RemoteSpeechTranscript { text: "Hello".into(), model_id: "parakeet-v3".into() }
    );
    assert_eq!(deps.calls.load(Ordering::SeqCst), 1);

    service.delete_model("parakeet-v3").await.unwrap();
    assert_eq!(*deps.selected.lock().unwrap(), "");
    assert!(service.transcribe(&req).await.unwrap_err().to_string().contains("not installed"));
}

/// ts: remote speech PCM codec validates base64 and converts signed little-endian samples
#[test]
fn remote_speech_pcm_codec_validates_base64_and_converts_signed_little_endian_samples() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&(-32_768i16).to_le_bytes());
    bytes.extend_from_slice(&0i16.to_le_bytes());
    bytes.extend_from_slice(&32_767i16.to_le_bytes());
    let samples = decode_aiden_remote_pcm16_to_int16(&BASE64.encode(&bytes)).unwrap();
    assert_eq!(samples, vec![-32_768, 0, 32_767]);
    assert!(decode_aiden_remote_pcm16_to_int16("not base64").unwrap_err().to_string().contains("valid base64"));
    assert!(decode_aiden_remote_pcm16_to_int16(&BASE64.encode([1u8])).unwrap_err().to_string().contains("16-bit mono"));
}

/// ts: remote speech accepts the advertised 60-second PCM limit and rejects the next sample
#[test]
fn remote_speech_accepts_the_advertised_60_second_pcm_limit_and_rejects_the_next_sample() {
    let maximum_pcm = vec![0u8; AIDEN_REMOTE_MAX_PCM16_BYTES];
    let maximum_base64 = BASE64.encode(&maximum_pcm);
    assert_eq!(
        AIDEN_REMOTE_MAX_PCM16_BYTES,
        AIDEN_REMOTE_SPEECH_SAMPLE_RATE as usize * 2 * AIDEN_REMOTE_MAX_SPEECH_SECONDS
    );
    assert_eq!(maximum_base64.len(), AIDEN_REMOTE_MAX_PCM16_BASE64_LENGTH);
    assert_eq!(decode_aiden_remote_pcm16_to_int16(&maximum_base64).unwrap().len(), AIDEN_REMOTE_MAX_PCM16_BYTES / 2);

    let too_large = BASE64.encode(vec![0u8; AIDEN_REMOTE_MAX_PCM16_BYTES + 2]);
    let err = decode_aiden_remote_pcm16_to_int16(&too_large).unwrap_err();
    match err {
        HostError::Service(svc) => assert_eq!(svc.code, ErrorCode::PayloadTooLarge),
        other => panic!("expected PayloadTooLarge, got {other:?}"),
    }

    let maximum_request = serde_json::to_string(&json!({
        "encoding": "pcm_s16le",
        "sampleRate": AIDEN_REMOTE_SPEECH_SAMPLE_RATE,
        "channels": 1,
        "pcmBase64": maximum_base64,
        "modelId": "parakeet-v3",
    }))
    .unwrap();
    assert!(maximum_request.len() <= AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES);
}

/// ts: remote speech lane serializes work, bounds admission, and recovers after failure
#[tokio::test]
async fn remote_speech_lane_serializes_work_bounds_admission_and_recovers_after_failure() {
    let lane = Arc::new(AidenRemoteSpeechLane::new(2));
    let gate = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    let order = Arc::new(Mutex::new(Vec::<String>::new()));

    let lane1 = Arc::clone(&lane);
    let gate1 = Arc::clone(&gate);
    let started1 = Arc::clone(&started);
    let order1 = Arc::clone(&order);
    let first = tokio::spawn(async move {
        lane1
            .run(|| async move {
                order1.lock().unwrap().push("first:start".into());
                started1.notify_one();
                gate1.notified().await;
                order1.lock().unwrap().push("first:fail".into());
                Err::<String, HostError>(HostError::msg("expected failure"))
            })
            .await
    });

    started.notified().await;

    let lane2 = Arc::clone(&lane);
    let order2 = Arc::clone(&order);
    let second = tokio::spawn(async move {
        lane2
            .run(|| async move {
                order2.lock().unwrap().push("second:start".into());
                Ok::<String, HostError>("second result".into())
            })
            .await
    });
    tokio::task::yield_now().await;

    let third = lane.run(|| async { Ok::<String, HostError>("must not start".into()) }).await;
    match third.unwrap_err() {
        HostError::Service(svc) => {
            assert_eq!(svc.code, ErrorCode::RateLimited);
            assert_eq!(svc.details.unwrap().get("retryAfterSeconds").and_then(aiden_json::Value::as_f64), Some(2.0));
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
    assert_eq!(*order.lock().unwrap(), vec!["first:start"]);

    gate.notify_one();
    assert!(first.await.unwrap().unwrap_err().to_string().contains("expected failure"));
    assert_eq!(second.await.unwrap().unwrap(), "second result");
    assert_eq!(*order.lock().unwrap(), vec!["first:start", "first:fail", "second:start"]);
    assert_eq!(lane.run(|| async { Ok::<String, HostError>("recovered".into()) }).await.unwrap(), "recovered");
}

/// ts: a successful Mac transcript survives local usage-store failure
#[tokio::test]
async fn a_successful_mac_transcript_survives_local_usage_store_failure() {
    let usage_writes = Arc::new(AtomicUsize::new(0));
    let uw = Arc::clone(&usage_writes);
    let transcript = complete_aiden_remote_speech_transcription(
        vec![0.0f32],
        "parakeet-v3",
        |_, _| async { Ok("Keep this transcript".into()) },
        move |_| {
            let uw = Arc::clone(&uw);
            async move {
                uw.fetch_add(1, Ordering::SeqCst);
                Err(HostError::msg("usage store unavailable"))
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(
        transcript,
        RemoteSpeechTranscript { text: "Keep this transcript".into(), model_id: "parakeet-v3".into() }
    );
    assert_eq!(usage_writes.load(Ordering::SeqCst), 1);
}

/// ts: a failed asynchronous Mac transcript preserves its original error when usage fails
#[tokio::test]
async fn a_failed_asynchronous_mac_transcript_preserves_its_original_error_when_usage_fails() {
    let usage_writes = Arc::new(AtomicUsize::new(0));
    let uw = Arc::clone(&usage_writes);
    let err = complete_aiden_remote_speech_transcription(
        "bounded-pcm",
        "parakeet-v3",
        |_, _| async { Err(HostError::msg("recognizer failed")) },
        move |_| {
            let uw = Arc::clone(&uw);
            async move {
                uw.fetch_add(1, Ordering::SeqCst);
                Err(HostError::msg("usage store unavailable"))
            }
        },
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("recognizer failed"));
    assert_eq!(usage_writes.load(Ordering::SeqCst), 1);
}

/// ts: remote speech status lists the pinned catalog with capabilities and passes a verify phase through
#[tokio::test]
async fn remote_speech_status_lists_the_pinned_catalog_with_capabilities_and_passes_a_verify_phase_through() {
    let portable_models = listed_models(None);
    let deps = MockDeps::new(portable_models);
    *deps.downloads.lock().unwrap() = vec![RemoteSpeechDownloadState {
        id: "whisper-turbo".into(),
        percentage: 100,
        phase: "verify".into(),
        status: "downloading".into(),
        error: None,
    }];
    let service = AidenRemoteSpeechServiceCore::new(Arc::clone(&deps) as Arc<dyn AidenRemoteSpeechDependencies>);
    let status = service.status().await.unwrap();
    let ids: Vec<&str> = status.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["parakeet-v3", "parakeet-v2", "canary-180m-flash", "whisper-turbo", "sense-voice", "moonshine-base-en",]
    );
    for m in &status.models {
        assert!(!m.languages.is_empty(), "{} languages", m.id);
        assert!(m.license.url.starts_with("https://"), "{} license", m.id);
        assert_eq!(m.installed, false);
    }
    assert_eq!(status.models[0].size_label, "487 MB");
    assert_eq!(
        status.models.iter().find(|m| m.id == "canary-180m-flash").unwrap().capabilities,
        RemoteSpeechCapabilities {
            auto_detect: false,
            language_hint: true,
            translate_to_english: true,
            max_window_seconds: None,
        }
    );
    assert_eq!(
        status.models.iter().find(|m| m.id == "whisper-turbo").unwrap().download,
        Some(RemoteSpeechDownloadState {
            id: "whisper-turbo".into(),
            percentage: 100,
            phase: "verify".into(),
            status: "downloading".into(),
            error: None,
        })
    );
    assert_eq!(status.models.iter().find(|m| m.id == "parakeet-v3").unwrap().download, None);

    // Validate against protocol/aiden-remote/v1/openapi.json SpeechStatus schema
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap();
    let protocol_dir = repo_root.join("protocol/aiden-remote/v1");
    let spec: Value =
        serde_json::from_str(&std::fs::read_to_string(protocol_dir.join("openapi.json")).unwrap()).unwrap();
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(protocol_dir.join("fixtures/contract.json")).unwrap()).unwrap();
    let schema = json!({
        "$ref": "#/components/schemas/SpeechStatus",
        "components": spec["components"],
    });
    let validator = jsonschema::validator_for(&schema).unwrap();
    let status_val = serde_json::to_value(&status).unwrap();
    assert!(
        validator.is_valid(&status_val),
        "status failed schema: {:?}",
        validator.iter_errors(&status_val).collect::<Vec<_>>()
    );
    assert!(validator.is_valid(&fixture["speechStatus"]));

    // Apple Silicon catalog adds Parakeet on Metal + 2 streaming models and recommends Parakeet on Metal.
    let apple_models =
        listed_models(Some(speech_models_for_host(SpeechModelHost { platform: "darwin", arch: "arm64" })));
    let apple_deps = MockDeps::new(apple_models);
    let apple_status =
        AidenRemoteSpeechServiceCore::new(apple_deps as Arc<dyn AidenRemoteSpeechDependencies>).status().await.unwrap();
    let rec: Vec<(&str, &str)> =
        apple_status.models.iter().filter(|m| m.recommended).map(|m| (m.id.as_str(), m.quant.as_str())).collect();
    assert_eq!(rec, vec![("parakeet-v3-metal", "Q8_0")]);
    assert_eq!(apple_status.models.len(), status.models.len() + 3);
    assert!(validator.is_valid(&serde_json::to_value(&apple_status).unwrap()));
}

/// ts: remote speech status reports the model Automatic actually uses
#[tokio::test]
async fn remote_speech_status_reports_the_model_automatic_actually_uses() {
    let deps = MockDeps::new(vec![make_model("parakeet-v3", false), make_model("whisper-turbo", true)]);
    let service = AidenRemoteSpeechServiceCore::new(Arc::clone(&deps) as Arc<dyn AidenRemoteSpeechDependencies>);

    assert_eq!(service.status().await.unwrap().selected_model_id.as_deref(), Some("whisper-turbo"));
    *deps.selected.lock().unwrap() = "parakeet-v3".into();
    assert_eq!(service.status().await.unwrap().selected_model_id.as_deref(), Some("whisper-turbo"));
    *deps.models.lock().unwrap() = vec![make_model("parakeet-v3", true), make_model("whisper-turbo", true)];
    assert_eq!(service.status().await.unwrap().selected_model_id.as_deref(), Some("parakeet-v3"));
    *deps.models.lock().unwrap() = vec![make_model("parakeet-v3", false)];
    assert_eq!(service.status().await.unwrap().selected_model_id, None);
}

/// ts: a phone transcription counts once as local dictation; a failed or silent one counts nothing
#[tokio::test]
async fn a_phone_transcription_counts_once_as_local_dictation_a_failed_or_silent_one_counts_nothing() {
    let mut m = make_model("parakeet-v3", true);
    m.recommended = true;
    let deps = MockDeps::new(vec![m]);
    *deps.selected.lock().unwrap() = "parakeet-v3".into();
    *deps.transcribe_result.lock().unwrap() = Err("recognizer failed".into());
    let service = AidenRemoteSpeechServiceCore::new(Arc::clone(&deps) as Arc<dyn AidenRemoteSpeechDependencies>);

    let req = json!({
        "encoding": "pcm_s16le",
        "sampleRate": 16000,
        "channels": 1,
        "modelId": "parakeet-v3",
        "pcmBase64": "AAA=",
    });
    assert!(service.transcribe(&req).await.unwrap_err().to_string().contains("recognizer failed"));
    assert!(deps.analytics.lock().unwrap().is_empty());

    *deps.transcribe_result.lock().unwrap() = Ok("   ".into());
    service.transcribe(&req).await.unwrap();
    assert!(deps.analytics.lock().unwrap().is_empty());

    *deps.transcribe_result.lock().unwrap() = Ok("Hello".into());
    service.transcribe(&req).await.unwrap();
    assert_eq!(*deps.analytics.lock().unwrap(), vec![("voice_used".into(), "dictation".into(), "local".into())]);
}

/// Rust-only: `void downloadModel(id)`. The reply says the download started; it never waits for it.
#[tokio::test]
async fn starting_a_download_replies_before_the_download_settles() {
    struct SlowDownload(Arc<MockDeps>, Arc<Notify>);
    impl AidenRemoteSpeechDependencies for SlowDownload {
        fn get_local_voice_model(&self) -> BoxFut<'_, HostResult<String>> {
            self.0.get_local_voice_model()
        }
        fn set_local_voice_model(&self, model_id: String) -> BoxFut<'_, HostResult<()>> {
            self.0.set_local_voice_model(model_id)
        }
        fn list_models(&self) -> Vec<RemoteSpeechModel> {
            self.0.list_models()
        }
        fn local_model_download_states(&self) -> BoxFut<'_, Vec<RemoteSpeechDownloadState>> {
            self.0.local_model_download_states()
        }
        fn download_model(&self, id: String) -> BoxFut<'_, HostResult<()>> {
            Box::pin(async move {
                self.0.downloads.lock().unwrap().push(RemoteSpeechDownloadState {
                    id: id.clone(),
                    percentage: 0,
                    phase: "download".into(),
                    status: "downloading".into(),
                    error: None,
                });
                self.1.notified().await;
                self.0.downloads.lock().unwrap().clear();
                self.0.download_model(id).await
            })
        }
        fn cancel_download(&self, id: &str) -> bool {
            self.0.cancel_download(id)
        }
        fn delete_model(&self, id: String) -> BoxFut<'_, HostResult<()>> {
            self.0.delete_model(id)
        }
        fn engine_status(&self) -> BoxFut<'_, HostResult<RemoteSpeechEngineStatus>> {
            self.0.engine_status()
        }
        fn release_recognizer(&self, id: String) -> BoxFut<'_, HostResult<()>> {
            self.0.release_recognizer(id)
        }
        fn transcribe_pcm16_base64(&self, pcm: String, id: String) -> BoxFut<'_, HostResult<String>> {
            self.0.transcribe_pcm16_base64(pcm, id)
        }
        fn record_usage(&self, record: RemoteSpeechUsageRecord) -> BoxFut<'_, HostResult<()>> {
            self.0.record_usage(record)
        }
    }

    let (deps, finish) = (MockDeps::new(vec![make_model("parakeet-v3", false)]), Arc::new(Notify::new()));
    let service = AidenRemoteSpeechServiceCore::new(Arc::new(SlowDownload(Arc::clone(&deps), Arc::clone(&finish))));
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), service.start_download("parakeet-v3"))
        .await
        .expect("the reply does not wait for the download")
        .unwrap();
    assert_eq!(status.models[0].download.as_ref().map(|d| d.status.as_str()), Some("downloading"));
    // A second request joins the running download.
    service.start_download("parakeet-v3").await.unwrap();
    assert_eq!(deps.downloads.lock().unwrap().len(), 1);

    finish.notify_one();
    while !deps.models.lock().unwrap()[0].installed {
        tokio::task::yield_now().await;
    }
    assert_eq!(service.status().await.unwrap().models[0].download, None);
}
