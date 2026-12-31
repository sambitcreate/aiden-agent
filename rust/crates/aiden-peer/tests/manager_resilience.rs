//! Supervisor resilience for B-27 (`#1151` + `#1160`), ported from main's
//! `main/services/peer-host-manager.test.ts` at `f50cd3847e` (each test names its lines). Every
//! stream here is opened, answered and closed by hand through [`ControlledRegistry`], so a test
//! says exactly which request the manager made and when.
//!
//! port-of: main/services/peer-host-manager.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_peer::manager::ConnectionStateLookup;
use aiden_peer::route_policy::{PEER_ROUTE_CHECK_INITIAL_MS, PEER_ROUTE_CHECK_MAX_MS, PEER_ROUTE_SWITCH_COOLDOWN_MS};
use aiden_peer::transport::PeerStreamEndReason;
use aiden_peer::types::PeerHostEventLoopStall;
use aiden_peer::{
    PEER_BOT_SESSION_CHANNEL, PEER_FEED_BACKOFF_STEPS_MS, PEER_FEED_RETRY_LIMIT, PEER_RECYCLE_RECONNECT_JITTER_MS,
    PEER_RUN_FRAME_CHANNEL, PEER_STREAM_LIVENESS_LAN_GRACE_MS, PEER_STREAM_LIVENESS_TAILSCALE_GRACE_MS,
    PEER_WAKE_COALESCE_MS, PeerBlockedReason, PeerBotSessionStreamState, PeerBotSessionStreams,
    PeerBotSessionStreamsOptions, PeerClient, PeerConnectionFailure, PeerConnectionState, PeerFeedState,
    PeerHostFailure, PeerHostFailureDiagnostic, PeerHostFailurePhase, PeerHostManager, PeerHostManagerOptions,
    PeerHostRegistry, PeerHostRegistryOptions, PeerHostRouteView, PeerHostStatus, PeerHostStorage, PeerHostView,
    PeerIdentityErrorSource, PeerManagerRegistry, PeerPlatform, PeerRegistryError, PeerRegistryRequestOptions,
    PeerRegistryResponse, PeerRequest, PeerRouteKind, PeerRouteOrigin, PeerRoutePolicy, PeerRunTimers, PeerStreamEnd,
    PeerSupervisorState, PeerTransportError, PeerTransportErrorCode, PeerTrust, StoredPeerHost, TokioRunTimers,
    peer_backoff_delay, peer_feed_backoff_delay, peer_route,
};
use aiden_remote_tls::{TlsIdentityOptions, load_or_create_tls_identity, parse_certificate_pem};
use async_trait::async_trait;
use base64::Engine as _;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const CAPABILITIES: &[&str] = &["chat:read", "chat:write", "host:events", "runs:observe", "runs:control"];
const FEATURES: &[&str] = &["host-events-v1", "run-streams-v1", "run-control-v1"];
/// The host's SSE heartbeat (`AIDEN_REMOTE_SSE_HEARTBEAT_MS`).
const HEARTBEAT_MS: u64 = 15_000;
const FEED: &str = "/host/events";
const RUN: &str = "/runs/run-1/events";
const BOT: &str = "/bots/bot-1/session/events";

type FrameFn = Box<dyn for<'a> FnMut(&'a str) + Send + 'static>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn transport_error(code: PeerTransportErrorCode, status: Option<u16>) -> PeerTransportError {
    PeerTransportError::new(code, status, None, None, None, None)
}

fn unavailable() -> PeerTransportError {
    transport_error(PeerTransportErrorCode::Unavailable, None)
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
    fn new() -> Arc<Self> {
        Arc::new(Self {
            now: AtomicI64::new(1_000_000),
            next_id: AtomicU64::new(1),
            entries: Mutex::new(BTreeMap::new()),
        })
    }

    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    /// Moves the clock, then lets the woken tasks run.
    async fn advance(&self, delta_ms: u64) {
        let target = self.now_ms() + delta_ms as i64;
        loop {
            let next_due = {
                let mut map = lock(&self.entries);
                let due_key =
                    map.iter().filter(|(_, e)| e.due <= target).min_by_key(|(id, e)| (e.due, **id)).map(|(id, _)| *id);
                due_key.and_then(|id| map.remove(&id))
            };
            let Some(entry) = next_due else { break };
            self.now.store(entry.due, Ordering::SeqCst);
            (entry.callback)();
        }
        self.now.store(target, Ordering::SeqCst);
        settle().await;
    }
}

impl PeerRunTimers for FakeTimers {
    fn set(&self, callback: Box<dyn FnOnce() + Send + 'static>, delay_ms: u64) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let due = self.now_ms() + delay_ms as i64;
        lock(&self.entries).insert(id, FakeTimerEntry { due, callback });
        id
    }

    fn clear(&self, handle: u64) {
        lock(&self.entries).remove(&handle);
    }
}

async fn settle() {
    for _ in 0..60 {
        tokio::task::yield_now().await;
    }
}

/// One stream request the manager made (the TS tests' `ControlledStream`).
struct ControlledStream {
    path: String,
    last_event_id: Option<String>,
    aborted: AtomicBool,
    on_frame: Mutex<Option<FrameFn>>,
    on_open: Option<Arc<dyn Fn() + Send + Sync>>,
    on_activity: Option<Arc<dyn Fn() + Send + Sync>>,
    end: Mutex<Option<oneshot::Sender<Result<PeerStreamEndReason, PeerTransportError>>>>,
}

impl ControlledStream {
    fn frame(&self, frame: &str) {
        if let Some(on_frame) = lock(&self.on_frame).as_mut() {
            on_frame(frame);
        }
    }

    fn open(&self) {
        if let Some(on_open) = &self.on_open {
            on_open();
        }
    }

    fn activity(&self) {
        if let Some(on_activity) = &self.on_activity {
            on_activity();
        }
    }

    async fn finish(&self, end: Result<PeerStreamEndReason, PeerTransportError>) {
        let sent = lock(&self.end).take().is_some_and(|sender| sender.send(end).is_ok());
        assert!(sent, "the manager still waits on this stream");
        settle().await;
    }

    fn aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }
}

/// `registry` of the TS tests: every stream request stays open until the test ends it.
struct ControlledRegistry {
    view: PeerHostView,
    connects: AtomicUsize,
    probes: AtomicUsize,
    /// Requests fail with this at once while it is set.
    failure: Mutex<Option<PeerTransportError>>,
    /// Requests wait for the test to accept them.
    hold_open: AtomicBool,
    streams: Mutex<Vec<Arc<ControlledStream>>>,
    /// Where the manager says how each host is connected.
    states: Mutex<Option<ConnectionStateLookup>>,
    /// What the manager answered, asked while it took a host's pause.
    states_read: Mutex<Vec<Option<PeerConnectionState>>>,
}

impl ControlledRegistry {
    fn new(view: PeerHostView) -> Arc<Self> {
        Arc::new(Self {
            view,
            connects: AtomicUsize::new(0),
            probes: AtomicUsize::new(0),
            failure: Mutex::new(None),
            hold_open: AtomicBool::new(false),
            streams: Mutex::new(Vec::new()),
            states: Mutex::new(None),
            states_read: Mutex::new(Vec::new()),
        })
    }

    fn fail_with(&self, error: Option<PeerTransportError>) {
        *lock(&self.failure) = error;
    }

    fn streams(&self, path: &str) -> Vec<Arc<ControlledStream>> {
        lock(&self.streams).iter().filter(|stream| stream.path == path).cloned().collect()
    }

    fn count(&self, path: &str) -> usize {
        self.streams(path).len()
    }

    fn last(&self, path: &str) -> Arc<ControlledStream> {
        self.streams(path).pop().unwrap_or_else(|| panic!("no stream was requested for {path}"))
    }
}

#[async_trait]
impl PeerManagerRegistry for ControlledRegistry {
    async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
        Ok(vec![self.view.clone()])
    }
    async fn connect(&self, _id: &str, _signal: Option<CancellationToken>) -> Result<PeerHostView, PeerRegistryError> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        Ok(self.view.clone())
    }
    fn take_event_loop_stall(&self, id: &str) -> Option<PeerHostEventLoopStall> {
        let (states, id) = (lock(&self.states).clone()?, id.to_owned());
        let (answer, answered) = std::sync::mpsc::channel();
        std::thread::spawn(move || answer.send(states(&id)));
        lock(&self.states_read).extend(answered.recv_timeout(Duration::from_secs(5)));
        None
    }
    fn has_probe(&self) -> bool {
        true
    }
    async fn probe(&self, _id: &str, _signal: Option<CancellationToken>) -> Result<(), PeerRegistryError> {
        self.probes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn request(
        &self,
        _id: &str,
        input: PeerRequest,
        on_frame: Option<FrameFn>,
        _options: PeerRegistryRequestOptions,
    ) -> Result<PeerRegistryResponse, PeerRegistryError> {
        if let Some(error) = lock(&self.failure).clone() {
            return Err(PeerRegistryError::Transport(error));
        }
        let (end, ended) = oneshot::channel();
        let stream = Arc::new(ControlledStream {
            path: input.path,
            last_event_id: input.last_event_id,
            aborted: AtomicBool::new(false),
            on_frame: Mutex::new(on_frame),
            on_open: input.on_open,
            on_activity: input.on_activity,
            end: Mutex::new(Some(end)),
        });
        lock(&self.streams).push(Arc::clone(&stream));
        if !self.hold_open.load(Ordering::SeqCst) {
            stream.open();
        }
        let signal = input.signal.unwrap_or_default();
        tokio::select! {
            result = ended => match result {
                Ok(Ok(reason)) => Ok(PeerRegistryResponse::StreamEnd(PeerStreamEnd { reason })),
                Ok(Err(error)) => Err(PeerRegistryError::Transport(error)),
                Err(_) => Err(PeerRegistryError::Transport(unavailable())),
            },
            () = signal.cancelled() => {
                stream.aborted.store(true, Ordering::SeqCst);
                Err(PeerRegistryError::Transport(unavailable()))
            }
        }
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
    fn attach_connection_state(&self, state: ConnectionStateLookup) {
        *lock(&self.states) = Some(state);
    }
}

fn host_view(id: &str, kind: PeerRouteKind, bots: bool) -> PeerHostView {
    let owned = |items: &[&str], extra: &[&str]| -> Vec<String> {
        let extra = if bots { extra } else { &[] };
        items.iter().chain(extra).map(|&item| item.to_owned()).collect()
    };
    PeerHostView {
        id: id.to_owned(),
        name: "Studio".to_owned(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: owned(FEATURES, &["bot-durable-session-v1"]),
        capabilities: owned(CAPABILITIES, &["bot:read", "bot:write"]),
        active_route_kind: Some(kind),
        routes: None,
        has_suppressed_routes: None,
    }
}

/// `snapshot(sequence)`: the host's whole feed in one frame.
fn snapshot(sequence: u64) -> String {
    let data = json!({
        "protocolVersion": 1,
        "streamId": "host",
        "sequence": sequence,
        "timestamp": "1970-01-01T00:00:01.000Z",
        "type": "snapshot",
        "terminal": false,
        "payload": {
            "epoch": "epoch_1",
            "sequence": sequence,
            "summaries": [],
            "runs": [],
            "workspaces": [],
            "bots": [],
        },
    });
    format!("id: epoch_1:{sequence}\nevent: snapshot\ndata: {}", aiden_json::to_string(&data))
}

/// The feed's news that `run_id` started in `chat_id`.
fn run_started(sequence: u64, run_id: &str, chat_id: &str) -> String {
    let data = json!({
        "protocolVersion": 1,
        "streamId": "host",
        "sequence": sequence,
        "timestamp": "1970-01-01T00:00:02.000Z",
        "type": "run.state",
        "terminal": false,
        "payload": { "chatId": chat_id, "runId": run_id, "state": "running", "unread": false },
    });
    format!("id: epoch_1:{sequence}\nevent: run.state\ndata: {}", aiden_json::to_string(&data))
}

/// What to do once, when the stream next falls idle.
type OnIdle = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// A manager over a fake registry and clock, with what it told the windows.
struct Harness {
    timers: Arc<FakeTimers>,
    manager: PeerHostManager,
    messages: Arc<Mutex<Vec<(String, Value)>>>,
    failures: Arc<Mutex<Vec<PeerHostFailureDiagnostic>>>,
    /// Runs once, inside the manager's own call, when a run stream says it is idle.
    on_idle: OnIdle,
}

impl Harness {
    async fn start(registry: Arc<dyn PeerManagerRegistry>, timers: Arc<FakeTimers>, random: f64) -> Self {
        let messages: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let failures: Arc<Mutex<Vec<PeerHostFailureDiagnostic>>> = Arc::default();
        let on_idle = OnIdle::default();
        let (sent, failed, clock) = (Arc::clone(&messages), Arc::clone(&failures), Arc::clone(&timers));
        let idle = Arc::clone(&on_idle);
        let manager = PeerHostManager::with_failure_log(
            PeerHostManagerOptions {
                registry,
                broadcast: Arc::new(move |channel, payload| {
                    let is_idle = channel == PEER_RUN_FRAME_CHANNEL
                        && payload.get("state").and_then(Value::as_str) == Some("idle");
                    lock(&sent).push((channel.to_owned(), payload));
                    if is_idle && let Some(run) = { lock(&idle).take() } {
                        run();
                    }
                }),
                now: Some(Arc::new(move || clock.now_ms())),
                random: Some(Arc::new(move || random)),
                timers: Some(timers.clone()),
            },
            Some(Arc::new(move |failure| lock(&failed).push(failure.clone()))),
        );
        manager.when_ready().await;
        settle().await;
        Self { timers, manager, messages, failures, on_idle }
    }

    fn status(&self) -> PeerHostStatus {
        self.manager.statuses().pop().unwrap_or_else(|| panic!("the manager follows no host"))
    }

    fn connected(&self) -> bool {
        matches!(self.status().state, PeerSupervisorState::Connected { .. })
    }

    /// The last stream state a window heard on `channel`.
    fn stream_state(&self, channel: &str) -> Option<String> {
        lock(&self.messages)
            .iter()
            .rev()
            .find(|(at, message)| at == channel && message.get("kind").and_then(Value::as_str) == Some("state"))
            .and_then(|(_, message)| message.get("state").and_then(Value::as_str).map(str::to_owned))
    }

    async fn open_run_and_bot(&self, host_id: &str) {
        let run = self.manager.run_subscribe(host_id, &json!({ "runId": "run-1" }), Some(0), "win-1").await;
        assert!(run.is_ok(), "the run is followed");
        let bot = self.manager.bot_session_subscribe(host_id, "bot-1", "win-1").await;
        assert!(bot.is_ok(), "the Bot's chat is followed");
        settle().await;
    }
}

/// The registry lists hosts under its own lock and asks the manager how each is connected. Were the
/// manager to hold its lock while it asks the registry, the two would wait for each other for ever.
#[tokio::test]
async fn the_registry_may_ask_for_connection_states_while_the_manager_takes_a_pause() {
    let registry = ControlledRegistry::new(host_view("host_a", PeerRouteKind::Lan, true));
    let h = Harness::start(registry.clone(), FakeTimers::new(), 0.5).await;
    assert!(h.connected());
    assert_eq!(lock(&registry.states_read).len(), 1, "the manager answered");
    h.manager.close();
}

/// ts: transient host feed errors and non-capped EOF retry locally from cursor without aborting sibling run or bot streams
/// `peer-host-manager.test.ts:2052`: a failed or ended feed retries on its own from its cursor,
/// and the run and Bot streams beside it stay open.
#[tokio::test]
async fn transient_feed_errors_retry_locally_from_the_cursor_and_leave_sibling_streams_open() {
    let registry = ControlledRegistry::new(host_view("host_a", PeerRouteKind::Lan, true));
    let h = Harness::start(registry.clone(), FakeTimers::new(), 0.5).await;
    let feed = registry.last(FEED);
    feed.frame(&snapshot(1));
    settle().await;
    assert_eq!(h.status().feed, PeerFeedState::Live);

    h.open_run_and_bot("host_a").await;
    let (run, bot) = (registry.last(RUN), registry.last(BOT));
    let siblings_open = || {
        assert!(!run.aborted(), "the run stream survives a feed error");
        assert!(!bot.aborted(), "the Bot stream survives a feed error");
        assert_eq!(h.stream_state(PEER_RUN_FRAME_CHANNEL).as_deref(), Some("streaming"));
        assert_eq!(h.stream_state(PEER_BOT_SESSION_CHANNEL).as_deref(), Some("streaming"));
    };
    siblings_open();

    // 1. A transient error is retried here after 250 ms, from the cursor.
    let generation = h.status().generation;
    feed.finish(Err(unavailable())).await;
    assert!(h.connected());
    assert_eq!((h.status().generation, h.status().feed), (generation, PeerFeedState::Syncing));
    siblings_open();
    h.timers.advance(PEER_FEED_BACKOFF_STEPS_MS[0] - 1).await;
    assert_eq!(registry.count(FEED), 1);
    h.timers.advance(1).await;
    assert_eq!(registry.count(FEED), 2);
    let feed = registry.last(FEED);
    assert_eq!(feed.last_event_id.as_deref(), Some("epoch_1:1"), "resumes from the cursor");
    assert_eq!(h.status().feed, PeerFeedState::Live);

    // 2. Opening without a frame is not progress: the next retry waits 500 ms.
    feed.finish(Ok(PeerStreamEndReason::Eof)).await;
    assert!(h.connected());
    assert_eq!(h.status().feed, PeerFeedState::Syncing);
    siblings_open();
    h.timers.advance(PEER_FEED_BACKOFF_STEPS_MS[1] - 1).await;
    assert_eq!(registry.count(FEED), 2);
    h.timers.advance(1).await;
    assert_eq!(registry.count(FEED), 3);
    let feed = registry.last(FEED);
    assert_eq!(feed.last_event_id.as_deref(), Some("epoch_1:1"));

    // 3. A real frame resets the ladder.
    feed.frame(&snapshot(2));
    settle().await;
    feed.finish(Err(unavailable())).await;
    assert!(h.connected());
    h.timers.advance(PEER_FEED_BACKOFF_STEPS_MS[0] - 1).await;
    assert_eq!(registry.count(FEED), 3);
    h.timers.advance(1).await;
    assert_eq!(registry.count(FEED), 4);
    assert_eq!(registry.last(FEED).last_event_id.as_deref(), Some("epoch_1:2"));
    assert_eq!(h.status().feed, PeerFeedState::Live);
    assert_eq!(registry.connects.load(Ordering::SeqCst), 1);
    siblings_open();
    h.manager.close();
}

/// ts: a dead host feed goes offline, marks rows stale, reports diagnostics and retries on host backoff within the bounded window
/// `peer-host-manager.test.ts:2217`: a feed that stays dead takes the host offline inside the retry
/// ladder, marks its rows stale, reports one feed failure, and comes back on the host's backoff.
#[tokio::test]
async fn a_dead_feed_goes_offline_marks_rows_stale_and_recovers_on_host_backoff() {
    let registry = ControlledRegistry::new(host_view("host_dead", PeerRouteKind::Lan, true));
    let h = Harness::start(registry.clone(), FakeTimers::new(), 0.5).await;
    let feed = registry.last(FEED);
    feed.frame(&snapshot(1));
    settle().await;
    let stale = || h.manager.feed_snapshot("host_dead").unwrap().expect("the feed's rows").stale;
    assert_eq!(h.status().feed, PeerFeedState::Live);
    assert!(!stale());
    h.open_run_and_bot("host_dead").await;
    let (run, bot) = (registry.last(RUN), registry.last(BOT));

    registry.fail_with(Some(unavailable()));
    feed.finish(Err(unavailable())).await;
    for step in 1..PEER_FEED_RETRY_LIMIT as u32 {
        assert!(h.connected(), "still retrying at step {step}");
        assert_eq!((h.status().feed, h.status().stale), (PeerFeedState::Syncing, false));
        assert!(!run.aborted() && !bot.aborted());
        h.timers.advance(peer_feed_backoff_delay(step, || 0.5) - 1).await;
        assert!(h.connected());
        h.timers.advance(1).await;
    }

    let failed = h.status();
    let PeerSupervisorState::Backoff { retry_at, .. } = failed.state else {
        panic!("the host is offline, not {:?}", failed.state)
    };
    assert_eq!(failed.feed, PeerFeedState::Off);
    assert_eq!(failed.failure, Some(PeerConnectionFailure::Unreachable));
    assert!(failed.stale && stale());
    assert!(run.aborted() && bot.aborted(), "a host that is offline ends its other streams");
    assert_eq!(retry_at - h.timers.now_ms(), peer_backoff_delay(1, || 0.5) as i64);
    let last = lock(&h.failures).last().cloned().expect("a reported failure");
    assert_eq!(last.phase, PeerHostFailurePhase::Feed);
    assert_eq!(last.failure, PeerHostFailure::Retrying(PeerConnectionFailure::Unreachable));
    assert_eq!(registry.connects.load(Ordering::SeqCst), 1);

    registry.fail_with(None);
    h.timers.advance((retry_at - h.timers.now_ms()) as u64).await;
    assert_eq!(registry.connects.load(Ordering::SeqCst), 2);
    assert!(h.connected());
    registry.last(FEED).frame(&snapshot(2));
    settle().await;
    assert_eq!(h.status().feed, PeerFeedState::Live);
    assert!(!stale());
    h.manager.close();
}

/// ts: blocking errors on /host/events still transition the host supervisor to blocked
/// `peer-host-manager.test.ts:2365`: an error no retry can fix blocks the host at once.
#[tokio::test]
async fn blocking_errors_on_the_feed_block_the_host() {
    let identity = PeerTransportError::new(
        PeerTransportErrorCode::IdentityChanged,
        None,
        None,
        None,
        Some(PeerIdentityErrorSource::Instance),
        None,
    );
    for (error, reason) in [
        (transport_error(PeerTransportErrorCode::AuthenticationRequired, Some(401)), PeerBlockedReason::Auth),
        (identity, PeerBlockedReason::IdentityChanged),
        (transport_error(PeerTransportErrorCode::UnsupportedProtocol, None), PeerBlockedReason::Protocol),
    ] {
        let registry = ControlledRegistry::new(host_view("host_block", PeerRouteKind::Tailscale, false));
        registry.fail_with(Some(error));
        let h = Harness::start(registry, FakeTimers::new(), 0.5).await;
        assert_eq!(h.status().state, PeerSupervisorState::Blocked { reason });
        h.manager.close();
    }
}

/// ts: wake recycles only silent SSE streams within ${graceMs} ms on ${routeKind} while active streams stay open
/// `peer-host-manager.test.ts:2422`: a wake reopens only the streams that stay silent past the
/// grace time, after a jittered delay, and keeps the host connected.
#[tokio::test]
async fn a_wake_recycles_only_silent_streams() {
    for (kind, grace) in [
        (PeerRouteKind::Lan, PEER_STREAM_LIVENESS_LAN_GRACE_MS),
        (PeerRouteKind::Tailscale, PEER_STREAM_LIVENESS_TAILSCALE_GRACE_MS),
    ] {
        let registry = ControlledRegistry::new(host_view("host_wake", kind, true));
        let h = Harness::start(registry.clone(), FakeTimers::new(), 0.5).await;
        h.open_run_and_bot("host_wake").await;
        let (feed, run, bot) = (registry.last(FEED), registry.last(RUN), registry.last(BOT));
        let generation = h.status().generation;

        h.manager.wake();
        h.timers.advance(PEER_WAKE_COALESCE_MS).await;
        assert_eq!(registry.probes.load(Ordering::SeqCst), 1);
        h.timers.advance(HEARTBEAT_MS - 1).await;
        assert!(!feed.aborted(), "nothing is recycled before the heartbeat");
        h.timers.advance(1).await;
        run.activity();
        h.timers.advance(grace - HEARTBEAT_MS - 1).await;
        assert!(!feed.aborted() && !bot.aborted() && !run.aborted(), "nothing is recycled inside the grace time");

        h.timers.advance(1).await;
        assert!(feed.aborted() && bot.aborted(), "the silent streams are recycled");
        assert!(!run.aborted(), "the stream with a heartbeat stays open");
        assert!(h.connected());
        assert_eq!(h.status().generation, generation);

        h.timers.advance(PEER_RECYCLE_RECONNECT_JITTER_MS / 2 - 1).await;
        assert_eq!((registry.count(FEED), registry.count(BOT)), (1, 1), "reopened after the jittered delay");
        h.timers.advance(1).await;
        assert_eq!((registry.count(FEED), registry.count(BOT), registry.count(RUN)), (2, 2, 1));
        h.manager.close();
    }
}

/// ts: a stream opening during the wake grace window records activity on open and stays open
/// `peer-host-manager.test.ts:2537`: a stream accepted inside the grace time counts as alive.
#[tokio::test]
async fn a_stream_that_opens_during_the_wake_grace_time_stays_open() {
    let registry = ControlledRegistry::new(host_view("host_open", PeerRouteKind::Lan, false));
    registry.hold_open.store(true, Ordering::SeqCst);
    let h = Harness::start(registry.clone(), FakeTimers::new(), 0.5).await;
    let feed = registry.last(FEED);
    h.manager.wake();
    h.timers.advance(PEER_WAKE_COALESCE_MS).await;
    h.timers.advance(5_000).await;
    feed.open();
    settle().await;
    h.timers.advance(PEER_STREAM_LIVENESS_LAN_GRACE_MS - 5_000 - 1).await;
    assert!(!feed.aborted());
    h.timers.advance(1).await;
    assert!(!feed.aborted(), "being accepted counts as activity");
    h.manager.close();
}

/// ts: preferred-route checks apply jitter to backoff without shortening cooldown
/// `peer-host-manager.test.ts:2596`: preferred-route checks wait up to 20% longer than the backoff.
#[tokio::test]
async fn preferred_route_checks_apply_jitter_to_their_backoff() {
    struct RouteRegistry {
        view: PeerHostView,
        policy: Arc<PeerRoutePolicy>,
        checks: AtomicUsize,
    }
    #[async_trait]
    impl PeerManagerRegistry for RouteRegistry {
        async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
            Ok(vec![self.view.clone()])
        }
        async fn connect(&self, _id: &str, _s: Option<CancellationToken>) -> Result<PeerHostView, PeerRegistryError> {
            Ok(self.view.clone())
        }
        fn has_prefer_reachable_route(&self) -> bool {
            true
        }
        async fn prefer_reachable_route(&self, id: &str, _signal: Option<CancellationToken>) -> bool {
            self.checks.fetch_add(1, Ordering::SeqCst);
            self.policy.record_unreachable(id);
            false
        }
        fn route_policy(&self) -> Option<Arc<PeerRoutePolicy>> {
            Some(Arc::clone(&self.policy))
        }
        async fn request(
            &self,
            _id: &str,
            _input: PeerRequest,
            _on_frame: Option<FrameFn>,
            _options: PeerRegistryRequestOptions,
        ) -> Result<PeerRegistryResponse, PeerRegistryError> {
            panic!("this host shares no streams")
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
        fn attach_connection_state(&self, _state: ConnectionStateLookup) {}
    }

    let route = |id: &str, kind, origin, active| PeerHostRouteView { id: id.to_owned(), kind, origin, active };
    let view = PeerHostView {
        features: vec!["peer-routes-v1".to_owned()],
        capabilities: Vec::new(),
        routes: Some(vec![
            route("route_lan", PeerRouteKind::Lan, PeerRouteOrigin::Learned, false),
            route("route_tailscale", PeerRouteKind::Tailscale, PeerRouteOrigin::Paired, true),
        ]),
        has_suppressed_routes: Some(false),
        ..host_view("host_route_jitter", PeerRouteKind::Tailscale, false)
    };
    let registry =
        Arc::new(RouteRegistry { view, policy: Arc::new(PeerRoutePolicy::new()), checks: AtomicUsize::new(0) });
    let h = Harness::start(registry.clone(), FakeTimers::new(), 1.0).await;
    // 60 s, then 120 s, each with 20% on top.
    for (done, wait) in [(0, 72_000), (1, 144_000)] {
        h.timers.advance(wait - 1).await;
        assert_eq!(registry.checks.load(Ordering::SeqCst), done);
        h.timers.advance(1).await;
        assert_eq!(registry.checks.load(Ordering::SeqCst), done + 1);
    }
    h.manager.close();
}

const LAN_ENDPOINT: &str = "https://route-backoff.local:4101/api/aiden/v1";
const TAILNET_ENDPOINT: &str = "https://route-backoff.server.example/api/aiden/v1";
const ROUTE_HOST: &str = "host_route";

/// How often each address of the two-route host was asked, and whether its LAN answers.
#[derive(Default)]
struct RouteCalls {
    lan_probes: AtomicUsize,
    lan_connects: AtomicUsize,
    tailnet_connects: AtomicUsize,
    lan_reachable: AtomicBool,
}

struct RouteClient {
    lan: bool,
    calls: Arc<RouteCalls>,
}

#[async_trait]
impl PeerClient for RouteClient {
    async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
        let server = json!({
            "protocolVersion": 1,
            "instanceId": ROUTE_HOST,
            "capabilities": ["chat:read"],
            "features": ["peer-routes-v1"],
        });
        match input.path.as_str() {
            "/server" if !self.lan => {
                self.calls.tailnet_connects.fetch_add(1, Ordering::SeqCst);
                Ok(server)
            }
            // The preferred-route probe is the only request with a three-second limit.
            "/server" if input.timeout_ms == Some(3_000) => {
                self.calls.lan_probes.fetch_add(1, Ordering::SeqCst);
                if self.calls.lan_reachable.load(Ordering::SeqCst) { Ok(server) } else { Err(unavailable()) }
            }
            "/server" => {
                self.calls.lan_connects.fetch_add(1, Ordering::SeqCst);
                Err(unavailable())
            }
            "/device/capabilities" => Ok(json!({ "capabilities": ["chat:read"] })),
            _ => Err(transport_error(PeerTransportErrorCode::RequestFailed, Some(404))),
        }
    }
    async fn events(&self, _input: PeerRequest, _on_frame: FrameFn) -> Result<PeerStreamEnd, PeerTransportError> {
        Err(transport_error(PeerTransportErrorCode::RequestFailed, Some(404)))
    }
}

struct MemoryHosts(Mutex<Vec<StoredPeerHost>>);

#[async_trait]
impl PeerHostStorage for MemoryHosts {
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

/// ts: real registry preferred-route checks back off once per failure from 60 s to 30 min, reset on wake, ignore wake failures, and enforce the 5-minute bounced-switch cooldown
/// `peer-host-manager.test.ts:2660`: the real registry counts each failed LAN check once (60 s up
/// to 30 min), a wake starts over without counting its own failure, and a LAN switch that lands
/// back on Tailscale waits five minutes, wake or not.
#[tokio::test]
async fn real_registry_route_checks_back_off_reset_on_wake_and_cool_down_after_a_bounced_switch() {
    let calls = Arc::new(RouteCalls::default());
    let timers = FakeTimers::new();
    let dir = tempfile::tempdir().unwrap();
    let hostnames = ["route-backoff.local".to_owned()];
    let identity = load_or_create_tls_identity(&TlsIdentityOptions::new(
        dir.path(),
        &hostnames,
        aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()),
    ))
    .unwrap();
    let spki = identity.server_spki_sha256.clone();
    let authority = parse_certificate_pem(&identity.ca_certificate, "ca").unwrap().der;
    let lan = PeerTrust {
        endpoint: LAN_ENDPOINT.to_owned(),
        server_spki_sha256: spki.clone(),
        ca_certificate_der_base64: Some(base64::engine::general_purpose::STANDARD.encode(authority)),
    };
    let stored = StoredPeerHost {
        id: ROUTE_HOST.to_owned(),
        name: "Studio".to_owned(),
        device_id: "device_1".to_owned(),
        credential: "c".repeat(43),
        enabled: true,
        endpoint: TAILNET_ENDPOINT.to_owned(),
        server_spki_sha256: spki,
        ca_certificate_der_base64: None,
        capabilities: vec!["chat:read".to_owned()],
        features: Vec::new(),
        routes: Some(vec![peer_route(&lan, PeerRouteOrigin::Learned).unwrap()]),
        suppressed_routes: None,
    };
    let (clock, client_calls) = (Arc::clone(&timers), Arc::clone(&calls));
    let registry = Arc::new(PeerHostRegistry::new(PeerHostRegistryOptions {
        storage: Arc::new(MemoryHosts(Mutex::new(vec![stored]))),
        local_instance_id: Arc::new(|| Box::pin(async { Ok("self".to_owned()) })),
        client_version: "1".to_owned(),
        device_name: "Desktop".to_owned(),
        platform: PeerPlatform::Mac,
        now: Some(Arc::new(move || clock.now_ms())),
        client: Some(Arc::new(move |trust| {
            Arc::new(RouteClient { lan: trust.endpoint == LAN_ENDPOINT, calls: Arc::clone(&client_calls) })
                as Arc<dyn PeerClient>
        })),
        bootstrap: None,
        lan_addresses: None,
        changed: None,
        repinned: None,
        on_analytics: None,
    }));
    let h = Harness::start(registry.clone(), Arc::clone(&timers), 0.5).await;
    let probes = || calls.lan_probes.load(Ordering::SeqCst);
    let tailnet = || calls.tailnet_connects.load(Ordering::SeqCst);
    assert!(h.connected(), "got {:?}", h.status());
    let route = registry.list().await.unwrap().remove(0).active_route_kind;
    assert_eq!(route, Some(PeerRouteKind::Tailscale));
    assert_eq!((calls.lan_connects.load(Ordering::SeqCst), tailnet(), probes()), (1, 1, 0));

    // 1. One step per failure, up to the cap.
    let steps = [
        PEER_ROUTE_CHECK_INITIAL_MS,
        120_000,
        240_000,
        480_000,
        960_000,
        PEER_ROUTE_CHECK_MAX_MS,
        PEER_ROUTE_CHECK_MAX_MS,
    ];
    for (done, step) in steps.into_iter().enumerate() {
        timers.advance(step - 1).await;
        assert_eq!(probes(), done, "no check before {step} ms");
        timers.advance(1).await;
        assert_eq!(probes(), done + 1);
    }

    // 2. A wake checks at once, and its failure doesn't count.
    timers.advance(30_000).await;
    let before = probes();
    h.manager.wake();
    timers.advance(PEER_WAKE_COALESCE_MS).await;
    assert_eq!(probes(), before + 1);
    timers.advance(PEER_ROUTE_CHECK_INITIAL_MS - 1).await;
    assert_eq!(probes(), before + 1);
    timers.advance(1).await;
    assert_eq!(probes(), before + 2);

    // 3. The LAN answers the probe but not the reconnect: back on Tailscale, and it cools down.
    let connects = tailnet();
    calls.lan_reachable.store(true, Ordering::SeqCst);
    timers.advance(120_000).await;
    assert_eq!(probes(), before + 3);
    calls.lan_reachable.store(false, Ordering::SeqCst);
    assert_eq!(registry.list().await.unwrap().remove(0).active_route_kind, Some(PeerRouteKind::Tailscale));
    assert_eq!(tailnet(), connects + 1, "the reconnect fell back to Tailscale");
    let bounced = (probes(), timers.now_ms());
    timers.advance(60_000).await;
    h.manager.wake();
    timers.advance(PEER_WAKE_COALESCE_MS).await;
    assert_eq!(probes(), bounced.0, "a wake doesn't end the cooldown");
    let left = bounced.1 + PEER_ROUTE_SWITCH_COOLDOWN_MS as i64 - timers.now_ms();
    timers.advance(left as u64 - 1).await;
    assert_eq!(probes(), bounced.0);
    timers.advance(1).await;
    assert_eq!(probes(), bounced.0 + 1);
    h.manager.close();
    registry.close();
}

/// `peer-host-manager.ts` `runStream`: a chat with no run waits for the feed to announce one. An
/// announcement that lands after the stream looked and before it sleeps still starts the run's
/// stream. In main both steps are one turn of the event loop; here they are two threads.
#[tokio::test]
async fn a_run_announced_while_its_chat_stream_goes_to_sleep_is_followed() {
    const CURRENT: &str = "/chats/chat-1/runs/current/events";
    let registry = ControlledRegistry::new(host_view("host_nap", PeerRouteKind::Lan, true));
    let h = Harness::start(registry.clone(), FakeTimers::new(), 0.5).await;
    let feed = registry.last(FEED);
    feed.frame(&snapshot(1));
    settle().await;
    h.manager.run_subscribe("host_nap", &json!({ "chatId": "chat-1" }), Some(0), "win-1").await.expect("followed");
    settle().await;
    assert_eq!(registry.count(CURRENT), 1);

    *lock(&h.on_idle) = Some(Box::new(move || feed.frame(&run_started(2, "run-9", "chat-1"))));
    let no_run = transport_error(PeerTransportErrorCode::RequestFailed, Some(404));
    registry.last(CURRENT).finish(Err(no_run)).await;
    assert!(lock(&h.on_idle).is_none(), "the stream said it is idle and the run was announced");
    assert_eq!(registry.count(CURRENT), 2, "the announced run is asked for at once");
    h.manager.close();
}

/// `peer-bot-sessions.ts` `run`: a stream that waits for its host says why once the host is
/// blocked, without a new subscription.
#[tokio::test]
async fn a_waiting_bot_stream_reports_its_host_becoming_blocked() {
    let reason: Arc<Mutex<Option<String>>> = Arc::default();
    let messages: Arc<Mutex<Vec<Value>>> = Arc::default();
    let (why, sent) = (Arc::clone(&reason), Arc::clone(&messages));
    let streams = PeerBotSessionStreams::new(PeerBotSessionStreamsOptions {
        connection: Arc::new(|_| None),
        unavailable_reason: Some(Arc::new(move |_| lock(&why).clone())),
        request: Arc::new(|_, _, _, _| panic!("a host with no connection is never asked")),
        broadcast: Arc::new(move |channel, payload| {
            assert_eq!(channel, PEER_BOT_SESSION_CHANNEL);
            lock(&sent).push(payload);
        }),
        backoff: Arc::new(|_| 50),
        recycle_delay: Some(Arc::new(|| 50)),
        timers: Arc::new(TokioRunTimers::default()),
        liveness: None,
    });
    let failed = || -> Vec<String> {
        lock(&messages)
            .iter()
            .filter(|message| message.get("kind").and_then(Value::as_str) == Some("failed"))
            .filter_map(|message| message.get("message").and_then(Value::as_str).map(str::to_owned))
            .collect()
    };

    let sub = streams.subscribe("h1", "bot_1", "win_1").unwrap();
    assert_eq!((sub.state, sub.failed), (PeerBotSessionStreamState::Waiting, None));
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(failed().is_empty(), "a host that is still connecting is no failure");

    *lock(&reason) = Some("Pair Studio again.".to_owned());
    streams.wake_host("h1");
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert_eq!(failed(), ["Pair Studio again."]);
    streams.close();
}
