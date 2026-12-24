//! Port of `main/services/peer-bot-sessions.ts`: ref-counted live Bot session SSE streams
//! across paired hosts (`GET /bots/:botId/session/events`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Value, json};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::bot_session_compat::{PeerBotSessionFrame, parse_peer_bot_session_event};
use crate::manager::PeerBroadcastFn;
use crate::registry::{PeerRegistryResponse, PeerRequestPartition};
use crate::run_subscriptions::PeerRunTimers;
use crate::sse::parse_peer_sse_frame;
use crate::stream_liveness::PeerStreamLiveness;
use crate::transport::{PeerRequest, PeerTransportError, PeerTransportErrorCode};
use crate::types::host_identifier;

/// Broadcast channel for peer Bot session stream updates (`PEER_BOT_SESSION_CHANNEL`).
pub const PEER_BOT_SESSION_CHANNEL: &str = "remote:peer-bot-session";

const MAX_SUBSCRIPTIONS_PER_OWNER: usize = 32;

/// Stream state reported to windows (`PeerBotSessionStreamState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerBotSessionStreamState {
    /// Connecting or waiting on backoff / host reconnect.
    Waiting,
    /// Open SSE stream receiving live frames.
    Streaming,
    /// Bot was deleted or access was permanently refused (403/404) or host dropped.
    Gone,
}

impl PeerBotSessionStreamState {
    /// Wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Streaming => "streaming",
            Self::Gone => "gone",
        }
    }
}

/// Returned by [`PeerBotSessionStreams::subscribe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerBotSessionSubscription {
    /// Unique `bot_<uuid>` subscription id.
    pub subscription_id: String,
    /// Current stream state.
    pub state: PeerBotSessionStreamState,
    /// Host unavailable/blocked reason or last stream open failure, if known.
    pub failed: Option<String>,
}

/// Live connection handle for one paired host generation (`PeerBotSessionConnection`).
pub trait PeerBotSessionConnection: Send + Sync {
    /// Cancelled when this host generation disconnects.
    fn token(&self) -> CancellationToken;
    /// False once the host reconnected or went away.
    fn current(&self) -> bool;
    /// Reports a stream failure; returns true when no retry can fix it (host blocked).
    fn fail(&self, error: &PeerTransportError) -> bool;
}

/// Async stream request callback for [`PeerBotSessionStreams`].
pub type BotSessionRequestFn = Arc<
    dyn Fn(
            String,
            PeerRequest,
            Arc<dyn Fn(String) + Send + Sync>,
            PeerRequestPartition,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<PeerRegistryResponse, PeerTransportError>> + Send>,
        > + Send
        + Sync,
>;

/// Lookup closure returning a host's active Bot-session connection.
pub type PeerBotConnectionLookup = Arc<dyn Fn(&str) -> Option<Arc<dyn PeerBotSessionConnection>> + Send + Sync>;

/// Lookup closure returning why a host's connection is currently unavailable.
pub type PeerBotUnavailableReasonFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Options for [`PeerBotSessionStreams`].
pub struct PeerBotSessionStreamsOptions {
    /// Returns the host's active connection when connected and sharing Bot sessions.
    pub connection: PeerBotConnectionLookup,
    /// Why `connection(host_id)` is unavailable (e.g. blocked or offline backoff), if known.
    pub unavailable_reason: Option<PeerBotUnavailableReasonFn>,
    /// Issues a streaming SSE request on the `"stream"` partition.
    pub request: BotSessionRequestFn,
    /// Broadcasts `PeerBotSessionMessage` payloads on [`PEER_BOT_SESSION_CHANNEL`].
    pub broadcast: PeerBroadcastFn,
    /// Computes backoff duration in ms for failure attempt `failures` (1-indexed).
    pub backoff: Arc<dyn Fn(usize) -> u64 + Send + Sync>,
    /// Jittered delay in ms before reopening a stream recycled by wake liveness.
    pub recycle_delay: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    /// Timer implementation (tokio or fake timers in tests).
    pub timers: Arc<dyn PeerRunTimers>,
    /// Optional shared wake-probe liveness tracker.
    pub liveness: Option<Arc<PeerStreamLiveness>>,
}

struct StreamWaiter {
    /// Tells this wait from a later one, so a late timer wakes only its own.
    id: u64,
    tx: Option<oneshot::Sender<()>>,
    timer: Option<u64>,
}

struct StreamEntry {
    key: String,
    host_id: String,
    bot_id: String,
    holders: HashSet<String>,
    state: PeerBotSessionStreamState,
    stopped: bool,
    last_event_id: Option<String>,
    last_failure: Option<String>,
    controller: Option<CancellationToken>,
    waiter: Option<StreamWaiter>,
    /// How many times the host woke this stream. A wake between looking a host up and waiting on
    /// it has no waiter to reach, so the wait compares this instead of sleeping through it.
    wakes: u64,
    waits: u64,
}

struct SubEntry {
    owner: String,
    key: String,
}

struct InnerState {
    streams: HashMap<String, Arc<Mutex<StreamEntry>>>,
    subscriptions: HashMap<String, SubEntry>,
}

/// Shared, ref-counted peer Bot session SSE streams (`PeerBotSessionStreams`).
#[allow(clippy::type_complexity)]
pub struct PeerBotSessionStreams {
    options: Arc<PeerBotSessionStreamsOptions>,
    state: Arc<Mutex<InnerState>>,
    closed: Arc<AtomicBool>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn invalid_resp() -> PeerTransportError {
    PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)
}

fn refused(err: &PeerTransportError, status: u16) -> bool {
    err.code == PeerTransportErrorCode::RequestFailed && err.status == Some(status)
}

fn is_valid_cursor(cursor: &str) -> bool {
    (1..=128).contains(&cursor.len()) && cursor.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

fn cursor_for_frame(frame_id: Option<&str>, epoch: &str, seq: u64) -> Option<String> {
    if let Some(id) = frame_id
        && is_valid_cursor(id)
    {
        return Some(id.to_owned());
    }
    let fallback = format!("{epoch}:{seq}");
    is_valid_cursor(&fallback).then_some(fallback)
}

fn stream_failure_message(err: &PeerTransportError) -> String {
    err.message.clone()
}

fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl PeerBotSessionStreams {
    /// Create a new Bot session stream supervisor.
    #[must_use]
    pub fn new(options: PeerBotSessionStreamsOptions) -> Self {
        Self {
            options: Arc::new(options),
            state: Arc::new(Mutex::new(InnerState { streams: HashMap::new(), subscriptions: HashMap::new() })),
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Subscribe `owner` to `(host_id, bot_id)`.
    pub fn subscribe(&self, host_id: &str, bot_id: &str, owner: &str) -> Result<PeerBotSessionSubscription, String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("Device connections are closed.".to_owned());
        }
        let host = host_identifier(host_id)?;
        let bot = host_identifier(bot_id)?;
        let key = format!("{host}\0{bot}");
        let (stream_arc, created, sub_id, current_state, last_failure, host_for_reason) = {
            let mut st = lock(&self.state);
            let held = st.subscriptions.values().filter(|e| e.owner == owner).count();
            if held >= MAX_SUBSCRIPTIONS_PER_OWNER {
                return Err("Too many Bot chats are open.".to_owned());
            }
            let (stream_arc, created) = if let Some(existing) = st.streams.get(&key) {
                (Arc::clone(existing), false)
            } else {
                let fresh = Arc::new(Mutex::new(StreamEntry {
                    key: key.clone(),
                    host_id: host.clone(),
                    bot_id: bot,
                    holders: HashSet::new(),
                    state: PeerBotSessionStreamState::Waiting,
                    stopped: false,
                    last_event_id: None,
                    last_failure: None,
                    controller: None,
                    waiter: None,
                    wakes: 0,
                    waits: 0,
                }));
                st.streams.insert(key.clone(), Arc::clone(&fresh));
                (fresh, true)
            };
            let sub_id = format!("bot_{}", uuid::Uuid::new_v4());
            let (current_state, last_failure) = {
                let mut s = lock(&stream_arc);
                s.holders.insert(sub_id.clone());
                (s.state, s.last_failure.clone())
            };
            st.subscriptions.insert(sub_id.clone(), SubEntry { owner: owner.to_owned(), key });
            (stream_arc, created, sub_id, current_state, last_failure, host)
        };

        if created {
            let options = Arc::clone(&self.options);
            let state = Arc::clone(&self.state);
            let closed = Arc::clone(&self.closed);
            tokio::spawn(async move {
                run_stream(options, state, closed, stream_arc).await;
            });
        }
        let failed = last_failure.or_else(|| {
            if current_state == PeerBotSessionStreamState::Waiting
                && (self.options.connection)(&host_for_reason).is_none()
            {
                self.options.unavailable_reason.as_ref().and_then(|f| f(&host_for_reason))
            } else {
                None
            }
        });
        Ok(PeerBotSessionSubscription { subscription_id: sub_id, state: current_state, failed })
    }

    /// Unsubscribe `subscription_id` owned by `owner`.
    pub fn unsubscribe(&self, subscription_id: &str, owner: &str) -> bool {
        if subscription_id.len() > 64 {
            return false;
        }
        let stop_arc = {
            let mut st = lock(&self.state);
            let Some(entry) = st.subscriptions.get(subscription_id) else {
                return false;
            };
            if entry.owner != owner {
                return false;
            }
            let key = entry.key.clone();
            st.subscriptions.remove(subscription_id);
            let Some(stream_arc) = st.streams.get(&key).cloned() else {
                return true;
            };
            let empty = {
                let mut s = lock(&stream_arc);
                s.holders.remove(subscription_id);
                s.holders.is_empty()
            };
            if empty {
                st.streams.remove(&key);
                Some(stream_arc)
            } else {
                None
            }
        };
        if let Some(arc) = stop_arc {
            stop_entry(&self.options.timers, &arc);
        }
        true
    }

    /// Release all subscriptions held by `owner`.
    pub fn release_owner(&self, owner: &str) {
        let ids: Vec<String> = {
            let st = lock(&self.state);
            st.subscriptions.iter().filter(|(_, e)| e.owner == owner).map(|(id, _)| id.clone()).collect()
        };
        for id in ids {
            let _ = self.unsubscribe(&id, owner);
        }
    }

    /// Wake streams waiting on `host_id` to reconnect/retry.
    pub fn wake_host(&self, host_id: &str) {
        let arcs: Vec<Arc<Mutex<StreamEntry>>> = {
            let st = lock(&self.state);
            st.streams.values().cloned().collect()
        };
        for arc in arcs {
            let matches = {
                let mut s = lock(&arc);
                if s.host_id == host_id {
                    s.last_event_id = None;
                    s.last_failure = None;
                    s.wakes += 1;
                    true
                } else {
                    false
                }
            };
            if matches {
                wake_entry(&self.options.timers, &arc, None);
            }
        }
    }

    /// Drop all streams for a removed/disabled `host_id` (marking them `"gone"`).
    pub fn drop_host(&self, host_id: &str) {
        let arcs: Vec<Arc<Mutex<StreamEntry>>> = {
            let st = lock(&self.state);
            st.streams.values().filter(|a| lock(a).host_id == host_id).cloned().collect()
        };
        for arc in arcs {
            set_state(&self.options.broadcast, &arc, PeerBotSessionStreamState::Gone);
            forget_entry(&self.state, &self.options.timers, &arc);
        }
    }

    /// Close all active streams.
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let arcs: Vec<Arc<Mutex<StreamEntry>>> = {
            let st = lock(&self.state);
            st.streams.values().cloned().collect()
        };
        for arc in arcs {
            forget_entry(&self.state, &self.options.timers, &arc);
        }
    }
}

/// Ends the stream's wait: any wait, or only the one `id` names.
fn wake_entry(timers: &Arc<dyn PeerRunTimers>, arc: &Arc<Mutex<StreamEntry>>, id: Option<u64>) {
    let waiter = {
        let mut s = lock(arc);
        let named = s.waiter.as_ref().is_some_and(|waiter| id.is_none_or(|id| waiter.id == id));
        if named { s.waiter.take() } else { None }
    };
    if let Some(waiter) = waiter {
        end_wait(timers, waiter);
    }
}

fn end_wait(timers: &Arc<dyn PeerRunTimers>, waiter: StreamWaiter) {
    if let Some(timer) = waiter.timer {
        timers.clear(timer);
    }
    if let Some(tx) = waiter.tx {
        // The stream's task may already be gone.
        tx.send(()).ok();
    }
}

fn stop_entry(timers: &Arc<dyn PeerRunTimers>, arc: &Arc<Mutex<StreamEntry>>) {
    let (controller, waiter) = {
        let mut s = lock(arc);
        s.stopped = true;
        (s.controller.take(), s.waiter.take())
    };
    if let Some(controller) = controller {
        controller.cancel();
    }
    if let Some(waiter) = waiter {
        end_wait(timers, waiter);
    }
}

fn forget_entry(state: &Arc<Mutex<InnerState>>, timers: &Arc<dyn PeerRunTimers>, arc: &Arc<Mutex<StreamEntry>>) {
    let (key, holders) = {
        let mut s = lock(arc);
        let h: Vec<String> = s.holders.drain().collect();
        (s.key.clone(), h)
    };
    {
        let mut st = lock(state);
        for id in holders {
            st.subscriptions.remove(&id);
        }
        if st.streams.get(&key).is_some_and(|existing| Arc::ptr_eq(existing, arc)) {
            st.streams.remove(&key);
        }
    }
    stop_entry(timers, arc);
}

fn set_state(broadcast: &PeerBroadcastFn, arc: &Arc<Mutex<StreamEntry>>, next: PeerBotSessionStreamState) {
    let payload = {
        let mut s = lock(arc);
        if s.state == next {
            return;
        }
        s.state = next;
        json!({
            "kind": "state",
            "hostId": s.host_id,
            "botId": s.bot_id,
            "state": next.as_str(),
        })
    };
    broadcast(PEER_BOT_SESSION_CHANNEL, payload);
}

fn set_failed(broadcast: &PeerBroadcastFn, arc: &Arc<Mutex<StreamEntry>>, message: String) {
    let payload = {
        let mut s = lock(arc);
        s.last_failure = Some(message.clone());
        json!({
            "kind": "failed",
            "hostId": s.host_id,
            "botId": s.bot_id,
            "message": message,
        })
    };
    broadcast(PEER_BOT_SESSION_CHANNEL, payload);
}

/// `wait(stream, ms)`: until the host wakes, `ms` pass or the stream stops. `seen` is the wake
/// count read before deciding to wait; a wake since then ends the wait at once.
async fn wait_entry(
    timers: &Arc<dyn PeerRunTimers>,
    arc: &Arc<Mutex<StreamEntry>>,
    ms: Option<u64>,
    seen: Option<u64>,
) {
    let (tx, rx) = oneshot::channel();
    let id = {
        let mut s = lock(arc);
        if s.stopped || seen.is_some_and(|seen| seen != s.wakes) {
            return;
        }
        s.waits += 1;
        let id = s.waits;
        s.waiter = Some(StreamWaiter { id, tx: Some(tx), timer: None });
        id
    };
    if let Some(delay) = ms {
        let (timer_arc, timer_timers) = (Arc::clone(arc), Arc::clone(timers));
        let timer = timers.set(Box::new(move || wake_entry(&timer_timers, &timer_arc, Some(id))), delay);
        let kept = {
            let mut s = lock(arc);
            match s.waiter.as_mut().filter(|waiter| waiter.id == id) {
                Some(waiter) => {
                    waiter.timer = Some(timer);
                    true
                }
                None => false,
            }
        };
        if !kept {
            timers.clear(timer);
        }
    }
    rx.await.ok();
}

async fn run_stream(
    options: Arc<PeerBotSessionStreamsOptions>,
    state: Arc<Mutex<InnerState>>,
    closed: Arc<AtomicBool>,
    arc: Arc<Mutex<StreamEntry>>,
) {
    let alive = || !closed.load(Ordering::SeqCst) && !lock(&arc).stopped;
    let (host_id, bot_id) = {
        let s = lock(&arc);
        (s.host_id.clone(), s.bot_id.clone())
    };
    let mut failures: usize = 0;
    let mut reopened: usize = 0;

    while alive() {
        let seen = lock(&arc).wakes;
        let Some(conn) = (options.connection)(&host_id) else {
            lock(&arc).last_event_id = None;
            set_state(&options.broadcast, &arc, PeerBotSessionStreamState::Waiting);
            if let Some(reason) = options.unavailable_reason.as_ref().and_then(|f| f(&host_id))
                && lock(&arc).last_failure.as_deref() != Some(reason.as_str())
            {
                set_failed(&options.broadcast, &arc, reason);
            }
            wait_entry(&options.timers, &arc, None, Some(seen)).await;
            continue;
        };
        // Cancelled with the host's connection, without a task of its own to watch it.
        let controller = conn.token().child_token();
        {
            let mut s = lock(&arc);
            if s.stopped {
                return;
            }
            s.controller = Some(controller.clone());
        }

        let failure_slot: Arc<Mutex<Option<PeerTransportError>>> = Arc::new(Mutex::new(None));
        let saw_closed = Arc::new(AtomicBool::new(false));
        let failures_reset = Arc::new(AtomicBool::new(false));
        let reopened_reset = Arc::new(AtomicBool::new(false));
        let recycled = Arc::new(AtomicBool::new(false));
        let liveness_entry = options.liveness.as_ref().map(|tracker| {
            let r_flag = Arc::clone(&recycled);
            let r_ctrl = controller.clone();
            tracker.register(
                &host_id,
                Arc::new(move || {
                    r_flag.store(true, Ordering::SeqCst);
                    r_ctrl.cancel();
                }),
            )
        });
        let activity_cb = liveness_entry.as_ref().map(|entry| entry.activity_callback());
        let last_event_id = lock(&arc).last_event_id.clone();

        let on_open_arc = Arc::clone(&arc);
        let on_open_closed = Arc::clone(&closed);
        let on_open_conn = Arc::clone(&conn);
        let on_open_bcast = Arc::clone(&options.broadcast);
        let on_open_act = activity_cb.clone();
        let on_open: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(act) = &on_open_act {
                act();
            }
            if !on_open_closed.load(Ordering::SeqCst) && !lock(&on_open_arc).stopped && on_open_conn.current() {
                lock(&on_open_arc).last_failure = None;
                set_state(&on_open_bcast, &on_open_arc, PeerBotSessionStreamState::Streaming);
            }
        });

        let f_failure = Arc::clone(&failure_slot);
        let f_arc = Arc::clone(&arc);
        let f_closed = Arc::clone(&closed);
        let f_conn = Arc::clone(&conn);
        let f_ctrl = controller.clone();
        let f_bcast = Arc::clone(&options.broadcast);
        let f_host = host_id.clone();
        let f_bot = bot_id.clone();
        let f_saw_closed = Arc::clone(&saw_closed);
        let f_fail_reset = Arc::clone(&failures_reset);
        let f_reopen_reset = Arc::clone(&reopened_reset);
        let f_act = activity_cb.clone();
        let on_frame: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |raw_frame: String| {
            if let Some(act) = &f_act {
                act();
            }
            if lock(&f_failure).is_some()
                || f_closed.load(Ordering::SeqCst)
                || lock(&f_arc).stopped
                || !f_conn.current()
            {
                return;
            }
            let parsed = (|| -> Result<(Option<String>, PeerBotSessionFrame), PeerTransportError> {
                let sse = parse_peer_sse_frame(&raw_frame).map_err(|_| invalid_resp())?;
                let json_val = aiden_json::parse(&sse.data).map_err(|_| invalid_resp())?;
                let frame = parse_peer_bot_session_event(&json_val).map_err(|_| invalid_resp())?;
                let frame_bot = match &frame {
                    PeerBotSessionFrame::Event(v) => v.get("botId").and_then(Value::as_str).unwrap_or(""),
                    PeerBotSessionFrame::Resync { bot_id, .. } => bot_id.as_str(),
                };
                if frame_bot != f_bot {
                    return Err(invalid_resp());
                }
                Ok((sse.id, frame))
            })();

            match parsed {
                Ok((frame_id, PeerBotSessionFrame::Resync { epoch, seq, .. })) => {
                    f_fail_reset.store(true, Ordering::SeqCst);
                    f_reopen_reset.store(true, Ordering::SeqCst);
                    lock(&f_arc).last_event_id = cursor_for_frame(frame_id.as_deref(), &epoch, seq);
                    f_bcast(
                        PEER_BOT_SESSION_CHANNEL,
                        json!({
                            "kind": "resync",
                            "hostId": f_host,
                            "botId": f_bot,
                        }),
                    );
                }
                Ok((frame_id, PeerBotSessionFrame::Event(ev))) => {
                    let ty = ev.get("type").and_then(Value::as_str).unwrap_or("");
                    if ty != "snapshot" {
                        f_fail_reset.store(true, Ordering::SeqCst);
                    }
                    if ty == "closed" {
                        f_saw_closed.store(true, Ordering::SeqCst);
                        lock(&f_arc).last_event_id = None;
                    } else {
                        if ty != "snapshot" {
                            f_reopen_reset.store(true, Ordering::SeqCst);
                        }
                        if let (Some(epoch), Some(seq)) = (
                            ev.get("epoch").and_then(Value::as_str),
                            ev.get("seq")
                                .and_then(Value::as_f64)
                                .filter(|n| n.is_finite() && *n >= 0.0 && n.fract() == 0.0)
                                .map(|n| n as u64),
                        ) {
                            lock(&f_arc).last_event_id = cursor_for_frame(frame_id.as_deref(), epoch, seq);
                        }
                    }
                    f_bcast(
                        PEER_BOT_SESSION_CHANNEL,
                        json!({
                            "kind": "event",
                            "hostId": f_host,
                            "botId": f_bot,
                            "event": ev,
                        }),
                    );
                }
                Err(err) => {
                    *lock(&f_failure) = Some(err);
                    f_ctrl.cancel();
                }
            }
        });

        let req = PeerRequest {
            path: format!("/bots/{}/session/events", encode_uri_component(&bot_id)),
            method: Some("GET".to_owned()),
            signal: Some(controller.clone()),
            last_event_id,
            on_open: Some(on_open),
            on_activity: activity_cb,
            ..PeerRequest::default()
        };

        let result = (options.request)(host_id.clone(), req, on_frame, PeerRequestPartition::Stream).await;
        if let Some(entry) = liveness_entry {
            entry.unregister();
        }
        lock(&arc).controller = None;

        if failures_reset.load(Ordering::SeqCst) {
            failures = 0;
        }
        if reopened_reset.load(Ordering::SeqCst) {
            reopened = 0;
        }

        let local_failure = lock(&failure_slot).take();
        let was_recycled = recycled.load(Ordering::SeqCst) && local_failure.is_none();
        let outcome: Result<PeerRegistryResponse, PeerTransportError> = match local_failure {
            Some(err) => Err(err),
            None => result,
        };

        match outcome {
            Ok(PeerRegistryResponse::StreamEnd(end)) => {
                if !alive() {
                    return;
                }
                if end.reason == crate::transport::PeerStreamEndReason::Capped {
                    continue;
                }
                if saw_closed.load(Ordering::SeqCst) && reopened < 2 {
                    reopened += 1;
                    continue;
                }
                set_state(&options.broadcast, &arc, PeerBotSessionStreamState::Waiting);
                if !saw_closed.load(Ordering::SeqCst) {
                    set_failed(
                        &options.broadcast,
                        &arc,
                        "The other device could not complete this request.".to_owned(),
                    );
                }
                failures += 1;
                let delay = (options.backoff)(failures);
                wait_entry(&options.timers, &arc, Some(delay), None).await;
            }
            Ok(_) => {
                if !alive() {
                    return;
                }
                set_state(&options.broadcast, &arc, PeerBotSessionStreamState::Waiting);
                set_failed(&options.broadcast, &arc, "The other device could not complete this request.".to_owned());
                failures += 1;
                let delay = (options.backoff)(failures);
                wait_entry(&options.timers, &arc, Some(delay), None).await;
            }
            Err(cause) => {
                if !alive() {
                    return;
                }
                if !conn.current() {
                    lock(&arc).last_event_id = None;
                    continue;
                }
                if was_recycled {
                    failures = 0;
                    let delay = options.recycle_delay.as_ref().map_or(0, |f| f());
                    wait_entry(&options.timers, &arc, Some(delay), None).await;
                    continue;
                }
                if conn.fail(&cause) {
                    lock(&arc).last_event_id = None;
                    set_state(&options.broadcast, &arc, PeerBotSessionStreamState::Waiting);
                    set_failed(&options.broadcast, &arc, stream_failure_message(&cause));
                    continue;
                }
                if refused(&cause, 409) {
                    lock(&arc).last_event_id = None;
                    set_state(&options.broadcast, &arc, PeerBotSessionStreamState::Waiting);
                    set_failed(&options.broadcast, &arc, stream_failure_message(&cause));
                    failures += 1;
                    let delay = (options.backoff)(failures);
                    wait_entry(&options.timers, &arc, Some(delay), None).await;
                    continue;
                }
                if refused(&cause, 404) || refused(&cause, 403) {
                    set_state(&options.broadcast, &arc, PeerBotSessionStreamState::Gone);
                    forget_entry(&state, &options.timers, &arc);
                    return;
                }
                set_state(&options.broadcast, &arc, PeerBotSessionStreamState::Waiting);
                set_failed(&options.broadcast, &arc, stream_failure_message(&cause));
                failures += 1;
                let delay = (options.backoff)(failures);
                wait_entry(&options.timers, &arc, Some(delay), None).await;
            }
        }
    }
}
