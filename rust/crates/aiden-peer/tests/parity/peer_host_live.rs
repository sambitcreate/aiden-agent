//! port-of: main/handlers/peer-host-live.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Value, json};
use aiden_peer::{
    PeerConnectionState, PeerDocumentOwner, PeerHostLiveHandlers, PeerHostManager, PeerHostManagerOptions,
    PeerHostView, PeerManagerRegistry, PeerOperationOutcome, PeerRegistryError, PeerRegistryRequestOptions,
    PeerRegistryResponse, PeerRequest, PeerRunTimers, PeerSupervisorState, PeerTransportError, PeerTransportErrorCode,
};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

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
    fn new() -> Arc<Self> {
        Arc::new(Self { now: AtomicI64::new(0), next_id: AtomicU64::new(1), entries: Mutex::new(BTreeMap::new()) })
    }
    fn advance(&self, ms: i64) {
        let target = self.now.load(Ordering::SeqCst) + ms;
        loop {
            let next = {
                let mut map = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
                let due =
                    map.iter().filter(|(_, e)| e.due <= target).min_by_key(|(id, e)| (e.due, **id)).map(|(id, _)| *id);
                due.and_then(|id| map.remove(&id))
            };
            let Some(entry) = next else { break };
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
        self.entries.lock().unwrap().insert(id, FakeTimerEntry { due, callback });
        id
    }
    fn clear(&self, handle: u64) {
        self.entries.lock().unwrap().remove(&handle);
    }
}

type AnswerFn = Arc<
    dyn Fn(
            PeerRequest,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, PeerTransportError>> + Send>>
        + Send
        + Sync,
>;

struct FakeRegistry {
    view: Mutex<PeerHostView>,
    streams: Mutex<Vec<(String, CancellationToken)>>,
    reads: Mutex<Vec<PeerRequest>>,
    answer: Mutex<AnswerFn>,
    load_gate: Mutex<Option<Arc<Notify>>>,
}

impl FakeRegistry {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            view: Mutex::new(PeerHostView {
                id: "host_a".to_owned(),
                name: "Studio".to_owned(),
                enabled: true,
                state: PeerConnectionState::Disconnected,
                features: vec!["run-streams-v1".to_owned()],
                capabilities: vec!["runs:observe".to_owned(), "chats:read".to_owned()],
                routes: None,
                active_route_kind: None,
                has_suppressed_routes: None,
            }),
            streams: Mutex::new(Vec::new()),
            reads: Mutex::new(Vec::new()),
            answer: Mutex::new(Arc::new(|_| Box::pin(async { Ok(json!({ "approval": null })) }))),
            load_gate: Mutex::new(None),
        })
    }
}

#[async_trait]
impl PeerManagerRegistry for FakeRegistry {
    async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
        let gate = self.load_gate.lock().unwrap().clone();
        if let Some(g) = gate {
            g.notified().await;
        }
        Ok(vec![self.view.lock().unwrap().clone()])
    }
    async fn connect(&self, _: &str, _: Option<CancellationToken>) -> Result<PeerHostView, PeerRegistryError> {
        Ok(self.view.lock().unwrap().clone())
    }
    async fn request(
        &self,
        _: &str,
        input: PeerRequest,
        _: Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>,
        _: PeerRegistryRequestOptions,
    ) -> Result<PeerRegistryResponse, PeerRegistryError> {
        if !input.path.ends_with("/events") {
            self.reads.lock().unwrap().push(input.clone());
            let f = self.answer.lock().unwrap().clone();
            return f(input).await.map(PeerRegistryResponse::Json).map_err(PeerRegistryError::Transport);
        }
        let sig = input.signal.clone().unwrap_or_default();
        self.streams.lock().unwrap().push((input.path, sig.clone()));
        sig.cancelled().await;
        Err(PeerRegistryError::Transport(PeerTransportError::new(
            PeerTransportErrorCode::Unavailable,
            None,
            None,
            None,
            None,
            None,
        )))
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

struct FakeDocument {
    key: String,
    destroyed: AtomicBool,
    next_listener: AtomicU64,
    listeners: Arc<Mutex<HashMap<u64, Box<dyn FnOnce() + Send + 'static>>>>,
}

impl FakeDocument {
    fn new(key: &str) -> Arc<Self> {
        Arc::new(Self {
            key: key.to_owned(),
            destroyed: AtomicBool::new(false),
            next_listener: AtomicU64::new(1),
            listeners: Arc::new(Mutex::new(HashMap::new())),
        })
    }
    fn as_owner(self: &Arc<Self>) -> Arc<dyn PeerDocumentOwner> {
        Arc::clone(self) as Arc<dyn PeerDocumentOwner>
    }
    fn navigate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let cbs: Vec<_> = self.listeners.lock().unwrap().drain().map(|(_, cb)| cb).collect();
        for cb in cbs {
            cb();
        }
    }
}

impl PeerDocumentOwner for FakeDocument {
    fn key(&self) -> &str {
        &self.key
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send + 'static>) -> Box<dyn FnOnce() + Send + 'static> {
        let id = self.next_listener.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap().insert(id, listener);
        let map = Arc::clone(&self.listeners);
        Box::new(move || {
            map.lock().unwrap().remove(&id);
        })
    }
}

use std::collections::HashMap;

async fn setup() -> (Arc<FakeRegistry>, Arc<FakeTimers>, PeerHostManager, PeerHostLiveHandlers) {
    let registry = FakeRegistry::new();
    let timers = FakeTimers::new();
    let manager = PeerHostManager::new(PeerHostManagerOptions {
        registry: Arc::clone(&registry) as Arc<dyn PeerManagerRegistry>,
        broadcast: Arc::new(|_, _| {}),
        now: None,
        random: Some(Arc::new(|| 0.5)),
        timers: Some(Arc::clone(&timers) as Arc<dyn PeerRunTimers>),
    });
    let mgr_c = manager.clone();
    let handlers = PeerHostLiveHandlers::new(Arc::new(move || mgr_c.clone()), None);
    manager.when_ready().await;
    settle().await;
    (registry, timers, manager, handlers)
}

/// ts: windows share one live run stream and lose their viewers when their document goes away
#[tokio::test]
async fn windows_share_one_live_run_stream_and_lose_their_viewers_when_their_document_goes_away() {
    let (registry, timers, manager, handlers) = setup().await;
    let first = FakeDocument::new("1:main");
    let second = FakeDocument::new("2:main");
    let a = handlers
        .peer_run_subscribe(Some(&first.as_owner()), "host_a", &json!({ "runId": "run_1" }), Some(0))
        .await
        .unwrap();
    let b = handlers
        .peer_run_subscribe(Some(&second.as_owner()), "host_a", &json!({ "runId": "run_1" }), Some(0))
        .await
        .unwrap();
    settle().await;
    assert_eq!(a.key, b.key);
    assert_ne!(a.subscription_id, b.subscription_id);
    assert_eq!(
        registry.streams.lock().unwrap().iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(),
        vec!["/runs/run_1/events"]
    );
    assert_eq!(handlers.peer_run_unsubscribe(Some(&second.as_owner()), &a.subscription_id).unwrap(), false);

    first.navigate();
    let reloaded = FakeDocument::new("1:main");
    assert_eq!(handlers.peer_run_unsubscribe(Some(&reloaded.as_owner()), &a.subscription_id).unwrap(), false);

    timers.advance(aiden_peer::PEER_RUN_EVICT_MS as i64 + 1);
    settle().await;
    assert_eq!(registry.streams.lock().unwrap()[0].1.is_cancelled(), false);

    assert_eq!(handlers.peer_run_unsubscribe(Some(&second.as_owner()), &b.subscription_id).unwrap(), true);
    timers.advance(aiden_peer::PEER_RUN_EVICT_MS as i64 + 1);
    settle().await;
    assert_eq!(registry.streams.lock().unwrap()[0].1.is_cancelled(), true);
    manager.close();
}

/// ts: a subscription that lands after its document went away is released
#[tokio::test]
async fn a_subscription_that_lands_after_its_document_went_away_is_released() {
    // TS's subscribe is in flight on `await this.ready` when the page navigates; here the
    // manager's first host list is held open the same way, then released.
    let registry = FakeRegistry::new();
    let gate = Arc::new(Notify::new());
    *registry.load_gate.lock().unwrap() = Some(Arc::clone(&gate));
    let timers = FakeTimers::new();
    let manager = PeerHostManager::new(PeerHostManagerOptions {
        registry: Arc::clone(&registry) as Arc<dyn PeerManagerRegistry>,
        broadcast: Arc::new(|_, _| {}),
        now: None,
        random: Some(Arc::new(|| 0.5)),
        timers: Some(Arc::clone(&timers) as Arc<dyn PeerRunTimers>),
    });
    let mgr_c = manager.clone();
    let handlers = PeerHostLiveHandlers::new(Arc::new(move || mgr_c.clone()), None);
    let page = FakeDocument::new("1:main");
    let owner = page.as_owner();
    let target = json!({ "runId": "run_1" });
    let pending = handlers.peer_run_subscribe(Some(&owner), "host_a", &target, Some(0));
    let mut pending = std::pin::pin!(pending);
    assert!(futures_util::poll!(pending.as_mut()).is_pending(), "the subscription is still landing");
    page.navigate();
    gate.notify_one();
    let rejected = pending.await.unwrap_err();
    assert!(rejected.contains("application document changed"), "got: {rejected}");
    settle().await;
    assert_eq!(registry.streams.lock().unwrap().len(), 1);
    timers.advance(aiden_peer::PEER_RUN_EVICT_MS as i64 + 1);
    settle().await;
    assert!(registry.streams.lock().unwrap().iter().all(|(_, s)| s.is_cancelled()));
    manager.close();
}

/// ts: only an active application document reaches the device supervisor
#[tokio::test]
async fn only_an_active_application_document_reaches_the_device_supervisor() {
    let (registry, _timers, manager, handlers) = setup().await;
    let gone = FakeDocument::new("1:main");
    gone.navigate();
    let g = gone.as_owner();

    let read = json!({ "operation": "approval", "resourceId": "stream_1" });
    assert!(handlers.peer_host_statuses(Some(&g)).await.unwrap_err().contains("application document changed"));
    assert!(handlers.peer_host_statuses(None).await.unwrap_err().contains("active application document"));
    assert!(handlers.peer_host_feed(Some(&g), "host_a").await.unwrap_err().contains("application document changed"));
    assert!(handlers.peer_host_feed(None, "host_a").await.unwrap_err().contains("active application document"));
    assert!(
        handlers
            .peer_call(Some(&g), "host_a", &read, false)
            .await
            .unwrap_err()
            .contains("application document changed")
    );
    assert!(
        handlers.peer_call(None, "host_a", &read, false).await.unwrap_err().contains("active application document")
    );
    assert!(
        handlers.peer_operation(Some(&g), "host_a", &read).await.unwrap_err().contains("application document changed")
    );
    assert!(handlers.peer_operation(None, "host_a", &read).await.unwrap_err().contains("active application document"));
    assert!(
        handlers
            .peer_run_subscribe(Some(&g), "host_a", &json!({ "runId": "run_1" }), Some(0))
            .await
            .unwrap_err()
            .contains("application document changed")
    );
    assert!(
        handlers
            .peer_run_subscribe(None, "host_a", &json!({ "runId": "run_1" }), Some(0))
            .await
            .unwrap_err()
            .contains("active application document")
    );
    assert!(handlers.peer_run_unsubscribe(Some(&g), "sub_1").unwrap_err().contains("application document changed"));
    assert!(handlers.peer_run_unsubscribe(None, "sub_1").unwrap_err().contains("active application document"));
    assert!(
        handlers
            .peers_set_enabled(Some(&g), "host_a", &json!(false))
            .await
            .unwrap_err()
            .contains("application document changed")
    );
    assert!(
        handlers
            .peers_set_enabled(None, "host_a", &json!(false))
            .await
            .unwrap_err()
            .contains("active application document")
    );
    assert!(handlers.peers_remove(Some(&g), "host_a").await.unwrap_err().contains("application document changed"));
    assert!(handlers.peers_remove(None, "host_a").await.unwrap_err().contains("active application document"));
    assert!(handlers.peer_reconnect(Some(&g), "host_a").await.unwrap_err().contains("application document changed"));
    assert!(handlers.peer_reconnect(None, "host_a").await.unwrap_err().contains("active application document"));
    assert_eq!(registry.reads.lock().unwrap().len(), 0);
    assert_eq!(registry.streams.lock().unwrap().len(), 0);
    assert_eq!(registry.view.lock().unwrap().enabled, true);
    manager.close();
}

/// ts: peerCall returns typed outcomes while peerOperation keeps throwing
#[tokio::test]
async fn peer_call_returns_typed_outcomes_while_peer_operation_keeps_throwing() {
    let (registry, _timers, manager, handlers) = setup().await;
    let page = FakeDocument::new("1:main").as_owner();
    let read = json!({ "operation": "approval", "resourceId": "stream_1" });
    match handlers.peer_call(Some(&page), "host_a", &read, false).await.unwrap() {
        PeerOperationOutcome::Ok { value, .. } => assert_eq!(value, json!({ "approval": null })),
        other => panic!("got {other:?}"),
    }
    assert_eq!(handlers.peer_operation(Some(&page), "host_a", &read).await.unwrap(), json!({ "approval": null }));

    let invalid = json!({ "operation": "approval", "resourceId": "../escape" });
    let err_msg = match handlers.peer_call(Some(&page), "host_a", &invalid, false).await.unwrap() {
        PeerOperationOutcome::Err { error, .. } => {
            assert_eq!(error.code, "invalid_request");
            error.message
        }
        other => panic!("got {other:?}"),
    };
    assert_eq!(handlers.peer_operation(Some(&page), "host_a", &invalid).await.unwrap_err(), err_msg);

    *registry.answer.lock().unwrap() =
        Arc::new(|_| Box::pin(async { Ok(json!({ "approval": null, "credential": "private" })) }));
    let leaked = handlers.peer_call(Some(&page), "host_a", &read, false).await.unwrap();
    match &leaked {
        PeerOperationOutcome::Err { ok, error } => assert_eq!((*ok, error.code.as_str()), (false, "invalid_response")),
        other => panic!("got {other:?}"),
    }
    assert!(!serde_json::to_string(&leaked).unwrap().contains("private"));
    manager.close();
}

/// ts: a request in flight is aborted when its document goes away
#[tokio::test]
async fn a_request_in_flight_is_aborted_when_its_document_goes_away() {
    let (registry, _timers, manager, handlers) = setup().await;
    *registry.answer.lock().unwrap() = Arc::new(|input| {
        Box::pin(async move {
            if let Some(sig) = input.signal {
                sig.cancelled().await;
            }
            Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))
        })
    });
    let page = FakeDocument::new("1:main");
    let handlers = Arc::new(handlers);
    let read = json!({ "operation": "approval", "resourceId": "stream_1" });
    let h1 = Arc::clone(&handlers);
    let o1 = page.as_owner();
    let r1 = read.clone();
    let call = tokio::spawn(async move { h1.peer_call(Some(&o1), "host_a", &r1, false).await });
    let h2 = Arc::clone(&handlers);
    let o2 = page.as_owner();
    let op = tokio::spawn(async move { h2.peer_operation(Some(&o2), "host_a", &read).await });
    settle().await;
    assert_eq!(registry.reads.lock().unwrap().len(), 2);
    page.navigate();
    assert!(
        registry.reads.lock().unwrap().iter().all(|r| r.signal.as_ref().is_some_and(CancellationToken::is_cancelled))
    );
    assert!(matches!(call.await.unwrap().unwrap(), PeerOperationOutcome::Err { .. }));
    assert!(op.await.unwrap().is_err());
    manager.close();
}

/// ts: disabling through IPC stops supervision and drops the host's rows
#[tokio::test]
async fn disabling_through_ipc_stops_supervision_and_drops_the_hosts_rows() {
    let (registry, _timers, manager, handlers) = setup().await;
    let page = FakeDocument::new("1:main").as_owner();
    let before = handlers.peer_host_statuses(Some(&page)).await.unwrap();
    assert!(matches!(before[0].state, PeerSupervisorState::Connected { .. }));
    assert!(
        handlers.peers_set_enabled(Some(&page), "host_a", &json!("no")).await.unwrap_err().contains("connection state")
    );
    assert_eq!(registry.view.lock().unwrap().enabled, true);

    handlers.peers_set_enabled(Some(&page), "host_a", &json!(false)).await.unwrap();
    let after = handlers.peer_host_statuses(Some(&page)).await.unwrap();
    assert_eq!(after[0].host_id, "host_a");
    assert_eq!(after[0].state, PeerSupervisorState::Disabled);
    assert_eq!(handlers.peer_host_feed(Some(&page), "host_a").await.unwrap(), None);
    assert!(
        handlers
            .peer_run_subscribe(Some(&page), "host_a", &json!({ "runId": "run_1" }), Some(0))
            .await
            .unwrap_err()
            .contains("disabled or unavailable")
    );
    manager.close();
}

/// ts: the first status and feed replies describe the loaded hosts, not an empty list
#[tokio::test]
async fn the_first_status_and_feed_replies_describe_the_loaded_hosts_not_an_empty_list() {
    let registry = FakeRegistry::new();
    registry.view.lock().unwrap().enabled = false;
    let gate = Arc::new(Notify::new());
    *registry.load_gate.lock().unwrap() = Some(Arc::clone(&gate));

    let mgr_cell: Arc<Mutex<Option<PeerHostManager>>> = Arc::new(Mutex::new(None));
    let reg_c = Arc::clone(&registry);
    let cell_c = Arc::clone(&mgr_cell);
    let handlers = Arc::new(PeerHostLiveHandlers::new(
        Arc::new(move || {
            let mut slot = cell_c.lock().unwrap();
            if let Some(m) = slot.as_ref() {
                return m.clone();
            }
            let m = PeerHostManager::new(PeerHostManagerOptions {
                registry: Arc::clone(&reg_c) as Arc<dyn PeerManagerRegistry>,
                broadcast: Arc::new(|_, _| {}),
                now: None,
                random: None,
                timers: Some(FakeTimers::new() as Arc<dyn PeerRunTimers>),
            });
            *slot = Some(m.clone());
            m
        }),
        None,
    ));
    let window = FakeDocument::new("1:main").as_owner();
    let h1 = Arc::clone(&handlers);
    let w1 = Arc::clone(&window);
    let statuses = tokio::spawn(async move { h1.peer_host_statuses(Some(&w1)).await });
    let h2 = Arc::clone(&handlers);
    let feed = tokio::spawn(async move { h2.peer_host_feed(Some(&window), "host_a").await });
    settle().await;
    gate.notify_waiters();
    let st = statuses.await.unwrap().unwrap();
    assert_eq!(st.len(), 1);
    assert_eq!(st[0].host_id, "host_a");
    assert_eq!(st[0].generation, 0);
    assert_eq!(st[0].state, PeerSupervisorState::Disabled);
    assert_eq!(st[0].feed, aiden_peer::PeerFeedState::Off);
    assert_eq!(st[0].stale, false);
    assert_eq!(feed.await.unwrap().unwrap(), None);
    assert_eq!(registry.streams.lock().unwrap().len() + registry.reads.lock().unwrap().len(), 0);
    if let Some(m) = mgr_cell.lock().unwrap().take() {
        m.close();
    }
}

/// ts: a durable request with no saved admission never reaches the host
#[tokio::test]
async fn a_durable_request_with_no_saved_admission_never_reaches_the_host() {
    let (registry, _timers, manager, handlers) = setup().await;
    let page = FakeDocument::new("durable:main").as_owner();
    let before = registry.reads.lock().unwrap().len();
    let outcome = handlers
        .peer_call(
            Some(&page),
            "host_a",
            &json!({ "operation": "send", "resourceId": "chat_1", "body": { "text": "Unconfirmed" }, "idempotencyKey": "request_123" }),
            true,
        )
        .await
        .unwrap();
    match outcome {
        PeerOperationOutcome::Err { error, .. } => assert_eq!(error.code, "outcome_unknown"),
        other => panic!("got {other:?}"),
    }
    assert_eq!(registry.reads.lock().unwrap().len(), before);
    manager.close();
}
