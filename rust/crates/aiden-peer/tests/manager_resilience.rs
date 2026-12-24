//! Supervisor/manager resilience parity tests for B-27 (`#1151` + `#1160`):
//! - Host feed local retry isolation from sibling run streams + escalation on retry exhaustion
//! - Waiting Bot session stream failure broadcast when host becomes blocked
//! - Dead host feed offline/stale/recovery (`peer-host-manager.test.ts:2217`)
//! - Blocking errors on `/host/events` (`peer-host-manager.test.ts:2365`)
//! - Stream opening during wake grace window (`peer-host-manager.test.ts:2537`)
//! - Preferred-route +20% jitter & cooldown floor (`peer-host-manager.test.ts:2596`)
//! - Real `PeerHostRegistry` preferred-route backoff, wake reset, and bounced-switch cooldown (`peer-host-manager.test.ts:2660`)

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_peer::route_policy::PEER_ROUTE_SWITCH_COOLDOWN_MS;
use aiden_peer::transport::PeerStreamEndReason;
use aiden_peer::{
    PEER_BOT_SESSION_CHANNEL, PEER_FEED_BACKOFF_STEPS_MS, PEER_FEED_RETRY_LIMIT, PEER_STREAM_LIVENESS_LAN_GRACE_MS,
    PEER_WAKE_COALESCE_MS, PeerBlockedReason, PeerBotSessionStreamState, PeerBotSessionStreams,
    PeerBotSessionStreamsOptions, PeerClient, PeerConnectionState, PeerFeedState, PeerHostFailureDiagnostic,
    PeerHostFailurePhase, PeerHostManager, PeerHostManagerOptions, PeerHostRegistry, PeerHostRegistryOptions,
    PeerHostRouteView, PeerHostStorage, PeerHostView, PeerIdentityErrorSource, PeerManagerRegistry, PeerPlatform,
    PeerRegistryError, PeerRegistryRequestOptions, PeerRegistryResponse, PeerRequest, PeerRoute, PeerRouteKind,
    PeerRouteOrigin, PeerRoutePolicy, PeerRunTimers, PeerStreamLiveness, PeerSupervisorState, PeerTransportError,
    PeerTransportErrorCode, StoredPeerHost, TokioRunTimers,
};
use async_trait::async_trait;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct FakeTimerEntry {
    due: i64,
    callback: Box<dyn FnOnce() + Send + 'static>,
}

struct FakeTimers {
    now: AtomicI64,
    next_id: AtomicU64,
    entries: Mutex<BTreeMap<u64, FakeTimerEntry>>,
}

impl FakeTimers {
    fn new(start_ms: i64) -> Arc<Self> {
        Arc::new(Self {
            now: AtomicI64::new(start_ms),
            next_id: AtomicU64::new(1),
            entries: Mutex::new(BTreeMap::new()),
        })
    }

    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    fn advance(&self, delta_ms: i64) {
        let target = self.now.load(Ordering::SeqCst) + delta_ms;
        loop {
            let next_due = {
                let mut map = lock(&self.entries);
                let due_key =
                    map.iter().filter(|(_, e)| e.due <= target).min_by_key(|(id, e)| (e.due, **id)).map(|(id, _)| *id);
                due_key.and_then(|id| map.remove(&id))
            };
            let Some(entry) = next_due else {
                break;
            };
            self.now.store(entry.due, Ordering::SeqCst);
            (entry.callback)();
        }
        self.now.store(target, Ordering::SeqCst);
    }
}

impl PeerRunTimers for FakeTimers {
    fn set(&self, callback: Box<dyn FnOnce() + Send + 'static>, delay_ms: u64) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let due = self.now.load(Ordering::SeqCst) + delay_ms as i64;
        lock(&self.entries).insert(id, FakeTimerEntry { due, callback });
        id
    }

    fn clear(&self, handle: u64) {
        lock(&self.entries).remove(&handle);
    }
}

async fn settle_tasks() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

struct FeedRetryFakeRegistry {
    host: PeerHostView,
    connect_count: Arc<AtomicUsize>,
    feed_attempts: Arc<AtomicUsize>,
    run_opened: Arc<Notify>,
    run_cancelled: Arc<AtomicBool>,
    drop_open_feed: Arc<Notify>,
    fail_forever: Arc<AtomicBool>,
    feed_limit_hit: Arc<Notify>,
}

#[async_trait]
impl PeerManagerRegistry for FeedRetryFakeRegistry {
    async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
        Ok(vec![self.host.clone()])
    }
    async fn connect(&self, _id: &str, _signal: Option<CancellationToken>) -> Result<PeerHostView, PeerRegistryError> {
        self.connect_count.fetch_add(1, Ordering::SeqCst);
        Ok(self.host.clone())
    }
    async fn request(
        &self,
        _id: &str,
        input: PeerRequest,
        on_frame: Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>,
        _options: PeerRegistryRequestOptions,
    ) -> Result<PeerRegistryResponse, PeerRegistryError> {
        if input.path == "/host/events" {
            let n = self.feed_attempts.fetch_add(1, Ordering::SeqCst);
            let _ = on_frame;
            if n == 0 {
                return Err(PeerRegistryError::Transport(PeerTransportError::new(
                    PeerTransportErrorCode::Unavailable,
                    None,
                    None,
                    None,
                    None,
                    None,
                )));
            }
            if !self.fail_forever.load(Ordering::SeqCst) {
                if let Some(open) = &input.on_open {
                    open();
                }
                tokio::select! {
                    () = self.drop_open_feed.notified() => {
                        return Err(PeerRegistryError::Transport(PeerTransportError::new(
                            PeerTransportErrorCode::Unavailable,
                            None,
                            None,
                            None,
                            None,
                            None,
                        )));
                    }
                    () = async {
                        if let Some(sig) = &input.signal {
                            sig.cancelled().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        return Ok(PeerRegistryResponse::StreamEnd(aiden_peer::PeerStreamEnd {
                            reason: PeerStreamEndReason::Eof,
                        }));
                    }
                }
            }
            if n >= PEER_FEED_RETRY_LIMIT {
                self.feed_limit_hit.notify_one();
            }
            return Err(PeerRegistryError::Transport(PeerTransportError::new(
                PeerTransportErrorCode::Unavailable,
                None,
                None,
                None,
                None,
                None,
            )));
        }
        if input.path.starts_with("/runs/") {
            if let Some(open) = &input.on_open {
                open();
            }
            self.run_opened.notify_one();
            if let Some(sig) = input.signal {
                sig.cancelled().await;
            }
            self.run_cancelled.store(true, Ordering::SeqCst);
            return Ok(PeerRegistryResponse::StreamEnd(aiden_peer::PeerStreamEnd { reason: PeerStreamEndReason::Eof }));
        }
        Ok(PeerRegistryResponse::Json(json!({})))
    }
    async fn set_enabled(&self, _id: &str, _enabled: bool) -> Result<(), PeerRegistryError> {
        Ok(())
    }
    async fn remove(&self, _id: &str) -> Result<(), PeerRegistryError> {
        Ok(())
    }
    fn on_changed(&self, _listener: Arc<dyn Fn() + Send + Sync>) -> u64 {
        1
    }
    fn off_changed(&self, _listener_id: u64) {}
    fn attach_connection_state(&self, _state: aiden_peer::manager::ConnectionStateLookup) {}
}

#[tokio::test]
async fn manager_isolates_transient_feed_retries_from_host_and_sibling_run_streams() {
    let connect_count = Arc::new(AtomicUsize::new(0));
    let feed_attempts = Arc::new(AtomicUsize::new(0));
    let run_opened = Arc::new(Notify::new());
    let run_cancelled = Arc::new(AtomicBool::new(false));
    let drop_open_feed = Arc::new(Notify::new());
    let fail_forever = Arc::new(AtomicBool::new(false));
    let feed_limit_hit = Arc::new(Notify::new());
    let timers = FakeTimers::new(1_000_000);

    let host = PeerHostView {
        id: "h_iso".to_owned(),
        name: "Studio".to_owned(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: vec!["host-events-v1".to_owned(), "run-streams-v1".to_owned()],
        capabilities: vec!["chat:read".to_owned(), "host:events".to_owned(), "runs:observe".to_owned()],
        active_route_kind: Some(PeerRouteKind::Lan),
        routes: None,
        has_suppressed_routes: None,
    };

    let registry = Arc::new(FeedRetryFakeRegistry {
        host,
        connect_count: Arc::clone(&connect_count),
        feed_attempts: Arc::clone(&feed_attempts),
        run_opened: Arc::clone(&run_opened),
        run_cancelled: Arc::clone(&run_cancelled),
        drop_open_feed: Arc::clone(&drop_open_feed),
        fail_forever: Arc::clone(&fail_forever),
        feed_limit_hit: Arc::clone(&feed_limit_hit),
    });

    let timers_now = Arc::clone(&timers);
    let manager = PeerHostManager::new(PeerHostManagerOptions {
        registry,
        broadcast: Arc::new(|_, _| {}),
        now: Some(Arc::new(move || timers_now.now_ms())),
        random: Some(Arc::new(|| 0.5)),
        timers: Some(timers.clone()),
    });

    manager.start();
    settle_tasks().await;
    let _sub = manager.run_subscribe("h_iso", &json!({ "runId": "run_1" }), Some(0), "win_1").await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), run_opened.notified()).await.expect("sibling run stream must open");

    // Advance past the first local feed retry delay (250ms * 0.8..1.0): feed recovers locally without
    // reconnecting the host or cancelling the sibling run stream.
    timers.advance(500);
    settle_tasks().await;

    assert_eq!(connect_count.load(Ordering::SeqCst), 1, "transient feed drop must NOT reconnect whole host");
    assert!(feed_attempts.load(Ordering::SeqCst) >= 2, "feed retried locally");
    assert!(!run_cancelled.load(Ordering::SeqCst), "sibling run stream must stay open across transient feed retry");

    // Now fail feed forever past PEER_FEED_RETRY_LIMIT: supervisor must escalate to Backoff & cancel sibling stream.
    fail_forever.store(true, Ordering::SeqCst);
    drop_open_feed.notify_one();
    settle_tasks().await;
    for &step in PEER_FEED_BACKOFF_STEPS_MS {
        timers.advance(step as i64);
        settle_tasks().await;
    }
    let status = manager.statuses().into_iter().find(|s| s.host_id == "h_iso").expect("host status");
    assert!(
        matches!(status.state, PeerSupervisorState::Backoff { .. }),
        "exhausting feed retries must escalate host to Backoff, got {:?}",
        status.state
    );
    assert!(run_cancelled.load(Ordering::SeqCst), "escalating to host Backoff cancels sibling run stream");
    manager.close();
}

#[tokio::test]
async fn bot_session_stream_emits_failed_when_waiting_host_becomes_blocked() {
    let reason: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let reason_c = Arc::clone(&reason);
    let broadcasts: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let bcast_c = Arc::clone(&broadcasts);

    let streams = PeerBotSessionStreams::new(PeerBotSessionStreamsOptions {
        connection: Arc::new(|_| None),
        unavailable_reason: Some(Arc::new(move |_| lock(&reason_c).clone())),
        request: Arc::new(|_, _, _, _| {
            Box::pin(async {
                Ok(PeerRegistryResponse::StreamEnd(aiden_peer::PeerStreamEnd { reason: PeerStreamEndReason::Eof }))
            })
        }),
        broadcast: Arc::new(move |channel, payload| {
            assert_eq!(channel, PEER_BOT_SESSION_CHANNEL);
            lock(&bcast_c).push(payload);
        }),
        backoff: Arc::new(|_| 50),
        recycle_delay: Some(Arc::new(|| 50)),
        timers: Arc::new(TokioRunTimers::default()),
        liveness: None,
    });

    // Opened while host is still connecting: no failure message yet.
    let sub = streams.subscribe("h1", "bot_1", "win_1").expect("subscribe");
    assert_eq!(sub.state, PeerBotSessionStreamState::Waiting);
    assert_eq!(sub.failed, None);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        !lock(&broadcasts).iter().any(|v| v.get("kind").and_then(Value::as_str) == Some("failed")),
        "connecting host without unavailable_reason must not emit failed"
    );

    // Host transitions to Blocked while stream is waiting -> wake_host must emit kind:"failed".
    *lock(&reason) = Some("Pair Studio again.".to_owned());
    streams.wake_host("h1");
    tokio::time::sleep(Duration::from_millis(25)).await;
    let failed_msgs: Vec<String> = lock(&broadcasts)
        .iter()
        .filter(|v| v.get("kind").and_then(Value::as_str) == Some("failed"))
        .filter_map(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(failed_msgs, vec!["Pair Studio again.".to_owned()]);
    streams.close();
}

/// Port of `peer-host-manager.test.ts:2217`: dead host feed goes offline after local retry budget,
/// marks cached rows stale, reports `PeerHostFailurePhase::Feed` diagnostics, retries on host
/// backoff, and recovers once the feed answers again.
#[tokio::test]
async fn dead_host_feed_goes_offline_marks_rows_stale_and_recovers() {
    struct DeadFeedRegistry {
        host: PeerHostView,
        connects: AtomicUsize,
        feed_fails: AtomicBool,
        drop_feed: Notify,
    }
    #[async_trait]
    impl PeerManagerRegistry for DeadFeedRegistry {
        async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
            Ok(vec![self.host.clone()])
        }
        async fn connect(&self, _id: &str, _sig: Option<CancellationToken>) -> Result<PeerHostView, PeerRegistryError> {
            self.connects.fetch_add(1, Ordering::SeqCst);
            Ok(self.host.clone())
        }
        async fn request(
            &self,
            _id: &str,
            input: PeerRequest,
            mut on_frame: Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>,
            _opts: PeerRegistryRequestOptions,
        ) -> Result<PeerRegistryResponse, PeerRegistryError> {
            if input.path == "/host/events" {
                if self.feed_fails.load(Ordering::SeqCst) {
                    return Err(PeerRegistryError::Transport(PeerTransportError::new(
                        PeerTransportErrorCode::Unavailable,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )));
                }
                if let Some(open) = &input.on_open {
                    open();
                }
                if let Some(cb) = on_frame.as_mut() {
                    let snap = json!({
                        "protocolVersion": 1,
                        "epoch": "ep_dead",
                        "sequence": 1,
                        "timestamp": "2026-12-23T00:00:00Z",
                        "type": "host.snapshot.begin",
                        "payload": {
                            "workspaces": [],
                            "chats": [{ "id": "c1", "title": "Notes", "workspaceId": "default", "createdAt": 1, "updatedAt": 2 }],
                            "runs": [],
                            "bots": []
                        }
                    });
                    let end = json!({
                        "protocolVersion": 1,
                        "epoch": "ep_dead",
                        "sequence": 2,
                        "timestamp": "2026-12-23T00:00:00Z",
                        "type": "host.snapshot.end",
                        "payload": {}
                    });
                    cb(&format!("id: ep_dead:1\ndata: {}\n", aiden_json::to_string(&snap)));
                    cb(&format!("id: ep_dead:2\ndata: {}\n", aiden_json::to_string(&end)));
                }
                tokio::select! {
                    () = self.drop_feed.notified() => {
                        return Err(PeerRegistryError::Transport(PeerTransportError::new(
                            PeerTransportErrorCode::Unavailable,
                            None,
                            None,
                            None,
                            None,
                            None,
                        )));
                    }
                    () = async {
                        if let Some(sig) = &input.signal {
                            sig.cancelled().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        return Ok(PeerRegistryResponse::StreamEnd(aiden_peer::PeerStreamEnd { reason: PeerStreamEndReason::Eof }));
                    }
                }
            }
            Ok(PeerRegistryResponse::Json(json!({})))
        }
        async fn set_enabled(&self, _id: &str, _enabled: bool) -> Result<(), PeerRegistryError> {
            Ok(())
        }
        async fn remove(&self, _id: &str) -> Result<(), PeerRegistryError> {
            Ok(())
        }
        fn on_changed(&self, _l: Arc<dyn Fn() + Send + Sync>) -> u64 {
            1
        }
        fn off_changed(&self, _id: u64) {}
        fn attach_connection_state(&self, _s: aiden_peer::manager::ConnectionStateLookup) {}
    }

    let timers = FakeTimers::new(2_000_000);
    let host = PeerHostView {
        id: "h_dead".to_owned(),
        name: "Studio".to_owned(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: vec!["host-events-v1".to_owned()],
        capabilities: vec!["chat:read".to_owned(), "host:events".to_owned()],
        active_route_kind: Some(PeerRouteKind::Lan),
        routes: None,
        has_suppressed_routes: None,
    };
    let reg = Arc::new(DeadFeedRegistry {
        host,
        connects: AtomicUsize::new(0),
        feed_fails: AtomicBool::new(false),
        drop_feed: Notify::new(),
    });
    let diagnostics: Arc<Mutex<Vec<PeerHostFailureDiagnostic>>> = Arc::new(Mutex::new(Vec::new()));
    let diag_c = Arc::clone(&diagnostics);
    let t_now = Arc::clone(&timers);
    let manager = PeerHostManager::with_failure_log(
        PeerHostManagerOptions {
            registry: reg.clone(),
            broadcast: Arc::new(|_, _| {}),
            now: Some(Arc::new(move || t_now.now_ms())),
            random: Some(Arc::new(|| 0.5)),
            timers: Some(timers.clone()),
        },
        Some(Arc::new(move |d| lock(&diag_c).push(d.clone()))),
    );

    manager.start();
    settle_tasks().await;
    assert!(!manager.feed_snapshot("h_dead").unwrap().expect("snap").stale);
    assert_eq!(manager.statuses()[0].feed, PeerFeedState::Live);

    // Feed dies permanently -> local retries exhaust -> host enters Backoff, rows turn stale, Feed diagnostic emitted.
    reg.feed_fails.store(true, Ordering::SeqCst);
    reg.drop_feed.notify_one();
    settle_tasks().await;
    for &step in PEER_FEED_BACKOFF_STEPS_MS {
        timers.advance(step as i64);
        settle_tasks().await;
    }
    let st = &manager.statuses()[0];
    assert!(matches!(st.state, PeerSupervisorState::Backoff { attempt: 1, .. }), "got {:?}", st.state);
    assert!(manager.feed_snapshot("h_dead").unwrap().expect("snap").stale, "cached feed must be stale");
    assert!(
        lock(&diagnostics).iter().any(|d| d.phase == PeerHostFailurePhase::Feed),
        "must report Feed phase failure diagnostic"
    );

    // Host returns -> advancing host backoff (3s) reconnects and marks rows fresh again.
    reg.feed_fails.store(false, Ordering::SeqCst);
    timers.advance(3_000);
    settle_tasks().await;
    let recovered = &manager.statuses()[0];
    assert!(matches!(recovered.state, PeerSupervisorState::Connected { .. }), "got {:?}", recovered.state);
    assert_eq!(recovered.feed, PeerFeedState::Live);
    assert!(!manager.feed_snapshot("h_dead").unwrap().expect("snap").stale, "rows must be fresh after recovery");
    assert!(reg.connects.load(Ordering::SeqCst) >= 2);
    manager.close();
}

/// Port of `peer-host-manager.test.ts:2365`: blocking errors on `/host/events` (401 -> Auth,
/// IdentityChanged -> IdentityChanged, UnsupportedProtocol -> Protocol) transition supervisor
/// immediately to `Blocked` without consuming local retries.
#[tokio::test]
async fn blocking_errors_on_host_events_transition_supervisor_to_blocked() {
    struct BlockingFeedRegistry {
        host: PeerHostView,
        error: PeerTransportError,
        feed_calls: AtomicUsize,
    }
    #[async_trait]
    impl PeerManagerRegistry for BlockingFeedRegistry {
        async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
            Ok(vec![self.host.clone()])
        }
        async fn connect(&self, _id: &str, _sig: Option<CancellationToken>) -> Result<PeerHostView, PeerRegistryError> {
            Ok(self.host.clone())
        }
        async fn request(
            &self,
            _id: &str,
            input: PeerRequest,
            _on_frame: Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>,
            _opts: PeerRegistryRequestOptions,
        ) -> Result<PeerRegistryResponse, PeerRegistryError> {
            if input.path == "/host/events" {
                self.feed_calls.fetch_add(1, Ordering::SeqCst);
                return Err(PeerRegistryError::Transport(self.error.clone()));
            }
            Ok(PeerRegistryResponse::Json(json!({})))
        }
        async fn set_enabled(&self, _id: &str, _enabled: bool) -> Result<(), PeerRegistryError> {
            Ok(())
        }
        async fn remove(&self, _id: &str) -> Result<(), PeerRegistryError> {
            Ok(())
        }
        fn on_changed(&self, _l: Arc<dyn Fn() + Send + Sync>) -> u64 {
            1
        }
        fn off_changed(&self, _id: u64) {}
        fn attach_connection_state(&self, _s: aiden_peer::manager::ConnectionStateLookup) {}
    }

    let cases = [
        (
            PeerTransportError::new(PeerTransportErrorCode::AuthenticationRequired, Some(401), None, None, None, None),
            PeerBlockedReason::Auth,
        ),
        (
            PeerTransportError::new(
                PeerTransportErrorCode::IdentityChanged,
                None,
                None,
                None,
                Some(PeerIdentityErrorSource::Instance),
                None,
            ),
            PeerBlockedReason::IdentityChanged,
        ),
        (
            PeerTransportError::new(PeerTransportErrorCode::UnsupportedProtocol, None, None, None, None, None),
            PeerBlockedReason::Protocol,
        ),
    ];

    for (err, expected_reason) in cases {
        let timers = FakeTimers::new(3_000_000);
        let host = PeerHostView {
            id: "h_blk".to_owned(),
            name: "Studio".to_owned(),
            enabled: true,
            state: PeerConnectionState::Connected,
            features: vec!["host-events-v1".to_owned()],
            capabilities: vec!["chat:read".to_owned(), "host:events".to_owned()],
            active_route_kind: Some(PeerRouteKind::Lan),
            routes: None,
            has_suppressed_routes: None,
        };
        let reg = Arc::new(BlockingFeedRegistry { host, error: err, feed_calls: AtomicUsize::new(0) });
        let t_now = Arc::clone(&timers);
        let manager = PeerHostManager::new(PeerHostManagerOptions {
            registry: reg.clone(),
            broadcast: Arc::new(|_, _| {}),
            now: Some(Arc::new(move || t_now.now_ms())),
            random: Some(Arc::new(|| 0.0)),
            timers: Some(timers),
        });
        manager.start();
        settle_tasks().await;
        assert_eq!(reg.feed_calls.load(Ordering::SeqCst), 1, "blocking error must not retry locally");
        assert_eq!(
            manager.statuses()[0].state,
            PeerSupervisorState::Blocked { reason: expected_reason },
            "expected Blocked({expected_reason:?})"
        );
        manager.close();
    }
}

/// Port of `peer-host-manager.test.ts:2537`: a stream opening 5 s into a wake grace window
/// records activity on open and stays open past the grace deadline.
#[test]
fn stream_opening_during_wake_grace_window_records_activity_and_stays_open() {
    let timers = FakeTimers::new(4_000_000);
    let liveness = PeerStreamLiveness::new(timers.clone());
    let recycled = Arc::new(AtomicBool::new(false));
    let r_c = Arc::clone(&recycled);

    let entry = liveness.register(
        "h_wake",
        Arc::new(move || {
            r_c.store(true, Ordering::SeqCst);
        }),
    );
    // Wake starts the 20 s LAN grace window.
    liveness.check_host("h_wake", PEER_STREAM_LIVENESS_LAN_GRACE_MS, None);
    timers.advance(5_000);

    // Stream opens 5 s into the grace window -> on_open records activity.
    entry.record_activity();

    // Advance well past the grace deadline -> must NOT recycle!
    timers.advance(PEER_STREAM_LIVENESS_LAN_GRACE_MS as i64);
    assert!(!recycled.load(Ordering::SeqCst), "stream opened inside grace window must stay open");
    entry.unregister();
}

/// Port of `peer-host-manager.test.ts:2596`: preferred-route checks apply up to +20% jitter
/// (`random = 1.0` -> 72 s, 144 s) without shortening the 5-minute cooldown floor.
#[tokio::test]
async fn preferred_route_checks_apply_up_to_20_percent_jitter_without_shortening_cooldown() {
    struct JitterRouteRegistry {
        host: PeerHostView,
        policy: Arc<PeerRoutePolicy>,
        timers: Arc<FakeTimers>,
        checks: AtomicUsize,
        switch_next: AtomicBool,
    }
    #[async_trait]
    impl PeerManagerRegistry for JitterRouteRegistry {
        async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
            Ok(vec![self.host.clone()])
        }
        async fn connect(&self, _id: &str, _sig: Option<CancellationToken>) -> Result<PeerHostView, PeerRegistryError> {
            Ok(self.host.clone())
        }
        fn has_prefer_reachable_route(&self) -> bool {
            true
        }
        async fn prefer_reachable_route(&self, _id: &str, _sig: Option<CancellationToken>) -> bool {
            self.checks.fetch_add(1, Ordering::SeqCst);
            if self.switch_next.swap(false, Ordering::SeqCst) {
                self.policy.record_switch_attempt("h_jit");
                self.policy.record_connected_route("h_jit", Some(PeerRouteKind::Tailscale), self.timers.now_ms());
                return false;
            }
            self.policy.record_unreachable("h_jit");
            false
        }
        fn route_policy(&self) -> Option<Arc<PeerRoutePolicy>> {
            Some(Arc::clone(&self.policy))
        }
        async fn request(
            &self,
            _id: &str,
            _in: PeerRequest,
            _cb: Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>,
            _opts: PeerRegistryRequestOptions,
        ) -> Result<PeerRegistryResponse, PeerRegistryError> {
            Ok(PeerRegistryResponse::Json(json!({})))
        }
        async fn set_enabled(&self, _id: &str, _enabled: bool) -> Result<(), PeerRegistryError> {
            Ok(())
        }
        async fn remove(&self, _id: &str) -> Result<(), PeerRegistryError> {
            Ok(())
        }
        fn on_changed(&self, _l: Arc<dyn Fn() + Send + Sync>) -> u64 {
            1
        }
        fn off_changed(&self, _id: u64) {}
        fn attach_connection_state(&self, _s: aiden_peer::manager::ConnectionStateLookup) {}
    }

    let timers = FakeTimers::new(5_000_000);
    let policy = Arc::new(PeerRoutePolicy::new());
    let host = PeerHostView {
        id: "h_jit".to_owned(),
        name: "Studio".to_owned(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: vec![],
        capabilities: vec!["chat:read".to_owned()],
        active_route_kind: Some(PeerRouteKind::Tailscale),
        routes: Some(vec![
            PeerHostRouteView {
                id: "r_lan".to_owned(),
                kind: PeerRouteKind::Lan,
                origin: PeerRouteOrigin::Paired,
                active: false,
            },
            PeerHostRouteView {
                id: "r_ts".to_owned(),
                kind: PeerRouteKind::Tailscale,
                origin: PeerRouteOrigin::Paired,
                active: true,
            },
        ]),
        has_suppressed_routes: None,
    };
    let reg = Arc::new(JitterRouteRegistry {
        host,
        policy: Arc::clone(&policy),
        timers: Arc::clone(&timers),
        checks: AtomicUsize::new(0),
        switch_next: AtomicBool::new(false),
    });
    let t_mgr = Arc::clone(&timers);
    let manager = PeerHostManager::new(PeerHostManagerOptions {
        registry: reg.clone(),
        broadcast: Arc::new(|_, _| {}),
        now: Some(Arc::new(move || t_mgr.now_ms())),
        random: Some(Arc::new(|| 1.0)),
        timers: Some(timers.clone()),
    });
    manager.start();
    settle_tasks().await;

    // Initial check with random = 1.0 (+20% jitter): 60 s -> 72 s.
    timers.advance(71_999);
    settle_tasks().await;
    assert_eq!(reg.checks.load(Ordering::SeqCst), 0, "must wait full 72 s with +20% jitter");
    timers.advance(1);
    settle_tasks().await;
    assert_eq!(reg.checks.load(Ordering::SeqCst), 1);

    // Second check after 1 failure: 120 s * 1.2 = 144 s.
    timers.advance(143_999);
    settle_tasks().await;
    assert_eq!(reg.checks.load(Ordering::SeqCst), 1, "must wait full 144 s after first failure");
    reg.switch_next.store(true, Ordering::SeqCst);
    timers.advance(1);
    settle_tasks().await;
    assert_eq!(reg.checks.load(Ordering::SeqCst), 2);

    // Bounced switch installed 5-minute cooldown (300 s): jitter must NEVER shorten it below 300 s!
    timers.advance(PEER_ROUTE_SWITCH_COOLDOWN_MS as i64 - 1);
    settle_tasks().await;
    assert_eq!(reg.checks.load(Ordering::SeqCst), 2, "cooldown must not be shortened below 300 s");
    timers.advance(1);
    settle_tasks().await;
    assert_eq!(reg.checks.load(Ordering::SeqCst), 3);
    manager.close();
}

/// Port of `peer-host-manager.test.ts:2660`: real `PeerHostRegistry` preferred-route checks back
/// off once per failure (`60, 120, 240, 480, 960, 1800, 1800 s`), reset on `wake()` without
/// inflating from a wake probe failure, and enforce the 5-minute bounced-switch cooldown (even
/// across `wake()`).
#[tokio::test]
async fn real_registry_preferred_route_backoff_wake_reset_and_bounced_switch_cooldown() {
    struct RouteFakeClient {
        endpoint: String,
        lan_reachable: Arc<AtomicBool>,
        lan_probes: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl PeerClient for RouteFakeClient {
        async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
            let is_lan = self.endpoint.contains(".local");
            if is_lan {
                self.lan_probes.fetch_add(1, Ordering::SeqCst);
                if !self.lan_reachable.load(Ordering::SeqCst) {
                    return Err(PeerTransportError::new(
                        PeerTransportErrorCode::Unavailable,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ));
                }
            }
            if input.path == "/server" {
                return Ok(json!({
                    "protocolVersion": 1,
                    "appVersion": "0.73.0",
                    "instanceId": "h_reg_route",
                    "displayName": "Studio",
                    "platform": "mac",
                    "apiRevision": 75,
                    "features": [],
                    "capabilities": ["chat:read"],
                }));
            }
            Ok(json!({}))
        }
        async fn binary(&self, _input: PeerRequest) -> Result<aiden_peer::PeerBinary, PeerTransportError> {
            unreachable!()
        }
        async fn events(
            &self,
            _input: PeerRequest,
            _on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
        ) -> Result<aiden_peer::PeerStreamEnd, PeerTransportError> {
            Ok(aiden_peer::PeerStreamEnd { reason: PeerStreamEndReason::Eof })
        }
    }

    struct MemStorage(Mutex<Vec<StoredPeerHost>>);
    #[async_trait]
    impl PeerHostStorage for MemStorage {
        async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
            Ok(lock(&self.0).clone())
        }
        async fn save(
            &self,
            hosts: Vec<StoredPeerHost>,
            _is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
        ) -> Result<(), String> {
            *lock(&self.0) = hosts;
            Ok(())
        }
    }

    let timers = FakeTimers::new(6_000_000);
    let lan_reachable = Arc::new(AtomicBool::new(false));
    let lan_probes = Arc::new(AtomicUsize::new(0));
    let spki = format!("sha256/{}=", "A".repeat(43));

    let stored = StoredPeerHost {
        id: "h_reg_route".to_owned(),
        name: "Studio".to_owned(),
        device_id: "dev_1".to_owned(),
        credential: "c".repeat(43),
        enabled: true,
        endpoint: "https://studio.server.example/api/aiden/v1".to_owned(),
        server_spki_sha256: spki.clone(),
        ca_certificate_der_base64: None,
        capabilities: vec!["chat:read".to_owned()],
        features: vec![],
        routes: Some(vec![
            PeerRoute {
                id: aiden_peer::peer_route_id("https://studio.local:4101/api/aiden/v1"),
                kind: PeerRouteKind::Lan,
                origin: PeerRouteOrigin::Paired,
                endpoint: "https://studio.local:4101/api/aiden/v1".to_owned(),
                server_spki_sha256: spki.clone(),
                ca_certificate_der_base64: Some("AAAA".to_owned()),
                addresses: None,
            },
            PeerRoute {
                id: aiden_peer::peer_route_id("https://studio.server.example/api/aiden/v1"),
                kind: PeerRouteKind::Tailscale,
                origin: PeerRouteOrigin::Paired,
                endpoint: "https://studio.server.example/api/aiden/v1".to_owned(),
                server_spki_sha256: spki,
                ca_certificate_der_base64: None,
                addresses: None,
            },
        ]),
        suppressed_routes: None,
    };

    let lr = Arc::clone(&lan_reachable);
    let lp = Arc::clone(&lan_probes);
    let t_reg = Arc::clone(&timers);
    let registry = Arc::new(PeerHostRegistry::new(PeerHostRegistryOptions {
        storage: Arc::new(MemStorage(Mutex::new(vec![stored]))),
        local_instance_id: Arc::new(|| Box::pin(async { Ok("local_mac".to_owned()) })),
        client_version: "0.73.0".to_owned(),
        device_name: "Local Mac".to_owned(),
        platform: PeerPlatform::Mac,
        now: Some(Arc::new(move || t_reg.now_ms())),
        client: Some(Arc::new(move |trust| {
            Arc::new(RouteFakeClient {
                endpoint: trust.endpoint.clone(),
                lan_reachable: Arc::clone(&lr),
                lan_probes: Arc::clone(&lp),
            }) as Arc<dyn PeerClient>
        })),
        bootstrap: None,
        lan_addresses: None,
        changed: None,
        repinned: None,
        on_analytics: None,
    }));

    let t_mgr = Arc::clone(&timers);
    let manager = PeerHostManager::new(PeerHostManagerOptions {
        registry: registry.clone(),
        broadcast: Arc::new(|_, _| {}),
        now: Some(Arc::new(move || t_mgr.now_ms())),
        random: Some(Arc::new(|| 0.5)),
        timers: Some(timers.clone()),
    });
    manager.start();
    settle_tasks().await;
    // Connected on Tailscale after initial LAN attempt fails.
    let baseline_probes = lan_probes.load(Ordering::SeqCst);

    // Preferred-route checks back off once per failure: 60s, 120s, 240s, 480s, 960s, 1800s, 1800s.
    let expected_steps = [60_000_i64, 120_000, 240_000, 480_000, 960_000, 1_800_000, 1_800_000];
    let mut expected_probes = baseline_probes;
    for step in expected_steps {
        timers.advance(step - 1);
        settle_tasks().await;
        assert_eq!(lan_probes.load(Ordering::SeqCst), expected_probes, "should not probe before {step} ms");
        timers.advance(1);
        settle_tasks().await;
        expected_probes += 1;
        assert_eq!(lan_probes.load(Ordering::SeqCst), expected_probes, "must probe at {step} ms");
    }

    // wake() resets preferred-route backoff and probes LAN without inflating failures when LAN is still down.
    manager.wake();
    timers.advance(PEER_WAKE_COALESCE_MS as i64);
    settle_tasks().await;
    expected_probes += 1;
    assert_eq!(lan_probes.load(Ordering::SeqCst), expected_probes, "wake probes preferred LAN once");

    // Because wake probe failure does NOT inflate backoff, next scheduled check starts fresh at 60s!
    timers.advance(59_999);
    settle_tasks().await;
    assert_eq!(lan_probes.load(Ordering::SeqCst), expected_probes);
    timers.advance(1);
    settle_tasks().await;
    expected_probes += 1;
    assert_eq!(lan_probes.load(Ordering::SeqCst), expected_probes, "post-wake scheduled check starts fresh");

    // Bounced-switch cooldown (5 min) persists even across wake()!
    registry.route_policy().record_switch_attempt("h_reg_route");
    registry.route_policy().record_connected_route("h_reg_route", Some(PeerRouteKind::Tailscale), timers.now_ms());
    manager.wake();
    timers.advance(PEER_WAKE_COALESCE_MS as i64);
    settle_tasks().await;
    assert_eq!(
        lan_probes.load(Ordering::SeqCst),
        expected_probes,
        "wake() must respect active 5-minute bounced-switch cooldown"
    );

    // Once cooldown expires (300 s), scheduled check probes again.
    timers.advance(PEER_ROUTE_SWITCH_COOLDOWN_MS as i64);
    settle_tasks().await;
    assert!(
        lan_probes.load(Ordering::SeqCst) > expected_probes,
        "preferred-route checks resume once 5-minute cooldown expires"
    );
    manager.close();
}
