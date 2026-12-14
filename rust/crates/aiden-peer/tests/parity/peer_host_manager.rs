//! port-of: main/services/peer-host-manager.test.ts

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Value, json};
use aiden_peer::{
    LookupAddress, LookupOptions, NetworkInterfaceAddress, PEER_BACKOFF_STEPS_MS, PEER_FEED_MAX_CHATS,
    PEER_HOST_FEED_CHANNEL, PEER_HOST_STATE_CHANNEL, PEER_RUN_EVICT_MS, PEER_RUN_FRAME_CHANNEL, PEER_STABLE_MS,
    PEER_WAKE_COALESCE_MS, PeerBlockedReason, PeerBootstrapClient, PeerBootstrapOptions, PeerBootstrapRequest,
    PeerBootstrapTransport, PeerClient, PeerConnectionFailure, PeerConnectionState, PeerEventFrames, PeerFeedState,
    PeerHostFeedChange, PeerHostFeedMessage, PeerHostManager, PeerHostManagerOptions, PeerHostRegistry,
    PeerHostRegistryOptions, PeerHostRouteView, PeerHostStatus, PeerHostStorage, PeerHostView, PeerIdentityErrorSource,
    PeerLanAddresses, PeerManagerRegistry, PeerOperationError, PeerOperationOutcome, PeerPairingOptions, PeerPlatform,
    PeerRegistryError, PeerRegistryRequestOptions, PeerRegistryResponse, PeerRequest, PeerRouteKind, PeerRouteOrigin,
    PeerRunEvent, PeerRunFrameMessage, PeerRunStreamState, PeerRunTimers, PeerSetupCodeInput, PeerStreamEnd,
    PeerStreamEndReason, PeerSupervisorState, PeerTransportError, PeerTransportErrorCode, PeerTrust, StoredPeerHost,
    peer_backoff_delay, peer_network_fingerprint,
};
use aiden_remote_host::host_feed::{
    HOST_FEED_SNAPSHOT_CHUNK_BYTES, HostFeedDevice, HostFeedOptions, HostFeedService, HostFeedSink, HostFeedSource,
    HostFeedState,
};
use aiden_remote_host::host_runs::{
    AskOutcome, HostRunControls, HostRunOptions, HostRunOrigin, HostRunRegistry, HostRunService, HostRunServiceOptions,
    InputAdmission, RunDevice, RunPull,
};
use aiden_remote_proto::Capability;
use aiden_remote_tls::{TlsIdentityOptions, load_or_create_tls_identity, parse_certificate_pem};
use async_trait::async_trait;
use base64::Engine as _;
use pretty_assertions::assert_eq;
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

use crate::support::{PeerTestHost, PeerTestHostOptions};

const CAPABILITIES: &[&str] = &["chat:read", "chat:write", "host:events", "runs:observe", "runs:control"];
const FEATURES: &[&str] = &["host-events-v1", "run-streams-v1", "run-control-v1"];

fn credential() -> String {
    "c".repeat(43)
}

fn default_spki() -> String {
    format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode([7u8; 32]))
}

async fn settle() {
    for _ in 0..40 {
        tokio::task::yield_now().await;
    }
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
                let mut map = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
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
    fn set(&self, callback: Box<dyn FnOnce() + Send + 'static>, ms: u64) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let due = self.now.load(Ordering::SeqCst) + ms as i64;
        self.entries.lock().unwrap_or_else(PoisonError::into_inner).insert(id, FakeTimerEntry { due, callback });
        id
    }
    fn clear(&self, handle: u64) {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner).remove(&handle);
    }
}

fn summary_val(id: &str, title: &str, updated_at_ms: i64) -> Value {
    let created = time::OffsetDateTime::from_unix_timestamp_nanos(1_000_000_000)
        .unwrap()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let updated = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(updated_at_ms) * 1_000_000)
        .unwrap()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    json!({
        "id": id,
        "workspaceId": "workspace-1",
        "title": title,
        "titlePending": false,
        "createdAt": created,
        "updatedAt": updated,
        "revision": format!("rev_{id}_{updated_at_ms}"),
        "activity": "idle",
    })
}

/// The TS `{ ok: false, error: { code: "identity_changed", message: new PeerTransportError("identity_changed").message } }`.
fn identity_changed_outcome() -> PeerOperationOutcome {
    PeerOperationOutcome::Err {
        ok: false,
        error: PeerOperationError {
            code: "identity_changed".to_owned(),
            message: PeerTransportError::new(PeerTransportErrorCode::IdentityChanged, None, None, None, None, None)
                .message,
            status: None,
            remote_code: None,
            retryable: None,
            details: None,
            reconciled: None,
        },
    }
}

fn map_host_error(err: aiden_remote_host::error::HostError) -> PeerTransportError {
    match err {
        aiden_remote_host::error::HostError::Service(se) => {
            if (se.status == 401 || se.status == 403) && se.code.as_str() != "capability_denied" {
                PeerTransportError::new(
                    PeerTransportErrorCode::AuthenticationRequired,
                    Some(se.status),
                    None,
                    None,
                    None,
                    None,
                )
            } else {
                PeerTransportError::new(
                    PeerTransportErrorCode::RequestFailed,
                    Some(se.status),
                    Some(aiden_peer::PeerRemoteError {
                        code: se.code.as_str().to_owned(),
                        retryable: se.retryable,
                        message: None,
                        details: None,
                    }),
                    None,
                    None,
                    None,
                )
            }
        }
        _ => PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None),
    }
}

#[derive(Clone)]
struct LiveSession {
    id: u64,
    path: String,
    action: Arc<Mutex<Option<oneshot::Sender<SessionControl>>>>,
}

enum SessionControl {
    Cap,
    Drop,
}

impl LiveSession {
    fn cap(&self) {
        if let Some(tx) = self.action.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ignored = tx.send(SessionControl::Cap);
        }
    }
    fn drop_conn(&self) {
        if let Some(tx) = self.action.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ignored = tx.send(SessionControl::Drop);
        }
    }
}

type ServerFn = Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, PeerTransportError>> + Send>>
        + Send
        + Sync,
>;
type JsonFn = Arc<
    dyn Fn(
            PeerRequest,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, PeerTransportError>> + Send>>
        + Send
        + Sync,
>;
type EndGateFn =
    Arc<dyn Fn(&str) -> Option<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>> + Send + Sync>;

struct FakeHost {
    id: String,
    calls: Mutex<Vec<String>>,
    written: Mutex<Vec<(String, String)>>,
    sessions: Mutex<Vec<LiveSession>>,
    next_session_id: AtomicU64,
    runs: Arc<HostRunRegistry>,
    service: Arc<HostRunService>,
    feed: Arc<HostFeedService>,
    state: Arc<Mutex<HostFeedState>>,
    server: Mutex<ServerFn>,
    json: Mutex<JsonFn>,
    end_gate: Mutex<Option<EndGateFn>>,
}

struct WireSink {
    path: String,
    written: Arc<Mutex<Vec<(String, String)>>>,
    tx: tokio::sync::mpsc::UnboundedSender<String>,
    destroyed: AtomicBool,
}

impl HostFeedSink for WireSink {
    fn write_head(&self, _status: u16, _headers: &[(String, String)]) {}
    fn write(&self, frame: &str) -> bool {
        if self.destroyed.load(Ordering::SeqCst) {
            return false;
        }
        self.written.lock().unwrap_or_else(PoisonError::into_inner).push((self.path.clone(), frame.to_owned()));
        let _ignored = self.tx.send(frame.to_owned());
        true
    }
    fn end(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
    }
    fn destroy(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
}

impl FakeHost {
    fn new(id: &str, title: &str) -> Arc<Self> {
        let now_f: Arc<dyn Fn() -> f64 + Send + Sync> = Arc::new(|| 5_000.0);
        let now_i: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 5_000);
        let mut run_opts = HostRunOptions::new(Arc::clone(&now_f));
        run_opts.epoch = Some(format!("runs_{id}"));
        let runs = Arc::new(HostRunRegistry::new(run_opts));
        let service = Arc::new(HostRunService::new(HostRunServiceOptions {
            registry: Arc::clone(&runs),
            controls: HostRunControls {
                cancel: Arc::new(|_| false),
                approve: Arc::new(|_, _, _, _, _| false),
                answer: Arc::new(|_, _, _, _| AskOutcome::Rejected),
                admit_input: Arc::new(|_, _, _, _| {
                    Box::pin(async {
                        Ok(InputAdmission {
                            admitted: false,
                            queue: None,
                            reason: None,
                            committed: false,
                            message_id: None,
                        })
                    })
                }),
            },
            now: Arc::clone(&now_f),
            idempotency_ttl_ms: 600_000.0,
        }));
        let state = Arc::new(Mutex::new(HostFeedState {
            summaries: vec![summary_val("chat-1", title, 2_000)],
            bot_chat_ids: HashSet::new(),
            workspaces: Vec::new(),
            bots: Vec::new(),
            handoff_bots: None,
        }));
        struct StateSource(Arc<Mutex<HostFeedState>>);
        impl HostFeedSource for StateSource {
            fn read(&self) -> aiden_remote_host::util::BoxFut<'_, aiden_remote_host::error::HostResult<HostFeedState>> {
                let s = self.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
                Box::pin(async move { Ok(s) })
            }
        }
        let feed = Arc::new(HostFeedService::new(HostFeedOptions {
            source: Arc::new(StateSource(Arc::clone(&state))),
            now: now_i,
            epoch: Some(format!("epoch_{id}")),
            debounce_ms: Some(3_600_000),
            heartbeat_ms: Some(3_600_000),
            drain_timeout_ms: None,
            max_events: None,
            max_bytes: None,
            snapshot_chunk_bytes: None,
            attention_summary: None,
            live_runs: None,
        }));
        let id_owned = id.to_owned();
        let default_server: ServerFn = Arc::new(move || {
            let id_c = id_owned.clone();
            Box::pin(async move {
                Ok(json!({
                    "protocolVersion": 1,
                    "instanceId": id_c,
                    "capabilities": CAPABILITIES,
                    "features": FEATURES,
                }))
            })
        });
        let default_json: JsonFn = Arc::new(|_| {
            Box::pin(async {
                Err(PeerTransportError::new(
                    PeerTransportErrorCode::RequestFailed,
                    Some(404),
                    Some(aiden_peer::PeerRemoteError {
                        code: "not_found".to_owned(),
                        retryable: false,
                        message: None,
                        details: None,
                    }),
                    None,
                    None,
                    None,
                ))
            })
        });
        Arc::new(Self {
            id: id.to_owned(),
            calls: Mutex::new(Vec::new()),
            written: Mutex::new(Vec::new()),
            sessions: Mutex::new(Vec::new()),
            next_session_id: AtomicU64::new(1),
            runs,
            service,
            feed,
            state,
            server: Mutex::new(default_server),
            json: Mutex::new(default_json),
            end_gate: Mutex::new(None),
        })
    }

    fn set_server(&self, f: ServerFn) {
        *self.server.lock().unwrap_or_else(PoisonError::into_inner) = f;
    }

    fn set_json(&self, f: JsonFn) {
        *self.json.lock().unwrap_or_else(PoisonError::into_inner) = f;
    }

    fn set_end_gate(&self, f: Option<EndGateFn>) {
        *self.end_gate.lock().unwrap_or_else(PoisonError::into_inner) = f;
    }

    fn calls_snapshot(&self) -> Vec<String> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn clear_calls(&self) {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    fn traffic(&self) -> Vec<String> {
        self.calls_snapshot().into_iter().filter(|c| c != "GET /server").collect()
    }

    fn streams(&self, prefix: &str) -> Vec<LiveSession> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|s| s.path.starts_with(prefix))
            .cloned()
            .collect()
    }

    fn session_count(&self) -> usize {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    fn all_sessions(&self) -> Vec<LiveSession> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    async fn change_summaries(&self, summaries: Vec<Value>) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).summaries = summaries;
        self.feed.invalidate();
        let _ignored = self.feed.refresh().await;
    }

    async fn note_run(&self, run_id: &str) {
        if let Some(summary) = self.runs.summary(run_id) {
            self.feed.note_run(&summary, false);
            let _ignored = self.feed.refresh().await;
        }
    }

    fn sse_frames(&self, path: &str) -> Vec<String> {
        let joined: String = self
            .written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, c)| c.as_str())
            .collect();
        joined.split("\n\n").filter(|f| !f.is_empty()).map(|f| format!("{f}\n\n")).collect()
    }

    fn close(&self) {
        self.feed.close();
        self.service.revoke_device("desktop");
        for s in self.all_sessions() {
            s.drop_conn();
        }
    }

    fn client(self: &Arc<Self>) -> Arc<dyn PeerClient> {
        Arc::new(FakeHostClient { host: Arc::clone(self) })
    }
}

struct FakeHostClient {
    host: Arc<FakeHost>,
}

#[async_trait]
impl PeerClient for FakeHostClient {
    async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
        let method = input.method.as_deref().unwrap_or("GET");
        self.host.calls.lock().unwrap_or_else(PoisonError::into_inner).push(format!("{method} {}", input.path));
        if input.path == "/server" {
            let f = self.host.server.lock().unwrap_or_else(PoisonError::into_inner).clone();
            return f().await;
        }
        if input.path == "/device/capabilities" {
            return Ok(json!({ "capabilities": CAPABILITIES }));
        }
        let f = self.host.json.lock().unwrap_or_else(PoisonError::into_inner).clone();
        f(input).await
    }

    async fn events(
        &self,
        input: PeerRequest,
        mut on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
    ) -> Result<PeerStreamEnd, PeerTransportError> {
        let call_label = match &input.last_event_id {
            Some(id) if !id.is_empty() => format!("EVENTS {} @{id}", input.path),
            _ => format!("EVENTS {}", input.path),
        };
        self.host.calls.lock().unwrap_or_else(PoisonError::into_inner).push(call_label);
        if input.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None));
        }
        let cancel = input.signal.clone().unwrap_or_default();
        let (ctrl_tx, mut ctrl_rx) = oneshot::channel::<SessionControl>();
        let sid = self.host.next_session_id.fetch_add(1, Ordering::SeqCst);
        let session = LiveSession { id: sid, path: input.path.clone(), action: Arc::new(Mutex::new(Some(ctrl_tx))) };
        self.host.sessions.lock().unwrap_or_else(PoisonError::into_inner).push(session);
        let remove_session = |host: &FakeHost, id: u64| {
            host.sessions.lock().unwrap_or_else(PoisonError::into_inner).retain(|s| s.id != id);
        };

        let mut reader = PeerEventFrames::new();

        if input.path == "/host/events" {
            let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let written_ref = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
            let sink = Arc::new(WireSink {
                path: input.path.clone(),
                written: Arc::clone(&written_ref),
                tx: chunk_tx,
                destroyed: AtomicBool::new(false),
            });
            let device =
                HostFeedDevice { id: "desktop".to_owned(), bot_visible: false, observer: true, bot_handoffs: false };
            let feed = Arc::clone(&self.host.feed);
            let last_id = input.last_event_id.clone();
            let sink_c = Arc::clone(&sink);
            let open_res = feed.open(&device, last_id.as_deref(), sink_c, Box::new(|| Ok(()))).await;
            if let Err(err) = open_res {
                remove_session(&self.host, sid);
                return Err(map_host_error(err));
            }
            if let Some(cb) = &input.on_open {
                cb();
            }
            let res = loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        sink.destroy();
                        break Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None));
                    }
                    ctrl = &mut ctrl_rx => {
                        sink.destroy();
                        match ctrl {
                            Ok(SessionControl::Cap) => break Ok(PeerStreamEnd { reason: PeerStreamEndReason::Capped }),
                            _ => break Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)),
                        }
                    }
                    maybe = chunk_rx.recv() => {
                        match maybe {
                            Some(chunk) => {
                                self.host.written.lock().unwrap_or_else(PoisonError::into_inner).push((input.path.clone(), chunk.clone()));
                                let _ignored = reader.push(chunk.as_bytes(), &mut |f| on_frame(f), &mut || {});
                            }
                            None => break Ok(PeerStreamEnd { reason: PeerStreamEndReason::Eof }),
                        }
                    }
                }
            };
            remove_session(&self.host, sid);
            return res;
        }

        let run_device = RunDevice {
            id: "desktop".to_owned(),
            capabilities: vec![
                Capability::ChatRead,
                Capability::ChatWrite,
                Capability::HostEvents,
                Capability::RunsObserve,
                Capability::RunsControl,
            ],
            device_type: Some("mac".to_owned()),
        };

        let cursor_res = if let Some(rest) = input.path.strip_prefix("/runs/") {
            if let Some(run_id) = rest.strip_suffix("/events") {
                let after = input.last_event_id.as_deref().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                self.host.service.open_run_events(&run_device, run_id, after, None, true)
            } else {
                Err(aiden_remote_host::error::HostError::service(
                    aiden_remote_proto::ErrorCode::RunGone,
                    "Not found.",
                    404,
                ))
            }
        } else if let Some(rest) = input.path.strip_prefix("/chats/") {
            if let Some(chat_id) = rest.strip_suffix("/runs/current/events") {
                if input.last_event_id.as_deref().is_some_and(|s| !s.is_empty() && s != "0") {
                    Err(aiden_remote_host::error::HostError::service(
                        aiden_remote_proto::ErrorCode::InvalidRequest,
                        "Resume a run through its run ID.",
                        400,
                    ))
                } else {
                    match self.host.service.current_run_id(chat_id) {
                        Ok(run_id) => self.host.service.open_run_events(&run_device, &run_id, 0.0, None, true),
                        Err(e) => Err(e),
                    }
                }
            } else {
                Err(aiden_remote_host::error::HostError::service(
                    aiden_remote_proto::ErrorCode::RunGone,
                    "Not found.",
                    404,
                ))
            }
        } else {
            Err(aiden_remote_host::error::HostError::service(aiden_remote_proto::ErrorCode::RunGone, "Not found.", 404))
        };

        let mut cursor = match cursor_res {
            Ok(c) => c,
            Err(e) => {
                remove_session(&self.host, sid);
                return Err(map_host_error(e));
            }
        };

        if let Some(cb) = &input.on_open {
            cb();
        }

        let res = loop {
            match cursor.pull() {
                RunPull::Frames(frames) => {
                    for chunk in frames {
                        self.host
                            .written
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((input.path.clone(), chunk.clone()));
                        let _ignored = reader.push(chunk.as_bytes(), &mut |f| on_frame(f), &mut || {});
                    }
                }
                RunPull::End => {
                    let gate_opt = self
                        .host
                        .end_gate
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .as_ref()
                        .and_then(|f| f(&input.path));
                    if let Some(gate) = gate_opt {
                        tokio::select! {
                            _ = gate => break Ok(PeerStreamEnd { reason: PeerStreamEndReason::Eof }),
                            _ = cancel.cancelled() => break Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)),
                        }
                    } else {
                        break Ok(PeerStreamEnd { reason: PeerStreamEndReason::Eof });
                    }
                }
                RunPull::Abort => {
                    break Err(PeerTransportError::new(
                        PeerTransportErrorCode::Unavailable,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ));
                }
                RunPull::Wait => {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            cursor.close();
                            break Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None));
                        }
                        ctrl = &mut ctrl_rx => {
                            cursor.close();
                            match ctrl {
                                Ok(SessionControl::Cap) => break Ok(PeerStreamEnd { reason: PeerStreamEndReason::Capped }),
                                _ => break Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)),
                            }
                        }
                        ok = cursor.changed() => {
                            if !ok {
                                break Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None));
                            }
                        }
                    }
                }
            }
        };
        remove_session(&self.host, sid);
        res
    }
}

fn stored_record(id: &str, enabled: bool) -> StoredPeerHost {
    StoredPeerHost {
        id: id.to_owned(),
        name: id.to_owned(),
        endpoint: format!("https://{id}.server.example/api/aiden/v1"),
        server_spki_sha256: default_spki(),
        ca_certificate_der_base64: None,
        device_id: format!("device_{id}"),
        credential: credential(),
        enabled,
        capabilities: CAPABILITIES.iter().map(|s| (*s).to_owned()).collect(),
        features: FEATURES.iter().map(|s| (*s).to_owned()).collect(),
        routes: None,
        suppressed_routes: None,
    }
}

struct MemHostStorage(Mutex<Vec<StoredPeerHost>>);
#[async_trait]
impl PeerHostStorage for MemHostStorage {
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
        Ok(self.0.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }
    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        _: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = hosts;
        Ok(())
    }
}

struct NeverBootstrap;
#[async_trait]
impl PeerBootstrapClient for NeverBootstrap {
    fn observed_spki(&self) -> Option<String> {
        None
    }
    async fn json(&self, _: PeerBootstrapRequest) -> Result<Value, PeerTransportError> {
        Err(PeerTransportError::new(PeerTransportErrorCode::IdentityChanged, None, None, None, None, None))
    }
}

struct Harness {
    timers: Arc<FakeTimers>,
    registry: Arc<PeerHostRegistry>,
    manager: PeerHostManager,
    sent: Arc<Mutex<Vec<(String, Value)>>>,
    hosts: Vec<Arc<FakeHost>>,
}

impl Harness {
    fn new(
        hosts: Vec<Arc<FakeHost>>,
        records: Option<Vec<StoredPeerHost>>,
        custom_client: Option<Arc<dyn Fn(Arc<FakeHost>, &PeerTrust) -> Arc<dyn PeerClient> + Send + Sync>>,
    ) -> Self {
        let timers = FakeTimers::new(1_000_000);
        let recs = records.unwrap_or_else(|| hosts.iter().map(|h| stored_record(&h.id, true)).collect());
        let mut by_endpoint: HashMap<String, Arc<FakeHost>> = HashMap::new();
        for (h, r) in hosts.iter().zip(recs.iter()) {
            by_endpoint.insert(r.endpoint.clone(), Arc::clone(h));
        }
        let default_host = hosts.first().cloned();
        let storage = Arc::new(MemHostStorage(Mutex::new(recs)));
        let client_factory = Arc::new(move |trust: &PeerTrust| {
            let host = by_endpoint
                .get(&trust.endpoint)
                .cloned()
                .or_else(|| default_host.clone())
                .expect("unknown host endpoint");
            if let Some(custom) = &custom_client { custom(host, trust) } else { host.client() }
        });
        let registry = Arc::new(PeerHostRegistry::new(PeerHostRegistryOptions {
            storage,
            local_instance_id: Arc::new(|| Box::pin(async { Ok("self".to_owned()) })),
            client_version: "1".to_owned(),
            device_name: "Desktop".to_owned(),
            platform: PeerPlatform::Mac,
            now: None,
            client: Some(client_factory),
            bootstrap: Some(Arc::new(|_| Ok(Arc::new(NeverBootstrap)))),
            lan_addresses: None,
            changed: None,
            repinned: None,
            on_analytics: None,
        }));
        let sent: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let sent_c = Arc::clone(&sent);
        let timers_c = Arc::clone(&timers);
        let manager = PeerHostManager::new(PeerHostManagerOptions {
            registry: Arc::clone(&registry) as Arc<dyn PeerManagerRegistry>,
            broadcast: Arc::new(move |ch, payload| {
                sent_c.lock().unwrap_or_else(PoisonError::into_inner).push((ch.to_owned(), payload));
            }),
            now: Some(Arc::new(move || timers_c.now_ms())),
            random: Some(Arc::new(|| 0.5)),
            timers: Some(Arc::clone(&timers) as Arc<dyn PeerRunTimers>),
        });
        Self { timers, registry, manager, sent, hosts }
    }

    async fn advance(&self, ms: i64) {
        self.timers.advance(ms);
        settle().await;
    }

    fn status(&self, host_id: &str) -> PeerHostStatus {
        self.manager.statuses().into_iter().find(|s| s.host_id == host_id).expect("host status")
    }

    fn statuses(&self, host_id: &str) -> Vec<PeerHostStatus> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(ch, _)| ch == PEER_HOST_STATE_CHANNEL)
            .map(|(_, v)| {
                serde_json::from_value::<PeerHostStatus>(serde_json::to_value(v).unwrap())
                    .expect("broadcast payload parses")
            })
            .filter(|s| s.host_id == host_id)
            .collect()
    }

    fn feed(&self, host_id: &str) -> Vec<PeerHostFeedMessage> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(ch, _)| ch == PEER_HOST_FEED_CHANNEL)
            .map(|(_, v)| {
                serde_json::from_value::<PeerHostFeedMessage>(serde_json::to_value(v).unwrap())
                    .expect("broadcast payload parses")
            })
            .filter(|m| m.host_id == host_id)
            .collect()
    }

    fn frames(&self, host_id: &str) -> Vec<PeerRunFrameMessage> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(ch, _)| ch == PEER_RUN_FRAME_CHANNEL)
            .map(|(_, v)| {
                serde_json::from_value::<PeerRunFrameMessage>(serde_json::to_value(v).unwrap())
                    .expect("broadcast payload parses")
            })
            .filter(|m| match m {
                PeerRunFrameMessage::Event { host_id: hid, .. } | PeerRunFrameMessage::State { host_id: hid, .. } => {
                    hid == host_id
                }
            })
            .collect()
    }

    fn events(&self, host_id: &str) -> Vec<PeerRunEvent> {
        self.frames(host_id)
            .into_iter()
            .filter_map(|m| match m {
                PeerRunFrameMessage::Event { event, .. } => Some(event),
                _ => None,
            })
            .collect()
    }

    fn last_stream_state(&self, host_id: &str) -> Option<PeerRunStreamState> {
        self.frames(host_id)
            .into_iter()
            .filter_map(|m| match m {
                PeerRunFrameMessage::State { state, .. } => Some(state),
                _ => None,
            })
            .next_back()
    }

    fn close(self) {
        self.manager.close();
        for h in &self.hosts {
            h.close();
        }
    }
}

/// ts: two hosts with colliding chat and run IDs keep separate feeds and live runs
#[tokio::test]
async fn two_hosts_with_colliding_chat_and_run_ids_keep_separate_feeds_and_live_runs() {
    let a = FakeHost::new("host_a", "Plans on A");
    let b = FakeHost::new("host_b", "Plans on B");
    a.runs.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    b.runs.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let h = Harness::new(vec![Arc::clone(&a), Arc::clone(&b)], None, None);
    h.manager.when_ready().await;
    settle().await;
    assert!(
        matches!(h.status("host_a").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_a").state
    );
    assert_eq!(h.status("host_a").feed, PeerFeedState::Live);
    assert_eq!(h.status("host_b").feed, PeerFeedState::Live);
    assert_eq!(
        h.manager.feed_snapshot("host_a").unwrap().unwrap().summaries[0].get("title").and_then(Value::as_str),
        Some("Plans on A")
    );
    assert_eq!(
        h.manager.feed_snapshot("host_b").unwrap().unwrap().summaries[0].get("title").and_then(Value::as_str),
        Some("Plans on B")
    );

    let on_a = h.manager.run_subscribe("host_a", &json!({ "chatId": "chat-1" }), Some(0), "window-1").await.unwrap();
    let on_b = h.manager.run_subscribe("host_b", &json!({ "chatId": "chat-1" }), Some(0), "window-1").await.unwrap();
    assert_ne!(on_a.subscription_id, on_b.subscription_id);
    a.runs.publish("run-1", "chat:delta", &json!({ "delta": "written on A" }));
    b.runs.publish("run-1", "chat:delta", &json!({ "delta": "written on B" }));
    settle().await;
    let text_a = serde_json::to_string(&h.events("host_a")).unwrap();
    let text_b = serde_json::to_string(&h.events("host_b")).unwrap();
    assert!(text_a.contains("written on A") && !text_a.contains("written on B"));
    assert!(text_b.contains("written on B") && !text_b.contains("written on A"));
    assert_eq!(a.streams("/chats/").len(), 1);
    let all = serde_json::to_string(&*h.sent.lock().unwrap()).unwrap();
    assert!(!all.contains(&credential()));
    assert!(!all.contains("server.example"));
    h.close();
}

/// ts: a pin or identity mismatch blocks without retrying and only re-enabling clears it
#[tokio::test]
async fn a_pin_or_identity_mismatch_blocks_without_retrying_and_only_re_enabling_clears_it() {
    let host = FakeHost::new("host_a", "Plans");
    let revoked = FakeHost::new("host_b", "Other");
    host.set_server(Arc::new(|| {
        Box::pin(async {
            Err(PeerTransportError::new(PeerTransportErrorCode::IdentityChanged, None, None, None, None, None))
        })
    }));
    revoked.set_server(Arc::new(|| {
        Box::pin(async {
            Err(PeerTransportError::new(
                PeerTransportErrorCode::AuthenticationRequired,
                Some(403),
                Some(aiden_peer::PeerRemoteError {
                    code: "credential_revoked".to_owned(),
                    retryable: false,
                    message: None,
                    details: None,
                }),
                None,
                None,
                None,
            ))
        })
    }));
    let h = Harness::new(vec![Arc::clone(&host), Arc::clone(&revoked)], None, None);
    h.manager.when_ready().await;
    settle().await;
    assert_eq!(h.status("host_a").state, PeerSupervisorState::Blocked { reason: PeerBlockedReason::IdentityChanged });
    assert_eq!(h.status("host_b").state, PeerSupervisorState::Blocked { reason: PeerBlockedReason::Auth });

    h.manager.wake();
    h.advance(10 * 60_000).await;
    assert_eq!(host.calls_snapshot(), vec!["GET /server"]);
    assert_eq!(revoked.calls_snapshot(), vec!["GET /server"]);
    let outcome = h.manager.call("host_a", &json!({ "operation": "summaries" }), None, None).await;
    assert_eq!(outcome, identity_changed_outcome());
    assert_eq!(host.calls_snapshot(), vec!["GET /server"]);

    host.set_server(Arc::new(|| Box::pin(async { Ok(json!({ "protocolVersion": 1, "instanceId": "host_a", "capabilities": CAPABILITIES, "features": FEATURES })) })));
    h.manager.set_enabled("host_a", false).await.unwrap();
    h.manager.set_enabled("host_a", true).await.unwrap();
    settle().await;
    assert!(
        matches!(h.status("host_a").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_a").state
    );
    assert_eq!(h.status("host_b").state, PeerSupervisorState::Blocked { reason: PeerBlockedReason::Auth });

    revoked.set_server(Arc::new(|| Box::pin(async { Ok(json!({ "protocolVersion": 1, "instanceId": "host_b", "capabilities": CAPABILITIES, "features": FEATURES })) })));
    h.manager.reconnect("host_b", false).await.unwrap();
    settle().await;
    assert_eq!(h.status("host_b").state, PeerSupervisorState::Blocked { reason: PeerBlockedReason::Auth });
    assert_eq!(revoked.calls_snapshot(), vec!["GET /server"]);

    h.manager.reconnect("host_b", true).await.unwrap();
    settle().await;
    assert!(
        matches!(h.status("host_b").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_b").state
    );
    assert_eq!(&revoked.calls_snapshot()[..2], &["GET /server", "GET /server"]);
    h.close();
}

/// ts: transport failure categories survive supervision and clear after successful synchronization
#[tokio::test]
async fn transport_failure_categories_survive_supervision_and_clear_after_successful_synchronization() {
    let host = FakeHost::new("host_a", "Plans");
    host.set_server(Arc::new(|| {
        Box::pin(async {
            Err(PeerTransportError::new(
                PeerTransportErrorCode::Unavailable,
                None,
                None,
                Some(PeerConnectionFailure::Dns),
                None,
                None,
            ))
        })
    }));
    let h = Harness::new(vec![Arc::clone(&host)], None, None);
    h.manager.when_ready().await;
    settle().await;
    assert!(matches!(h.status("host_a").state, PeerSupervisorState::Backoff { .. }));
    assert_eq!(h.status("host_a").failure, Some(PeerConnectionFailure::Dns));
    host.set_server(Arc::new(|| Box::pin(async { Ok(json!({ "protocolVersion": 1, "instanceId": "host_a", "capabilities": CAPABILITIES, "features": FEATURES })) })));
    h.advance(3_000).await;
    assert!(
        matches!(h.status("host_a").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_a").state
    );
    assert_eq!(h.status("host_a").failure, None);
    h.close();
}

/// ts: reconnects back off 3, 4, 8, 16 and 30 seconds and reset after 30 seconds connected
#[tokio::test]
async fn reconnects_back_off_3_4_8_16_and_30_seconds_and_reset_after_30_seconds_connected() {
    let host = FakeHost::new("host_a", "Plans");
    host.set_server(Arc::new(|| {
        Box::pin(async {
            Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))
        })
    }));
    let h = Harness::new(vec![Arc::clone(&host)], None, None);
    h.manager.when_ready().await;
    settle().await;
    let mut delays = Vec::new();
    for _ in 0..6 {
        let PeerSupervisorState::Backoff { retry_at, .. } = h.status("host_a").state else {
            panic!("expected backoff");
        };
        let delay = retry_at - h.timers.now_ms();
        delays.push(delay as u64);
        h.advance(delay - 1).await;
        assert!(matches!(h.status("host_a").state, PeerSupervisorState::Backoff { .. }));
        h.advance(1).await;
    }
    let mut expected: Vec<u64> = PEER_BACKOFF_STEPS_MS.to_vec();
    expected.push(30_000);
    assert_eq!(delays, expected);
    assert_eq!(host.calls_snapshot().len(), 7);

    host.set_server(Arc::new(|| Box::pin(async { Ok(json!({ "protocolVersion": 1, "instanceId": "host_a", "capabilities": CAPABILITIES, "features": FEATURES })) })));
    h.advance(30_000).await;
    assert!(
        matches!(h.status("host_a").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_a").state
    );

    host.streams("/host/events")[0].drop_conn();
    settle().await;
    let PeerSupervisorState::Backoff { retry_at, .. } = h.status("host_a").state else { panic!("expected backoff") };
    assert_eq!(retry_at - h.timers.now_ms(), 30_000);
    h.advance(30_000).await;
    assert!(
        matches!(h.status("host_a").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_a").state
    );

    h.advance(PEER_STABLE_MS as i64).await;
    host.streams("/host/events")[0].drop_conn();
    settle().await;
    let PeerSupervisorState::Backoff { retry_at, .. } = h.status("host_a").state else { panic!("expected backoff") };
    assert_eq!(retry_at - h.timers.now_ms(), PEER_BACKOFF_STEPS_MS[0] as i64);
    h.close();

    assert_eq!(peer_backoff_delay(1, || 0.0), 2_400);
    assert_eq!(peer_backoff_delay(1, || 1.0), 3_600);
    assert_eq!(peer_backoff_delay(9, || 0.5), 30_000);
}

/// ts: Reconnect restarts a backing-off or outdated host at once and leaves a host blocked on trust alone
#[tokio::test]
async fn reconnect_restarts_a_backing_off_or_outdated_host_at_once_and_leaves_a_host_blocked_on_trust_alone() {
    let offline = FakeHost::new("host_a", "Plans");
    let blocked = FakeHost::new("host_b", "Other");
    let outdated = FakeHost::new("host_c", "Older");
    offline.set_server(Arc::new(|| {
        Box::pin(async {
            Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))
        })
    }));
    blocked.set_server(Arc::new(|| {
        Box::pin(async {
            Err(PeerTransportError::new(PeerTransportErrorCode::IdentityChanged, None, None, None, None, None))
        })
    }));
    outdated.set_server(Arc::new(|| {
        Box::pin(async {
            Err(PeerTransportError::new(PeerTransportErrorCode::UnsupportedProtocol, None, None, None, None, None))
        })
    }));
    let h = Harness::new(vec![Arc::clone(&offline), Arc::clone(&blocked), Arc::clone(&outdated)], None, None);
    h.manager.when_ready().await;
    settle().await;
    let PeerSupervisorState::Backoff { retry_at, .. } = h.status("host_a").state else { panic!() };
    h.advance(retry_at - h.timers.now_ms()).await;
    assert!(matches!(h.status("host_a").state, PeerSupervisorState::Backoff { .. }));
    assert_eq!(offline.calls_snapshot().len(), 2);

    offline.set_server(Arc::new(|| Box::pin(async { Ok(json!({ "protocolVersion": 1, "instanceId": "host_a", "capabilities": CAPABILITIES, "features": FEATURES })) })));
    h.manager.reconnect("host_a", false).await.unwrap();
    settle().await;
    assert_eq!(offline.calls_snapshot().iter().filter(|c| *c == "GET /server").count(), 3);
    assert!(
        matches!(h.status("host_a").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_a").state
    );

    h.manager.reconnect("host_b", false).await.unwrap();
    h.manager.reconnect("host_unknown", false).await.unwrap();
    h.advance(10 * 60_000).await;
    assert_eq!(blocked.calls_snapshot(), vec!["GET /server"]);
    assert_eq!(h.status("host_b").state, PeerSupervisorState::Blocked { reason: PeerBlockedReason::IdentityChanged });

    assert_eq!(h.status("host_c").state, PeerSupervisorState::Blocked { reason: PeerBlockedReason::Protocol });
    assert_eq!(outdated.calls_snapshot(), vec!["GET /server"]);
    outdated.set_server(Arc::new(|| Box::pin(async { Ok(json!({ "protocolVersion": 1, "instanceId": "host_c", "capabilities": CAPABILITIES, "features": FEATURES })) })));
    h.manager.reconnect("host_c", false).await.unwrap();
    settle().await;
    assert!(
        matches!(h.status("host_c").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_c").state
    );

    let generation = h.status("host_a").generation;
    h.manager.reconnect("host_a", false).await.unwrap();
    settle().await;
    assert_eq!(h.status("host_a").generation, generation);

    offline.set_server(Arc::new(|| {
        Box::pin(async {
            Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))
        })
    }));
    offline.streams("/host/events")[0].drop_conn();
    settle().await;
    h.advance(PEER_STABLE_MS as i64).await;
    assert!(matches!(h.status("host_a").state, PeerSupervisorState::Backoff { .. }));
    h.manager.reconnect("host_a", false).await.unwrap();
    settle().await;
    let PeerSupervisorState::Backoff { retry_at, .. } = h.status("host_a").state else { panic!() };
    assert_eq!(retry_at - h.timers.now_ms(), PEER_BACKOFF_STEPS_MS[0] as i64);
    h.close();
}

/// ts: a superseded connection attempt cannot move the host, and generations only increase
#[tokio::test]
async fn a_superseded_connection_attempt_cannot_move_the_host_and_generations_only_increase() {
    let host = FakeHost::new("host_a", "Plans");
    let late = Arc::new(Notify::new());
    let first = Arc::new(AtomicBool::new(true));
    let late_c = Arc::clone(&late);
    let first_c = Arc::clone(&first);
    host.set_server(Arc::new(move || {
        let late = Arc::clone(&late_c);
        let is_first = first_c.swap(false, Ordering::SeqCst);
        Box::pin(async move {
            if is_first {
                late.notified().await;
            }
            Ok(json!({ "protocolVersion": 1, "instanceId": "host_a", "capabilities": CAPABILITIES, "features": FEATURES }))
        })
    }));
    let h = Harness::new(vec![Arc::clone(&host)], None, None);
    h.manager.when_ready().await;
    settle().await;
    assert!(matches!(h.status("host_a").state, PeerSupervisorState::Connecting { .. }));
    h.manager.wake();
    h.advance(PEER_WAKE_COALESCE_MS as i64).await;
    assert!(
        matches!(h.status("host_a").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_a").state
    );
    late.notify_waiters();
    settle().await;
    assert!(
        matches!(h.status("host_a").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_a").state
    );
    let seen = h.statuses("host_a");
    assert!(!seen.iter().any(|s| matches!(s.state, PeerSupervisorState::Backoff { .. })));
    for w in seen.windows(2) {
        assert!(w[1].generation >= w[0].generation);
    }
    assert_eq!(host.streams("/host/events").len(), 1);
    h.close();
}

/// ts: feed and run streams cross the five-minute cap without gaps or duplicates
#[tokio::test]
async fn feed_and_run_streams_cross_the_five_minute_cap_without_gaps_or_duplicates() {
    let host = FakeHost::new("host_a", "Plans");
    host.runs.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let h = Harness::new(vec![Arc::clone(&host)], None, None);
    h.manager.when_ready().await;
    settle().await;
    h.manager.run_subscribe("host_a", &json!({ "runId": "run-1" }), Some(0), "window-1").await.unwrap();
    settle().await;
    host.runs.publish("run-1", "chat:delta", &json!({ "delta": "one" }));
    settle().await;
    let before = h.events("host_a").last().unwrap().sequence;

    for s in host.all_sessions() {
        s.cap();
    }
    settle().await;
    assert_eq!(h.status("host_a").feed, PeerFeedState::Live);
    assert!(
        matches!(h.status("host_a").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_a").state
    );
    host.runs.publish("run-1", "chat:delta", &json!({ "delta": "two" }));
    host.runs.publish("run-1", "chat:done", &json!({ "chat": { "messages": [] } }));
    host.change_summaries(vec![summary_val("chat-1", "Renamed", 9_000)]).await;
    settle().await;

    assert!(host.calls_snapshot().contains(&format!("EVENTS /runs/run-1/events @{before}")));
    let events = h.events("host_a");
    let seqs: Vec<u64> = events.iter().map(|e| e.sequence).collect();
    let n = seqs.len() as u64;
    let mut expected: Vec<u64> = (1..n).collect();
    expected.push(n - 1);
    assert_eq!(seqs, expected);
    assert_eq!(events.last().unwrap().event_type, "run.ended");
    assert_eq!(h.last_stream_state("host_a"), Some(PeerRunStreamState::Ended));
    let resets = h.feed("host_a").iter().filter(|m| matches!(m.change, PeerHostFeedChange::Reset { .. })).count();
    assert_eq!(resets, 1);
    assert!(host.calls_snapshot().iter().any(|c| c.starts_with("EVENTS /host/events @epoch_host_a:")));
    assert_eq!(
        h.manager.feed_snapshot("host_a").unwrap().unwrap().summaries[0].get("title").and_then(Value::as_str),
        Some("Renamed")
    );
    h.close();
}

/// ts: a chat's stream parks after its run, ignores the replay on reconnect and follows the next run
#[tokio::test]
async fn a_chats_stream_parks_after_its_run_ignores_the_replay_on_reconnect_and_follows_the_next_run() {
    let host = FakeHost::new("host_a", "Plans");
    host.runs.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let h = Harness::new(vec![Arc::clone(&host)], None, None);
    h.manager.when_ready().await;
    settle().await;
    h.manager.run_subscribe("host_a", &json!({ "chatId": "chat-1" }), Some(0), "window-1").await.unwrap();
    settle().await;
    host.runs.publish("run-1", "chat:delta", &json!({ "delta": "first answer" }));
    host.runs.publish("run-1", "chat:done", &json!({ "chat": { "messages": [] } }));
    settle().await;
    let ended = h.events("host_a").len();
    assert_eq!(h.events("host_a").last().map(|e| e.event_type.as_str()), Some("run.ended"));
    assert_eq!(h.last_stream_state("host_a"), Some(PeerRunStreamState::Idle));

    host.streams("/host/events")[0].drop_conn();
    settle().await;
    h.manager.wake();
    h.advance(PEER_WAKE_COALESCE_MS as i64).await;
    assert_eq!(host.calls_snapshot().iter().filter(|c| *c == "EVENTS /chats/chat-1/runs/current/events").count(), 2);
    assert_eq!(h.events("host_a").len(), ended);

    host.runs.begin("run-2", "chat-1", HostRunOrigin::Renderer);
    host.runs.publish("run-2", "chat:delta", &json!({ "delta": "second answer" }));
    host.note_run("run-2").await;
    settle().await;
    let next = &h.events("host_a")[ended..];
    assert!(!next.is_empty());
    let ids: HashSet<_> = next.iter().map(|e| e.stream_id.as_str()).collect();
    assert_eq!(ids, HashSet::from(["run-2"]));
    assert!(serde_json::to_string(next).unwrap().contains("second answer"));

    host.runs.publish("run-2", "chat:done", &json!({ "chat": { "messages": [] } }));
    settle().await;
    host.note_run("run-2").await;
    settle().await;
    assert_eq!(h.last_stream_state("host_a"), Some(PeerRunStreamState::Idle));
    let probed = host.calls_snapshot().iter().filter(|c| *c == "EVENTS /chats/chat-1/runs/current/events").count();
    let shown = h.events("host_a").len();

    host.runs.begin("run-3", "chat-1", HostRunOrigin::Renderer);
    host.runs.publish("run-3", "chat:delta", &json!({ "delta": "third answer" }));
    host.runs.publish("run-3", "chat:done", &json!({ "chat": { "messages": [] } }));
    host.note_run("run-3").await;
    settle().await;
    assert_eq!(
        host.calls_snapshot().iter().filter(|c| *c == "EVENTS /chats/chat-1/runs/current/events").count(),
        probed + 1
    );
    let third = &h.events("host_a")[shown..];
    let ids3: HashSet<_> = third.iter().map(|e| e.stream_id.as_str()).collect();
    assert_eq!(ids3, HashSet::from(["run-3"]));
    assert!(serde_json::to_string(third).unwrap().contains("third answer"));
    assert_eq!(third.last().map(|e| e.event_type.as_str()), Some("run.ended"));
    assert_eq!(h.last_stream_state("host_a"), Some(PeerRunStreamState::Idle));
    assert_eq!(host.calls_snapshot().iter().filter(|c| *c == "GET /server").count(), 2);
    h.close();
}

/// ts: windows share one live stream that closes five minutes after its last viewer leaves
#[tokio::test]
async fn windows_share_one_live_stream_that_closes_five_minutes_after_its_last_viewer_leaves() {
    let host = FakeHost::new("host_a", "Plans");
    host.runs.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let h = Harness::new(vec![Arc::clone(&host)], None, None);
    h.manager.when_ready().await;
    settle().await;
    let first = h.manager.run_subscribe("host_a", &json!({ "runId": "run-1" }), Some(0), "window-1").await.unwrap();
    let second = h.manager.run_subscribe("host_a", &json!({ "runId": "run-1" }), Some(0), "window-2").await.unwrap();
    settle().await;
    assert_eq!(first.key, second.key);
    assert_eq!(host.streams("/runs/").len(), 1);
    assert_eq!(h.manager.run_unsubscribe(&first.subscription_id, "window-2"), false);
    assert_eq!(h.manager.run_unsubscribe(&first.subscription_id, "window-1"), true);
    h.manager.release_owner("window-2");

    h.advance(PEER_RUN_EVICT_MS as i64 - 1).await;
    assert_eq!(host.streams("/runs/").len(), 1);
    h.advance(1).await;
    assert_eq!(host.streams("/runs/").len(), 0);

    let again = h.manager.run_subscribe("host_a", &json!({ "runId": "run-1" }), Some(0), "window-1").await.unwrap();
    settle().await;
    assert_eq!(host.streams("/runs/").len(), 1);
    assert_eq!(host.calls_snapshot().iter().filter(|c| c.starts_with("EVENTS /runs/run-1/events")).count(), 2);
    assert_eq!(again.events.len(), 0);
    h.close();
}

/// ts: a disabled host makes no requests at all
#[tokio::test]
async fn a_disabled_host_makes_no_requests_at_all() {
    let active = FakeHost::new("host_a", "Plans");
    let idle = FakeHost::new("host_b", "Other");
    active.runs.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let h = Harness::new(
        vec![Arc::clone(&active), Arc::clone(&idle)],
        Some(vec![stored_record("host_a", true), stored_record("host_b", false)]),
        None,
    );
    h.manager.when_ready().await;
    settle().await;
    let err = h.manager.run_subscribe("host_b", &json!({ "runId": "run-1" }), Some(0), "window-1").await.unwrap_err();
    assert!(err.contains("disabled"));
    assert!(matches!(
        h.manager.call("host_b", &json!({ "operation": "summaries" }), None, None).await,
        PeerOperationOutcome::Err { .. }
    ));
    h.manager.wake();
    h.advance(10 * 60_000).await;
    assert_eq!(idle.calls_snapshot(), Vec::<String>::new());
    assert_eq!(h.status("host_b").state, PeerSupervisorState::Disabled);

    h.manager.run_subscribe("host_a", &json!({ "runId": "run-1" }), Some(0), "window-1").await.unwrap();
    settle().await;
    assert_eq!(active.session_count(), 2);
    h.manager.set_enabled("host_a", false).await.unwrap();
    settle().await;
    let after = active.calls_snapshot().len();
    h.manager.wake();
    h.advance(10 * 60_000).await;
    assert_eq!(active.calls_snapshot().len(), after);
    assert_eq!(active.session_count(), 0);
    assert_eq!(h.status("host_a").state, PeerSupervisorState::Disabled);
    assert_eq!(h.statuses("host_a").last().map(|s| s.state.clone()), Some(PeerSupervisorState::Disabled));
    assert_eq!(h.last_stream_state("host_a"), Some(PeerRunStreamState::Gone));
    assert_eq!(h.manager.feed_snapshot("host_a").unwrap(), None);
    h.close();
}

/// ts: sleep, unlock and network changes probe the healthy connection without stale flashes
#[tokio::test]
async fn sleep_unlock_and_network_changes_probe_the_healthy_connection_without_stale_flashes() {
    let host = FakeHost::new("host_a", "Plans");
    let h = Harness::new(vec![Arc::clone(&host)], None, None);
    h.manager.when_ready().await;
    settle().await;
    assert_eq!(h.feed("host_a").iter().filter(|m| matches!(m.change, PeerHostFeedChange::Reset { .. })).count(), 1);
    h.manager.wake();
    h.advance(100).await;
    h.manager.wake();
    h.manager.wake();
    h.advance(PEER_WAKE_COALESCE_MS as i64).await;
    assert_eq!(host.calls_snapshot().iter().filter(|c| *c == "GET /server").count(), 2);
    assert_eq!(host.calls_snapshot().iter().filter(|c| c.starts_with("EVENTS /host/events @")).count(), 0);
    assert_eq!(h.feed("host_a").iter().filter(|m| matches!(m.change, PeerHostFeedChange::Reset { .. })).count(), 1);
    assert!(!h.feed("host_a").iter().any(|m| matches!(m.change, PeerHostFeedChange::Stale { .. })));
    h.close();

    let nic = |address: &str, internal: bool| NetworkInterfaceAddress {
        address: address.to_owned(),
        internal,
        family: "IPv4".to_owned(),
    };
    assert_eq!(
        peer_network_fingerprint(&[
            ("en0".to_owned(), vec![nic("10.0.0.2", false)]),
            ("lo0".to_owned(), vec![nic("127.0.0.1", true)])
        ]),
        peer_network_fingerprint(&[("lo0".to_owned(), vec![]), ("en0".to_owned(), vec![nic("10.0.0.2", false)])]),
    );
    assert_ne!(
        peer_network_fingerprint(&[("en0".to_owned(), vec![nic("10.0.0.2", false)])]),
        peer_network_fingerprint(&[("en0".to_owned(), vec![nic("10.0.0.3", false)])]),
    );
}

/// ts: an ambiguous mutation is reconciled with one read and never replayed
#[tokio::test]
async fn an_ambiguous_mutation_is_reconciled_with_one_read_and_never_replayed() {
    let host = FakeHost::new("host_a", "Plans");
    host.runs.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let h = Harness::new(vec![Arc::clone(&host)], None, None);
    h.manager.when_ready().await;
    settle().await;
    host.note_run("run-1").await;
    settle().await;
    host.set_json(Arc::new(|input| {
        Box::pin(async move {
            if input.method.as_deref().unwrap_or("GET") == "GET" {
                Err(PeerTransportError::new(
                    PeerTransportErrorCode::RequestFailed,
                    Some(404),
                    Some(aiden_peer::PeerRemoteError {
                        code: "chat_not_found".to_owned(),
                        retryable: false,
                        message: None,
                        details: None,
                    }),
                    None,
                    None,
                    None,
                ))
            } else {
                Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))
            }
        })
    }));

    let cancel = h
        .manager
        .call(
            "host_a",
            &json!({
                "operation": "runCancel",
                "resourceId": "run-1",
                "idempotencyKey": "key-cancel-000000001",
                "body": {},
            }),
            None,
            None,
        )
        .await;
    match cancel {
        PeerOperationOutcome::Err { error, .. } => {
            assert_eq!(error.code, "outcome_unknown");
            let expected_run = h
                .manager
                .feed_snapshot("host_a")
                .unwrap()
                .unwrap()
                .runs
                .into_iter()
                .find(|r| r.run_id == "run-1")
                .unwrap();
            assert_eq!(error.reconciled, Some(json!({ "run": serde_json::to_value(&expected_run).unwrap() })));
        }
        other => panic!("got {other:?}"),
    }
    let non_events: Vec<_> = host.traffic().into_iter().filter(|c| !c.starts_with("EVENTS")).collect();
    assert_eq!(non_events, vec!["POST /runs/run-1/cancel"]);

    let rename = h
        .manager
        .call(
            "host_a",
            &json!({
                "operation": "renameChat",
                "resourceId": "chat-1",
                "revision": "rev_1",
                "body": { "title": "New" },
            }),
            None,
            None,
        )
        .await;
    match rename {
        PeerOperationOutcome::Err { error, .. } => {
            assert_eq!(error.reconciled, Some(json!({ "chat": null })));
        }
        other => panic!("got {other:?}"),
    }
    let non_events2: Vec<_> = host.traffic().into_iter().filter(|c| !c.starts_with("EVENTS")).collect();
    assert_eq!(non_events2, vec!["POST /runs/run-1/cancel", "PATCH /chats/chat-1", "GET /chats/chat-1"]);

    match h.manager.call("host_a", &json!({ "operation": "chat", "resourceId": "chat-1" }), None, None).await {
        PeerOperationOutcome::Err { error, .. } => {
            assert_eq!(error.code, "request_failed");
            assert_eq!(error.status, Some(404));
        }
        other => panic!("got {other:?}"),
    }
    match h.manager.call("host_a", &json!({ "operation": "send", "resourceId": "../x" }), None, None).await {
        PeerOperationOutcome::Err { error, .. } => assert_eq!(error.code, "invalid_request"),
        other => panic!("got {other:?}"),
    }
    assert!(
        matches!(h.status("host_a").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_a").state
    );
    h.close();
}

/// ts: a newer run announced while the previous stream is still closing is followed
#[tokio::test]
async fn a_newer_run_announced_while_the_previous_stream_is_still_closing_is_followed() {
    let host = FakeHost::new("host_a", "Plans");
    host.runs.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let h = Harness::new(vec![Arc::clone(&host)], None, None);
    h.manager.when_ready().await;
    settle().await;
    h.manager.run_subscribe("host_a", &json!({ "chatId": "chat-1" }), Some(0), "window-1").await.unwrap();
    settle().await;

    let release = Arc::new(Notify::new());
    let rel_c = Arc::clone(&release);
    host.set_end_gate(Some(Arc::new(move |path: &str| {
        if path == "/chats/chat-1/runs/current/events" {
            let r = Arc::clone(&rel_c);
            Some(Box::pin(async move { r.notified().await }))
        } else {
            None
        }
    })));
    host.runs.publish("run-1", "chat:done", &json!({ "chat": { "messages": [] } }));
    settle().await;
    assert_eq!(h.events("host_a").last().map(|e| e.event_type.as_str()), Some("run.ended"));

    host.set_end_gate(None);
    host.runs.begin("run-2", "chat-1", HostRunOrigin::Renderer);
    host.runs.publish("run-2", "chat:delta", &json!({ "delta": "second answer" }));
    host.note_run("run-2").await;
    settle().await;
    release.notify_waiters();
    settle().await;

    let next: Vec<_> = h.events("host_a").into_iter().filter(|e| e.stream_id == "run-2").collect();
    assert!(serde_json::to_string(&next).unwrap().contains("second answer"));
    assert_eq!(h.last_stream_state("host_a"), Some(PeerRunStreamState::Streaming));
    h.close();
}

/// ts: a request admitted by a superseded connection cannot block the reconnected host
#[tokio::test]
async fn a_request_admitted_by_a_superseded_connection_cannot_block_the_reconnected_host() {
    let host = FakeHost::new("host_a", "Plans");
    let h = Harness::new(vec![Arc::clone(&host)], None, None);
    h.manager.when_ready().await;
    settle().await;
    let (tx, rx) = oneshot::channel::<PeerTransportError>();
    let rx_slot = Arc::new(Mutex::new(Some(rx)));
    host.set_json(Arc::new(move |_| {
        let rx = rx_slot.lock().unwrap().take().unwrap();
        Box::pin(async move { Err(rx.await.unwrap()) })
    }));
    let mgr_c = h.manager.clone();
    let held =
        tokio::spawn(async move { mgr_c.call("host_a", &json!({ "operation": "summaries" }), None, None).await });
    settle().await;

    host.streams("/host/events")[0].drop_conn();
    settle().await;
    h.manager.wake();
    h.advance(PEER_WAKE_COALESCE_MS as i64).await;
    let reconnected = h.status("host_a");
    assert!(matches!(reconnected.state, PeerSupervisorState::Connected { .. }), "got: {:?}", reconnected.state);

    drop(tx.send(PeerTransportError::new(
        PeerTransportErrorCode::AuthenticationRequired,
        Some(401),
        None,
        None,
        None,
        None,
    )));
    match held.await.unwrap() {
        PeerOperationOutcome::Err { error, .. } => assert_eq!(error.code, "authentication_required"),
        other => panic!("got {other:?}"),
    }
    h.advance(60_000).await;
    assert!(
        matches!(h.status("host_a").state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        h.status("host_a").state
    );
    assert_eq!(h.status("host_a").generation, reconnected.generation);

    host.set_json(Arc::new(|_| {
        Box::pin(async {
            Err(PeerTransportError::new(
                PeerTransportErrorCode::AuthenticationRequired,
                Some(401),
                None,
                None,
                None,
                None,
            ))
        })
    }));
    let _ignored = h.manager.call("host_a", &json!({ "operation": "summaries" }), None, None).await;
    assert_eq!(h.status("host_a").state, PeerSupervisorState::Blocked { reason: PeerBlockedReason::Auth });
    h.close();
}

/// ts: ${hostCount} crowded host(s) each cost one bounded snapshot and keep only their newest chats
#[tokio::test]
async fn crowded_hosts_each_cost_one_bounded_snapshot_and_keep_only_their_newest_chats() {
    for host_count in [1usize, 5, 10] {
        let chats = PEER_FEED_MAX_CHATS + 500;
        let hosts: Vec<Arc<FakeHost>> = (0..host_count)
            .map(|idx| {
                let id = format!("host_{idx}");
                let host = FakeHost::new(&id, "Crowded");
                let summaries = (0..chats)
                    .map(|i| summary_val(&format!("chat-{i}"), &format!("Chat {i} on {id}"), 10_000 + i as i64))
                    .collect();
                host.state.lock().unwrap().summaries = summaries;
                host
            })
            .collect();
        let h = Harness::new(hosts.clone(), None, None);
        h.manager.when_ready().await;
        settle().await;
        let newest: HashSet<String> = (0..PEER_FEED_MAX_CHATS).map(|i| format!("chat-{}", chats - 1 - i)).collect();
        let mut per_host_bytes = HashSet::new();
        for host in &hosts {
            assert_eq!(host.traffic(), vec!["EVENTS /host/events"]);
            let snap = h.manager.feed_snapshot(&host.id).unwrap().unwrap();
            assert_eq!(snap.summaries.len(), PEER_FEED_MAX_CHATS);
            assert!(snap.summaries.iter().all(|r| newest.contains(r.get("id").and_then(Value::as_str).unwrap())));
            assert_eq!(
                h.feed(&host.id).iter().filter(|m| matches!(m.change, PeerHostFeedChange::Reset { .. })).count(),
                1
            );
            let frames: Vec<String> =
                host.sse_frames("/host/events").into_iter().filter(|f| f.contains("event: snapshot")).collect();
            assert!(frames.len() > 1);
            let mut total = 0usize;
            for (idx, frame) in frames.iter().enumerate() {
                let sz = frame.len();
                assert!(sz <= HOST_FEED_SNAPSHOT_CHUNK_BYTES + 4_096, "frame size {sz}");
                assert_eq!(frame.starts_with("id: "), idx == frames.len() - 1);
                total += sz;
            }
            per_host_bytes.insert(total);
        }
        assert_eq!(per_host_bytes.len(), 1);
        h.close();
    }
}

/// ts: one wake checks ${hostCount} healthy host(s) without reopening feeds
#[tokio::test]
async fn one_wake_checks_healthy_hosts_without_reopening_feeds() {
    for host_count in [1usize, 5, 10] {
        let hosts: Vec<Arc<FakeHost>> =
            (0..host_count).map(|i| FakeHost::new(&format!("host_{i}"), &format!("Chat {i}"))).collect();
        let off = FakeHost::new("host_off", "Off");
        let mut all = hosts.clone();
        all.push(Arc::clone(&off));
        let mut recs: Vec<StoredPeerHost> = hosts.iter().map(|h| stored_record(&h.id, true)).collect();
        recs.push(stored_record(&off.id, false));
        let h = Harness::new(all, Some(recs), None);
        h.manager.when_ready().await;
        settle().await;
        for host in &hosts {
            host.clear_calls();
        }
        h.manager.wake();
        h.advance(100).await;
        h.manager.wake();
        h.manager.wake();
        h.advance(PEER_WAKE_COALESCE_MS as i64).await;
        let total: usize = hosts.iter().map(|ho| ho.calls_snapshot().len()).sum();
        assert_eq!(total, host_count);
        for host in &hosts {
            assert_eq!(host.calls_snapshot(), vec!["GET /server"]);
            assert_eq!(
                h.feed(&host.id).iter().filter(|m| matches!(m.change, PeerHostFeedChange::Reset { .. })).count(),
                1
            );
            assert!(
                matches!(h.status(&host.id).state, PeerSupervisorState::Connected { .. }),
                "got: {:?}",
                h.status(&host.id).state
            );
        }
        assert_eq!(off.calls_snapshot(), Vec::<String>::new());
        h.close();
    }
}

/// ts: cold LAN automatically learns its alternate without replacing the feed (${timing} discovery)
#[tokio::test]
async fn cold_lan_automatically_learns_its_alternate_without_replacing_the_feed() {
    for timing in ["early", "delayed", "slow"] {
        let host = FakeHost::new("host_discovery", "Cold discovery");
        let mut rec = stored_record(&host.id, true);
        rec.endpoint = "https://studio.local/api/aiden/v1".to_owned();
        let alt_ep = "https://studio.tail123.ts.net/api/aiden/v1".to_owned();
        let alt_spki = rec.server_spki_sha256.clone();
        let discovered = Arc::new(AtomicBool::new(false));
        let lan_down = Arc::new(AtomicBool::new(false));
        let attempted: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        let disc_c = Arc::clone(&discovered);
        let alt_ep_c = alt_ep.clone();
        let alt_spki_c = alt_spki.clone();
        let hid = host.id.clone();
        host.set_server(Arc::new(move || {
            let d = disc_c.load(Ordering::SeqCst);
            let mut feats: Vec<&str> = FEATURES.to_vec();
            feats.push("peer-routes-v1");
            let routes = if d { json!([{ "endpoint": alt_ep_c, "serverSpkiSha256": alt_spki_c }]) } else { json!([]) };
            let id = hid.clone();
            Box::pin(async move {
                Ok(json!({
                    "protocolVersion": 1,
                    "instanceId": id,
                    "capabilities": CAPABILITIES,
                    "features": feats,
                    "peerRoutes": routes,
                }))
            })
        }));

        let lan_ep = rec.endpoint.clone();
        let ld_c = Arc::clone(&lan_down);
        let att_c = Arc::clone(&attempted);
        struct WrapClient {
            inner: Arc<dyn PeerClient>,
            ep: String,
            lan_ep: String,
            lan_down: Arc<AtomicBool>,
            attempted: Arc<Mutex<Vec<String>>>,
        }
        #[async_trait]
        impl PeerClient for WrapClient {
            async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
                self.attempted.lock().unwrap().push(self.ep.clone());
                if self.lan_down.load(Ordering::SeqCst) && self.ep == self.lan_ep {
                    return Err(PeerTransportError::new(
                        PeerTransportErrorCode::Unavailable,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ));
                }
                self.inner.json(input).await
            }
            async fn events(
                &self,
                input: PeerRequest,
                on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
            ) -> Result<PeerStreamEnd, PeerTransportError> {
                self.inner.events(input, on_frame).await
            }
        }
        let h = Harness::new(
            vec![Arc::clone(&host)],
            Some(vec![rec]),
            Some(Arc::new(move |srv, tr| {
                Arc::new(WrapClient {
                    inner: srv.client(),
                    ep: tr.endpoint.clone(),
                    lan_ep: lan_ep.clone(),
                    lan_down: Arc::clone(&ld_c),
                    attempted: Arc::clone(&att_c),
                })
            })),
        );
        h.manager.when_ready().await;
        settle().await;
        let generation = h.status(&host.id).generation;
        let stream = host.streams("/host/events")[0].clone();
        assert_eq!(h.status(&host.id).feed, PeerFeedState::Live);
        h.advance(24_999).await;
        assert_eq!(host.calls_snapshot().iter().filter(|c| *c == "GET /server").count(), 1);
        if timing == "slow" {
            h.advance(1).await;
            assert!(
                !h.registry.list().await.unwrap()[0]
                    .routes
                    .as_ref()
                    .is_some_and(|rs| rs.iter().any(|r| r.kind == PeerRouteKind::Tailscale))
            );
            assert_eq!(host.calls_snapshot().iter().filter(|c| *c == "GET /server").count(), 2);
            h.advance(5_000).await;
            discovered.store(true, Ordering::SeqCst);
            h.advance(69_999).await;
            assert_eq!(host.calls_snapshot().iter().filter(|c| *c == "GET /server").count(), 2);
            h.advance(1).await;
        } else {
            discovered.store(true, Ordering::SeqCst);
            h.advance(if timing == "delayed" { 40_000 } else { 1 }).await;
        }
        let expected_reads = if timing == "slow" { 3 } else { 2 };
        assert!(
            h.registry.list().await.unwrap()[0]
                .routes
                .as_ref()
                .unwrap()
                .iter()
                .any(|r| r.kind == PeerRouteKind::Tailscale)
        );
        assert_eq!(h.status(&host.id).generation, generation);
        assert_eq!(host.streams("/host/events")[0].id, stream.id);
        assert_eq!(host.calls_snapshot().iter().filter(|c| *c == "GET /server").count(), expected_reads);
        h.advance(300_000).await;
        assert_eq!(host.calls_snapshot().iter().filter(|c| *c == "GET /server").count(), expected_reads);

        lan_down.store(true, Ordering::SeqCst);
        stream.drop_conn();
        settle().await;
        h.advance(3_000).await;
        assert!(
            matches!(h.status(&host.id).state, PeerSupervisorState::Connected { .. }),
            "got: {:?}",
            h.status(&host.id).state
        );
        assert_eq!(h.status(&host.id).feed, PeerFeedState::Live);
        assert_eq!(h.registry.list().await.unwrap()[0].active_route_kind, Some(PeerRouteKind::Tailscale));
        assert_eq!(attempted.lock().unwrap().last().map(String::as_str), Some(alt_ep.as_str()));
        h.close();
    }
}

/// ts: disabling a cold LAN connection at ${disableAt} cancels remaining discovery reads
#[tokio::test]
async fn disabling_a_cold_lan_connection_cancels_remaining_discovery_reads() {
    for disable_at in [0i64, 25_000] {
        let host = FakeHost::new("host_disabled_discovery", "Disabled discovery");
        let hid = host.id.clone();
        host.set_server(Arc::new(move || {
            let id = hid.clone();
            let mut feats: Vec<&str> = FEATURES.to_vec();
            feats.push("peer-routes-v1");
            Box::pin(async move {
                Ok(json!({ "protocolVersion": 1, "instanceId": id, "capabilities": CAPABILITIES, "features": feats, "peerRoutes": [] }))
            })
        }));
        let mut rec = stored_record(&host.id, true);
        rec.endpoint = "https://studio.local/api/aiden/v1".to_owned();
        let h = Harness::new(vec![Arc::clone(&host)], Some(vec![rec]), None);
        h.manager.when_ready().await;
        settle().await;
        assert!(
            matches!(h.status(&host.id).state, PeerSupervisorState::Connected { .. }),
            "got: {:?}",
            h.status(&host.id).state
        );
        h.advance(disable_at).await;
        h.manager.set_enabled(&host.id, false).await.unwrap();
        h.advance(120_000).await;
        assert_eq!(
            host.calls_snapshot().iter().filter(|c| *c == "GET /server").count(),
            if disable_at > 0 { 2 } else { 1 }
        );
        assert_eq!(h.status(&host.id).state, PeerSupervisorState::Disabled);
        h.close();
    }
}

/// ts: unavailable alternate discovery stops after its two bounded collection reads
#[tokio::test]
async fn unavailable_alternate_discovery_stops_after_its_two_bounded_collection_reads() {
    let host = FakeHost::new("host_no_alternate", "No alternate");
    let hid = host.id.clone();
    host.set_server(Arc::new(move || {
        let id = hid.clone();
        let mut feats: Vec<&str> = FEATURES.to_vec();
        feats.push("peer-routes-v1");
        Box::pin(async move {
            Ok(json!({ "protocolVersion": 1, "instanceId": id, "capabilities": CAPABILITIES, "features": feats, "peerRoutes": [] }))
        })
    }));
    let mut rec = stored_record(&host.id, true);
    rec.endpoint = "https://studio.local/api/aiden/v1".to_owned();
    let h = Harness::new(vec![Arc::clone(&host)], Some(vec![rec]), None);
    h.manager.when_ready().await;
    settle().await;
    h.advance(25_000).await;
    h.advance(75_000).await;
    assert_eq!(host.calls_snapshot().iter().filter(|c| *c == "GET /server").count(), 3);
    h.advance(600_000).await;
    assert_eq!(host.calls_snapshot().iter().filter(|c| *c == "GET /server").count(), 3);
    assert_eq!(h.status(&host.id).feed, PeerFeedState::Live);
    assert!(
        !h.registry.list().await.unwrap()[0]
            .routes
            .as_ref()
            .is_some_and(|rs| rs.iter().any(|r| r.kind == PeerRouteKind::Tailscale))
    );
    h.close();
}

/// ts: a registry change during a preferred-route check keeps one 30-second check per tick
#[tokio::test]
async fn a_registry_change_during_a_preferred_route_check_keeps_one_30_second_check_per_tick() {
    let timers = FakeTimers::new(1_000_000);
    let view = PeerHostView {
        id: "host_route_check".to_owned(),
        name: "Route check".to_owned(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: vec!["peer-routes-v1".to_owned()],
        capabilities: Vec::new(),
        routes: Some(vec![
            PeerHostRouteView {
                id: "route_lan".to_owned(),
                kind: PeerRouteKind::Lan,
                origin: PeerRouteOrigin::Learned,
                active: false,
            },
            PeerHostRouteView {
                id: "route_tailscale".to_owned(),
                kind: PeerRouteKind::Tailscale,
                origin: PeerRouteOrigin::Paired,
                active: true,
            },
        ]),
        active_route_kind: Some(PeerRouteKind::Tailscale),
        has_suppressed_routes: Some(false),
    };
    struct StubReg {
        view: PeerHostView,
        listener: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
        checks: AtomicUsize,
        in_flight: Mutex<Vec<oneshot::Sender<bool>>>,
    }
    #[async_trait]
    impl PeerManagerRegistry for StubReg {
        async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
            Ok(vec![self.view.clone()])
        }
        async fn connect(&self, _: &str, _: Option<CancellationToken>) -> Result<PeerHostView, PeerRegistryError> {
            Ok(self.view.clone())
        }
        fn has_prefer_reachable_route(&self) -> bool {
            true
        }
        async fn prefer_reachable_route(&self, _: &str, _: Option<CancellationToken>) -> bool {
            self.checks.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = oneshot::channel();
            self.in_flight.lock().unwrap().push(tx);
            rx.await.unwrap_or(false)
        }
        async fn request(
            &self,
            _: &str,
            _: PeerRequest,
            _: Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>,
            _: PeerRegistryRequestOptions,
        ) -> Result<PeerRegistryResponse, PeerRegistryError> {
            Err(PeerRegistryError::Message("unused".to_owned()))
        }
        async fn set_enabled(&self, _: &str, _: bool) -> Result<(), PeerRegistryError> {
            Ok(())
        }
        async fn remove(&self, _: &str) -> Result<(), PeerRegistryError> {
            Ok(())
        }
        fn on_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> u64 {
            *self.listener.lock().unwrap() = Some(listener);
            1
        }
        fn off_changed(&self, _: u64) {}
        fn attach_connection_state(&self, _: Arc<dyn Fn(&str) -> Option<PeerConnectionState> + Send + Sync>) {}
    }
    let reg = Arc::new(StubReg {
        view,
        listener: Mutex::new(None),
        checks: AtomicUsize::new(0),
        in_flight: Mutex::new(Vec::new()),
    });
    let t_c = Arc::clone(&timers);
    let manager = PeerHostManager::new(PeerHostManagerOptions {
        registry: Arc::clone(&reg) as Arc<dyn PeerManagerRegistry>,
        broadcast: Arc::new(|_, _| {}),
        now: Some(Arc::new(move || t_c.now_ms())),
        random: Some(Arc::new(|| 0.5)),
        timers: Some(Arc::clone(&timers) as Arc<dyn PeerRunTimers>),
    });
    manager.when_ready().await;
    settle().await;
    assert!(
        matches!(manager.statuses()[0].state, PeerSupervisorState::Connected { .. }),
        "got: {:?}",
        manager.statuses()[0].state
    );

    timers.advance(30_000);
    settle().await;
    assert_eq!(reg.checks.load(Ordering::SeqCst), 1);
    if let Some(cb) = reg.listener.lock().unwrap().clone() {
        cb();
    }
    settle().await;
    for tx in reg.in_flight.lock().unwrap().drain(..) {
        let _ignored = tx.send(false);
    }
    settle().await;

    for expected in [2usize, 3, 4] {
        timers.advance(30_000);
        settle().await;
        assert_eq!(reg.checks.load(Ordering::SeqCst), expected);
        for tx in reg.in_flight.lock().unwrap().drain(..) {
            let _ignored = tx.send(false);
        }
        settle().await;
    }
    manager.close();
}

/// ts: a paired private-CA .local host retries TLS collisions via backoff, Reconnect and wake without concurrent loops, while /server instance mismatches stay terminal
#[tokio::test]
async fn a_paired_private_ca_local_host_retries_tls_collisions_via_backoff_reconnect_and_wake_without_concurrent_loops_while_server_instance_mismatches_stay_terminal()
 {
    let dir = tempfile::tempdir().unwrap();
    let now_ms = super::support::now_ms();
    let identity =
        load_or_create_tls_identity(&TlsIdentityOptions::new(dir.path(), &["studio.local".to_owned()], now_ms))
            .unwrap();
    let ca_der = parse_certificate_pem(&identity.ca_certificate, "ca").unwrap().der;
    let ca_b64 = base64::engine::general_purpose::STANDARD.encode(&ca_der);
    let lan_record = |id: &str| {
        let mut r = stored_record(id, true);
        r.endpoint = "https://studio.local:7319/api/aiden/v1".to_owned();
        r.server_spki_sha256 = identity.server_spki_sha256.clone();
        r.ca_certificate_der_base64 = Some(ca_b64.clone());
        r
    };
    let tls_collision = || {
        PeerTransportError::new(
            PeerTransportErrorCode::IdentityChanged,
            None,
            None,
            Some(PeerConnectionFailure::Tls),
            Some(PeerIdentityErrorSource::Tls),
            None,
        )
    };

    // 1. Fails TLS once, then recovers via backoff, reconnect, wake
    for recovery in ["backoff", "reconnect", "wake"] {
        let host = FakeHost::new("host_lan", "Studio LAN");
        let reject_tls = Arc::new(AtomicBool::new(true));
        let rt_c = Arc::clone(&reject_tls);
        struct TlsToggleClient {
            inner: Arc<dyn PeerClient>,
            reject: Arc<AtomicBool>,
        }
        #[async_trait]
        impl PeerClient for TlsToggleClient {
            async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
                if self.reject.load(Ordering::SeqCst) {
                    return Err(PeerTransportError::new(
                        PeerTransportErrorCode::IdentityChanged,
                        None,
                        None,
                        Some(PeerConnectionFailure::Tls),
                        Some(PeerIdentityErrorSource::Tls),
                        None,
                    ));
                }
                self.inner.json(input).await
            }
            async fn events(
                &self,
                input: PeerRequest,
                on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
            ) -> Result<PeerStreamEnd, PeerTransportError> {
                self.inner.events(input, on_frame).await
            }
        }
        let h = Harness::new(
            vec![Arc::clone(&host)],
            Some(vec![lan_record(&host.id)]),
            Some(Arc::new(move |srv, _| Arc::new(TlsToggleClient { inner: srv.client(), reject: Arc::clone(&rt_c) }))),
        );
        h.manager.when_ready().await;
        settle().await;
        assert!(matches!(h.status("host_lan").state, PeerSupervisorState::Backoff { .. }), "{recovery}");
        assert_eq!(h.status("host_lan").failure, Some(PeerConnectionFailure::Tls));
        assert_eq!(host.calls_snapshot().len(), 0);

        reject_tls.store(false, Ordering::SeqCst);
        match recovery {
            "backoff" => {
                h.advance(PEER_BACKOFF_STEPS_MS[0] as i64 - 1).await;
                assert!(matches!(h.status("host_lan").state, PeerSupervisorState::Backoff { .. }));
                h.advance(1).await;
            }
            "reconnect" => {
                h.manager.reconnect("host_lan", false).await.unwrap();
                settle().await;
            }
            _ => {
                h.manager.wake();
                h.advance(PEER_WAKE_COALESCE_MS as i64).await;
            }
        }
        assert!(
            matches!(h.status("host_lan").state, PeerSupervisorState::Connected { .. }),
            "{}: {:?}",
            "{recovery}",
            h.status("host_lan").state
        );
        assert_eq!(h.status("host_lan").feed, PeerFeedState::Live, "{recovery}");
        assert_eq!(h.status("host_lan").failure, None, "{recovery}");
        h.close();
    }

    // 2. Persistent TLS rejection backs off 3/4/8/16/30s without concurrent retry loops
    {
        let host = FakeHost::new("host_persistent", "Persistent collision");
        let attempts = Arc::new(AtomicUsize::new(0));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let a_c = Arc::clone(&attempts);
        let if_c = Arc::clone(&in_flight);
        let mf_c = Arc::clone(&max_in_flight);
        struct PersistentTls {
            attempts: Arc<AtomicUsize>,
            in_flight: Arc<AtomicUsize>,
            max_in_flight: Arc<AtomicUsize>,
        }
        #[async_trait]
        impl PeerClient for PersistentTls {
            async fn json(&self, _: PeerRequest) -> Result<Value, PeerTransportError> {
                self.attempts.fetch_add(1, Ordering::SeqCst);
                let cur = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_in_flight.fetch_max(cur, Ordering::SeqCst);
                tokio::task::yield_now().await;
                self.in_flight.fetch_sub(1, Ordering::SeqCst);
                Err(PeerTransportError::new(
                    PeerTransportErrorCode::IdentityChanged,
                    None,
                    None,
                    Some(PeerConnectionFailure::Tls),
                    Some(PeerIdentityErrorSource::Tls),
                    None,
                ))
            }
            async fn events(
                &self,
                _: PeerRequest,
                _: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
            ) -> Result<PeerStreamEnd, PeerTransportError> {
                Err(PeerTransportError::new(
                    PeerTransportErrorCode::IdentityChanged,
                    None,
                    None,
                    Some(PeerConnectionFailure::Tls),
                    Some(PeerIdentityErrorSource::Tls),
                    None,
                ))
            }
        }
        let h = Harness::new(
            vec![Arc::clone(&host)],
            Some(vec![lan_record(&host.id)]),
            Some(Arc::new(move |_, _| {
                Arc::new(PersistentTls {
                    attempts: Arc::clone(&a_c),
                    in_flight: Arc::clone(&if_c),
                    max_in_flight: Arc::clone(&mf_c),
                })
            })),
        );
        h.manager.when_ready().await;
        settle().await;
        let mut delays = Vec::new();
        for step in 0..6 {
            let cur = h.status("host_persistent");
            let PeerSupervisorState::Backoff { retry_at, .. } = cur.state else { panic!() };
            assert_eq!(cur.failure, Some(PeerConnectionFailure::Tls));
            let delay = retry_at - h.timers.now_ms();
            delays.push(delay as u64);
            h.advance(delay - 1).await;
            assert_eq!(attempts.load(Ordering::SeqCst), step + 1);
            h.advance(1).await;
        }
        let mut expected = PEER_BACKOFF_STEPS_MS.to_vec();
        expected.push(30_000);
        assert_eq!(delays, expected);
        assert_eq!(attempts.load(Ordering::SeqCst), 7);
        assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
        h.close();
    }

    // 3. Pre-HTTP TLS rejection on mutation is NOT outcome_unknown; wake/feed TLS collisions recover
    {
        let host = FakeHost::new("host_ops", "Operations");
        let reject_unary = Arc::new(AtomicBool::new(false));
        let reject_stream = Arc::new(AtomicBool::new(false));
        let ru_c = Arc::clone(&reject_unary);
        let rs_c = Arc::clone(&reject_stream);
        struct OpsClient {
            inner: Arc<dyn PeerClient>,
            reject_unary: Arc<AtomicBool>,
            reject_stream: Arc<AtomicBool>,
        }
        #[async_trait]
        impl PeerClient for OpsClient {
            async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
                if self.reject_unary.load(Ordering::SeqCst) {
                    return Err(PeerTransportError::new(
                        PeerTransportErrorCode::IdentityChanged,
                        None,
                        None,
                        Some(PeerConnectionFailure::Tls),
                        Some(PeerIdentityErrorSource::Tls),
                        None,
                    ));
                }
                self.inner.json(input).await
            }
            async fn events(
                &self,
                input: PeerRequest,
                on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
            ) -> Result<PeerStreamEnd, PeerTransportError> {
                if self.reject_stream.load(Ordering::SeqCst) {
                    return Err(PeerTransportError::new(
                        PeerTransportErrorCode::IdentityChanged,
                        None,
                        None,
                        Some(PeerConnectionFailure::Tls),
                        Some(PeerIdentityErrorSource::Tls),
                        None,
                    ));
                }
                self.inner.events(input, on_frame).await
            }
        }
        let h = Harness::new(
            vec![Arc::clone(&host)],
            Some(vec![lan_record(&host.id)]),
            Some(Arc::new(move |srv, _| {
                Arc::new(OpsClient {
                    inner: srv.client(),
                    reject_unary: Arc::clone(&ru_c),
                    reject_stream: Arc::clone(&rs_c),
                })
            })),
        );
        h.manager.when_ready().await;
        settle().await;
        assert!(
            matches!(h.status("host_ops").state, PeerSupervisorState::Connected { .. }),
            "got: {:?}",
            h.status("host_ops").state
        );
        let before = host.calls_snapshot().len();

        reject_unary.store(true, Ordering::SeqCst);
        let send = h.manager.call(
            "host_ops",
            &json!({ "operation": "send", "resourceId": "chat-1", "idempotencyKey": "key-send-00000000001", "body": { "text": "Do not mark unknown" } }),
            None,
            None,
        ).await;
        assert_eq!(send, identity_changed_outcome());
        assert_eq!(host.calls_snapshot().len(), before);
        assert!(
            matches!(h.status("host_ops").state, PeerSupervisorState::Connected { .. }),
            "got: {:?}",
            h.status("host_ops").state
        );

        h.manager.wake();
        h.advance(PEER_WAKE_COALESCE_MS as i64).await;
        assert!(matches!(h.status("host_ops").state, PeerSupervisorState::Backoff { .. }));
        assert_eq!(h.status("host_ops").failure, Some(PeerConnectionFailure::Tls));
        reject_unary.store(false, Ordering::SeqCst);
        h.advance(PEER_BACKOFF_STEPS_MS[0] as i64).await;
        assert!(
            matches!(h.status("host_ops").state, PeerSupervisorState::Connected { .. }),
            "got: {:?}",
            h.status("host_ops").state
        );
        assert_eq!(h.status("host_ops").feed, PeerFeedState::Live);

        h.advance(PEER_STABLE_MS as i64).await;
        reject_stream.store(true, Ordering::SeqCst);
        host.streams("/host/events")[0].drop_conn();
        settle().await;
        assert!(matches!(h.status("host_ops").state, PeerSupervisorState::Backoff { .. }));
        h.advance(PEER_BACKOFF_STEPS_MS[0] as i64).await;
        assert!(matches!(h.status("host_ops").state, PeerSupervisorState::Backoff { .. }));
        assert_eq!(h.status("host_ops").failure, Some(PeerConnectionFailure::Tls));
        reject_stream.store(false, Ordering::SeqCst);
        h.manager.reconnect("host_ops", false).await.unwrap();
        settle().await;
        assert!(
            matches!(h.status("host_ops").state, PeerSupervisorState::Connected { .. }),
            "got: {:?}",
            h.status("host_ops").state
        );
        assert_eq!(h.status("host_ops").feed, PeerFeedState::Live);
        h.close();
    }

    // 4. Authenticated /server instance mismatches stay terminal
    {
        let initial_mismatch = FakeHost::new("host_connect_mismatch", "Wrong install at connect");
        initial_mismatch.set_server(Arc::new(|| Box::pin(async { Ok(json!({ "protocolVersion": 1, "instanceId": "another_installation", "capabilities": CAPABILITIES, "features": FEATURES })) })));
        let probe_mismatch = FakeHost::new("host_probe_mismatch", "Wrong install on wake");
        let mut r1 = lan_record(&initial_mismatch.id);
        r1.endpoint = "https://studio1.local:7319/api/aiden/v1".to_owned();
        let mut r2 = lan_record(&probe_mismatch.id);
        r2.endpoint = "https://studio2.local:7319/api/aiden/v1".to_owned();
        let h =
            Harness::new(vec![Arc::clone(&initial_mismatch), Arc::clone(&probe_mismatch)], Some(vec![r1, r2]), None);
        h.manager.when_ready().await;
        settle().await;
        assert_eq!(
            h.status(&initial_mismatch.id).state,
            PeerSupervisorState::Blocked { reason: PeerBlockedReason::IdentityChanged }
        );
        assert!(
            matches!(h.status(&probe_mismatch.id).state, PeerSupervisorState::Connected { .. }),
            "got: {:?}",
            h.status(&probe_mismatch.id).state
        );

        probe_mismatch.set_server(Arc::new(|| Box::pin(async { Ok(json!({ "protocolVersion": 1, "instanceId": "replaced_on_wake", "capabilities": CAPABILITIES, "features": FEATURES })) })));
        h.manager.wake();
        h.advance(PEER_WAKE_COALESCE_MS as i64).await;
        assert_eq!(
            h.status(&probe_mismatch.id).state,
            PeerSupervisorState::Blocked { reason: PeerBlockedReason::IdentityChanged }
        );

        let c1 = initial_mismatch.calls_snapshot().len();
        let c2 = probe_mismatch.calls_snapshot().len();
        h.manager.reconnect(&initial_mismatch.id, false).await.unwrap();
        h.manager.reconnect(&probe_mismatch.id, false).await.unwrap();
        h.manager.wake();
        h.advance(10 * 60_000).await;
        assert_eq!(initial_mismatch.calls_snapshot().len(), c1);
        assert_eq!(probe_mismatch.calls_snapshot().len(), c2);
        h.close();
    }

    // 5. Standalone PeerManagerRegistry stub distinguishes TLS vs instance mismatch
    {
        let timers = FakeTimers::new(1_000_000);
        let lan_view = PeerHostView {
            id: "host_stub_lan".to_owned(),
            name: "Stub LAN".to_owned(),
            enabled: true,
            state: PeerConnectionState::Disconnected,
            features: Vec::new(),
            capabilities: Vec::new(),
            routes: Some(vec![PeerHostRouteView {
                id: "route_lan".to_owned(),
                kind: PeerRouteKind::Lan,
                origin: PeerRouteOrigin::Paired,
                active: true,
            }]),
            active_route_kind: None,
            has_suppressed_routes: None,
        };
        #[derive(Clone, Copy)]
        enum Mode {
            Tls,
            Ok,
            Instance,
        }
        struct StubLan {
            view: Mutex<PeerHostView>,
            mode: Mutex<Mode>,
        }
        #[async_trait]
        impl PeerManagerRegistry for StubLan {
            async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
                Ok(vec![self.view.lock().unwrap().clone()])
            }
            async fn connect(&self, _: &str, _: Option<CancellationToken>) -> Result<PeerHostView, PeerRegistryError> {
                match *self.mode.lock().unwrap() {
                    Mode::Tls => Err(PeerRegistryError::Transport(PeerTransportError::new(
                        PeerTransportErrorCode::IdentityChanged,
                        None,
                        None,
                        Some(PeerConnectionFailure::Tls),
                        Some(PeerIdentityErrorSource::Tls),
                        None,
                    ))),
                    Mode::Instance => Err(PeerRegistryError::Transport(PeerTransportError::new(
                        PeerTransportErrorCode::IdentityChanged,
                        None,
                        None,
                        None,
                        Some(PeerIdentityErrorSource::Instance),
                        None,
                    ))),
                    Mode::Ok => {
                        let mut v = self.view.lock().unwrap().clone();
                        v.state = PeerConnectionState::Connected;
                        v.active_route_kind = Some(PeerRouteKind::Lan);
                        Ok(v)
                    }
                }
            }
            async fn request(
                &self,
                _: &str,
                _: PeerRequest,
                _: Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>,
                _: PeerRegistryRequestOptions,
            ) -> Result<PeerRegistryResponse, PeerRegistryError> {
                Ok(PeerRegistryResponse::Json(json!({})))
            }
            async fn set_enabled(&self, _: &str, enabled: bool) -> Result<(), PeerRegistryError> {
                self.view.lock().unwrap().enabled = enabled;
                Ok(())
            }
            async fn remove(&self, _: &str) -> Result<(), PeerRegistryError> {
                Ok(())
            }
            fn on_changed(&self, _: Arc<dyn Fn() + Send + Sync>) -> u64 {
                1
            }
            fn off_changed(&self, _: u64) {}
            fn attach_connection_state(&self, _: Arc<dyn Fn(&str) -> Option<PeerConnectionState> + Send + Sync>) {}
        }
        let _ignored = tls_collision();
        let reg = Arc::new(StubLan { view: Mutex::new(lan_view), mode: Mutex::new(Mode::Tls) });
        let t_c = Arc::clone(&timers);
        let mgr = PeerHostManager::new(PeerHostManagerOptions {
            registry: Arc::clone(&reg) as Arc<dyn PeerManagerRegistry>,
            broadcast: Arc::new(|_, _| {}),
            now: Some(Arc::new(move || t_c.now_ms())),
            random: Some(Arc::new(|| 0.5)),
            timers: Some(Arc::clone(&timers) as Arc<dyn PeerRunTimers>),
        });
        mgr.when_ready().await;
        settle().await;
        assert!(matches!(mgr.statuses()[0].state, PeerSupervisorState::Backoff { .. }));
        assert_eq!(mgr.statuses()[0].failure, Some(PeerConnectionFailure::Tls));
        *reg.mode.lock().unwrap() = Mode::Ok;
        mgr.reconnect("host_stub_lan", false).await.unwrap();
        settle().await;
        assert!(
            matches!(mgr.statuses()[0].state, PeerSupervisorState::Connected { .. }),
            "got: {:?}",
            mgr.statuses()[0].state
        );

        *reg.mode.lock().unwrap() = Mode::Instance;
        mgr.set_enabled("host_stub_lan", false).await.unwrap();
        mgr.set_enabled("host_stub_lan", true).await.unwrap();
        settle().await;
        assert_eq!(
            mgr.statuses()[0].state,
            PeerSupervisorState::Blocked { reason: PeerBlockedReason::IdentityChanged }
        );
        mgr.close();
    }
}

/// ts: real-TLS key rotation on a paired .local LAN host keeps rejecting while retrying until explicitly re-paired
#[tokio::test]
async fn real_tls_key_rotation_on_a_paired_local_lan_host_keeps_rejecting_while_retrying_until_explicitly_re_paired() {
    let host = PeerTestHost::start(PeerTestHostOptions {
        lan_hostname: Some("studio-real.local".to_owned()),
        ..Default::default()
    })
    .await;
    let timers = FakeTimers::new(1_000_000);
    let lan_addresses = Arc::new(PeerLanAddresses::new(Arc::new(|hostname: &str, _opts: LookupOptions| {
        assert_eq!(hostname, "studio-real.local");
        Ok(vec![LookupAddress { address: "127.0.0.1".to_owned(), family: 4 }])
    })));
    let storage = Arc::new(MemHostStorage(Mutex::new(Vec::new())));
    let ca_pem = host.ca_pem.clone();
    let registry = Arc::new(PeerHostRegistry::new(PeerHostRegistryOptions {
        storage: Arc::clone(&storage) as Arc<dyn PeerHostStorage>,
        local_instance_id: Arc::new(|| Box::pin(async { Ok("install_travel".to_owned()) })),
        client_version: "0.66.0".to_owned(),
        device_name: "Travel MacBook".to_owned(),
        platform: PeerPlatform::Mac,
        now: None,
        client: None,
        bootstrap: Some(Arc::new(move |opts: PeerBootstrapOptions| {
            Ok(Arc::new(PeerBootstrapTransport::new(PeerBootstrapOptions { ca_pem: Some(ca_pem.clone()), ..opts })?))
        })),
        lan_addresses: Some(Arc::clone(&lan_addresses)),
        changed: None,
        repinned: None,
        on_analytics: None,
    }));
    registry
        .pair_with_setup_code(
            PeerSetupCodeInput {
                endpoint: host.lan_address_endpoint.clone(),
                code: host.open_setup_code(true),
                instance_id: Some(host.instance_id.clone()),
            },
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    lan_addresses.forget(&host.instance_id);

    let t_c = Arc::clone(&timers);
    let manager = PeerHostManager::new(PeerHostManagerOptions {
        registry: Arc::clone(&registry) as Arc<dyn PeerManagerRegistry>,
        broadcast: Arc::new(|_, _| {}),
        now: Some(Arc::new(move || t_c.now_ms())),
        random: Some(Arc::new(|| 0.5)),
        timers: Some(Arc::clone(&timers) as Arc<dyn PeerRunTimers>),
    });

    async fn wait_state(mgr: &PeerHostManager, pred: impl Fn(&PeerHostManager) -> bool) {
        for _ in 0..200 {
            if pred(mgr) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(pred(mgr), "timed out waiting for manager state");
    }

    wait_state(&manager, |m| {
        m.statuses().first().is_some_and(|s| matches!(s.state, PeerSupervisorState::Connected { .. }))
    })
    .await;
    let original_pin = storage.0.lock().unwrap()[0].server_spki_sha256.clone();

    host.rotate_leaf();
    let received_after_rotate = host.received.lock().unwrap().len();
    manager.wake();
    timers.advance(PEER_WAKE_COALESCE_MS as i64);
    wait_state(&manager, |m| {
        m.statuses().first().is_some_and(|s| matches!(s.state, PeerSupervisorState::Backoff { .. }))
    })
    .await;
    assert_eq!(manager.statuses()[0].failure, Some(PeerConnectionFailure::Tls));

    manager.reconnect(&host.instance_id, false).await.unwrap();
    wait_state(&manager, |m| {
        m.statuses().first().is_some_and(|s| matches!(s.state, PeerSupervisorState::Backoff { .. }))
    })
    .await;
    assert_eq!(storage.0.lock().unwrap()[0].server_spki_sha256, original_pin);
    assert_eq!(host.received.lock().unwrap().len(), received_after_rotate);

    registry
        .pair_with_setup_code(
            PeerSetupCodeInput {
                endpoint: host.lan_address_endpoint.clone(),
                code: host.open_setup_code(true),
                instance_id: Some(host.instance_id.clone()),
            },
            None,
            PeerPairingOptions { replace_host_id: Some(host.instance_id.clone()) },
        )
        .await
        .unwrap();
    manager.reconnect(&host.instance_id, true).await.unwrap();
    wait_state(&manager, |m| {
        m.statuses().first().is_some_and(|s| matches!(s.state, PeerSupervisorState::Connected { .. }))
    })
    .await;
    assert_eq!(storage.0.lock().unwrap()[0].server_spki_sha256, host.server_spki_sha256());

    manager.close();
    registry.close();
    host.close().await;
}
