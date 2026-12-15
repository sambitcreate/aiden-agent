//! port-of: main/services/aiden-remote-router.test.ts
//!
//! `/live*` over the real router.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::json;
use aiden_live::gemini_live::protocol::GeminiLiveProtocolEvent;
use aiden_live::remote_live_voice::AidenRemoteLiveVoiceService;
use aiden_remote_host::state::DeviceType;
use aiden_remote_proto::Capability;
use aiden_remote_server::router::{Router, RouterDeps, RouterExtensions};
use aiden_remote_server::sse::SseTiming;
use tokio_util::sync::CancellationToken;

use super::Harness;
use crate::support::{App, Auth, CountingRandom, FakeDevices, error_code};

fn live_router(
    capabilities: &[Capability],
    device_type: DeviceType,
    live: Option<&AidenRemoteLiveVoiceService>,
) -> Router {
    Router::new(RouterDeps {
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
            device_type,
            capabilities: capabilities.to_vec(),
            accepts_bot: false,
            accepts_progress: true,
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
    .with_extensions(RouterExtensions {
        live_voice: live.map(|service| Arc::new(service.clone())),
        ..RouterExtensions::default()
    })
}

/// ts: live:voice is offered to phones while Live is wired, and a holder relays a call's audio, stills and events
#[tokio::test]
async fn live_voice_is_offered_to_phones_while_live_is_wired_and_a_holder_relays_a_call() {
    let h = Harness::new(|opts| opts.create_session_id = None);
    for (device_type, wired, offered, negotiated) in [
        (DeviceType::Iphone, true, true, 200),
        (DeviceType::Android, true, true, 200),
        (DeviceType::Mac, true, false, 403),
        (DeviceType::Iphone, false, false, 404),
    ] {
        let case = format!("{device_type:?} wired={wired}");
        let router =
            live_router(&[Capability::ServerRead, Capability::ChatRead], device_type, wired.then_some(&h.service));
        let server = router.handle(App::authed("GET", "/server")).await.json().unwrap();
        let list = |key: &str| -> Vec<String> {
            let values = server.get(key).and_then(aiden_json::Value::as_array).unwrap();
            values.iter().filter_map(|value| value.as_str().map(str::to_owned)).collect()
        };
        assert_eq!(list("serverCapabilities").iter().any(|token| token == "live:voice"), offered, "{case}");
        assert!(!list("features").iter().any(|token| token.contains("live")), "no feature token is spent on it");
        let status = router.handle(App::authed("GET", "/live")).await;
        assert_eq!(status.status, if wired { 403 } else { 404 }, "the routes need the negotiated grant");
        let negotiate = App::authed("POST", "/device/capabilities").json(&json!({ "accepts": ["live:voice"] }));
        assert_eq!(router.handle(negotiate).await.status, negotiated, "{case}");
    }

    let holder = [Capability::ServerRead, Capability::LiveVoice];
    let refused = live_router(&holder, DeviceType::Mac, Some(&h.service)).handle(App::authed("GET", "/live")).await;
    assert_eq!((refused.status, error_code(&refused).as_str()), (403, "capability_denied"));

    let phone = live_router(&holder, DeviceType::Iphone, Some(&h.service));
    let status = phone.handle(App::authed("GET", "/live")).await;
    assert_eq!(status.json().unwrap(), json!({ "available": true, "camera": true, "maxDurationSeconds": 900 }));
    assert_eq!(phone.handle(App::authed("GET", "/live?model=any")).await.status, 400);
    let choosy = phone.handle(App::authed("POST", "/live/sessions").json(&json!({ "model": "any" }))).await;
    assert_eq!(choosy.status, 400, "a phone cannot pick the model or voice");
    let started = phone.handle(App::authed("POST", "/live/sessions").json(&json!({}))).await;
    assert_eq!(started.status, 201);
    let session = started.json().unwrap();
    let session_id = session.get("sessionId").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    let max_bytes = session.get("input").and_then(|input| input.get("maxBytesPerPost")).unwrap().as_f64().unwrap();
    let at = |part: &str| format!("/live/sessions/{session_id}{part}");
    let post = |part: &str, media: &str, body: Vec<u8>| {
        App::authed("POST", &at(part)).header("content-type", media).raw_body(body)
    };

    let wrong_type = phone.handle(App::authed("POST", &at("/audio")).json(&json!({}))).await;
    assert_eq!(wrong_type.status, 415);
    let too_long = vec![0; max_bytes as usize + 1_280];
    let too_long = phone.handle(post("/audio", "application/octet-stream", too_long)).await;
    assert_eq!((too_long.status, error_code(&too_long).as_str()), (413, "payload_too_large"));
    h.settle().await;
    h.protocols.lock().unwrap()[0].emit(GeminiLiveProtocolEvent::Ready);
    let audio = phone.handle(post("/audio", "application/octet-stream", vec![0; 1_280 * 2])).await;
    assert_eq!(audio.status, 204);
    h.advance(80, 40);
    let sent: Vec<usize> = h.protocols.lock().unwrap()[0].audio.lock().unwrap().iter().map(Vec::len).collect();
    assert_eq!(sent, [1_280, 1_280], "the host paces whole chunks to the provider");

    let still = vec![0xff, 0xd8, 1, 2, 3, 0xff, 0xd9];
    assert_eq!(phone.handle(post("/frames", "image/jpeg", still.clone())).await.status, 204);
    assert_eq!(*h.protocols.lock().unwrap()[0].frames.lock().unwrap(), [still]);

    assert_eq!(phone.handle(App::authed("DELETE", &at(""))).await.status, 204);
    let events = phone.handle(App::authed("GET", &at("/events"))).await;
    assert_eq!(events.status, 200);
    let media = events.headers.iter().find(|(name, _)| name == "content-type").map(|(_, value)| value.as_str());
    assert!(media.is_some_and(|value| value.starts_with("text/event-stream")));
    let aiden_remote_server::http::ReplyBody::Sse(mut body) = events.body else { panic!("not an event stream") };
    let mut text = String::new();
    while let Some(frame) = tokio::time::timeout(Duration::from_secs(5), body.next_frame()).await.unwrap() {
        text.push_str(std::str::from_utf8(&frame).unwrap());
    }
    assert!(!body.was_aborted());
    assert_eq!(
        text,
        "event: ready\ndata: {\"type\":\"ready\"}\n\nevent: ended\ndata: {\"type\":\"ended\",\"reason\":\"user\"}\n\n"
    );
    assert_eq!(h.protocols.lock().unwrap()[0].stopped().as_deref(), Some("user"));

    let gone = phone.handle(post("/audio", "application/octet-stream", vec![0; 1_280])).await;
    assert_eq!((gone.status, error_code(&gone).as_str()), (410, "stream_gone"), "an ended call takes no more audio");
    h.service.close();
}
