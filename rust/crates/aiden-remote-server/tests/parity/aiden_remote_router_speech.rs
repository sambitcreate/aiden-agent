//! port-of: main/services/aiden-remote-router.test.ts
//!
//! The `/speech*` route cases of the router suite, over the real router.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_remote_host::error::HostResult;
use aiden_remote_host::state::DeviceType;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::Capability;
use aiden_remote_server::router::{BodySource, Router, RouterDeps, RouterExtensions};
use aiden_remote_server::speech::{
    AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES, AidenRemoteSpeechDependencies, AidenRemoteSpeechServiceCore,
};
use aiden_remote_server::sse::SseTiming;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pretty_assertions::assert_eq;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::aiden_remote_speech::{MockDeps, make_model};
use crate::support::{App, Auth, CountingRandom, FakeDevices, error_code};

/// An installed `parakeet-v3` that hears "Hello from the Mac".
pub fn speech_service() -> (AidenRemoteSpeechServiceCore, Arc<MockDeps>) {
    let deps = MockDeps::new(vec![make_model("parakeet-v3", true)]);
    *deps.transcribe_result.lock().unwrap() = Ok("Hello from the Mac".to_owned());
    (AidenRemoteSpeechServiceCore::new(Arc::clone(&deps) as Arc<dyn AidenRemoteSpeechDependencies>), deps)
}

/// The router with `/speech*` served by an installed `parakeet-v3` (TS `fixture`'s fake speech).
fn speech_router(capabilities: Vec<Capability>, speech: bool) -> (Router, Arc<MockDeps>) {
    let (service, deps) = speech_service();
    let router = Router::new(RouterDeps {
        instance_id: "instance-1".to_owned(),
        display_name: Arc::new(|| "Studio Mac".to_owned()),
        app_version: "test".to_owned(),
        platform: Some("mac".to_owned()),
        host_platform: "darwin",
        host_kind: "desktop",
        connection_mode: Arc::new(|| "lan".to_owned()),
        devices: Arc::new(FakeDevices {
            auth: Auth::Valid,
            device_id: "device-1".to_owned(),
            device_type: DeviceType::Iphone,
            capabilities,
            accepts_bot: false,
            accepts_progress: false,
            blocked: AtomicBool::new(false),
            calls: Arc::new(Mutex::new(Vec::new())),
        }),
        pairing: None,
        chats: None,
        streams: None,
        workspaces: None,
        models: None,
        usage: None,
        now: Arc::new(|| 10_000),
        random: Arc::new(CountingRandom::default()),
        log: Arc::new(|_| {}),
        sse: SseTiming::default(),
        shutdown: CancellationToken::new(),
    })
    .with_extensions(RouterExtensions { speech: speech.then(|| Arc::new(service)), ..RouterExtensions::default() });
    (router, deps)
}

pub fn transcription_body(pcm: &[u8]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "encoding": "pcm_s16le",
        "sampleRate": 16_000,
        "channels": 1,
        "pcmBase64": BASE64.encode(pcm),
        "modelId": "parakeet-v3",
    }))
    .unwrap()
}

/// `(status, error code)` of a transcription upload.
async fn upload(router: &Router, payload: Vec<u8>, encoding: Option<&str>) -> (u16, Option<String>) {
    let mut request =
        App::authed("POST", "/speech/transcriptions").header("content-type", "application/json").raw_body(payload);
    if let Some(encoding) = encoding {
        request = request.header("content-encoding", encoding);
    }
    let reply = router.handle(request).await;
    (reply.status, (reply.status >= 400).then(|| error_code(&reply)))
}

async fn advertises_gzip_speech(router: &Router) -> bool {
    let reply = router.handle(App::authed("GET", "/server")).await;
    assert_eq!(reply.status, 200);
    let server = reply.json().unwrap();
    let features = server.get("features").and_then(aiden_json::Value::as_array).unwrap();
    features.iter().any(|feature| feature.as_str() == Some("speech-request-gzip-v1"))
}

fn gzip_member(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// ts: paired clients can inspect and use bounded Mac transcription without exposing it to read-only devices
#[tokio::test]
async fn paired_clients_can_inspect_and_use_bounded_mac_transcription_without_exposing_it_to_read_only_devices() {
    let (router, deps) = speech_router(vec![Capability::ServerRead, Capability::ChatWrite], true);
    let status = router.handle(App::authed("GET", "/speech")).await;
    assert_eq!(status.status, 200);
    let status = status.json().unwrap();
    let input = status.get("input").unwrap();
    assert_eq!(input.get("partialResults").and_then(aiden_json::Value::as_bool), Some(false));

    let transcription = router
        .handle(
            App::authed("POST", "/speech/transcriptions")
                .header("content-type", "application/json")
                .raw_body(transcription_body(&[0, 0])),
        )
        .await;
    assert_eq!(transcription.status, 200);
    assert_eq!(
        transcription.json().unwrap(),
        aiden_json::json!({ "text": "Hello from the Mac", "modelId": "parakeet-v3" })
    );
    assert_eq!(deps.calls.load(Ordering::SeqCst), 1);

    let maximum = transcription_body(&vec![0; 16_000 * 2 * 60]);
    assert!(maximum.len() <= AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES);
    assert_eq!(upload(&router, maximum, None).await, (200, None));
    assert_eq!(upload(&router, vec![b'x'; AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES + 1], None).await.0, 413);

    let (read_only, deps) = speech_router(vec![Capability::ServerRead], true);
    assert_eq!(upload(&read_only, b"{}".to_vec(), None).await, (403, Some("capability_denied".to_owned())));
    // Every other mutation is refused the same way, and none reaches the service.
    for (method, path) in [
        ("PATCH", "/speech"),
        ("POST", "/speech/models/parakeet-v3/download"),
        ("DELETE", "/speech/models/parakeet-v3/download"),
        ("DELETE", "/speech/models/parakeet-v3"),
    ] {
        let request = App::authed(method, path)
            .header("content-type", "application/json")
            .raw_body(br#"{"modelId":"parakeet-v3"}"#.to_vec());
        let reply = read_only.handle(request).await;
        assert_eq!((reply.status, error_code(&reply)), (403, "capability_denied".to_owned()), "{method} {path}");
    }
    assert_eq!(deps.calls.load(Ordering::SeqCst), 0);
    assert_eq!(*deps.selected.lock().unwrap(), "");
    assert!(deps.models.lock().unwrap()[0].installed);
}

/// ts: speech request gzip is advertised and accepts only one bounded member
#[tokio::test]
async fn speech_request_gzip_is_advertised_and_accepts_only_one_bounded_member() {
    let (router, deps) = speech_router(vec![Capability::ServerRead, Capability::ChatWrite], true);
    let body = transcription_body(&[0, 0]);
    let gzip = gzip_member(&body);
    assert!(advertises_gzip_speech(&router).await);

    assert_eq!(upload(&router, body.clone(), None).await, (200, None));
    assert_eq!(upload(&router, body, Some("identity")).await, (200, None));
    assert_eq!(upload(&router, gzip.clone(), Some("gzip")).await, (200, None));
    assert_eq!(deps.calls.load(Ordering::SeqCst), 3);

    let oversized_decoded = gzip_member(&vec![b' '; AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES + 1]);
    assert!(oversized_decoded.len() < AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES);
    let with_tail = |tail: &[u8]| [gzip.as_slice(), tail].concat();
    let zeroed_trailer = [&gzip[..gzip.len() - 8], &[0; 8]].concat();
    let rejected: Vec<(&str, Vec<u8>, &str, u16, &str)> = vec![
        ("br", b"{}".to_vec(), "br", 415, "invalid_request"),
        ("two codings", gzip.clone(), "gzip, identity", 415, "invalid_request"),
        ("not gzip", b"not gzip".to_vec(), "gzip", 400, "invalid_request"),
        ("trailing bytes", with_tail(b"trailing"), "gzip", 400, "invalid_request"),
        ("two members", with_tail(&gzip_member(b"{}")), "gzip", 400, "invalid_request"),
        ("zeroed trailer", zeroed_trailer, "gzip", 400, "invalid_request"),
        ("oversized decoded", oversized_decoded, "gzip", 413, "payload_too_large"),
        ("oversized encoded", vec![b'A'; AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES + 1], "gzip", 413, "payload_too_large"),
    ];
    for (name, payload, encoding, status, error) in rejected {
        assert_eq!(upload(&router, payload, Some(encoding)).await, (status, Some(error.to_owned())), "{name}");
    }
    assert_eq!(deps.calls.load(Ordering::SeqCst), 3);
}

/// ts: hosts without speech do not advertise gzip speech requests
#[tokio::test]
async fn hosts_without_speech_do_not_advertise_gzip_speech_requests() {
    let (router, _deps) = speech_router(vec![Capability::ServerRead], false);
    assert!(!advertises_gzip_speech(&router).await);
}

/// A declared upload whose bytes never arrive: reading it is the failure.
struct NeverSentBody(Arc<AtomicBool>);

impl BodySource for NeverSentBody {
    fn read(&mut self, _limit: usize) -> BoxFut<'_, HostResult<Vec<u8>>> {
        self.0.store(true, Ordering::SeqCst);
        Box::pin(std::future::pending())
    }
}

/// ts: speech transcription authenticates before buffering its larger request body
#[tokio::test]
async fn speech_transcription_authenticates_before_buffering_its_larger_request_body() {
    let (router, deps) = speech_router(vec![Capability::ChatWrite], true);
    let read = Arc::new(AtomicBool::new(false));
    let mut request = App::anon("POST", "/speech/transcriptions")
        .header("aiden-protocol-version", "1")
        .header("content-type", "application/json")
        .header("content-length", &(AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES + 1).to_string());
    request.body = Box::new(NeverSentBody(Arc::clone(&read)));
    let reply = tokio::time::timeout(std::time::Duration::from_secs(20), router.handle(request))
        .await
        .expect("an unauthenticated upload settles without its body");
    assert_eq!(reply.status, 401);
    assert_eq!(error_code(&reply), "authentication_required");
    assert!(!read.load(Ordering::SeqCst));
    assert_eq!(deps.calls.load(Ordering::SeqCst), 0);
}

struct CountingReadAloudHost {
    called: Arc<std::sync::atomic::AtomicUsize>,
}

impl aiden_remote_server::read_aloud::RemoteReadAloudHost for CountingReadAloudHost {
    fn status(
        &self,
        _authority: Option<Arc<dyn aiden_tts::remote_tts::RemoteTtsAuthority>>,
    ) -> BoxFut<'_, HostResult<aiden_json::Value>> {
        self.called.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(aiden_json::json!({
                "enabled": true,
                "ready": true,
                "settingsRevision": "revision",
                "source": null,
                "job": null
            }))
        })
    }

    fn start(
        &self,
        _authority: Arc<dyn aiden_tts::remote_tts::RemoteTtsAuthority>,
        _body: aiden_json::Value,
    ) -> BoxFut<'_, HostResult<aiden_json::Value>> {
        self.called.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Err(aiden_remote_host::HostError::service(
                aiden_remote_proto::ErrorCode::InternalError,
                "should not reach synthesis",
                500,
            ))
        })
    }

    fn read(
        &self,
        _authority: Arc<dyn aiden_tts::remote_tts::RemoteTtsAuthority>,
        _job_id: String,
        _segment: usize,
        _offset: usize,
    ) -> BoxFut<'_, HostResult<aiden_json::Value>> {
        self.called.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Err(aiden_remote_host::HostError::service(
                aiden_remote_proto::ErrorCode::InternalError,
                "should not read audio",
                500,
            ))
        })
    }

    fn stop(
        &self,
        _authority: Arc<dyn aiden_tts::remote_tts::RemoteTtsAuthority>,
        _body: aiden_json::Value,
    ) -> HostResult<aiden_json::Value> {
        self.called.fetch_add(1, Ordering::SeqCst);
        Ok(aiden_json::json!({ "ok": true }))
    }
}

/// ts: Read Aloud authenticates before parsing, checks Bot access and never exposes setup writes
#[tokio::test]
async fn read_aloud_authenticates_before_parsing_checks_bot_access_and_never_exposes_setup_writes() {
    let called = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let read_aloud: Arc<dyn aiden_remote_server::read_aloud::RemoteReadAloudHost> =
        Arc::new(CountingReadAloudHost { called: Arc::clone(&called) });

    let app = App::new(crate::support::Options {
        capabilities: vec!["server:read", "chat:read", "chat:write"],
        read_aloud: Some(Arc::clone(&read_aloud)),
        ..Default::default()
    })
    .await;

    let unauthenticated =
        app.router.handle(App::anon("POST", "/chats/chat-1/read-aloud").raw_body(b"bad-json".to_vec())).await;
    assert_eq!(unauthenticated.status, 400);
    assert_eq!(called.load(Ordering::SeqCst), 0);

    let status = app.router.handle(App::authed("GET", "/read-aloud")).await;
    assert_eq!(status.status, 200);
    let server = app.router.handle(App::authed("GET", "/server")).await.json().unwrap();
    let features = server.get("features").and_then(aiden_json::Value::as_array).unwrap();
    assert!(features.iter().any(|f| f.as_str() == Some("tts-v1")));

    let before = called.load(Ordering::SeqCst);
    let patch =
        app.router.handle(App::authed("PATCH", "/read-aloud").json(&aiden_json::json!({ "enabled": true }))).await;
    assert_eq!(patch.status, 404);
    let chat_patch = app
        .router
        .handle(App::authed("PATCH", "/chats/chat-1/read-aloud").json(&aiden_json::json!({ "enabled": true })))
        .await;
    assert_eq!(chat_patch.status, 404);
    assert_eq!(called.load(Ordering::SeqCst), before);

    let bot_app = App::new(crate::support::Options {
        capabilities: vec!["chat:read", "chat:write"],
        read_aloud: Some(read_aloud),
        ..Default::default()
    })
    .await;
    let bot_chat = bot_app
        .store
        .create(aiden_chats::store::NewChat { bot_id: Some("bot-1".to_owned()), ..Default::default() })
        .unwrap();
    let bot_chat_id = bot_chat.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    let before = called.load(Ordering::SeqCst);
    for path in [format!("/chats/{bot_chat_id}/read-aloud"), format!("/chats/{bot_chat_id}/read-aloud/audio/job-1/0/0")]
    {
        assert_eq!(bot_app.router.handle(App::authed("GET", &path)).await.status, 404);
    }
    assert_eq!(called.load(Ordering::SeqCst), before);
}
