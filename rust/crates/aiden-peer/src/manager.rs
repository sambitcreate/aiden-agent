//! Port of `main/services/peer-host-manager.ts`: host connection supervisors,
//! shared host event feeds, live run streams, wake/backoff scheduling, and
//! closed peer operations with outcome reconciliation.

mod host_stall;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use aiden_json::{Object, Value};
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

use crate::bot_sessions::{
    PeerBotSessionConnection, PeerBotSessionStreams, PeerBotSessionStreamsOptions, PeerBotSessionSubscription,
};
use crate::failure_diagnostics::{
    PeerHostFailure, PeerHostFailureFn, PeerHostFailurePhase, ReportedFailure, blocked_reason, connection_failure,
    next_failure_report,
};
use crate::feed_cache::PeerHostFeedCache;
use crate::manager_support::{
    answered, blocked_code, default_now_ms, default_random, invalid_request_outcome, linked_token, operation_error,
    reconcile_peer_operation, shares, shares_bot_sessions, unavailable_reason_for_state,
};
use crate::operation::{
    PEER_BINARY_OPERATIONS, is_known_operation_set, peer_operation_request, peer_operation_result,
    peer_raw_upload_request,
};
use crate::registry::{
    AIDEN_REMOTE_HOST_EVENTS_FEATURE, AIDEN_REMOTE_RUN_STREAMS_FEATURE, PeerRegistryError, PeerRegistryRequestOptions,
    PeerRegistryResponse, PeerRequestPartition,
};
use crate::route_policy::percent_encode_segment;
pub use crate::route_policy::{
    PEER_BACKOFF_JITTER, PEER_BACKOFF_STEPS_MS, PEER_FEED_BACKOFF_STEPS_MS, PEER_FEED_RETRY_LIMIT,
    PEER_RECYCLE_RECONNECT_JITTER_MS, PEER_STABLE_MS, PEER_WAKE_COALESCE_MS, PeerRoutePolicy, peer_backoff_delay,
    peer_feed_backoff_delay, peer_jitter_delay, peer_network_fingerprint, peer_recycle_reconnect_delay,
};
use crate::routes::PeerRouteKind;
use crate::run_subscriptions::{PeerRunStream, PeerRunSubscriptions, PeerRunTimers, TokioRunTimers, peer_run_target};
use crate::sse::{parse_peer_sse_frame, parse_peer_stream_envelope};
use crate::stream_liveness::{PeerStreamLiveness, peer_stream_liveness_grace_ms};
use crate::transport::{PeerRequest, PeerStreamEndReason, PeerTransportError, PeerTransportErrorCode};
use crate::types::{
    PeerBlockedReason, PeerConnectionFailure, PeerConnectionState, PeerFeedState, PeerHostEventLoopStall,
    PeerHostFeedChange, PeerHostFeedMessage, PeerHostFeedSnapshot, PeerHostStatus, PeerHostView, PeerOperationError,
    PeerOperationOutcome, PeerRunEvent, PeerRunFrameMessage, PeerRunState, PeerRunStreamState, PeerRunSubscription,
    PeerRunTarget, PeerSupervisorState, host_identifier,
};

/// IPC channel name for host feed deltas (`PEER_HOST_FEED_CHANNEL`).
pub const PEER_HOST_FEED_CHANNEL: &str = "remote:host-feed";
/// IPC channel name for live run frames (`PEER_RUN_FRAME_CHANNEL`).
pub const PEER_RUN_FRAME_CHANNEL: &str = "remote:peer-run-frame";
/// IPC channel name for host supervisor state changes (`PEER_HOST_STATE_CHANNEL`).
pub const PEER_HOST_STATE_CHANNEL: &str = "remote:peer-host-state";

/// Coarse connection-state lookup hook.
pub type ConnectionStateLookup = Arc<dyn Fn(&str) -> Option<PeerConnectionState> + Send + Sync>;

pub use crate::manager_support::PeerManagerRegistry;
use crate::manager_support::StreamWaiter;

/// Broadcast callback `(channel, payload)` (`PeerHostManagerOptions::broadcast`).
pub type PeerBroadcastFn = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// Options for constructing [`PeerHostManager`].
pub struct PeerHostManagerOptions {
    /// Underlying peer registry.
    pub registry: Arc<dyn PeerManagerRegistry>,
    /// Broadcasts one notification to every window/listener.
    pub broadcast: PeerBroadcastFn,
    /// Wall clock in ms (defaults to UTC epoch millis).
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Uniform random in `[0.0, 1.0)` (defaults to `rand`-less simple RNG/OS randomness).
    pub random: Option<Arc<dyn Fn() -> f64 + Send + Sync>>,
    /// Timer implementation (defaults to [`TokioRunTimers`]).
    pub timers: Option<Arc<dyn PeerRunTimers>>,
}

struct Supervisor {
    host_id: String,
    view: PeerHostView,
    generation: u64,
    state: PeerSupervisorState,
    feed: PeerFeedState,
    cache: PeerHostFeedCache,
    token: CancellationToken,
    failures: u32,
    retry_timer: Option<u64>,
    stable_timer: Option<u64>,
    route_timer: Option<u64>,
    route_checking: Option<u64>,
    discovery_timer: Option<u64>,
    final_discovery_timer: Option<u64>,
    feed_waiter: Option<StreamWaiter>,
    probing: bool,
    last_synced_at: Option<i64>,
    failure: Option<PeerConnectionFailure>,
    last_event_loop_stall: Option<PeerHostEventLoopStall>,
    reported: ReportedFailure,
}

impl Supervisor {
    fn status(&self) -> PeerHostStatus {
        PeerHostStatus {
            host_id: self.host_id.clone(),
            generation: self.generation,
            state: self.state.clone(),
            feed: self.feed,
            stale: self.cache.stale,
            last_synced_at: self.last_synced_at,
            failure: self.failure,
            last_event_loop_stall: self.last_event_loop_stall.clone(),
        }
    }
}

struct ManagerState {
    supervisors: HashMap<String, Supervisor>,
    known: HashMap<String, PeerHostView>,
    generations: HashMap<String, u64>,
    waiters: HashMap<String, StreamWaiter>,
    /// How many times each run stream was woken. A wake between looking a host up and waiting on it
    /// has no waiter to reach, so the wait compares this instead of sleeping through it.
    wakes: HashMap<String, u64>,
    dropped: HashSet<String>,
    announced: HashMap<String, String>,
    wake_timer: Option<u64>,
    sync_running: bool,
    resync: bool,
    ready_done: bool,
}

impl ManagerState {
    fn new() -> Self {
        Self {
            supervisors: HashMap::new(),
            known: HashMap::new(),
            generations: HashMap::new(),
            waiters: HashMap::new(),
            wakes: HashMap::new(),
            dropped: HashSet::new(),
            announced: HashMap::new(),
            wake_timer: None,
            sync_running: false,
            resync: false,
            ready_done: false,
        }
    }

    fn disabled_status(&self, host_id: &str) -> PeerHostStatus {
        PeerHostStatus {
            host_id: host_id.to_owned(),
            generation: self.generations.get(host_id).copied().unwrap_or(0),
            state: PeerSupervisorState::Disabled,
            feed: PeerFeedState::Off,
            stale: false,
            last_synced_at: None,
            failure: None,
            last_event_loop_stall: None,
        }
    }
}

struct ManagerBotConnection {
    mgr: Weak<ManagerInner>,
    host_id: String,
    generation: u64,
    token: CancellationToken,
}

impl PeerBotSessionConnection for ManagerBotConnection {
    fn token(&self) -> CancellationToken {
        self.token.clone()
    }
    fn current(&self) -> bool {
        self.mgr.upgrade().is_some_and(|m| m.is_current(&self.host_id, self.generation))
    }
    fn fail(&self, error: &PeerTransportError) -> bool {
        self.mgr.upgrade().is_some_and(|m| m.fail_bot_stream(&self.host_id, self.generation, error))
    }
}

struct ManagerInner {
    registry: Arc<dyn PeerManagerRegistry>,
    broadcast: PeerBroadcastFn,
    now_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
    random_fn: Arc<dyn Fn() -> f64 + Send + Sync>,
    timers: Arc<dyn PeerRunTimers>,
    on_failure: Option<PeerHostFailureFn>,
    route_policy: Arc<PeerRoutePolicy>,
    liveness: Arc<PeerStreamLiveness>,
    runs: Arc<PeerRunSubscriptions>,
    bot_sessions: Arc<PeerBotSessionStreams>,
    closed: AtomicBool,
    detach_id: Mutex<Option<u64>>,
    ready_notify: Notify,
    sync_notify: Notify,
    state: Mutex<ManagerState>,
}

/// Supervises every enabled paired host: one connection loop, one shared host
/// feed, and ref-counted live run streams.
#[derive(Clone)]
pub struct PeerHostManager {
    inner: Arc<ManagerInner>,
}

impl PeerHostManager {
    /// Creates and starts supervising all enabled hosts in `options.registry`.
    pub fn new(options: PeerHostManagerOptions) -> Self {
        Self::with_failure_log(options, None)
    }

    /// [`Self::new`], with `on_failure` hearing each distinct connection failure once per host.
    pub fn with_failure_log(options: PeerHostManagerOptions, on_failure: Option<PeerHostFailureFn>) -> Self {
        let timers = options.timers.unwrap_or_else(|| Arc::new(TokioRunTimers::default()));
        let route_policy = options.registry.route_policy().unwrap_or_else(|| Arc::new(PeerRoutePolicy::new()));
        let liveness = PeerStreamLiveness::new(timers.clone());
        let state = Mutex::new(ManagerState::new());
        let inner = Arc::new_cyclic(|weak: &Weak<ManagerInner>| {
            let weak_drop = weak.clone();
            let weak_feeds = weak.clone();
            let runs = Arc::new(PeerRunSubscriptions::new(
                timers.clone(),
                Arc::new(move |stream| {
                    if let Some(mgr) = weak_drop.upgrade() {
                        mgr.stream_dropped(&stream);
                    }
                }),
                Arc::new(move || {
                    weak_feeds.upgrade().map_or(0, |mgr| {
                        mgr.lock_state()
                            .supervisors
                            .values()
                            .filter(|s| matches!(s.feed, PeerFeedState::Syncing | PeerFeedState::Live))
                            .count()
                    })
                }),
                None,
            ));
            let weak_bot_conn = weak.clone();
            let weak_bot_reason = weak.clone();
            let reg_bot = options.registry.clone();
            let bcast_bot = options.broadcast.clone();
            let rand_bot = options.random.clone().unwrap_or_else(|| Arc::new(default_random));
            let rand_recycle = Arc::clone(&rand_bot);
            let bot_sessions = Arc::new(PeerBotSessionStreams::new(PeerBotSessionStreamsOptions {
                connection: Arc::new(move |host_id: &str| {
                    let mgr = weak_bot_conn.upgrade()?;
                    let st = mgr.lock_state();
                    let sup = st.supervisors.get(host_id)?;
                    if !matches!(sup.state, PeerSupervisorState::Connected { .. }) || !shares_bot_sessions(&sup.view) {
                        return None;
                    }
                    Some(Arc::new(ManagerBotConnection {
                        mgr: weak_bot_conn.clone(),
                        host_id: host_id.to_owned(),
                        generation: sup.generation,
                        token: sup.token.clone(),
                    }) as Arc<dyn PeerBotSessionConnection>)
                }),
                unavailable_reason: Some(Arc::new(move |host_id: &str| {
                    weak_bot_reason.upgrade()?.unavailable_reason(host_id)
                })),
                request: Arc::new(move |host_id, req, on_frame, partition| {
                    let reg = reg_bot.clone();
                    Box::pin(async move {
                        let cb: Box<dyn for<'a> FnMut(&'a str) + Send + 'static> =
                            Box::new(move |s: &str| on_frame(s.to_owned()));
                        reg.request(
                            &host_id,
                            req,
                            Some(cb),
                            PeerRegistryRequestOptions { partition: Some(partition), ..Default::default() },
                        )
                        .await
                        .map_err(|e| match e {
                            PeerRegistryError::Transport(t) => t,
                            _ => PeerTransportError::new(
                                PeerTransportErrorCode::Unavailable,
                                None,
                                None,
                                None,
                                None,
                                None,
                            ),
                        })
                    })
                }),
                broadcast: bcast_bot,
                backoff: Arc::new(move |failures| peer_backoff_delay(failures as u32, || rand_bot())),
                recycle_delay: Some(Arc::new(move || peer_recycle_reconnect_delay(|| rand_recycle()))),
                timers: timers.clone(),
                liveness: Some(Arc::clone(&liveness)),
            }));
            ManagerInner {
                registry: options.registry.clone(),
                broadcast: options.broadcast,
                now_fn: options.now.unwrap_or_else(|| Arc::new(default_now_ms)),
                random_fn: options.random.unwrap_or_else(|| Arc::new(default_random)),
                timers,
                on_failure,
                route_policy,
                liveness,
                runs,
                bot_sessions,
                closed: AtomicBool::new(false),
                detach_id: Mutex::new(None),
                ready_notify: Notify::new(),
                sync_notify: Notify::new(),
                state,
            }
        });

        let weak_state = Arc::downgrade(&inner);
        inner
            .registry
            .attach_connection_state(Arc::new(move |id| weak_state.upgrade().and_then(|mgr| mgr.connection_state(id))));

        let weak_changed = Arc::downgrade(&inner);
        let listener_id = inner.registry.on_changed(Arc::new(move || {
            if let Some(mgr) = weak_changed.upgrade() {
                mgr.spawn_sync();
            }
        }));
        *inner.detach_id.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener_id);

        inner.spawn_sync();
        Self { inner }
    }

    /// Reads the paired hosts and connects to them, for a manager made before its runtime.
    /// Call it inside the runtime.
    pub fn start(&self) {
        self.inner.spawn_sync();
    }

    /// Resolves once the first host list has been read (`whenReady`).
    pub async fn when_ready(&self) {
        loop {
            let notified = self.inner.ready_notify.notified();
            if self.inner.lock_state().ready_done || self.inner.closed.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }

    /// Number of active host supervisors (`supervising`).
    pub fn supervising(&self) -> usize {
        self.inner.lock_state().supervisors.len()
    }

    /// Current status of every known host (`statuses`).
    pub fn statuses(&self) -> Vec<PeerHostStatus> {
        let st = self.inner.lock_state();
        st.known
            .values()
            .map(|view| {
                st.supervisors.get(&view.id).map(Supervisor::status).unwrap_or_else(|| st.disabled_status(&view.id))
            })
            .collect()
    }

    /// Last-known feed rows for one host, or `None` when it has no supervisor (`feedSnapshot`).
    pub fn feed_snapshot(&self, host_id: &str) -> Result<Option<PeerHostFeedSnapshot>, String> {
        let id = host_identifier(host_id)?;
        let st = self.inner.lock_state();
        Ok(st.supervisors.get(&id).map(|s| s.cache.snapshot()))
    }

    /// Enables or disables a host and resets its supervisor (`setEnabled`).
    pub async fn set_enabled(&self, host_id: &str, enabled: bool) -> Result<(), PeerRegistryError> {
        self.inner.registry.set_enabled(host_id, enabled).await?;
        self.inner.stop_by_id(host_id);
        self.inner.sync().await;
        Ok(())
    }

    /// Removes a host and tears down its supervisor (`remove`).
    pub async fn remove(&self, host_id: &str) -> Result<(), PeerRegistryError> {
        self.inner.registry.remove(host_id).await?;
        self.inner.stop_by_id(host_id);
        self.inner.sync().await;
        Ok(())
    }

    /// Reconnects one host now if in backoff or eligible blocked state (`reconnect`).
    pub async fn reconnect(&self, host_id: &str, repaired: bool) -> Result<(), String> {
        let id = host_identifier(host_id)?;
        self.when_ready().await;
        self.inner.sync().await;
        if self.inner.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let should_restart = {
            let mut st = self.inner.lock_state();
            let Some(sup) = st.supervisors.get_mut(&id) else {
                return Ok(());
            };
            let restart = match &sup.state {
                PeerSupervisorState::Backoff { .. } => true,
                PeerSupervisorState::Blocked { reason } => repaired || *reason == PeerBlockedReason::Protocol,
                _ => false,
            };
            if restart {
                sup.failures = 0;
            }
            restart
        };
        if should_restart {
            self.inner.start(&id);
        }
        Ok(())
    }

    /// Coalesced wake across resume/unlock/network change (`wake`).
    pub fn wake(&self) {
        if self.inner.closed.load(Ordering::SeqCst) {
            return;
        }
        let mut st = self.inner.lock_state();
        if st.wake_timer.is_some() {
            return;
        }
        let weak = Arc::downgrade(&self.inner);
        let handle = self.inner.timers.set(
            Box::new(move || {
                if let Some(mgr) = weak.upgrade() {
                    mgr.run_wake();
                }
            }),
            PEER_WAKE_COALESCE_MS,
        );
        st.wake_timer = Some(handle);
    }

    /// Reports a blocking failure observed on a Bot session stream (`#1160`), transitioning the
    /// host supervisor to `Blocked` when appropriate. Returns `true` if the error blocked the host.
    pub fn report_bot_stream_failure(&self, host_id: &str, generation: u64, error: &PeerTransportError) -> bool {
        self.inner.fail_bot_stream(host_id, generation, error)
    }

    /// Executes one closed peer operation with typed outcomes and mutation reconciliation (`call`).
    pub async fn call(
        &self,
        host_id: &str,
        operation: &Value,
        signal: Option<CancellationToken>,
        credential_identity: Option<String>,
    ) -> PeerOperationOutcome {
        let id = match host_identifier(host_id) {
            Ok(id) => id,
            Err(message) => return invalid_request_outcome(message),
        };
        let mut request = match peer_operation_request(operation) {
            Ok(req) => req,
            Err(message) => return invalid_request_outcome(message),
        };
        self.when_ready().await;

        let (blocked_opt, has_raw_attach, admitted_token, admitted_gen) = {
            let st = self.inner.lock_state();
            if let Some(sup) = st.supervisors.get(&id) {
                let blk = match &sup.state {
                    PeerSupervisorState::Blocked { reason } => Some(*reason),
                    _ => None,
                };
                let raw = sup.view.capabilities.iter().any(|c| c == "attachments:raw");
                (blk, raw, Some(sup.token.clone()), Some(sup.generation))
            } else {
                (None, false, None, None)
            }
        };
        if let Some(reason) = blocked_opt {
            let code = blocked_code(reason);
            let te = PeerTransportError::new(code, None, None, None, None, None);
            return PeerOperationOutcome::err(PeerOperationError {
                code: code.as_str().to_owned(),
                message: te.message,
                status: None,
                remote_code: None,
                retryable: None,
                details: None,
                reconciled: None,
            });
        }
        if has_raw_attach {
            request = peer_raw_upload_request(operation, request);
        }
        let op_name = operation.as_object().and_then(|o| o.get("operation")).and_then(Value::as_str).unwrap_or("");
        let is_binary = is_known_operation_set(PEER_BINARY_OPERATIONS, op_name);
        let method_is_get = request.method.as_deref().unwrap_or("GET") == "GET";
        request.signal = signal.clone();

        let resp = self
            .inner
            .registry
            .request(
                &id,
                request,
                None,
                PeerRegistryRequestOptions {
                    partition: Some(PeerRequestPartition::Unary),
                    binary: is_binary,
                    credential_identity,
                },
            )
            .await;

        let raw_val = match resp {
            Ok(PeerRegistryResponse::Json(v)) => {
                if v.is_null() {
                    None
                } else {
                    Some(v)
                }
            }
            Ok(PeerRegistryResponse::Binary(bin)) => {
                // TS registry binary answer `{ mimeType, data }`, validated by `peerOperationResult` below.
                let mut obj = Object::new();
                obj.insert("mimeType".to_owned(), Value::from(bin.mime_type));
                obj.insert(
                    "data".to_owned(),
                    Value::Array(bin.data.into_iter().map(|b| Value::from(u32::from(b))).collect()),
                );
                Some(Value::Object(obj))
            }
            Ok(PeerRegistryResponse::StreamEnd(_)) => None,
            Err(err) => {
                let should_block = {
                    let st = self.inner.lock_state();
                    st.supervisors.get(&id).is_some_and(|sup| {
                        blocked_reason(&err, Some(&sup.view)).is_some()
                            && admitted_gen == Some(sup.generation)
                            && admitted_token.as_ref().is_some_and(|t| !t.is_cancelled())
                    })
                };
                if should_block && let Some(generation) = admitted_gen {
                    self.inner.fail(&id, generation, &err, PeerHostFailurePhase::Request);
                }
                let ambiguous = !method_is_get
                    && matches!(
                        &err,
                        PeerRegistryError::Transport(te)
                            if te.code == PeerTransportErrorCode::Unavailable
                                || te.code == PeerTransportErrorCode::InvalidResponse
                                || te.remote.as_ref().is_some_and(|r| r.code == "idempotency_in_flight")
                    );
                if !ambiguous {
                    return PeerOperationOutcome::err(operation_error(&err));
                }
                let reconciled = if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
                    None
                } else {
                    self.inner.reconcile(&id, operation).await
                };
                return PeerOperationOutcome::err(PeerOperationError {
                    code: "outcome_unknown".to_owned(),
                    message: "The other device may not have applied this change.".to_owned(),
                    status: None,
                    remote_code: None,
                    retryable: None,
                    details: None,
                    reconciled,
                });
            }
        };

        match peer_operation_result(operation, raw_val) {
            Ok(v) => PeerOperationOutcome::ok(v.unwrap_or(Value::Null)),
            Err(_) => {
                let te = PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None);
                PeerOperationOutcome::err(PeerOperationError {
                    code: "invalid_response".to_owned(),
                    message: te.message,
                    status: None,
                    remote_code: None,
                    retryable: None,
                    details: None,
                    reconciled: None,
                })
            }
        }
    }

    /// Joins or opens the shared live stream for a chat's current run or one run (`runSubscribe`).
    pub async fn run_subscribe(
        &self,
        host_id: &str,
        target: &Value,
        after_sequence: Option<u64>,
        owner: &str,
    ) -> Result<PeerRunSubscription, String> {
        let id = host_identifier(host_id)?;
        let parsed = peer_run_target(target)?;
        let after = after_sequence.unwrap_or(0);
        self.when_ready().await;
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err("Device connections are closed.".to_owned());
        }
        {
            let st = self.inner.lock_state();
            let Some(sup) = st.supervisors.get(&id) else {
                return Err("This device is disabled or unavailable.".to_owned());
            };
            if !shares(&sup.view, "runs:observe", AIDEN_REMOTE_RUN_STREAMS_FEATURE) {
                return Err("This device does not share live runs.".to_owned());
            }
        }
        let opening = match parsed {
            PeerRunTarget::Run { .. } => after,
            PeerRunTarget::Chat { .. } => 0,
        };
        let acquired = self.inner.runs.acquire(&id, parsed, owner, opening).map_err(|e| e.to_string())?;
        if acquired.created {
            let key = acquired.stream.lock().unwrap_or_else(PoisonError::into_inner).key.clone();
            self.inner.lock_state().dropped.remove(&key);
            let mgr = self.inner.clone();
            let stream_ref = acquired.stream.clone();
            tokio::spawn(async move {
                mgr.run_stream(stream_ref).await;
            });
        }
        let view =
            acquired.stream.lock().unwrap_or_else(PoisonError::into_inner).view(acquired.subscription_id, opening);
        Ok(view)
    }

    /// Releases a run subscription (`runUnsubscribe`).
    pub fn run_unsubscribe(&self, subscription_id: &str, owner: &str) -> bool {
        if subscription_id.len() > 64 {
            return false;
        }
        self.inner.runs.release(subscription_id, owner)
    }

    /// Subscribes `owner` to a paired host's live Bot session stream (`botSessionSubscribe`).
    pub async fn bot_session_subscribe(
        &self,
        host_id: &str,
        bot_id: &str,
        owner: &str,
    ) -> Result<PeerBotSessionSubscription, String> {
        let host = host_identifier(host_id)?;
        self.when_ready().await;
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err("Device connections are closed.".to_owned());
        }
        {
            let st = self.inner.lock_state();
            let Some(sup) = st.supervisors.get(&host) else {
                return Err("This device is disabled or unavailable.".to_owned());
            };
            if !shares_bot_sessions(&sup.view) {
                return Err("This device does not share its Bots' chats.".to_owned());
            }
        }
        self.inner.bot_sessions.subscribe(&host, bot_id, owner)
    }

    /// Releases a Bot session subscription (`botSessionUnsubscribe`).
    pub fn bot_session_unsubscribe(&self, subscription_id: &str, owner: &str) -> bool {
        self.inner.bot_sessions.unsubscribe(subscription_id, owner)
    }

    /// Shared wake-probe stream liveness tracker.
    pub fn liveness(&self) -> Arc<PeerStreamLiveness> {
        Arc::clone(&self.inner.liveness)
    }
    /// User-facing reason why `host_id` is currently blocked or unavailable.
    pub fn unavailable_reason(&self, host_id: &str) -> Option<String> {
        self.inner.unavailable_reason(host_id)
    }

    /// Releases every subscription held by `owner` (`releaseOwner`).
    pub fn release_owner(&self, owner: &str) {
        self.inner.runs.release_owner(owner);
        self.inner.bot_sessions.release_owner(owner);
    }

    /// Stops all supervisors, timers, and streams (`close`).
    pub fn close(&self) {
        if self.inner.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(id) = self.inner.detach_id.lock().unwrap_or_else(PoisonError::into_inner).take() {
            self.inner.registry.off_changed(id);
        }
        let waiting: Vec<StreamWaiter>;
        {
            let mut st = self.inner.lock_state();
            if let Some(t) = st.wake_timer.take() {
                self.inner.timers.clear(t);
            }
            for sup in st.supervisors.values_mut() {
                self.inner.clear_sup_timers(sup);
                sup.token.cancel();
            }
            waiting = st.waiters.drain().map(|(_, waiter)| waiter).collect();
        }
        self.inner.liveness.close();
        self.inner.route_policy.clear_all();
        self.inner.runs.close();
        self.inner.bot_sessions.close();
        for waiter in waiting {
            waiter.finish(self.inner.timers.as_ref());
        }
        self.inner.ready_notify.notify_waiters();
        self.inner.sync_notify.notify_waiters();
    }
}

impl ManagerInner {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, ManagerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now_ms(&self) -> i64 {
        (self.now_fn)()
    }

    fn random(&self) -> f64 {
        (self.random_fn)()
    }

    fn emit(&self, channel: &str, value: impl serde::Serialize) {
        if let Ok(v) = aiden_json::to_value(&value) {
            (self.broadcast)(channel, v);
        }
    }

    fn connection_state(&self, id: &str) -> Option<PeerConnectionState> {
        let st = self.lock_state();
        let sup = st.supervisors.get(id)?;
        Some(match sup.state {
            PeerSupervisorState::Connecting { .. } => PeerConnectionState::Connecting,
            PeerSupervisorState::Connected { .. } => PeerConnectionState::Connected,
            PeerSupervisorState::Disabled => PeerConnectionState::Disabled,
            PeerSupervisorState::Backoff { .. } | PeerSupervisorState::Blocked { .. } => {
                PeerConnectionState::Unavailable
            }
        })
    }

    fn spawn_sync(self: &Arc<Self>) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let this = self.clone();
            handle.spawn(async move {
                this.sync().await;
            });
        }
    }

    async fn sync(self: &Arc<Self>) {
        let already_running = {
            let mut st = self.lock_state();
            if st.sync_running {
                st.resync = true;
                true
            } else {
                st.sync_running = true;
                false
            }
        };
        if already_running {
            loop {
                let notified = self.sync_notify.notified();
                if !self.lock_state().sync_running || self.closed.load(Ordering::SeqCst) {
                    return;
                }
                notified.await;
            }
        }

        loop {
            self.lock_state().resync = false;
            self.sync_once().await;
            let mut st = self.lock_state();
            if !st.ready_done {
                st.ready_done = true;
                self.ready_notify.notify_waiters();
            }
            if !st.resync || self.closed.load(Ordering::SeqCst) {
                st.sync_running = false;
                self.sync_notify.notify_waiters();
                return;
            }
        }
    }

    async fn sync_once(self: &Arc<Self>) {
        let views = match self.registry.list().await {
            Ok(v) => v,
            Err(_) => return,
        };
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let mut to_create = Vec::new();
        let mut to_stop = Vec::new();
        let mut to_schedule_route = Vec::new();
        let mut to_run_feed = Vec::new();

        {
            let mut st = self.lock_state();
            st.known = views.iter().cloned().map(|v| (v.id.clone(), v)).collect();
            for view in &views {
                if !view.enabled {
                    if st.supervisors.contains_key(&view.id) {
                        to_stop.push(view.id.clone());
                    }
                    continue;
                }
                if let Some(sup) = st.supervisors.get_mut(&view.id) {
                    sup.view = view.clone();
                    if matches!(sup.state, PeerSupervisorState::Connected { .. }) {
                        if sup.route_timer.is_none() {
                            to_schedule_route.push((view.id.clone(), sup.generation));
                        }
                        if sup.feed == PeerFeedState::Unsupported
                            && shares(view, "host:events", AIDEN_REMOTE_HOST_EVENTS_FEATURE)
                        {
                            to_run_feed.push((view.id.clone(), sup.generation));
                        }
                    }
                } else {
                    to_create.push(view.clone());
                }
            }
            for host_id in st.supervisors.keys() {
                if !st.known.contains_key(host_id) {
                    to_stop.push(host_id.clone());
                }
            }
        }

        for id in to_stop {
            self.stop_by_id(&id);
        }
        for view in to_create {
            self.create(view);
        }
        for (id, generation) in to_schedule_route {
            self.schedule_route_check(&id, generation);
        }
        for (id, generation) in to_run_feed {
            let this = self.clone();
            tokio::spawn(async move {
                this.run_feed(&id, generation).await;
            });
        }
    }

    fn create(self: &Arc<Self>, view: PeerHostView) {
        let id = view.id.clone();
        {
            let mut st = self.lock_state();
            let generation = st.generations.get(&id).copied().unwrap_or(0);
            st.supervisors.insert(
                id.clone(),
                Supervisor {
                    host_id: id.clone(),
                    view,
                    generation,
                    state: PeerSupervisorState::Disabled,
                    feed: PeerFeedState::Off,
                    cache: PeerHostFeedCache::new(&id),
                    token: CancellationToken::new(),
                    failures: 0,
                    reported: None,
                    retry_timer: None,
                    stable_timer: None,
                    route_timer: None,
                    route_checking: None,
                    discovery_timer: None,
                    final_discovery_timer: None,
                    feed_waiter: None,
                    probing: false,
                    last_synced_at: None,
                    failure: None,
                    last_event_loop_stall: None,
                },
            );
        }
        self.start(&id);
    }

    fn stop_by_id(&self, host_id: &str) {
        let disabled_status = {
            let mut st = self.lock_state();
            let Some(mut sup) = st.supervisors.remove(host_id) else {
                return;
            };
            self.clear_sup_timers(&mut sup);
            self.liveness.cancel_host(host_id);
            self.route_policy.clear(host_id);
            sup.token.cancel();
            let next_gen = st.generations.get(host_id).copied().unwrap_or(0).max(sup.generation) + 1;
            st.generations.insert(host_id.to_owned(), next_gen);
            st.disabled_status(host_id)
        };
        for stream in self.runs.for_host(host_id) {
            self.set_stream_state(&stream, PeerRunStreamState::Gone);
        }
        self.runs.drop_host(host_id);
        self.bot_sessions.drop_host(host_id);
        self.emit(PEER_HOST_STATE_CHANNEL, disabled_status);
    }

    fn unavailable_reason(&self, host_id: &str) -> Option<String> {
        let st = self.lock_state();
        unavailable_reason_for_state(st.supervisors.get(host_id).map(|s| &s.state))
    }

    fn is_current(&self, host_id: &str, generation: u64) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        self.lock_state().supervisors.get(host_id).is_some_and(|s| s.generation == generation)
    }

    fn clear_sup_timers(&self, sup: &mut Supervisor) {
        if let Some(t) = sup.retry_timer.take() {
            self.timers.clear(t);
        }
        if let Some(t) = sup.stable_timer.take() {
            self.timers.clear(t);
        }
        if let Some(t) = sup.route_timer.take() {
            self.timers.clear(t);
        }
        if let Some(t) = sup.discovery_timer.take() {
            self.timers.clear(t);
        }
        if let Some(t) = sup.final_discovery_timer.take() {
            self.timers.clear(t);
        }
        if let Some(waiter) = sup.feed_waiter.take() {
            waiter.finish(self.timers.as_ref());
        }
    }

    fn leave_connected_locked(&self, sup: &mut Supervisor) -> Vec<PeerHostFeedMessage> {
        self.liveness.cancel_host(&sup.host_id);
        sup.feed = PeerFeedState::Off;
        let has_epoch = sup.cache.epoch.is_some();
        sup.cache
            .mark_stale(has_epoch)
            .into_iter()
            .map(|change| PeerHostFeedMessage {
                host_id: sup.host_id.clone(),
                epoch: sup.cache.epoch.clone(),
                sequence: sup.cache.sequence,
                change,
            })
            .collect()
    }

    fn start(self: &Arc<Self>, host_id: &str) {
        let (generation, signal, feed_msgs, status_msg) = {
            let mut st = self.lock_state();
            let Some(sup) = st.supervisors.get_mut(host_id) else {
                return;
            };
            self.clear_sup_timers(sup);
            sup.token.cancel();
            let feed_msgs = self.leave_connected_locked(sup);
            sup.token = CancellationToken::new();
            let signal = sup.token.clone();
            sup.generation += 1;
            let generation = sup.generation;
            let attempt = sup.failures + 1;
            sup.state = PeerSupervisorState::Connecting { attempt };
            let status_msg = sup.status();
            st.generations.insert(host_id.to_owned(), generation);
            (generation, signal, feed_msgs, status_msg)
        };
        for m in feed_msgs {
            self.emit(PEER_HOST_FEED_CHANNEL, m);
        }
        self.emit(PEER_HOST_STATE_CHANNEL, status_msg);

        let this = self.clone();
        let host_id_owned = host_id.to_owned();
        tokio::spawn(async move {
            match this.registry.connect(&host_id_owned, Some(signal)).await {
                Ok(view) => {
                    // Before the lock: the registry asks for connection states while it holds its own.
                    let stall = this.registry.take_event_loop_stall(&host_id_owned);
                    let live_opt = {
                        let mut st = this.lock_state();
                        if this.closed.load(Ordering::SeqCst) {
                            return;
                        }
                        let Some(sup) = st.supervisors.get_mut(&host_id_owned) else {
                            return;
                        };
                        if sup.generation != generation {
                            return;
                        }
                        if stall.is_some() {
                            sup.last_event_loop_stall = stall;
                        }
                        // `failures` is 0 after Reconnect and after a wake; the last failure still tells.
                        let recovered = sup.failures > 0 || sup.failure.is_some();
                        sup.view = view;
                        sup.generation += 1;
                        let live = sup.generation;
                        sup.state = PeerSupervisorState::Connected { since: this.now_ms() };
                        let weak = Arc::downgrade(&this);
                        let hid = host_id_owned.clone();
                        sup.stable_timer = Some(this.timers.set(
                            Box::new(move || {
                                if let Some(mgr) = weak.upgrade() {
                                    let mut st = mgr.lock_state();
                                    if let Some(sup) = st.supervisors.get_mut(&hid) {
                                        sup.stable_timer = None;
                                        if sup.generation == live {
                                            sup.failures = 0;
                                            sup.reported = None;
                                        }
                                    }
                                }
                            }),
                            PEER_STABLE_MS,
                        ));
                        let status = sup.status();
                        let sup_token = sup.token.clone();
                        st.generations.insert(host_id_owned.clone(), live);
                        Some((live, status, recovered.then_some(sup_token)))
                    };
                    let Some((live, status, recovered)) = live_opt else { return };
                    this.emit(PEER_HOST_STATE_CHANNEL, status);
                    if let Some(signal) = recovered {
                        let asking = this.clone();
                        let host = host_id_owned.clone();
                        tokio::spawn(async move { asking.refresh_host_stall(&host, live, signal).await });
                    }
                    let for_feed = this.clone();
                    let hid_feed = host_id_owned.clone();
                    tokio::spawn(async move {
                        for_feed.run_feed(&hid_feed, live).await;
                    });
                    this.schedule_route_check(&host_id_owned, live);
                    this.schedule_route_discovery(&host_id_owned, live);
                    this.wake_host(&host_id_owned);
                }
                Err(err) => {
                    this.fail(&host_id_owned, generation, &err, PeerHostFailurePhase::Connect);
                }
            }
        });
    }

    fn run_wake(self: &Arc<Self>) {
        let mut to_start = Vec::new();
        let mut to_probe = Vec::new();
        let mut to_route_check = Vec::new();
        {
            let mut st = self.lock_state();
            st.wake_timer = None;
            for sup in st.supervisors.values_mut() {
                if matches!(sup.state, PeerSupervisorState::Blocked { .. }) {
                    continue;
                }
                if matches!(sup.state, PeerSupervisorState::Connected { .. }) && self.registry.has_probe() {
                    if sup.probing {
                        continue;
                    }
                    sup.probing = true;
                    let generation = sup.generation;
                    to_probe.push((sup.host_id.clone(), generation, sup.token.clone(), sup.view.active_route_kind));
                    self.route_policy.reset_backoff(&sup.host_id);
                    if sup.route_checking != Some(generation) {
                        if let Some(t) = sup.route_timer.take() {
                            self.timers.clear(t);
                        }
                        sup.route_checking = Some(generation);
                        to_route_check.push((sup.host_id.clone(), generation));
                    }
                    continue;
                }
                self.route_policy.reset_backoff(&sup.host_id);
                sup.failures = 0;
                to_start.push(sup.host_id.clone());
            }
        }
        for id in to_start {
            self.start(&id);
        }
        for (id, generation, sig, route_kind) in to_probe {
            let this = self.clone();
            tokio::spawn(async move {
                let res = this.registry.probe(&id, Some(sig)).await;
                if let Some(sup) = this.lock_state().supervisors.get_mut(&id) {
                    sup.probing = false;
                }
                match res {
                    Ok(()) if this.is_current(&id, generation) => {
                        this.wake_feed_waiter(&id);
                        let mgr_check = this.clone();
                        let hid_check = id.clone();
                        this.liveness.check_host(
                            &id,
                            peer_stream_liveness_grace_ms(route_kind),
                            Some(Arc::new(move || mgr_check.is_current(&hid_check, generation))),
                        );
                    }
                    Err(err) if this.is_current(&id, generation) => {
                        this.fail(&id, generation, &err, PeerHostFailurePhase::Probe);
                    }
                    _ => {}
                }
            });
        }
        for (id, generation) in to_route_check {
            let this = self.clone();
            tokio::spawn(async move {
                this.check_preferred_route(&id, generation, true).await;
                if let Some(sup) = this.lock_state().supervisors.get_mut(&id)
                    && sup.route_checking == Some(generation)
                {
                    sup.route_checking = None;
                }
                if this.is_current(&id, generation) {
                    this.schedule_route_check(&id, generation);
                }
            });
        }
    }

    async fn check_preferred_route(self: &Arc<Self>, host_id: &str, generation: u64, from_wake: bool) {
        if !self.registry.has_prefer_reachable_route()
            || !self.is_current(host_id, generation)
            || !self.route_policy.can_check(host_id, self.now_ms())
        {
            return;
        }
        let sig = self.lock_state().supervisors.get(host_id).map(|s| s.token.clone());
        let better = self.registry.prefer_reachable_route_with_options(host_id, sig, !from_wake).await;
        if better && self.is_current(host_id, generation) {
            self.start(host_id);
        }
    }

    fn schedule_route_discovery(self: &Arc<Self>, host_id: &str, generation: u64) {
        if !self.registry.has_probe() {
            return;
        }
        let mut st = self.lock_state();
        let Some(sup) = st.supervisors.get_mut(host_id) else {
            return;
        };
        if sup.view.active_route_kind != Some(PeerRouteKind::Lan)
            || sup.view.has_suppressed_routes == Some(true)
            || !sup.view.features.iter().any(|f| f == "peer-routes-v1")
            || sup.view.routes.as_ref().is_some_and(|rs| rs.iter().any(|r| r.kind == PeerRouteKind::Tailscale))
        {
            return;
        }
        let weak1 = Arc::downgrade(self);
        let hid1 = host_id.to_owned();
        sup.discovery_timer = Some(self.timers.set(
            Box::new(move || {
                if let Some(mgr) = weak1.upgrade() {
                    if let Some(sup) = mgr.lock_state().supervisors.get_mut(&hid1) {
                        sup.discovery_timer = None;
                    }
                    mgr.collect_route_discovery(&hid1, generation);
                }
            }),
            25_000,
        ));
        let weak2 = Arc::downgrade(self);
        let hid2 = host_id.to_owned();
        sup.final_discovery_timer = Some(self.timers.set(
            Box::new(move || {
                if let Some(mgr) = weak2.upgrade() {
                    if let Some(sup) = mgr.lock_state().supervisors.get_mut(&hid2) {
                        sup.final_discovery_timer = None;
                    }
                    mgr.collect_route_discovery(&hid2, generation);
                }
            }),
            100_000,
        ));
    }

    fn collect_route_discovery(self: &Arc<Self>, host_id: &str, generation: u64) {
        let sig = {
            let st = self.lock_state();
            if self.closed.load(Ordering::SeqCst) {
                return;
            }
            let Some(sup) = st.supervisors.get(host_id) else {
                return;
            };
            if sup.generation != generation
                || sup.view.has_suppressed_routes == Some(true)
                || sup.view.routes.as_ref().is_some_and(|rs| rs.iter().any(|r| r.kind == PeerRouteKind::Tailscale))
            {
                return;
            }
            sup.token.clone()
        };
        let this = self.clone();
        let hid = host_id.to_owned();
        tokio::spawn(async move {
            if let Err(err) = this.registry.probe(&hid, Some(sig)).await
                && this.is_current(&hid, generation)
            {
                this.fail(&hid, generation, &err, PeerHostFailurePhase::Probe);
            }
        });
    }

    fn schedule_route_check(self: &Arc<Self>, host_id: &str, generation: u64) {
        if !self.registry.has_prefer_reachable_route() {
            return;
        }
        let mut st = self.lock_state();
        let Some(sup) = st.supervisors.get_mut(host_id) else {
            return;
        };
        if sup.view.active_route_kind != Some(PeerRouteKind::Tailscale)
            || !sup.view.routes.as_ref().is_some_and(|rs| rs.iter().any(|r| r.kind == PeerRouteKind::Lan))
        {
            return;
        }
        if sup.route_timer.is_some() || sup.route_checking == Some(generation) {
            return;
        }
        let delay = self
            .route_policy
            .next_check_delay_ms(host_id, self.now_ms(), |base| peer_jitter_delay(base, || self.random()));
        let weak = Arc::downgrade(self);
        let hid = host_id.to_owned();
        sup.route_timer = Some(self.timers.set(
            Box::new(move || {
                if let Some(mgr) = weak.upgrade() {
                    {
                        let mut st = mgr.lock_state();
                        if let Some(sup) = st.supervisors.get_mut(&hid) {
                            sup.route_timer = None;
                            sup.route_checking = Some(generation);
                        }
                    }
                    let mgr_c = mgr.clone();
                    let hid_c = hid.clone();
                    tokio::spawn(async move {
                        mgr_c.check_preferred_route(&hid_c, generation, false).await;
                        {
                            let mut st = mgr_c.lock_state();
                            if let Some(sup) = st.supervisors.get_mut(&hid_c)
                                && sup.route_checking == Some(generation)
                            {
                                sup.route_checking = None;
                            }
                        }
                        if mgr_c.is_current(&hid_c, generation) {
                            mgr_c.schedule_route_check(&hid_c, generation);
                        }
                    });
                }
            }),
            delay,
        ));
    }

    fn fail_bot_stream(self: &Arc<Self>, host_id: &str, generation: u64, error: &PeerTransportError) -> bool {
        let reg_err = PeerRegistryError::Transport(error.clone());
        let blocked = self
            .lock_state()
            .supervisors
            .get(host_id)
            .is_some_and(|sup| blocked_reason(&reg_err, Some(&sup.view)).is_some());
        if blocked {
            self.fail(host_id, generation, &reg_err, PeerHostFailurePhase::Stream);
        }
        blocked
    }

    fn fail(self: &Arc<Self>, host_id: &str, generation: u64, error: &PeerRegistryError, phase: PeerHostFailurePhase) {
        let (feed_msgs, status_msg, report) = {
            let mut st = self.lock_state();
            if self.closed.load(Ordering::SeqCst) {
                return;
            }
            let Some(sup) = st.supervisors.get_mut(host_id) else {
                return;
            };
            if sup.generation != generation {
                return;
            }
            self.clear_sup_timers(sup);
            sup.token.cancel();
            let feed_msgs = self.leave_connected_locked(sup);
            let reason = blocked_reason(error, Some(&sup.view));
            sup.failure = Some(connection_failure(error));
            sup.generation += 1;
            let next_gen = sup.generation;
            if let Some(r) = reason {
                sup.state = PeerSupervisorState::Blocked { reason: r };
            } else {
                sup.failures += 1;
                let delay = peer_backoff_delay(sup.failures, || self.random());
                sup.state =
                    PeerSupervisorState::Backoff { attempt: sup.failures, retry_at: self.now_ms() + delay as i64 };
                let weak = Arc::downgrade(self);
                let hid = host_id.to_owned();
                sup.retry_timer = Some(self.timers.set(
                    Box::new(move || {
                        if let Some(mgr) = weak.upgrade() {
                            if let Some(sup) = mgr.lock_state().supervisors.get_mut(&hid) {
                                sup.retry_timer = None;
                            }
                            if mgr.is_current(&hid, next_gen) {
                                mgr.start(&hid);
                            }
                        }
                    }),
                    delay,
                ));
            }
            let status_msg = sup.status();
            let failure = reason.map_or(PeerHostFailure::Retrying(connection_failure(error)), PeerHostFailure::Blocked);
            let attempt = sup.failures + u32::from(failure.is_blocked());
            let report = next_failure_report(&mut sup.reported, phase, failure, attempt, &sup.view, error);
            st.generations.insert(host_id.to_owned(), next_gen);
            (feed_msgs, status_msg, report)
        };
        for m in feed_msgs {
            self.emit(PEER_HOST_FEED_CHANNEL, m);
        }
        self.emit(PEER_HOST_STATE_CHANNEL, status_msg);
        if let (Some(on_failure), Some(report)) = (&self.on_failure, &report) {
            on_failure(report);
        }
        self.wake_host(host_id);
    }

    fn set_feed(&self, host_id: &str, feed: PeerFeedState) {
        let status_opt = {
            let mut st = self.lock_state();
            let Some(sup) = st.supervisors.get_mut(host_id) else {
                return;
            };
            if sup.feed == feed {
                return;
            }
            sup.feed = feed;
            Some(sup.status())
        };
        if let Some(s) = status_opt {
            self.emit(PEER_HOST_STATE_CHANNEL, s);
        }
    }

    fn feed_live(&self, host_id: &str) {
        let (feed_msgs, status_opt) = {
            let mut st = self.lock_state();
            let Some(sup) = st.supervisors.get_mut(host_id) else {
                return;
            };
            sup.last_synced_at = Some(self.now_ms());
            sup.failure = None;
            sup.reported = None;
            let msgs: Vec<PeerHostFeedMessage> = sup
                .cache
                .mark_stale(false)
                .into_iter()
                .map(|change| PeerHostFeedMessage {
                    host_id: sup.host_id.clone(),
                    epoch: sup.cache.epoch.clone(),
                    sequence: sup.cache.sequence,
                    change,
                })
                .collect();
            let status_opt = if sup.feed != PeerFeedState::Live {
                sup.feed = PeerFeedState::Live;
                Some(sup.status())
            } else {
                None
            };
            (msgs, status_opt)
        };
        for m in feed_msgs {
            self.emit(PEER_HOST_FEED_CHANNEL, m);
        }
        if let Some(s) = status_opt {
            self.emit(PEER_HOST_STATE_CHANNEL, s);
        }
    }

    fn wake_feed_waiter(&self, host_id: &str) {
        let waiter = self.lock_state().supervisors.get_mut(host_id).and_then(|s| s.feed_waiter.take());
        if let Some(waiter) = waiter {
            waiter.finish(self.timers.as_ref());
        }
    }

    async fn wait_feed(self: &Arc<Self>, host_id: &str, generation: u64, ms: u64) {
        let (tx, rx) = oneshot::channel();
        let cancel_token = {
            let mut st = self.lock_state();
            let Some(sup) = st.supervisors.get_mut(host_id) else {
                return;
            };
            if sup.generation != generation || sup.token.is_cancelled() {
                return;
            }
            if let Some(old) = sup.feed_waiter.take() {
                old.finish(self.timers.as_ref());
            }
            let weak = Arc::downgrade(self);
            let hid = host_id.to_owned();
            let timer = self.timers.set(
                Box::new(move || {
                    if let Some(mgr) = weak.upgrade() {
                        mgr.wake_feed_waiter(&hid);
                    }
                }),
                ms,
            );
            sup.feed_waiter = Some(StreamWaiter { timer: Some(timer), tx });
            sup.token.clone()
        };
        tokio::select! {
            _ = rx => {}
            () = cancel_token.cancelled() => {
                self.wake_feed_waiter(host_id);
            }
        }
    }

    async fn run_feed(self: &Arc<Self>, host_id: &str, generation: u64) {
        let supported = self
            .lock_state()
            .supervisors
            .get(host_id)
            .is_some_and(|s| shares(&s.view, "host:events", AIDEN_REMOTE_HOST_EVENTS_FEATURE));
        if !supported {
            self.set_feed(host_id, PeerFeedState::Unsupported);
            return;
        }
        self.set_feed(host_id, PeerFeedState::Syncing);
        let failures = Arc::new(std::sync::atomic::AtomicU32::new(0));
        while self.is_current(host_id, generation) {
            let healthy_failures = Arc::clone(&failures);
            let on_healthy: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                healthy_failures.store(0, Ordering::SeqCst);
            });
            let end_res = self.feed_connection(host_id, generation, on_healthy).await;
            if !self.is_current(host_id, generation) {
                return;
            }
            match end_res {
                Ok(FeedEnd::Unsupported) => {
                    self.set_feed(host_id, PeerFeedState::Unsupported);
                    return;
                }
                Ok(FeedEnd::Capped) => {
                    failures.store(0, Ordering::SeqCst);
                    continue;
                }
                Ok(FeedEnd::Recycled) => {
                    failures.store(0, Ordering::SeqCst);
                    self.set_feed(host_id, PeerFeedState::Syncing);
                    let delay = peer_recycle_reconnect_delay(|| self.random());
                    self.wait_feed(host_id, generation, delay).await;
                    continue;
                }
                Ok(FeedEnd::Other) => {
                    let err = PeerRegistryError::Transport(PeerTransportError::new(
                        PeerTransportErrorCode::Unavailable,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ));
                    if !self.retry_feed_locally(host_id, generation, &err, &failures).await {
                        return;
                    }
                }
                Err(err) => {
                    if !self.retry_feed_locally(host_id, generation, &err, &failures).await {
                        return;
                    }
                }
            }
        }
    }

    async fn retry_feed_locally(
        self: &Arc<Self>,
        host_id: &str,
        generation: u64,
        error: &PeerRegistryError,
        failures: &std::sync::atomic::AtomicU32,
    ) -> bool {
        if !self.is_current(host_id, generation) {
            return false;
        }
        let is_blocked = self
            .lock_state()
            .supervisors
            .get(host_id)
            .is_some_and(|sup| blocked_reason(error, Some(&sup.view)).is_some());
        if is_blocked {
            self.fail(host_id, generation, error, PeerHostFailurePhase::Feed);
            return false;
        }
        self.set_feed(host_id, PeerFeedState::Syncing);
        let attempt = failures.fetch_add(1, Ordering::SeqCst) + 1;
        if (attempt as usize) >= PEER_FEED_RETRY_LIMIT {
            self.fail(host_id, generation, error, PeerHostFailurePhase::Feed);
            return false;
        }
        let delay = peer_feed_backoff_delay(attempt, || self.random());
        self.wait_feed(host_id, generation, delay).await;
        self.is_current(host_id, generation)
    }

    async fn feed_connection(
        self: &Arc<Self>,
        host_id: &str,
        generation: u64,
        on_healthy: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<FeedEnd, PeerRegistryError> {
        let (parent_token, cursor) = {
            let mut st = self.lock_state();
            let Some(sup) = st.supervisors.get_mut(host_id) else {
                return Ok(FeedEnd::Other);
            };
            sup.cache.abandon_partial();
            (sup.token.clone(), sup.cache.cursor())
        };
        let (link_token, link_handle) = linked_token(&parent_token);
        let failure_slot: Arc<Mutex<Option<PeerRegistryError>>> = Arc::new(Mutex::new(None));
        let recycled = Arc::new(AtomicBool::new(false));
        let healthy_timer: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
        let timers_mark = Arc::clone(&self.timers);
        let ht_mark = Arc::clone(&healthy_timer);
        let on_healthy_mark = Arc::clone(&on_healthy);
        let mark_healthy: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(t) = ht_mark.lock().unwrap_or_else(PoisonError::into_inner).take() {
                timers_mark.clear(t);
            }
            on_healthy_mark();
        });

        let r_flag = Arc::clone(&recycled);
        let r_tok = link_token.clone();
        let liveness_entry = self.liveness.register(
            host_id,
            Arc::new(move || {
                r_flag.store(true, Ordering::SeqCst);
                r_tok.cancel();
            }),
        );
        let activity_cb = liveness_entry.activity_callback();

        let this_open = self.clone();
        let hid_open = host_id.to_owned();
        let act_open = Arc::clone(&activity_cb);
        let ht_open = Arc::clone(&healthy_timer);
        let timers_open = Arc::clone(&self.timers);
        let on_healthy_open = Arc::clone(&on_healthy);
        let on_open: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            act_open();
            let has_epoch = this_open
                .lock_state()
                .supervisors
                .get(&hid_open)
                .is_some_and(|s| s.generation == generation && s.cache.epoch.is_some());
            if has_epoch && !this_open.closed.load(Ordering::SeqCst) {
                this_open.feed_live(&hid_open);
            }
            if this_open.is_current(&hid_open, generation) {
                let mut ht = ht_open.lock().unwrap_or_else(PoisonError::into_inner);
                if ht.is_none() {
                    let ht_cb = Arc::clone(&ht_open);
                    let this_cb = this_open.clone();
                    let hid_cb = hid_open.clone();
                    let oh_cb = Arc::clone(&on_healthy_open);
                    *ht = Some(timers_open.set(
                        Box::new(move || {
                            *ht_cb.lock().unwrap_or_else(PoisonError::into_inner) = None;
                            if this_cb.is_current(&hid_cb, generation) {
                                oh_cb();
                            }
                        }),
                        PEER_STABLE_MS,
                    ));
                }
            }
        });

        let this_frame = self.clone();
        let hid_frame = host_id.to_owned();
        let fail_frame = failure_slot.clone();
        let link_frame = link_token.clone();
        let act_frame = Arc::clone(&activity_cb);
        let mark_frame = Arc::clone(&mark_healthy);
        let on_frame: Box<dyn FnMut(&str) + Send> = Box::new(move |frame: &str| {
            act_frame();
            if fail_frame.lock().unwrap_or_else(PoisonError::into_inner).is_some()
                || !this_frame.is_current(&hid_frame, generation)
            {
                return;
            }
            let parsed = parse_peer_sse_frame(frame).and_then(|sse| parse_peer_stream_envelope(&sse, "host feed"));
            let event = match parsed {
                Ok(ev) => ev,
                Err(err) => {
                    *fail_frame.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(PeerRegistryError::Transport(err));
                    link_frame.cancel();
                    return;
                }
            };
            let apply_res = {
                let mut st = this_frame.lock_state();
                let Some(sup) = st.supervisors.get_mut(&hid_frame) else {
                    return;
                };
                match sup.cache.apply(&event) {
                    Ok(changes) => Ok((changes, sup.cache.epoch.clone(), sup.cache.sequence)),
                    Err(err) => Err(err),
                }
            };
            match apply_res {
                Ok((changes, epoch, seq)) => {
                    mark_frame();
                    for change in changes {
                        let run_state = if let PeerHostFeedChange::RunState { ref run } = change {
                            Some(run.clone())
                        } else {
                            None
                        };
                        this_frame.emit(
                            PEER_HOST_FEED_CHANNEL,
                            PeerHostFeedMessage {
                                host_id: hid_frame.clone(),
                                epoch: epoch.clone(),
                                sequence: seq,
                                change,
                            },
                        );
                        if let Some(run) = run_state {
                            this_frame.feed_run(&hid_frame, &run);
                        }
                    }
                    if epoch.is_some() {
                        this_frame.feed_live(&hid_frame);
                    }
                }
                Err(err) => {
                    *fail_frame.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(PeerRegistryError::Transport(err));
                    link_frame.cancel();
                }
            }
        });

        let req_res = self
            .registry
            .request(
                host_id,
                PeerRequest {
                    path: "/host/events".to_owned(),
                    signal: Some(link_token),
                    last_event_id: cursor,
                    on_open: Some(on_open),
                    on_activity: Some(activity_cb),
                    ..Default::default()
                },
                Some(on_frame),
                PeerRegistryRequestOptions { partition: Some(PeerRequestPartition::Stream), ..Default::default() },
            )
            .await;

        if let Some(t) = healthy_timer.lock().unwrap_or_else(PoisonError::into_inner).take() {
            self.timers.clear(t);
        }
        liveness_entry.unregister();
        if let Some(h) = link_handle {
            h.abort();
        }
        let local_fail = failure_slot.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(err) = local_fail {
            return Err(err);
        }
        match req_res {
            Ok(PeerRegistryResponse::StreamEnd(end)) => {
                Ok(if end.reason == PeerStreamEndReason::Capped { FeedEnd::Capped } else { FeedEnd::Other })
            }
            Ok(_) => Ok(FeedEnd::Other),
            Err(err) => {
                if recycled.load(Ordering::SeqCst) {
                    return Ok(FeedEnd::Recycled);
                }
                if answered(&err, Some(403)) || answered(&err, Some(404)) { Ok(FeedEnd::Unsupported) } else { Err(err) }
            }
        }
    }

    fn feed_run(&self, host_id: &str, run: &PeerRunState) {
        for stream in self.runs.for_host(host_id) {
            let wake_key = {
                let s = stream.lock().unwrap_or_else(PoisonError::into_inner);
                if matches!(s.target, PeerRunTarget::Chat { .. })
                    && s.chat_id.as_deref() == Some(run.chat_id.as_str())
                    && s.run_id.as_deref() != Some(run.run_id.as_str())
                {
                    Some(s.key.clone())
                } else {
                    None
                }
            };
            if let Some(key) = wake_key {
                self.lock_state().announced.insert(key.clone(), run.run_id.clone());
                self.wake_stream_key(&key);
            }
        }
    }

    fn wakes_of(&self, stream_key: &str) -> u64 {
        self.lock_state().wakes.get(stream_key).copied().unwrap_or_default()
    }

    /// Until the stream is woken or `ms` pass. `seen` is the wake count ([`Self::wakes_of`]) read
    /// before deciding to wait; a wake since then ends the wait at once.
    async fn wait_stream(self: &Arc<Self>, stream_key: &str, ms: Option<u64>, seen: Option<u64>) {
        let (tx, rx) = oneshot::channel();
        {
            let mut st = self.lock_state();
            if self.closed.load(Ordering::SeqCst)
                || seen.is_some_and(|seen| seen != st.wakes.get(stream_key).copied().unwrap_or_default())
            {
                return;
            }
            if let Some(old) = st.waiters.remove(stream_key) {
                old.finish(self.timers.as_ref());
            }
            let timer = ms.map(|delay| {
                let weak = Arc::downgrade(self);
                let key = stream_key.to_owned();
                self.timers.set(
                    Box::new(move || {
                        if let Some(mgr) = weak.upgrade() {
                            mgr.wake_stream_key(&key);
                        }
                    }),
                    delay,
                )
            });
            st.waiters.insert(stream_key.to_owned(), StreamWaiter { timer, tx });
        }
        let _ignored = rx.await;
    }

    fn wake_stream_key(&self, key: &str) {
        let waiter = {
            let mut st = self.lock_state();
            *st.wakes.entry(key.to_owned()).or_default() += 1;
            st.waiters.remove(key)
        };
        if let Some(waiter) = waiter {
            waiter.finish(self.timers.as_ref());
        }
    }

    fn wake_host(&self, host_id: &str) {
        for stream in self.runs.for_host(host_id) {
            let key = stream.lock().unwrap_or_else(PoisonError::into_inner).key.clone();
            self.wake_stream_key(&key);
        }
        self.bot_sessions.wake_host(host_id);
    }

    fn stream_dropped(&self, stream: &Arc<Mutex<PeerRunStream>>) {
        let key = {
            let mut s = stream.lock().unwrap_or_else(PoisonError::into_inner);
            s.loop_gen += 1;
            if let Some(tok) = s.controller.take() {
                tok.cancel();
            }
            s.key.clone()
        };
        self.lock_state().dropped.insert(key.clone());
        self.wake_stream_key(&key);
    }

    fn set_stream_state(&self, stream: &Arc<Mutex<PeerRunStream>>, state: PeerRunStreamState) {
        let msg = {
            let mut s = stream.lock().unwrap_or_else(PoisonError::into_inner);
            if s.state == state {
                return;
            }
            s.state = state;
            PeerRunFrameMessage::State {
                host_id: s.host_id.clone(),
                key: s.key.clone(),
                run_id: s.run_id.clone(),
                chat_id: s.chat_id.clone(),
                state,
            }
        };
        self.emit(PEER_RUN_FRAME_CHANNEL, msg);
    }

    fn broadcast_run_event(&self, stream: &Arc<Mutex<PeerRunStream>>, event: PeerRunEvent) {
        let (host_id, key, chat_id) = {
            let s = stream.lock().unwrap_or_else(PoisonError::into_inner);
            (s.host_id.clone(), s.key.clone(), s.chat_id.clone())
        };
        self.emit(
            PEER_RUN_FRAME_CHANNEL,
            PeerRunFrameMessage::Event { host_id, key, run_id: event.stream_id.clone(), chat_id, event },
        );
    }

    async fn run_stream(self: &Arc<Self>, stream: Arc<Mutex<PeerRunStream>>) {
        let (loop_id, host_id, stream_key, chat_target) = {
            let mut s = stream.lock().unwrap_or_else(PoisonError::into_inner);
            s.loop_gen += 1;
            (s.loop_gen, s.host_id.clone(), s.key.clone(), matches!(s.target, PeerRunTarget::Chat { .. }))
        };
        let alive = || -> bool {
            !self.closed.load(Ordering::SeqCst)
                && stream.lock().unwrap_or_else(PoisonError::into_inner).loop_gen == loop_id
                && !self.lock_state().dropped.contains(&stream_key)
        };

        let mut failures: u32 = 0;
        let mut parked = false;
        let mut probe = chat_target;

        loop {
            // Read before every check below, so nothing that wakes the stream after one is missed.
            let seen = self.wakes_of(&stream_key);
            if !alive() {
                return;
            }
            let connected_info = {
                let st = self.lock_state();
                st.supervisors
                    .get(&host_id)
                    .filter(|s| matches!(s.state, PeerSupervisorState::Connected { .. }))
                    .map(|s| (s.generation, s.token.clone(), s.view.clone()))
            };
            let Some((generation, sup_token, sup_view)) = connected_info else {
                self.set_stream_state(&stream, PeerRunStreamState::Waiting);
                self.wait_stream(&stream_key, None, Some(seen)).await;
                if parked {
                    parked = false;
                    probe = true;
                }
                continue;
            };
            if !chat_target && stream.lock().unwrap_or_else(PoisonError::into_inner).ended {
                self.set_stream_state(&stream, PeerRunStreamState::Ended);
                return;
            }
            if parked {
                let cur_run_id = stream.lock().unwrap_or_else(PoisonError::into_inner).run_id.clone();
                let next_announced = self.lock_state().announced.get(&stream_key).cloned();
                if next_announced.is_none() || next_announced == cur_run_id {
                    self.set_stream_state(&stream, PeerRunStreamState::Idle);
                    self.wait_stream(&stream_key, None, Some(seen)).await;
                }
                parked = false;
                probe = true;
                continue;
            }
            let (resume, path, last_event_id) = {
                let s = stream.lock().unwrap_or_else(PoisonError::into_inner);
                let resume = !probe && s.run_id.is_some();
                let path = if resume {
                    format!("/runs/{}/events", percent_encode_segment(s.run_id.as_deref().unwrap_or("")))
                } else {
                    format!("/chats/{}/runs/current/events", percent_encode_segment(s.chat_id.as_deref().unwrap_or("")))
                };
                let cursor = if resume && s.cursor > 0 { Some(s.cursor.to_string()) } else { None };
                (resume, path, cursor)
            };
            if !resume {
                self.lock_state().announced.remove(&stream_key);
            }
            let (link_token, link_handle) = linked_token(&sup_token);
            stream.lock().unwrap_or_else(PoisonError::into_inner).controller = Some(link_token.clone());

            let failure_slot: Arc<Mutex<Option<PeerRegistryError>>> = Arc::new(Mutex::new(None));
            let failures_reset = Arc::new(AtomicBool::new(false));
            let recycled = Arc::new(AtomicBool::new(false));
            let r_flag = Arc::clone(&recycled);
            let r_tok = link_token.clone();
            let liveness_entry = self.liveness.register(
                &host_id,
                Arc::new(move || {
                    r_flag.store(true, Ordering::SeqCst);
                    r_tok.cancel();
                }),
            );
            let activity_cb = liveness_entry.activity_callback();

            let this_open = self.clone();
            let stream_open = stream.clone();
            let hid_open = host_id.clone();
            let key_open = stream_key.clone();
            let act_open = Arc::clone(&activity_cb);
            let on_open: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                act_open();
                let still_alive = !this_open.closed.load(Ordering::SeqCst)
                    && stream_open.lock().unwrap_or_else(PoisonError::into_inner).loop_gen == loop_id
                    && !this_open.lock_state().dropped.contains(&key_open);
                if still_alive && this_open.is_current(&hid_open, generation) {
                    this_open.set_stream_state(&stream_open, PeerRunStreamState::Streaming);
                }
            });

            let this_frame = self.clone();
            let stream_frame = stream.clone();
            let hid_frame = host_id.clone();
            let key_frame = stream_key.clone();
            let fail_frame = failure_slot.clone();
            let link_frame = link_token.clone();
            let reset_flag = failures_reset.clone();
            let act_frame = Arc::clone(&activity_cb);
            let on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static> = Box::new(move |frame: &str| {
                act_frame();
                let still_alive = !this_frame.closed.load(Ordering::SeqCst)
                    && stream_frame.lock().unwrap_or_else(PoisonError::into_inner).loop_gen == loop_id
                    && !this_frame.lock_state().dropped.contains(&key_frame);
                if fail_frame.lock().unwrap_or_else(PoisonError::into_inner).is_some()
                    || !still_alive
                    || !this_frame.is_current(&hid_frame, generation)
                {
                    return;
                }
                let parsed = parse_peer_sse_frame(frame).and_then(|sse| parse_peer_stream_envelope(&sse, "run stream"));
                let event = match parsed {
                    Ok(ev) => ev,
                    Err(err) => {
                        *fail_frame.lock().unwrap_or_else(PoisonError::into_inner) =
                            Some(PeerRegistryError::Transport(err));
                        link_frame.cancel();
                        return;
                    }
                };
                let accepted = {
                    let mut s = stream_frame.lock().unwrap_or_else(PoisonError::into_inner);
                    if !resume && s.run_id.as_deref() != Some(event.stream_id.as_str()) {
                        s.switch_run(&event.stream_id);
                    }
                    s.accept(event.clone())
                };
                if accepted {
                    reset_flag.store(true, Ordering::SeqCst);
                    this_frame.broadcast_run_event(&stream_frame, event);
                }
            });

            let req_res = self
                .registry
                .request(
                    &host_id,
                    PeerRequest {
                        path,
                        signal: Some(link_token.clone()),
                        run_checkpoint: true,
                        last_event_id,
                        on_open: Some(on_open),
                        on_activity: Some(activity_cb),
                        ..Default::default()
                    },
                    Some(on_frame),
                    PeerRegistryRequestOptions { partition: Some(PeerRequestPartition::Stream), ..Default::default() },
                )
                .await;

            liveness_entry.unregister();
            if let Some(h) = link_handle {
                h.abort();
            }
            {
                let mut s = stream.lock().unwrap_or_else(PoisonError::into_inner);
                if s.controller.as_ref().is_some_and(|c| c.is_cancelled() == link_token.is_cancelled()) {
                    s.controller = None;
                }
            }
            if failures_reset.load(Ordering::SeqCst) {
                failures = 0;
            }
            let frame_err = failure_slot.lock().unwrap_or_else(PoisonError::into_inner).take();
            let was_recycled = recycled.load(Ordering::SeqCst) && frame_err.is_none();
            let final_res = match frame_err {
                Some(e) => Err(e),
                None => req_res,
            };

            match final_res {
                Ok(PeerRegistryResponse::StreamEnd(end)) => {
                    probe = false;
                    if end.reason == PeerStreamEndReason::Capped {
                        continue;
                    }
                    if stream.lock().unwrap_or_else(PoisonError::into_inner).ended {
                        parked = chat_target;
                        continue;
                    }
                    failures += 1;
                    let delay = peer_backoff_delay(failures, || self.random());
                    self.wait_stream(&stream_key, Some(delay), None).await;
                }
                Ok(_) => {
                    probe = false;
                    failures += 1;
                    let delay = peer_backoff_delay(failures, || self.random());
                    self.wait_stream(&stream_key, Some(delay), None).await;
                }
                Err(cause) => {
                    if !alive() {
                        return;
                    }
                    if !self.is_current(&host_id, generation) {
                        continue;
                    }
                    if was_recycled {
                        failures = 0;
                        let delay = peer_recycle_reconnect_delay(|| self.random());
                        self.wait_stream(&stream_key, Some(delay), None).await;
                        continue;
                    }
                    if blocked_reason(&cause, Some(&sup_view)).is_some() {
                        self.fail(&host_id, generation, &cause, PeerHostFailurePhase::Stream);
                        continue;
                    }
                    if answered(&cause, Some(404)) || answered(&cause, Some(400)) {
                        if !chat_target {
                            self.set_stream_state(&stream, PeerRunStreamState::Gone);
                            return;
                        }
                        if resume {
                            probe = true;
                        } else {
                            parked = true;
                        }
                        continue;
                    }
                    if answered(&cause, None) {
                        self.set_stream_state(&stream, PeerRunStreamState::Gone);
                        return;
                    }
                    failures += 1;
                    let delay = peer_backoff_delay(failures, || self.random());
                    self.wait_stream(&stream_key, Some(delay), None).await;
                }
            }
        }
    }

    async fn reconcile(&self, host_id: &str, operation: &Value) -> Option<Value> {
        reconcile_peer_operation(&self.registry, host_id, operation, |resource_id| {
            self.lock_state().supervisors.get(host_id).and_then(|s| s.cache.run(resource_id).cloned())
        })
        .await
    }
}

enum FeedEnd {
    Unsupported,
    Capped,
    Recycled,
    Other,
}
