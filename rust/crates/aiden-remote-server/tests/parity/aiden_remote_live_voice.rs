//! port-of: main/services/aiden-remote-live-voice.test.ts
//!
//! The call relay. `router_case` holds the `/live*` case of the router suite.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::json;
use aiden_live::gemini_live::protocol::{
    GeminiLiveProtocolErrorCode, GeminiLiveProtocolEvent, GeminiLiveProtocolState,
};
use aiden_live::live_session_bus::BoxFuture;
use aiden_live::remote_live_voice::{
    AIDEN_REMOTE_LIVE_VOICE_PACE_MS, AidenRemoteLiveVoiceAuthority, AidenRemoteLiveVoiceCredential,
    AidenRemoteLiveVoiceEndReason, AidenRemoteLiveVoiceEvent, AidenRemoteLiveVoiceOptions,
    AidenRemoteLiveVoiceProtocolInput, AidenRemoteLiveVoiceProtocolPort, AidenRemoteLiveVoicePull,
    AidenRemoteLiveVoiceScheduler, AidenRemoteLiveVoiceService, AidenRemoteLiveVoiceStatus,
    AidenRemoteLiveVoiceSubscription, AidenRemoteLiveVoiceUnavailableReason, parse_aiden_remote_live_voice_event,
};
use aiden_remote_server::live_voice::{LiveVoiceRoute, live_voice_route};
use tokio::sync::oneshot;

mod router_case;

struct GatedProtocol {
    started: Arc<AtomicBool>,
    stopped: Mutex<Option<String>>,
    audio: Mutex<Vec<Vec<u8>>>,
    frames: Mutex<Vec<Vec<u8>>>,
    emit: Arc<dyn Fn(GeminiLiveProtocolEvent) + Send + Sync>,
    start_gate: Mutex<Option<oneshot::Receiver<()>>>,
}

impl GatedProtocol {
    fn new(emit: Arc<dyn Fn(GeminiLiveProtocolEvent) + Send + Sync>, gate: Option<oneshot::Receiver<()>>) -> Arc<Self> {
        Arc::new(Self {
            started: Arc::new(AtomicBool::new(false)),
            stopped: Mutex::new(None),
            audio: Mutex::new(Vec::new()),
            frames: Mutex::new(Vec::new()),
            emit,
            start_gate: Mutex::new(gate),
        })
    }

    fn emit(&self, event: GeminiLiveProtocolEvent) {
        (self.emit)(event);
    }

    fn stopped(&self) -> Option<String> {
        self.stopped.lock().unwrap().clone()
    }
}

impl AidenRemoteLiveVoiceProtocolPort for GatedProtocol {
    fn start(&self) -> BoxFuture<Result<(), String>> {
        let gate = self.start_gate.lock().unwrap().take();
        let started = Arc::clone(&self.started);
        Box::pin(async move {
            if let Some(rx) = gate {
                let _ = rx.await;
            }
            started.store(true, Ordering::SeqCst);
            Ok(())
        })
    }

    fn send_audio(&self, pcm: &[u8]) -> Result<(), String> {
        if !self.started.load(Ordering::SeqCst) {
            return Err("sendAudio before start".to_owned());
        }
        self.audio.lock().unwrap().push(pcm.to_vec());
        Ok(())
    }

    fn send_jpeg(&self, jpeg: &[u8]) {
        self.frames.lock().unwrap().push(jpeg.to_vec());
    }

    fn stop(&self, reason: &str) {
        *self.stopped.lock().unwrap() = Some(reason.to_owned());
    }
}

struct ManualScheduler {
    tick: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
}

impl AidenRemoteLiveVoiceScheduler for ManualScheduler {
    fn every(&self, _interval_ms: u64, callback: Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn() + Send + Sync> {
        *self.tick.lock().unwrap() = Some(Arc::clone(&callback));
        let tick = Arc::clone(&self.tick);
        Arc::new(move || {
            let mut slot = tick.lock().unwrap();
            if slot.as_ref().is_some_and(|current| Arc::ptr_eq(current, &callback)) {
                *slot = None;
            }
        })
    }
}

struct TestAuthority {
    device_id: String,
    current: AtomicBool,
}

impl TestAuthority {
    fn new(device_id: &str) -> Arc<Self> {
        Arc::new(Self { device_id: device_id.to_owned(), current: AtomicBool::new(true) })
    }

    fn revoke(&self) {
        self.current.store(false, Ordering::SeqCst);
    }
}

impl AidenRemoteLiveVoiceAuthority for TestAuthority {
    fn device_id(&self) -> String {
        self.device_id.clone()
    }
    fn current(&self) -> bool {
        self.current.load(Ordering::SeqCst)
    }
}

struct Harness {
    service: AidenRemoteLiveVoiceService,
    protocols: Arc<Mutex<Vec<Arc<GatedProtocol>>>>,
    keys: Arc<Mutex<Vec<String>>>,
    now: Arc<Mutex<i64>>,
    tick: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
}

impl Harness {
    fn new(configure: impl FnOnce(&mut AidenRemoteLiveVoiceOptions)) -> Self {
        let now = Arc::new(Mutex::new(1_000_000_i64));
        let tick: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = Arc::new(Mutex::new(None));
        let protocols = Arc::new(Mutex::new(Vec::<Arc<GatedProtocol>>::new()));
        let keys = Arc::new(Mutex::new(Vec::<String>::new()));
        let ids = Arc::new(AtomicUsize::new(0));

        let p_clone = Arc::clone(&protocols);
        let k_clone = Arc::clone(&keys);
        let now_clone = Arc::clone(&now);
        let tick_clone = Arc::clone(&tick);

        let mut opts = AidenRemoteLiveVoiceOptions::new(
            || Box::pin(async { true }),
            || Box::pin(async { AidenRemoteLiveVoiceCredential::ApiKey("local-test-key".to_owned()) }),
            move |input: AidenRemoteLiveVoiceProtocolInput| {
                k_clone.lock().unwrap().push(input.api_key);
                let proto = GatedProtocol::new(input.on_event, None);
                p_clone.lock().unwrap().push(Arc::clone(&proto));
                Box::pin(async move { Ok(proto as Arc<dyn AidenRemoteLiveVoiceProtocolPort>) })
            },
        );
        opts.camera = Some(Arc::new(|| true));
        opts.now = Some(Arc::new(move || *now_clone.lock().unwrap()));
        opts.scheduler = Some(Arc::new(ManualScheduler { tick: tick_clone }));
        opts.create_session_id = Some(Arc::new(move || {
            let n = ids.fetch_add(1, Ordering::SeqCst) + 1;
            format!("live_{n:020}")
        }));
        configure(&mut opts);
        let service = AidenRemoteLiveVoiceService::new(opts);
        Self { service, protocols, keys, now, tick }
    }

    fn advance(&self, ms: i64, step: i64) {
        let end = *self.now.lock().unwrap() + ms;
        while *self.now.lock().unwrap() < end {
            {
                let mut now = self.now.lock().unwrap();
                *now = (*now + step).min(end);
            }
            let cb = self.tick.lock().unwrap().clone();
            if let Some(cb) = cb {
                cb();
            }
        }
    }

    async fn settle(&self) {
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn chunks(count: usize) -> Vec<u8> {
    (0..1_280 * count).map(|index| (index % 251) as u8).collect()
}

struct Drain {
    sub: AidenRemoteLiveVoiceSubscription,
}

impl Drain {
    fn new(
        service: &AidenRemoteLiveVoiceService,
        who: &Arc<dyn AidenRemoteLiveVoiceAuthority>,
        session_id: &str,
    ) -> Self {
        let sub = service.subscribe(who, session_id, Arc::new(|| {})).unwrap();
        Self { sub }
    }

    fn take(&mut self) -> Vec<AidenRemoteLiveVoiceEvent> {
        let pull = self.sub.pull();
        for event in &pull.events {
            let wire = event.to_value();
            parse_aiden_remote_live_voice_event(&wire).expect("relay event must pass phone-side wire parser");
        }
        pull.events
    }

    fn pull(&mut self) -> AidenRemoteLiveVoicePull {
        self.sub.pull()
    }
}

/// ts: reports why Live is unavailable without opening a session
#[tokio::test]
async fn reports_why_live_is_unavailable_without_opening_a_session() {
    let off = Harness::new(|opts| {
        opts.enabled = Arc::new(|| Box::pin(async { false }));
    });
    assert_eq!(
        off.service.status().await,
        AidenRemoteLiveVoiceStatus::Unavailable {
            reason: AidenRemoteLiveVoiceUnavailableReason::Disabled,
            message: "Aiden Live is turned off on your computer.".to_owned(),
        }
    );

    let oauth = Harness::new(|opts| {
        opts.credential = Arc::new(|| {
            Box::pin(async {
                AidenRemoteLiveVoiceCredential::Reason(AidenRemoteLiveVoiceUnavailableReason::GoogleOauthUnsupported)
            })
        });
    });
    let status = oauth.service.status().await;
    assert!(matches!(
        status,
        AidenRemoteLiveVoiceStatus::Unavailable {
            reason: AidenRemoteLiveVoiceUnavailableReason::GoogleOauthUnsupported,
            ..
        }
    ));
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let err = oauth.service.start(Arc::clone(&who), &json!({})).await.unwrap_err();
    assert_eq!(err.code, "capability_denied");
    assert_eq!(oauth.protocols.lock().unwrap().len(), 0);

    let throwing = Harness::new(|opts| {
        opts.credential = Arc::new(|| {
            Box::pin(async {
                AidenRemoteLiveVoiceCredential::Reason(AidenRemoteLiveVoiceUnavailableReason::Unavailable)
            })
        });
    });
    assert_eq!(
        throwing.service.status().await,
        AidenRemoteLiveVoiceStatus::Unavailable {
            reason: AidenRemoteLiveVoiceUnavailableReason::Unavailable,
            message: "Live is unavailable on your computer right now.".to_owned(),
        }
    );
}

/// ts: starts a call only from an empty request and connects with the computer's own key
#[tokio::test]
async fn starts_a_call_only_from_an_empty_request_and_connects_with_the_computers_own_key() {
    let h = Harness::new(|_| {});
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let err = h.service.start(Arc::clone(&who), &json!({ "model": "anything" })).await.unwrap_err();
    assert_eq!(err.code, "invalid_request");
    assert_eq!(h.protocols.lock().unwrap().len(), 0);

    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    assert_eq!(started.input_sample_rate, 16_000);
    assert_eq!(started.output_sample_rate, 24_000);
    assert_eq!(started.input_max_bytes_per_post % 1_280, 0);
    h.settle().await;
    assert_eq!(*h.keys.lock().unwrap(), vec!["local-test-key"]);
    assert!(h.protocols.lock().unwrap()[0].started.load(Ordering::SeqCst));
}

/// ts: paces microphone audio and never feeds the provider faster than it allows
#[tokio::test]
async fn paces_microphone_audio_and_never_feeds_the_provider_faster_than_it_allows() {
    let h = Harness::new(|_| {});
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    h.settle().await;
    for _ in 0..5 {
        h.service.send_audio(&who, &started.session_id, &chunks(10)).unwrap();
    }
    h.advance(1_000, AIDEN_REMOTE_LIVE_VOICE_PACE_MS as i64);
    let proto = Arc::clone(&h.protocols.lock().unwrap()[0]);
    {
        let sent = proto.audio.lock().unwrap();
        assert!(!sent.is_empty() && sent.len() <= 29, "sent {} chunks", sent.len());
        assert!(sent.iter().all(|c| c.len() == 1_280));
        let bytes_per_second: usize = sent.iter().map(Vec::len).sum();
        assert!(bytes_per_second <= 38_400, "{bytes_per_second}");
    }
    h.advance(2_000, AIDEN_REMOTE_LIVE_VOICE_PACE_MS as i64);
    assert_eq!(proto.audio.lock().unwrap().len(), 6);

    for second in 0..3 {
        let before = proto.audio.lock().unwrap().len();
        for _ in 0..10 {
            h.service.send_audio(&who, &started.session_id, &chunks(10)).unwrap();
            h.advance(100, AIDEN_REMOTE_LIVE_VOICE_PACE_MS as i64);
        }
        let in_second = proto.audio.lock().unwrap().len() - before;
        assert!(in_second > 0 && in_second <= 29, "second {}: {in_second}", second + 1);
    }
}

/// ts: keeps the provider close to live after audio held while connecting, even when the timer runs late
#[tokio::test]
async fn keeps_the_provider_close_to_live_after_audio_held_while_connecting_even_when_the_timer_runs_late() {
    let h = Harness::new(|_| {});
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    h.settle().await;
    let mut heard = 0usize;
    let mut post = |count: usize| {
        let mut pcm = vec![0u8; 1_280 * count];
        for index in 0..count {
            pcm[index * 1_280] = (heard & 0xff) as u8;
            pcm[index * 1_280 + 1] = ((heard >> 8) & 0xff) as u8;
            heard += 1;
        }
        h.service.send_audio(&who, &started.session_id, &pcm).unwrap();
    };
    for _ in 0..5 {
        post(10);
    }
    for _ in 0..25 {
        post(4);
        h.advance(160, 40);
    }
    let proto = Arc::clone(&h.protocols.lock().unwrap()[0]);
    let audio = proto.audio.lock().unwrap();
    let last = audio.last().unwrap();
    let seq = usize::from(last[0]) | (usize::from(last[1]) << 8);
    let lag = heard - 1 - seq;
    assert!(lag <= 4, "lag {lag}");
}

/// ts: rejects audio that is not whole 40 ms chunks
#[tokio::test]
async fn rejects_audio_that_is_not_whole_40_ms_chunks() {
    let h = Harness::new(|_| {});
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    assert_eq!(h.service.send_audio(&who, &started.session_id, &vec![0u8; 1_000]).unwrap_err().code, "invalid_request");
    assert_eq!(h.service.send_audio(&who, &started.session_id, &chunks(11)).unwrap_err().code, "invalid_request");
    assert_eq!(h.service.send_audio(&who, &started.session_id, &[]).unwrap_err().code, "invalid_request");
    assert_eq!(h.service.send_audio(&who, &started.session_id, &[]).unwrap_err().status, 400);
}

/// ts: holds audio that arrives before the session opens until it is ready
#[tokio::test]
async fn holds_audio_that_arrives_before_the_session_opens_until_it_is_ready() {
    let (tx, rx) = oneshot::channel::<()>();
    let rx_slot = Arc::new(Mutex::new(Some(rx)));
    let protocols = Arc::new(Mutex::new(Vec::<Arc<GatedProtocol>>::new()));
    let p_clone = Arc::clone(&protocols);
    let h = Harness::new(|opts| {
        opts.create_protocol = Arc::new(move |input| {
            let rx = rx_slot.lock().unwrap().take();
            let proto = GatedProtocol::new(input.on_event, rx);
            p_clone.lock().unwrap().push(Arc::clone(&proto));
            Box::pin(async move { Ok(proto as Arc<dyn AidenRemoteLiveVoiceProtocolPort>) })
        });
    });
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    h.settle().await;
    h.service.send_audio(&who, &started.session_id, &chunks(2)).unwrap();
    h.advance(200, AIDEN_REMOTE_LIVE_VOICE_PACE_MS as i64);
    assert_eq!(protocols.lock().unwrap()[0].audio.lock().unwrap().len(), 0);
    let _ = tx.send(());
    h.settle().await;
    h.advance(200, AIDEN_REMOTE_LIVE_VOICE_PACE_MS as i64);
    assert_eq!(protocols.lock().unwrap()[0].audio.lock().unwrap().len(), 2);
}

/// ts: reconciles caption fragments into numbered lines the phone can replace
#[tokio::test]
async fn reconciles_caption_fragments_into_numbered_lines_the_phone_can_replace() {
    let h = Harness::new(|_| {});
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    h.settle().await;
    let mut events = Drain::new(&h.service, &who, &started.session_id);
    let proto = Arc::clone(&h.protocols.lock().unwrap()[0]);
    proto.emit(GeminiLiveProtocolEvent::Ready);
    proto.emit(GeminiLiveProtocolEvent::Caption {
        direction: "input",
        text: "What's on".into(),
        r#final: false,
        finished: None,
    });
    proto.emit(GeminiLiveProtocolEvent::Caption {
        direction: "input",
        text: "What's on my calendar".into(),
        r#final: true,
        finished: None,
    });
    proto.emit(GeminiLiveProtocolEvent::Caption {
        direction: "input",
        text: "today?".into(),
        r#final: true,
        finished: None,
    });
    proto.emit(GeminiLiveProtocolEvent::Caption {
        direction: "output",
        text: "You have".into(),
        r#final: true,
        finished: None,
    });
    proto.emit(GeminiLiveProtocolEvent::Caption {
        direction: "output",
        text: "two meetings.".into(),
        r#final: true,
        finished: None,
    });
    proto.emit(GeminiLiveProtocolEvent::Turn("turn_complete"));

    let captions: Vec<(u64, &str, String, bool)> = events
        .take()
        .into_iter()
        .filter_map(|e| match e {
            AidenRemoteLiveVoiceEvent::Caption { line, role, text, r#final } => Some((line, role, text, r#final)),
            _ => None,
        })
        .collect();
    let finals: Vec<(u64, &str, String)> =
        captions.iter().filter(|(_, _, _, f)| *f).map(|(l, r, t, _)| (*l, *r, t.clone())).collect();
    assert_eq!(
        finals,
        vec![(1, "user", "What's on my calendar today?".to_owned()), (2, "model", "You have two meetings.".to_owned()),]
    );
    for pair in captions.windows(2) {
        assert!(pair[1].0 >= pair[0].0, "lines only move forward");
    }
}

/// ts: drops queued reply audio when the person speaks over it
#[tokio::test]
async fn drops_queued_reply_audio_when_the_person_speaks_over_it() {
    let h = Harness::new(|_| {});
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    h.settle().await;
    let proto = Arc::clone(&h.protocols.lock().unwrap()[0]);
    proto.emit(GeminiLiveProtocolEvent::Audio { pcm: vec![0u8; 4_800], sample_rate: 24_000 });
    proto.emit(GeminiLiveProtocolEvent::Audio { pcm: vec![0u8; 4_800], sample_rate: 24_000 });
    proto.emit(GeminiLiveProtocolEvent::PlaybackFlush);
    let types: Vec<&str> =
        Drain::new(&h.service, &who, &started.session_id).take().into_iter().map(|e| e.type_name()).collect();
    assert_eq!(types, vec!["interrupted"]);
}

/// ts: ends a phone's earlier call when it starts another
#[tokio::test]
async fn ends_a_phones_earlier_call_when_it_starts_another() {
    let h = Harness::new(|_| {});
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let first = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    h.settle().await;
    let mut first_events = Drain::new(&h.service, &who, &first.session_id);
    let second = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    assert_ne!(first.session_id, second.session_id);
    assert_eq!(h.protocols.lock().unwrap()[0].stopped().as_deref(), Some("cancelled"));
    assert_eq!(
        first_events.take().last(),
        Some(&AidenRemoteLiveVoiceEvent::Ended { reason: AidenRemoteLiveVoiceEndReason::Replaced, message: None })
    );
    assert_eq!(h.service.active_count(), 1);
    assert_eq!(h.service.send_audio(&who, &first.session_id, &chunks(1)).unwrap_err().code, "stream_gone");
}

/// ts: caps how many calls the computer holds at once
#[tokio::test]
async fn caps_how_many_calls_the_computer_holds_at_once() {
    let h = Harness::new(|opts| opts.max_sessions = Some(2));
    h.service.start(TestAuthority::new("a"), &json!({})).await.unwrap();
    h.service.start(TestAuthority::new("b"), &json!({})).await.unwrap();
    let err = h.service.start(TestAuthority::new("c"), &json!({})).await.unwrap_err();
    assert_eq!(err.code, "rate_limited");
}

/// ts: keeps one phone out of another phone's call
#[tokio::test]
async fn keeps_one_phone_out_of_another_phones_call() {
    let h = Harness::new(|_| {});
    let owner: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("owner");
    let other: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("other");
    let started = h.service.start(Arc::clone(&owner), &json!({})).await.unwrap();
    assert_eq!(h.service.send_audio(&other, &started.session_id, &chunks(1)).unwrap_err().code, "stream_gone");
    assert_eq!(h.service.subscribe(&other, &started.session_id, Arc::new(|| {})).err().unwrap().code, "stream_gone");
    let _ = h.service.stop(&other, &started.session_id);
    assert_eq!(h.service.active_count(), 1);
}

/// ts: ends the call for revocation, idleness, the time limit and the host stopping
#[tokio::test]
async fn ends_the_call_for_revocation_idleness_the_time_limit_and_the_host_stopping() {
    let revoked = Harness::new(|_| {});
    let who = TestAuthority::new("device-a");
    let dyn_who: Arc<dyn AidenRemoteLiveVoiceAuthority> = who.clone();
    let call = revoked.service.start(Arc::clone(&dyn_who), &json!({})).await.unwrap();
    revoked.settle().await;
    let mut events = Drain::new(&revoked.service, &dyn_who, &call.session_id);
    revoked.protocols.lock().unwrap()[0].emit(GeminiLiveProtocolEvent::Caption {
        direction: "input",
        text: "private words".into(),
        r#final: true,
        finished: None,
    });
    who.revoke();
    revoked.advance(AIDEN_REMOTE_LIVE_VOICE_PACE_MS as i64, AIDEN_REMOTE_LIVE_VOICE_PACE_MS as i64);
    assert_eq!(
        events.take(),
        vec![AidenRemoteLiveVoiceEvent::Ended { reason: AidenRemoteLiveVoiceEndReason::Revoked, message: None }]
    );
    assert_eq!(revoked.service.active_count(), 0);
    assert_eq!(revoked.protocols.lock().unwrap()[0].stopped().as_deref(), Some("cancelled"));

    let idle = Harness::new(|opts| opts.idle_ms = Some(5_000));
    let quiet: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let idle_call = idle.service.start(Arc::clone(&quiet), &json!({})).await.unwrap();
    let mut idle_events = Drain::new(&idle.service, &quiet, &idle_call.session_id);
    idle.advance(5_100, AIDEN_REMOTE_LIVE_VOICE_PACE_MS as i64);
    assert_eq!(
        idle_events.take().last(),
        Some(&AidenRemoteLiveVoiceEvent::Ended { reason: AidenRemoteLiveVoiceEndReason::Idle, message: None })
    );

    let long = Harness::new(|opts| {
        opts.max_duration_ms = Some(10_000);
        opts.idle_ms = Some(60_000);
    });
    let talker: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let long_call = long.service.start(Arc::clone(&talker), &json!({})).await.unwrap();
    long.settle().await;
    let mut long_events = Drain::new(&long.service, &talker, &long_call.session_id);
    for _ in 0..11 {
        if long.service.active_count() > 0 {
            let _ = long.service.send_audio(&talker, &long_call.session_id, &chunks(1));
        }
        long.advance(1_000, AIDEN_REMOTE_LIVE_VOICE_PACE_MS as i64);
    }
    assert_eq!(
        long_events.take().last(),
        Some(&AidenRemoteLiveVoiceEvent::Ended { reason: AidenRemoteLiveVoiceEndReason::TimeLimit, message: None })
    );

    let restarting = Harness::new(|_| {});
    let caller: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let before = restarting.service.start(Arc::clone(&caller), &json!({})).await.unwrap();
    let mut before_events = Drain::new(&restarting.service, &caller, &before.session_id);
    restarting.service.end_all();
    assert_eq!(
        before_events.take().last(),
        Some(&AidenRemoteLiveVoiceEvent::Ended { reason: AidenRemoteLiveVoiceEndReason::HostStopped, message: None })
    );
    let after = restarting.service.start(Arc::clone(&caller), &json!({})).await.unwrap();
    assert_ne!(after.session_id, before.session_id);

    let host = Harness::new(|_| {});
    let guest: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let host_call = host.service.start(Arc::clone(&guest), &json!({})).await.unwrap();
    let mut host_events = Drain::new(&host.service, &guest, &host_call.session_id);
    host.service.close();
    assert_eq!(
        host_events.take().last(),
        Some(&AidenRemoteLiveVoiceEvent::Ended { reason: AidenRemoteLiveVoiceEndReason::HostStopped, message: None })
    );
    assert_eq!(host.service.start(guest, &json!({})).await.unwrap_err().code, "server_interrupted");
}

/// ts: ends running calls once Live is turned off or the key is removed on the computer
#[tokio::test]
async fn ends_running_calls_once_live_is_turned_off_or_the_key_is_removed_on_the_computer() {
    let enabled = Arc::new(AtomicBool::new(true));
    let en = Arc::clone(&enabled);
    let switched = Harness::new(|opts| {
        opts.enabled = Arc::new(move || {
            let v = en.load(Ordering::SeqCst);
            Box::pin(async move { v })
        });
    });
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let call = switched.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    switched.settle().await;
    let mut events = Drain::new(&switched.service, &who, &call.session_id);
    enabled.store(false, Ordering::SeqCst);
    switched.service.recheck_availability().await;
    assert_eq!(
        events.take().last(),
        Some(&AidenRemoteLiveVoiceEvent::Ended {
            reason: AidenRemoteLiveVoiceEndReason::HostStopped,
            message: Some("Aiden Live is turned off on your computer.".to_owned()),
        })
    );
    assert_eq!(switched.protocols.lock().unwrap()[0].stopped().as_deref(), Some("cancelled"));
    assert_eq!(switched.service.send_audio(&who, &call.session_id, &chunks(1)).unwrap_err().code, "stream_gone");
    assert_eq!(
        switched.service.send_frame(&who, &call.session_id, &[0xff, 0xd8, 0xff, 0xd9]).unwrap_err().code,
        "stream_gone"
    );

    let cred = Arc::new(Mutex::new(AidenRemoteLiveVoiceCredential::ApiKey("local-test-key".to_owned())));
    let cred_c = Arc::clone(&cred);
    let keyed = Harness::new(|opts| {
        opts.credential = Arc::new(move || {
            let c = cred_c.lock().unwrap().clone();
            Box::pin(async move { c })
        });
        opts.idle_ms = Some(60_000);
    });
    let caller: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let keyed_call = keyed.service.start(Arc::clone(&caller), &json!({})).await.unwrap();
    keyed.settle().await;
    let mut keyed_events = Drain::new(&keyed.service, &caller, &keyed_call.session_id);
    keyed.advance(6_000, AIDEN_REMOTE_LIVE_VOICE_PACE_MS as i64);
    keyed.settle().await;
    assert_eq!(keyed.service.active_count(), 1);
    *cred.lock().unwrap() =
        AidenRemoteLiveVoiceCredential::Reason(AidenRemoteLiveVoiceUnavailableReason::MissingGoogleCredential);
    keyed.advance(6_000, AIDEN_REMOTE_LIVE_VOICE_PACE_MS as i64);
    keyed.settle().await;
    assert_eq!(keyed.service.active_count(), 0);
    assert_eq!(
        keyed_events.take().last(),
        Some(&AidenRemoteLiveVoiceEvent::Ended {
            reason: AidenRemoteLiveVoiceEndReason::HostStopped,
            message: Some("Connect Google with an API key in Aiden Agent on your computer first.".to_owned()),
        })
    );
}

/// ts: finishes the event stream after the ended event and forgets the call
#[tokio::test]
async fn finishes_the_event_stream_after_the_ended_event_and_forgets_the_call() {
    let h = Harness::new(|_| {});
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    let mut reader = Drain::new(&h.service, &who, &started.session_id);
    h.service.stop(&who, &started.session_id).unwrap();
    let last = reader.pull();
    assert_eq!(
        last,
        AidenRemoteLiveVoicePull {
            events: vec![AidenRemoteLiveVoiceEvent::Ended {
                reason: AidenRemoteLiveVoiceEndReason::User,
                message: None
            }],
            end: true,
        }
    );
    assert_eq!(h.service.subscribe(&who, &started.session_id, Arc::new(|| {})).err().unwrap().code, "stream_gone");
    let _ = h.service.stop(&who, &started.session_id);
}

/// ts: hands over the event stream to a newer reader
#[tokio::test]
async fn hands_over_the_event_stream_to_a_newer_reader() {
    let h = Harness::new(|_| {});
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    let woken = Arc::new(AtomicUsize::new(0));
    let w = Arc::clone(&woken);
    let mut first = h
        .service
        .subscribe(
            &who,
            &started.session_id,
            Arc::new(move || {
                w.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .unwrap();
    let mut second = h.service.subscribe(&who, &started.session_id, Arc::new(|| {})).unwrap();
    assert_eq!(woken.load(Ordering::SeqCst), 1);
    assert_eq!(first.pull(), AidenRemoteLiveVoicePull { events: vec![], end: true });
    h.service.stop(&who, &started.session_id).unwrap();
    assert_eq!(
        second.pull().events,
        vec![AidenRemoteLiveVoiceEvent::Ended { reason: AidenRemoteLiveVoiceEndReason::User, message: None }]
    );
}

/// ts: reports a failed start with fixed text and never the provider's own words
#[tokio::test]
async fn reports_a_failed_start_with_fixed_text_and_never_the_providers_own_words() {
    let h = Harness::new(|opts| {
        opts.create_protocol =
            Arc::new(|_| Box::pin(async { Err("upstream said: key AIza-secret rejected".to_owned()) }));
        opts.describe_start_error =
            Some(Arc::new(|_| "The Google API key on your computer is not valid for Live.".to_owned()));
    });
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    let mut reader = Drain::new(&h.service, &who, &started.session_id);
    h.settle().await;
    assert_eq!(
        reader.take().last(),
        Some(&AidenRemoteLiveVoiceEvent::Ended {
            reason: AidenRemoteLiveVoiceEndReason::Failed,
            message: Some("The Google API key on your computer is not valid for Live.".to_owned()),
        })
    );

    let failing = Harness::new(|_| {});
    let caller: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let call = failing.service.start(Arc::clone(&caller), &json!({})).await.unwrap();
    failing.settle().await;
    let mut failing_reader = Drain::new(&failing.service, &caller, &call.session_id);
    failing.protocols.lock().unwrap()[0].emit(GeminiLiveProtocolEvent::Error {
        code: GeminiLiveProtocolErrorCode::TransportError,
        message: "socket text with secrets",
        diagnostic: None,
        diagnostic_detail: None,
    });
    let events = failing_reader.take();
    match events.last() {
        Some(AidenRemoteLiveVoiceEvent::Ended { message, .. }) => {
            assert!(!message.as_deref().unwrap_or("").contains("secrets"));
        }
        other => panic!("expected ended event, got {other:?}"),
    }
}

/// ts: passes camera stills only as JPEG and only where the computer allows the camera
#[tokio::test]
async fn passes_camera_stills_only_as_jpeg_and_only_where_the_computer_allows_the_camera() {
    let h = Harness::new(|_| {});
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    h.settle().await;
    assert_eq!(h.service.send_frame(&who, &started.session_id, &[1, 2, 3, 4]).unwrap_err().code, "invalid_request");
    h.service.send_frame(&who, &started.session_id, &[0xff, 0xd8, 0x00, 0xff, 0xd9]).unwrap();
    assert_eq!(h.protocols.lock().unwrap()[0].frames.lock().unwrap().len(), 1);

    let blind = Harness::new(|opts| opts.camera = Some(Arc::new(|| false)));
    let viewer: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let blind_call = blind.service.start(Arc::clone(&viewer), &json!({})).await.unwrap();
    assert!(!blind_call.camera);
    assert_eq!(
        blind.service.send_frame(&viewer, &blind_call.session_id, &[0xff, 0xd8, 0xff, 0xd9]).unwrap_err().code,
        "capability_denied"
    );
}

/// A provider session that behaves like the real one: it reports its own end from inside a
/// failed send, a stop, or its abort signal.
struct ReentrantProtocol {
    emit: Arc<dyn Fn(GeminiLiveProtocolEvent) + Send + Sync>,
}

impl ReentrantProtocol {
    fn closed(&self) {
        (self.emit)(GeminiLiveProtocolEvent::State(GeminiLiveProtocolState::Closed));
    }
}

impl AidenRemoteLiveVoiceProtocolPort for ReentrantProtocol {
    fn start(&self) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn send_audio(&self, _pcm: &[u8]) -> Result<(), String> {
        self.closed();
        Err("transport".to_owned())
    }
    fn send_jpeg(&self, _jpeg: &[u8]) {
        self.closed();
    }
    fn stop(&self, _reason: &str) {
        self.closed();
    }
}

/// Rust only: the relay never holds a call's lock while it calls into the provider session.
#[tokio::test]
async fn a_provider_that_reports_back_from_inside_a_call_cannot_deadlock_the_relay() {
    let (done, finished) = std::sync::mpsc::channel();
    let harness = || {
        Harness::new(|opts| {
            opts.create_protocol = Arc::new(|input: AidenRemoteLiveVoiceProtocolInput| {
                let protocol = Arc::new(ReentrantProtocol { emit: input.on_event });
                let aborted = Arc::clone(&protocol);
                input.signal.on_abort(move || aborted.closed());
                Box::pin(async move { Ok(protocol as Arc<dyn AidenRemoteLiveVoiceProtocolPort>) })
            });
        })
    };
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let mut calls = Vec::new();
    for _ in 0..3 {
        let h = harness();
        let call = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
        h.settle().await;
        calls.push((h, call.session_id));
    }
    // Off the test thread, so a deadlock fails the test instead of hanging it.
    std::thread::spawn(move || {
        let (stopped, id) = &calls[0];
        stopped.service.stop(&who, id).unwrap();
        let (still, id) = &calls[1];
        still.service.send_frame(&who, id, &[0xff, 0xd8, 0xff, 0xd9]).unwrap();
        let (audio, id) = &calls[2];
        audio.service.send_audio(&who, id, &chunks(1)).unwrap();
        audio.advance(40, 40);
        done.send(calls.iter().map(|(h, _)| h.service.active_count()).collect::<Vec<_>>()).unwrap();
    });
    let active = tokio::task::spawn_blocking(move || finished.recv_timeout(Duration::from_secs(10))).await.unwrap();
    assert_eq!(active, Ok(vec![0, 0, 0]));
}

/// Rust only: starts that arrive together still leave one call per phone and respect the cap.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn starts_that_arrive_together_keep_one_call_per_phone_and_the_computers_limit() {
    let h = Harness::new(|opts| {
        opts.max_sessions = Some(2);
        opts.create_session_id = None;
    });
    let mut starts = tokio::task::JoinSet::new();
    for index in 0..24 {
        let service = h.service.clone();
        starts
            .spawn(async move { service.start(TestAuthority::new(&format!("phone-{}", index % 4)), &json!({})).await });
    }
    let mut ids = std::collections::HashSet::new();
    while let Some(started) = starts.join_next().await {
        match started.unwrap() {
            // `live_` and 18 random bytes.
            Ok(started) => assert!(started.session_id.len() == 29 && ids.insert(started.session_id)),
            Err(error) => assert_eq!(error.code, "rate_limited"),
        }
    }
    assert!(h.service.active_count() <= 2);
}

/// Rust only: a phone that drops its connection lets go of the call's reader slot.
#[tokio::test]
async fn a_dropped_reader_stops_being_woken() {
    let h = Harness::new(|_| {});
    let who: Arc<dyn AidenRemoteLiveVoiceAuthority> = TestAuthority::new("device-a");
    let started = h.service.start(Arc::clone(&who), &json!({})).await.unwrap();
    let woken = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&woken);
    let wake = Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    });
    drop(h.service.subscribe(&who, &started.session_id, wake).unwrap());
    h.service.stop(&who, &started.session_id).unwrap();
    assert_eq!(woken.load(Ordering::SeqCst), 0);
}

/// Rust only: only the paths the contract names are Live routes.
#[test]
fn live_routes_are_exactly_the_contracts() {
    let id = "live_0123456789abcdef";
    assert_eq!(live_voice_route("/live"), Some(LiveVoiceRoute::Status));
    assert_eq!(live_voice_route("/live/sessions"), Some(LiveVoiceRoute::Sessions));
    assert_eq!(live_voice_route(&format!("/live/sessions/{id}")), Some(LiveVoiceRoute::Session { id, part: None }));
    for path in ["/live/", "/lively", "/live/sessions/", "/live/sessions/live_short", "/live/sessions/../server"] {
        assert_eq!(live_voice_route(path), None, "{path}");
    }
    assert_eq!(live_voice_route(&format!("/live/sessions/{id}/other")), None);
    assert_eq!(live_voice_route(&format!("/live/sessions/{id}/audio/x")), None);
}
