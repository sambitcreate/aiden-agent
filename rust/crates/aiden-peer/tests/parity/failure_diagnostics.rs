//! What the peer client says about a host it cannot use (main #1094).
//!
//! port-of: main/services/peer-host-manager.test.ts

use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::json;
use aiden_peer::{
    PEER_BACKOFF_STEPS_MS, PEER_FEED_BACKOFF_STEPS_MS, PEER_FEED_RETRY_LIMIT, PEER_MAX_CAPABILITIES, PeerBlockedReason,
    PeerConnectionFailure, PeerFeedState, PeerHostFailure, PeerHostFailureDiagnostic, PeerHostFailurePhase,
    PeerHostManager, PeerHostManagerOptions, PeerHostRegistry, PeerHostRouteSummary, PeerManagerRegistry,
    PeerRegistryError, PeerRunTimers, PeerSupervisorState, PeerTransportError, PeerTransportErrorCode, StoredPeerHost,
};
use aiden_remote_proto::Capability;
use pretty_assertions::assert_eq;

use crate::peer_host_manager::{CAPABILITIES, FEATURES, FakeHost, FakeTimers, MemHostStorage, settle, stored_record};
use crate::peer_host_registry::{default_registry_opts, scripted};

struct Supervised {
    host: Arc<FakeHost>,
    timers: Arc<FakeTimers>,
    manager: PeerHostManager,
    reported: Arc<Mutex<Vec<PeerHostFailureDiagnostic>>>,
}

impl Supervised {
    fn new(host: Arc<FakeHost>, record: StoredPeerHost) -> Self {
        let served = Arc::clone(&host);
        let registry = Arc::new(PeerHostRegistry::new(default_registry_opts(
            Arc::new(MemHostStorage(Mutex::new(vec![record]))),
            Some(Arc::new(move |_| served.client())),
        )));
        let timers = FakeTimers::new(1_000_000);
        let reported: Arc<Mutex<Vec<PeerHostFailureDiagnostic>>> = Arc::default();
        let (clock, heard) = (Arc::clone(&timers), Arc::clone(&reported));
        let manager = PeerHostManager::with_failure_log(
            PeerHostManagerOptions {
                registry: registry as Arc<dyn PeerManagerRegistry>,
                broadcast: Arc::new(|_, _| {}),
                now: Some(Arc::new(move || clock.now_ms())),
                random: Some(Arc::new(|| 0.5)),
                timers: Some(Arc::clone(&timers) as Arc<dyn PeerRunTimers>),
            },
            Some(Arc::new(move |info| heard.lock().unwrap_or_else(PoisonError::into_inner).push(info.clone()))),
        );
        Self { host, timers, manager, reported }
    }

    async fn advance(&self, ms: i64) {
        self.timers.advance(ms);
        settle().await;
    }

    fn reported(&self) -> Vec<PeerHostFailureDiagnostic> {
        self.reported.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn serve(&self, answer: Result<aiden_json::Value, PeerTransportError>) {
        self.host.set_server(Arc::new(move || {
            let answer = answer.clone();
            Box::pin(async move { answer })
        }));
    }
}

fn transport(code: PeerTransportErrorCode, failure: Option<PeerConnectionFailure>) -> PeerTransportError {
    PeerTransportError::new(code, None, None, failure, None, None)
}

fn is_invalid_response(error: &PeerRegistryError) -> bool {
    matches!(error, PeerRegistryError::Transport(error) if error.code == PeerTransportErrorCode::InvalidResponse)
}

/// ts: malformed /server responses report invalid_response and deduplicate sanitized failure diagnostics until recovery
#[tokio::test]
async fn malformed_server_responses_report_invalid_response_and_deduplicate_failure_diagnostics_until_recovery() {
    let host = FakeHost::new("host_a", "Studio");
    let malformed = json!({ "protocolVersion": 1, "instanceId": "host_a", "capabilities": "bad" });
    let healthy = json!({
        "protocolVersion": 1, "instanceId": "host_a", "capabilities": CAPABILITIES, "features": FEATURES,
    });
    let record = StoredPeerHost {
        endpoint: "https://studio.example.ts.net/api/aiden/v1".to_owned(),
        ..stored_record("host_a", true)
    };
    {
        let answer = malformed.clone();
        host.set_server(Arc::new(move || {
            let answer = answer.clone();
            Box::pin(async move { Ok(answer) })
        }));
    }
    let peer = Supervised::new(host, record);
    peer.manager.when_ready().await;
    settle().await;
    let status = || peer.manager.statuses().remove(0);
    assert!(matches!(status().state, PeerSupervisorState::Backoff { .. }), "{:?}", status().state);
    assert_eq!(status().failure, Some(PeerConnectionFailure::InvalidResponse));
    let first = PeerHostFailureDiagnostic {
        phase: PeerHostFailurePhase::Connect,
        failure: PeerHostFailure::Retrying(PeerConnectionFailure::InvalidResponse),
        attempt: 1,
        route: PeerHostRouteSummary::Tailscale,
        error_type: "PeerTransportError",
        http_status: None,
    };
    assert_eq!(peer.reported(), vec![first.clone()]);

    // A repeated identical backoff failure is deduplicated instead of spamming logs.
    peer.advance(PEER_BACKOFF_STEPS_MS[0] as i64 + 50).await;
    assert_eq!(peer.reported().len(), 1);

    // A different failure category emits a fresh diagnostic record.
    peer.serve(Err(transport(PeerTransportErrorCode::Unavailable, Some(PeerConnectionFailure::Dns))));
    peer.advance(PEER_BACKOFF_STEPS_MS[1] as i64 + 50).await;
    assert_eq!(status().failure, Some(PeerConnectionFailure::Dns));
    assert_eq!(peer.reported().len(), 2);
    assert_eq!(peer.reported()[1].failure, PeerHostFailure::Retrying(PeerConnectionFailure::Dns));

    // Once the host connects and goes live, failure deduplication resets.
    peer.serve(Ok(healthy));
    peer.manager.reconnect("host_a", false).await.unwrap();
    settle().await;
    assert!(matches!(status().state, PeerSupervisorState::Connected { .. }), "{:?}", status().state);
    assert_eq!(status().feed, PeerFeedState::Live);
    assert_eq!(status().failure, None);
    for lost in 1..=2 {
        for (idx, step) in PEER_FEED_BACKOFF_STEPS_MS.iter().enumerate() {
            peer.host.streams("/host/events")[0].drop_conn();
            settle().await;
            if idx + 1 < PEER_FEED_RETRY_LIMIT {
                peer.advance(*step as i64).await;
            }
        }
        assert_eq!(peer.reported().len(), 2 + lost, "a failure after a recovery is news again");
        assert_eq!(peer.reported()[1 + lost].phase, PeerHostFailurePhase::Feed);
        peer.manager.reconnect("host_a", false).await.unwrap();
        settle().await;
        assert_eq!(status().feed, PeerFeedState::Live);
    }
    peer.manager.close();
    peer.host.close();
}

/// rust-only: a failure the supervisor will not retry says so, and counts the attempt it stopped at.
#[tokio::test]
async fn a_blocked_host_reports_why_it_stopped() {
    let host = FakeHost::new("host_a", "Studio");
    host.set_server(Arc::new(|| {
        Box::pin(async { Err(transport(PeerTransportErrorCode::AuthenticationRequired, None)) })
    }));
    let peer = Supervised::new(host, stored_record("host_a", true));
    peer.manager.when_ready().await;
    settle().await;
    let reported = peer.reported();
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].failure, PeerHostFailure::Blocked(PeerBlockedReason::Auth));
    assert_eq!(reported[0].attempt, 1);
    peer.manager.close();
    peer.host.close();
}

// rust-only: main's "verification accepts hosts advertising more than 64 serverCapabilities and classifies malformed /server payloads as invalid_response"
#[tokio::test]
async fn verification_accepts_a_host_advertising_the_whole_vocabulary_and_classifies_malformed_payloads() {
    let vocabulary: Vec<&str> = Capability::ALL.iter().map(|capability| capability.as_str()).collect();
    assert!(vocabulary.len() > 64);
    assert!(PEER_MAX_CAPABILITIES > vocabulary.len(), "the client cap must exceed the whole vocabulary");

    let h = scripted(
        json!({
            "capabilities": ["server:read", "chat:read"],
            "features": ["host-events-v1"],
            "serverCapabilities": vocabulary,
        }),
        |request| {
            Ok(if request.path == "/device/capabilities" {
                json!({ "capabilities": ["server:read", "chat:read", "host:events"] })
            } else {
                json!({ "ok": true })
            })
        },
    );
    assert_eq!(h.store.connect("host_a", None).await.unwrap().id, "host_a");
    assert!(h.storage.snapshot()[0].capabilities.contains(&"host:events".to_owned()));

    let too_many: Vec<String> = (0..=PEER_MAX_CAPABILITIES).map(|index| format!("cap:{index}")).collect();
    for malformed in [
        json!({ "capabilities": ["server:read"], "serverCapabilities": too_many }),
        json!({ "capabilities": "not-an-array" }),
    ] {
        let broken = scripted(malformed, |_| Ok(json!({ "ok": true })));
        let error = broken.store.connect("host_a", None).await.unwrap_err();
        assert!(is_invalid_response(&error), "{error:?}");
    }

    // A check of an already connected host classifies them the same way.
    let host = FakeHost::new("host_a", "Work");
    let served = Arc::clone(&host);
    let registry = PeerHostRegistry::new(default_registry_opts(
        Arc::new(MemHostStorage(Mutex::new(vec![stored_record("host_a", true)]))),
        Some(Arc::new(move |_| served.client())),
    ));
    registry.connect("host_a", None).await.unwrap();
    host.set_server(Arc::new(|| {
        Box::pin(async { Ok(json!({ "protocolVersion": 1, "instanceId": "host_a", "capabilities": "bad" })) })
    }));
    let error = registry.probe("host_a", None).await.unwrap_err();
    assert!(is_invalid_response(&error), "{error:?}");
    host.close();
}
