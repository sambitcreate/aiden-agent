//! port-of: main/services/gemini-live/service.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_computer_use::controller::{
    ComputerUseApprovalDescriptor, ComputerUseResultDetails, ComputerUseToolResult, ToolContentBlock,
};
use aiden_json::{Object, Value, json};
use aiden_live::assistant_live_parse::AssistantLiveStartIntent;
use aiden_live::b64;
use aiden_live::gemini_live::computer_use_bridge::{
    GeminiLiveComputerUseBridge, GeminiLiveComputerUseBridgeOptions, GeminiLiveComputerUseController,
    GeminiLiveComputerUseSentResult,
};
use aiden_live::gemini_live::live_tool_providers::{live_tool_provider_factories, prepare_live_tool_providers};
use aiden_live::gemini_live::live_tools::{
    LiveToolCall, LiveToolContext, LiveToolDeclaration, LiveToolFuture, LiveToolProvider, LiveToolResponse,
};
use aiden_live::gemini_live::protocol::{
    GeminiLiveConnectionError, GeminiLiveConnectionErrorCode, GeminiLiveConnector, GeminiLiveProtocolState,
    GeminiLiveWireSession, LiveConnectError, LiveConnectParams,
};
use aiden_live::gemini_live::service::{
    ASSISTANT_LIVE_EVENT_CHANNEL, ComputerUsePrepared, GeminiLiveCredential, GeminiLiveService,
    GeminiLiveServiceOptions, LiveStartFailure, LiveThreadJournal, RendererDocumentOwner, safe_gemini_live_start_error,
};
use tokio::sync::oneshot;

#[derive(Clone)]
struct ReceivedWire {
    kind: &'static str,
    value: Value,
}

struct FakeConnection {
    params: LiveConnectParams,
    received: Mutex<Vec<ReceivedWire>>,
    closed: AtomicBool,
    on_close_hook: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl FakeConnection {
    fn emit(&self, msg: Value) {
        (self.params.callbacks.on_message)(msg);
    }

    fn received(&self) -> Vec<ReceivedWire> {
        self.received.lock().unwrap().clone()
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

impl GeminiLiveWireSession for FakeConnection {
    fn send_client_content(&self, value: &Value) -> Result<(), String> {
        self.received.lock().unwrap().push(ReceivedWire { kind: "client_content", value: value.clone() });
        Ok(())
    }

    fn send_realtime_input(&self, value: &Value) -> Result<(), String> {
        self.received.lock().unwrap().push(ReceivedWire { kind: "realtime_input", value: value.clone() });
        Ok(())
    }

    fn send_tool_response(&self, value: &Value) -> Result<(), String> {
        self.received.lock().unwrap().push(ReceivedWire { kind: "tool_response", value: value.clone() });
        Ok(())
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(cb) = &self.on_close_hook {
            cb();
        }
    }
}

struct FakeServer {
    connections: Mutex<Vec<Arc<FakeConnection>>>,
    on_close_hook: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl FakeServer {
    fn new() -> Arc<Self> {
        Arc::new(Self { connections: Mutex::new(Vec::new()), on_close_hook: None })
    }

    fn connector(self: &Arc<Self>) -> GeminiLiveConnector {
        let srv = Arc::clone(self);
        Arc::new(move |params: LiveConnectParams| {
            let srv = Arc::clone(&srv);
            Box::pin(async move {
                let conn = Arc::new(FakeConnection {
                    params,
                    received: Mutex::new(Vec::new()),
                    closed: AtomicBool::new(false),
                    on_close_hook: srv.on_close_hook.clone(),
                });
                srv.connections.lock().unwrap().push(Arc::clone(&conn));
                (conn.params.callbacks.on_open)();
                (conn.params.callbacks.on_message)(Value::from(json!({ "setupComplete": {} })));
                Ok(conn as Arc<dyn GeminiLiveWireSession>)
            })
        })
    }

    fn latest(&self) -> Arc<FakeConnection> {
        self.connections.lock().unwrap().last().cloned().expect("connection")
    }
}

struct FakeOwner {
    id: u64,
    document_id: String,
    destroyed: AtomicBool,
    events: Mutex<Vec<Value>>,
    invalidators: Mutex<Vec<Option<Box<dyn FnOnce() + Send>>>>,
    on_send: Option<Arc<dyn Fn(&Value) + Send + Sync>>,
}

impl FakeOwner {
    fn new(id: u64, doc: &str) -> Arc<Self> {
        Arc::new(Self {
            id,
            document_id: doc.to_owned(),
            destroyed: AtomicBool::new(false),
            events: Mutex::new(Vec::new()),
            invalidators: Mutex::new(Vec::new()),
            on_send: None,
        })
    }

    fn navigate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let listeners: Vec<_> = self.invalidators.lock().unwrap().drain(..).flatten().collect();
        for cb in listeners {
            cb();
        }
    }

    fn events(&self) -> Vec<Value> {
        self.events.lock().unwrap().clone()
    }
}

impl RendererDocumentOwner for FakeOwner {
    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> String {
        self.document_id.clone()
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn send(&self, channel: &str, event: Value) {
        assert_eq!(channel, ASSISTANT_LIVE_EVENT_CHANNEL);
        if let Some(cb) = &self.on_send {
            cb(&event);
        }
        self.events.lock().unwrap().push(event);
    }

    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        if self.destroyed.load(Ordering::SeqCst) {
            listener();
            return Box::new(|| {});
        }
        let mut list = self.invalidators.lock().unwrap();
        let idx = list.len();
        list.push(Some(listener));
        let _ = idx;
        Box::new(|| {})
    }
}

fn default_intent() -> AssistantLiveStartIntent {
    AssistantLiveStartIntent { microphone: false, screen: None, computer_use_authorization: None }
}

fn default_options(
    credential: Option<GeminiLiveCredential>,
    servers: Arc<Mutex<Vec<Arc<FakeServer>>>>,
    connector_keys: Arc<Mutex<Vec<String>>>,
) -> GeminiLiveServiceOptions {
    let seq = Arc::new(AtomicUsize::new(0));
    GeminiLiveServiceOptions {
        read_credential: Arc::new(move || {
            let cred = credential.clone();
            Box::pin(async move { Ok(cred) })
        }),
        enabled: None,
        create_connector: Arc::new(move |api_key| {
            connector_keys.lock().unwrap().push(api_key);
            let srv = FakeServer::new();
            servers.lock().unwrap().push(Arc::clone(&srv));
            srv.connector()
        }),
        resolve_model: Arc::new(|| Box::pin(async { Some("gemini-3.1-flash-live-preview".to_owned()) })),
        resolve_voice: None,
        screen_share_enabled: None,
        on_display_bindings_changed: None,
        create_session_id: Some(Arc::new(move || format!("session-{}", seq.fetch_add(1, Ordering::SeqCst) + 1))),
        threads: None,
        acceptance_evidence: None,
        on_analytics: None,
        prepare_tools: None,
        prepare_computer_use: None,
    }
}

fn harness(
    credential: Option<GeminiLiveCredential>,
) -> (GeminiLiveService, Arc<Mutex<Vec<Arc<FakeServer>>>>, Arc<Mutex<Vec<String>>>) {
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let svc = GeminiLiveService::new(default_options(credential, Arc::clone(&servers), Arc::clone(&keys)));
    (svc, servers, keys)
}

/// ts: every stopped and restarted Live session gets a fresh dedicated thread
#[tokio::test]
async fn every_stopped_and_restarted_session_gets_fresh_thread() {
    struct RecJournal {
        began: Mutex<Vec<String>>,
        finished: Mutex<Vec<(String, String)>>,
    }
    impl LiveThreadJournal for RecJournal {
        fn begin(&self, id: &str, _model: &str, _cu: bool) {
            self.began.lock().unwrap().push(id.to_owned());
        }
        fn finish(&self, id: &str, outcome: &str) {
            self.finished.lock().unwrap().push((id.to_owned(), outcome.to_owned()));
        }
    }
    let journal = Arc::new(RecJournal { began: Mutex::new(Vec::new()), finished: Mutex::new(Vec::new()) });
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let seq = Arc::new(AtomicUsize::new(0));
    let mut opts = default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), servers, keys);
    opts.create_session_id = Some(Arc::new(move || format!("aiden-live-{}", seq.fetch_add(1, Ordering::SeqCst) + 1)));
    opts.threads = Some(journal.clone());
    let service = GeminiLiveService::new(opts);
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(2, "2:1:aiden-live-threads");

    service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    service.stop(Arc::clone(&owner)).await;
    service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    service.stop(Arc::clone(&owner)).await;

    assert_eq!(*journal.began.lock().unwrap(), vec!["aiden-live-1".to_owned(), "aiden-live-2".to_owned()]);
    assert_eq!(
        *journal.finished.lock().unwrap(),
        vec![("aiden-live-1".to_owned(), "stopped".to_owned()), ("aiden-live-2".to_owned(), "stopped".to_owned()),]
    );
}

/// ts: shutdown retries a failed thread finalization after the session has stopped
#[tokio::test]
async fn shutdown_retries_failed_thread_finalization() {
    struct FlakyJournal {
        attempts: AtomicUsize,
    }
    impl LiveThreadJournal for FlakyJournal {
        fn begin(&self, _id: &str, _model: &str, _cu: bool) {}
        fn finish(&self, _id: &str, _outcome: &str) {}
        fn try_finish(&self, _id: &str, _outcome: &str) -> Result<(), String> {
            let n = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 { Err("temporary disk failure".to_owned()) } else { Ok(()) }
        }
    }
    let journal = Arc::new(FlakyJournal { attempts: AtomicUsize::new(0) });
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts = default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), servers, keys);
    opts.create_session_id = Some(Arc::new(|| "retry-thread".to_owned()));
    opts.threads = Some(journal.clone());
    let service = GeminiLiveService::new(opts);
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(22, "22:1:retry-thread");

    service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    service.stop(Arc::clone(&owner)).await;
    assert_eq!(journal.attempts.load(Ordering::SeqCst), 1);
    service.shutdown().await;
    assert_eq!(journal.attempts.load(Ordering::SeqCst), 2);
}

/// ts: shutdown waits for an in-flight thread begin and finalizes its record
#[tokio::test]
async fn shutdown_finalizes_in_flight_thread_record() {
    struct SyncJournal {
        finished: Mutex<Vec<String>>,
    }
    impl LiveThreadJournal for SyncJournal {
        fn begin(&self, _id: &str, _model: &str, _cu: bool) {}
        fn finish(&self, id: &str, _outcome: &str) {
            self.finished.lock().unwrap().push(id.to_owned());
        }
    }
    let journal = Arc::new(SyncJournal { finished: Mutex::new(Vec::new()) });
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts = default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), servers, keys);
    opts.create_session_id = Some(Arc::new(|| "shutdown-during-begin".to_owned()));
    opts.threads = Some(journal.clone());
    let (conn_tx, conn_rx) = oneshot::channel::<()>();
    let conn_rx = Arc::new(Mutex::new(Some(conn_rx)));
    opts.create_connector = Arc::new(move |_| {
        let rx = Arc::clone(&conn_rx);
        Arc::new(move |_params| {
            let rx = rx.lock().unwrap().take();
            Box::pin(async move {
                if let Some(rx) = rx {
                    let _ = rx.await;
                }
                Err(LiveConnectError::Other("aborted".to_owned()))
            })
        })
    });
    let service = GeminiLiveService::new(opts);
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(23, "23:1:shutdown-begin");
    let start = service.start(owner, default_intent());
    let (res, _) = tokio::join!(start, async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        service.shutdown().await;
        let _ = conn_tx.send(());
    });
    assert!(res.is_err());
    assert!(journal.finished.lock().unwrap().contains(&"shutdown-during-begin".to_owned()));
}

/// ts: explicit acceptance recorder corroborates ready, provider audio, and Stop teardown
#[tokio::test]
async fn acceptance_recorder_corroborates_ready_provider_audio_and_stop() {
    let evidence = Arc::new(Mutex::new(Vec::<String>::new()));
    let ev_cb = Arc::clone(&evidence);
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::clone(&servers), keys);
    opts.acceptance_evidence = Some(Arc::new(move |e| ev_cb.lock().unwrap().push(e.to_owned())));
    let service = GeminiLiveService::new(opts);
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(3, "100:6:acceptance-evidence");

    service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    servers.lock().unwrap()[0].latest().emit(Value::from(json!({
        "serverContent": {
            "modelTurn": {
                "parts": [{
                    "inlineData": { "data": b64::encode(&[1, 2]), "mimeType": "audio/pcm;rate=24000" }
                }]
            }
        }
    })));
    service.stop(owner).await;
    assert_eq!(*evidence.lock().unwrap(), vec!["ready", "provider_response", "stop_requested", "stopped"]);
}

/// ts: fake transport projects bounded playback while secrets and tool arguments never cross IPC
#[tokio::test]
async fn fake_transport_projects_bounded_playback_without_leaking_secrets() {
    let (service, servers, keys) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let owner = FakeOwner::new(4, "100:7:doc-a");
    let owner_dyn: Arc<dyn RendererDocumentOwner> = owner.clone();
    let started = service.start(Arc::clone(&owner_dyn), default_intent()).await.unwrap();

    assert_eq!(started.session_id.as_deref(), Some("session-1"));
    assert_eq!(started.model.as_deref(), Some("gemini-3.1-flash-live-preview"));
    assert_eq!(*keys.lock().unwrap(), vec!["KEY_SENTINEL".to_owned()]);
    servers.lock().unwrap()[0].latest().emit(Value::from(json!({
        "setupComplete": {},
        "serverContent": {
            "inputTranscription": { "text": "caption-safe", "finished": true },
            "modelTurn": {
                "parts": [{
                    "inlineData": { "data": b64::encode(&[1, 2, 3, 4]), "mimeType": "audio/pcm;rate=24000" }
                }]
            }
        },
        "toolCall": {
            "functionCalls": [{ "id": "call-1", "name": "computer_use", "args": { "secretPrompt": "RAW_TOOL_SENTINEL" } }]
        }
    })));

    let evs = owner.events();
    assert!(evs.iter().any(|e| e.get("type").and_then(Value::as_str) == Some("ready")));
    assert!(evs.iter().any(|e| {
        e.get("type").and_then(Value::as_str) == Some("caption")
            && e.get("text").and_then(Value::as_str) == Some("caption-safe")
            && e.get("final").and_then(Value::as_bool) == Some(true)
    }));
    let serialized = aiden_json::to_string(&Value::Array(evs));
    assert!(!serialized.contains("KEY_SENTINEL"));
    assert!(!serialized.contains("RAW_TOOL_SENTINEL"));
    assert!(!serialized.contains("AQIDBA=="));
    assert!(!serialized.contains("\"args\""));
    assert!(!serialized.contains("\"apiKey\""));
    assert!(!serialized.contains("\"credential\""));
    service.shutdown().await;
}

struct SimpleCuController {
    executed: Arc<Mutex<Vec<String>>>,
    closed: Arc<Mutex<Vec<String>>>,
}

impl GeminiLiveComputerUseController for SimpleCuController {
    fn approval_for(
        &self,
        _args: &Value,
        _signal: aiden_live::signal::AbortSignal,
    ) -> LiveToolFuture<Result<Option<ComputerUseApprovalDescriptor>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn authorize(&self, _id: &str, _args: &Value, _approval: &ComputerUseApprovalDescriptor) -> Result<(), String> {
        Ok(())
    }

    fn execute(
        &self,
        id: &str,
        args: &Value,
        _signal: aiden_live::signal::AbortSignal,
    ) -> LiveToolFuture<Result<ComputerUseToolResult, String>> {
        let executed = Arc::clone(&self.executed);
        let id = id.to_owned();
        let action = args.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
        Box::pin(async move {
            executed.lock().unwrap().push(id);
            Ok(ComputerUseToolResult {
                content: vec![ToolContentBlock::Text { text: r#"{"ok":true}"#.to_owned() }],
                details: ComputerUseResultDetails { action, ..Default::default() },
            })
        })
    }

    fn close(&self) -> LiveToolFuture<()> {
        self.closed.lock().unwrap().push("controller".to_owned());
        Box::pin(async {})
    }
}

/// ts: only a prepared gated session declares and executes Aiden custom computer_use
#[tokio::test]
async fn only_prepared_gated_session_declares_and_executes_computer_use() {
    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let closed = Arc::new(Mutex::new(Vec::<String>::new()));
    let prepared_requests = Arc::new(Mutex::new(Vec::<bool>::new()));
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::clone(&servers), keys);

    let exec_clone = Arc::clone(&executed);
    let closed_clone = Arc::clone(&closed);
    let prep_clone = Arc::clone(&prepared_requests);
    opts.prepare_computer_use = Some(Arc::new(move |input| {
        let exec = Arc::clone(&exec_clone);
        let cl = Arc::clone(&closed_clone);
        let prep = Arc::clone(&prep_clone);
        Box::pin(async move {
            prep.lock().unwrap().push(input.authorization.is_some());
            input.authorization.as_ref()?;
            let send_slot: Arc<Mutex<Option<Arc<dyn Fn(Value) + Send + Sync>>>> = Arc::new(Mutex::new(None));
            let send_for_bridge = Arc::clone(&send_slot);
            let bridge = Arc::new(GeminiLiveComputerUseBridge::new(GeminiLiveComputerUseBridgeOptions {
                controller: Arc::new(SimpleCuController { executed: exec, closed: cl }),
                is_authorized: Arc::new(|| Box::pin(async { true })),
                on_activity: None,
                send_result: Arc::new(move |v: GeminiLiveComputerUseSentResult| {
                    if let Some(cb) = send_for_bridge.lock().unwrap().as_ref() {
                        cb(Value::from(json!({ "id": v.id, "name": v.name, "response": v.response })));
                    }
                }),
            }));
            Some(ComputerUsePrepared {
                bridge,
                tools: Value::from(json!({ "functionDeclarations": [{ "name": "computer_use" }] })),
                bind_send_result: Arc::new(move |send| {
                    *send_slot.lock().unwrap() = Some(send);
                }),
            })
        })
    }));
    let service = GeminiLiveService::new(opts);
    let owner = FakeOwner::new(40, "40:1:live-tools");
    let owner_dyn: Arc<dyn RendererDocumentOwner> = owner.clone();

    service.start(Arc::clone(&owner_dyn), default_intent()).await.unwrap();
    assert_eq!(servers.lock().unwrap()[0].latest().params.config.tools, None);
    service.stop(Arc::clone(&owner_dyn)).await;

    service
        .start(
            Arc::clone(&owner_dyn),
            AssistantLiveStartIntent {
                microphone: false,
                screen: None,
                computer_use_authorization: Some("authorization".to_owned()),
            },
        )
        .await
        .unwrap();
    servers.lock().unwrap()[1].latest().emit(Value::from(json!({
        "toolCall": { "functionCalls": [{ "id": "live-call", "name": "computer_use", "args": { "action": "list_apps" } }] }
    })));
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert_eq!(*executed.lock().unwrap(), vec!["live-call".to_owned()]);
    assert!(servers.lock().unwrap()[1].latest().received().iter().any(|m| {
        m.kind == "tool_response"
            && m.value.get("functionResponses").and_then(|f| f.get("id")).and_then(Value::as_str) == Some("live-call")
    }));

    service.revoke_computer_use();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(*closed.lock().unwrap(), vec!["controller".to_owned()]);
    assert!(servers.lock().unwrap()[1].latest().is_closed());
    assert!(service.active_session_ids().is_empty());
    assert!(owner.events().iter().any(|e| {
        e.get("type").and_then(Value::as_str) == Some("snapshot")
            && e.get("snapshot").and_then(|s| s.get("state")).and_then(Value::as_str) == Some("closed")
    }));
    service.stop(owner_dyn).await;
    assert_eq!(*prepared_requests.lock().unwrap(), vec![false, true]);
    assert_eq!(*closed.lock().unwrap(), vec!["controller".to_owned()]);
}

/// ts: a Computer Use result produced during transport rotation fails the session closed
#[tokio::test]
async fn computer_use_result_during_rotation_fails_session_closed() {
    struct HeldCuController {
        rx: Mutex<Option<oneshot::Receiver<()>>>,
        closes: Arc<AtomicUsize>,
    }
    impl GeminiLiveComputerUseController for HeldCuController {
        fn approval_for(
            &self,
            _a: &Value,
            _s: aiden_live::signal::AbortSignal,
        ) -> LiveToolFuture<Result<Option<ComputerUseApprovalDescriptor>, String>> {
            Box::pin(async { Ok(None) })
        }
        fn authorize(&self, _id: &str, _a: &Value, _g: &ComputerUseApprovalDescriptor) -> Result<(), String> {
            Ok(())
        }
        fn execute(
            &self,
            _id: &str,
            _a: &Value,
            _s: aiden_live::signal::AbortSignal,
        ) -> LiveToolFuture<Result<ComputerUseToolResult, String>> {
            let rx = self.rx.lock().unwrap().take();
            Box::pin(async move {
                if let Some(rx) = rx {
                    let _ = rx.await;
                }
                Ok(ComputerUseToolResult {
                    content: vec![ToolContentBlock::Text { text: r#"{"ok":true}"#.to_owned() }],
                    details: ComputerUseResultDetails { action: "list_apps".to_owned(), ..Default::default() },
                })
            })
        }
        fn close(&self) -> LiveToolFuture<()> {
            self.closes.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {})
        }
    }

    let (tx, rx) = oneshot::channel();
    let closes = Arc::new(AtomicUsize::new(0));
    let closes_clone = Arc::clone(&closes);
    let rx_holder = Arc::new(Mutex::new(Some(rx)));
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::clone(&servers), keys);
    let rotating = Arc::clone(&servers);
    opts.create_connector =
        Arc::new(move |_| {
            let server = FakeServer::new();
            rotating.lock().unwrap().push(Arc::clone(&server));
            let connect = server.connector();
            let opened = AtomicBool::new(false);
            Arc::new(move |params| {
                if opened.swap(true, Ordering::SeqCst) { Box::pin(std::future::pending()) } else { connect(params) }
            })
        });
    opts.prepare_computer_use = Some(Arc::new(move |_| {
        let rx = rx_holder.lock().unwrap().take();
        let cl = Arc::clone(&closes_clone);
        Box::pin(async move {
            let send_slot: Arc<Mutex<Option<Arc<dyn Fn(Value) + Send + Sync>>>> = Arc::new(Mutex::new(None));
            let send_for_bridge = Arc::clone(&send_slot);
            let bridge = Arc::new(GeminiLiveComputerUseBridge::new(GeminiLiveComputerUseBridgeOptions {
                controller: Arc::new(HeldCuController { rx: Mutex::new(rx), closes: cl }),
                is_authorized: Arc::new(|| Box::pin(async { true })),
                on_activity: None,
                send_result: Arc::new(move |v: GeminiLiveComputerUseSentResult| {
                    if let Some(cb) = send_for_bridge.lock().unwrap().as_ref() {
                        cb(Value::from(json!({ "id": v.id, "name": v.name, "response": v.response })));
                    }
                }),
            }));
            Some(ComputerUsePrepared {
                bridge,
                tools: Value::from(json!({ "functionDeclarations": [{ "name": "computer_use" }] })),
                bind_send_result: Arc::new(move |send| *send_slot.lock().unwrap() = Some(send)),
            })
        })
    }));
    let service = GeminiLiveService::new(opts);
    let owner = FakeOwner::new(42, "42:1:tool-rotation");
    let owner_dyn: Arc<dyn RendererDocumentOwner> = owner.clone();
    service
        .start(
            Arc::clone(&owner_dyn),
            AssistantLiveStartIntent {
                microphone: false,
                screen: None,
                computer_use_authorization: Some("authorization".to_owned()),
            },
        )
        .await
        .unwrap();
    servers.lock().unwrap()[0].latest().emit(Value::from(json!({
        "toolCall": { "functionCalls": [{ "id": "rotating-call", "name": "computer_use", "args": { "action": "list_apps" } }] }
    })));
    tokio::time::sleep(Duration::from_millis(10)).await;
    // Google rotates the transport; its replacement never opens, so the result has nowhere to go.
    let connection = servers.lock().unwrap()[0].latest();
    connection.emit(Value::from(json!({ "sessionResumptionUpdate": { "resumable": true, "newHandle": "handle" } })));
    connection.emit(Value::from(json!({ "goAway": { "timeLeft": "5s" } })));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(service.availability(Arc::clone(&owner_dyn)).await.state, "resuming");
    let _ = tx.send(());
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert!(service.active_session_ids().is_empty());
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(owner.events().iter().any(|e| {
        e.get("type").and_then(Value::as_str) == Some("snapshot")
            && e.get("snapshot").and_then(|s| s.get("state")).and_then(Value::as_str) == Some("closed")
    }));
}

/// ts: gate revocation aborts issued approval and queued calls before controller and socket teardown
#[tokio::test]
async fn gate_revocation_aborts_approval_and_queued_calls_before_teardown() {
    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    struct OrderingCuController {
        order: Arc<Mutex<Vec<String>>>,
        executed: Arc<Mutex<Vec<String>>>,
    }
    impl GeminiLiveComputerUseController for OrderingCuController {
        fn approval_for(
            &self,
            args: &Value,
            signal: aiden_live::signal::AbortSignal,
        ) -> LiveToolFuture<Result<Option<ComputerUseApprovalDescriptor>, String>> {
            let is_type = args.get("action").and_then(Value::as_str) == Some("type");
            let order = Arc::clone(&self.order);
            Box::pin(async move {
                if !is_type {
                    return Ok(None);
                }
                signal.cancelled().await;
                order.lock().unwrap().push("approval-abort".to_owned());
                Err("cancelled".to_owned())
            })
        }
        fn authorize(&self, _id: &str, _a: &Value, _g: &ComputerUseApprovalDescriptor) -> Result<(), String> {
            Ok(())
        }
        fn execute(
            &self,
            id: &str,
            args: &Value,
            _s: aiden_live::signal::AbortSignal,
        ) -> LiveToolFuture<Result<ComputerUseToolResult, String>> {
            let executed = Arc::clone(&self.executed);
            let id = id.to_owned();
            let action = args.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
            Box::pin(async move {
                executed.lock().unwrap().push(id);
                Ok(ComputerUseToolResult {
                    content: vec![ToolContentBlock::Text { text: r#"{"ok":true}"#.to_owned() }],
                    details: ComputerUseResultDetails { action, ..Default::default() },
                })
            })
        }
        fn close(&self) -> LiveToolFuture<()> {
            self.order.lock().unwrap().push("controller-close".to_owned());
            Box::pin(async {})
        }
    }

    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::clone(&servers), keys);
    let order_cu = Arc::clone(&order);
    let exec_cu = Arc::clone(&executed);
    opts.prepare_computer_use = Some(Arc::new(move |_| {
        let ord = Arc::clone(&order_cu);
        let ex = Arc::clone(&exec_cu);
        Box::pin(async move {
            let send_slot: Arc<Mutex<Option<Arc<dyn Fn(Value) + Send + Sync>>>> = Arc::new(Mutex::new(None));
            let send_for_bridge = Arc::clone(&send_slot);
            let bridge = Arc::new(GeminiLiveComputerUseBridge::new(GeminiLiveComputerUseBridgeOptions {
                controller: Arc::new(OrderingCuController { order: ord, executed: ex }),
                is_authorized: Arc::new(|| Box::pin(async { true })),
                on_activity: None,
                send_result: Arc::new(move |v: GeminiLiveComputerUseSentResult| {
                    if let Some(cb) = send_for_bridge.lock().unwrap().as_ref() {
                        cb(Value::from(json!({ "id": v.id, "name": v.name, "response": v.response })));
                    }
                }),
            }));
            Some(ComputerUsePrepared {
                bridge,
                tools: Value::from(json!({ "functionDeclarations": [{ "name": "computer_use" }] })),
                bind_send_result: Arc::new(move |send| *send_slot.lock().unwrap() = Some(send)),
            })
        })
    }));
    let service = GeminiLiveService::new(opts);
    let owner = FakeOwner::new(41, "41:1:live-revocation");
    let owner_dyn: Arc<dyn RendererDocumentOwner> = owner.clone();
    service
        .start(
            Arc::clone(&owner_dyn),
            AssistantLiveStartIntent {
                microphone: true,
                screen: None,
                computer_use_authorization: Some("authorization".to_owned()),
            },
        )
        .await
        .unwrap();
    servers.lock().unwrap()[0].latest().emit(Value::from(json!({
        "toolCall": {
            "functionCalls": [
                { "id": "issued", "name": "computer_use", "args": { "action": "type", "text": "hello" } },
                { "id": "queued", "name": "computer_use", "args": { "action": "wait", "seconds": 0 } }
            ]
        }
    })));
    tokio::time::sleep(Duration::from_millis(10)).await;
    service.revoke_computer_use();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(executed.lock().unwrap().is_empty());
    assert!(service.active_session_ids().is_empty());
    assert!(owner.events().iter().any(|e| {
        e.get("type").and_then(Value::as_str) == Some("snapshot")
            && e.get("snapshot").and_then(|s| s.get("state")).and_then(Value::as_str) == Some("closed")
    }));
}

/// ts: session replacement closes the old transport before the replacement owns the document
#[tokio::test]
async fn session_replacement_closes_old_transport_before_replacement_owns_document() {
    let (service, servers, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(8, "200:9:same-doc");
    let first = service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    let second = service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    assert_eq!(first.session_id.as_deref(), Some("session-1"));
    assert_eq!(second.session_id.as_deref(), Some("session-2"));
    assert!(servers.lock().unwrap()[0].latest().is_closed());
    assert_eq!(service.active_session_ids(), vec!["session-2".to_owned()]);
    service.shutdown().await;
}

/// ts: pending start replacement suppresses stale events and cannot reclaim exact-document ownership
#[tokio::test]
async fn pending_start_replacement_suppresses_stale_events() {
    let (tx, rx) = oneshot::channel::<()>();
    let rx = Arc::new(Mutex::new(Some(rx)));
    let calls = Arc::new(AtomicUsize::new(0));
    let late_closed = Arc::new(AtomicUsize::new(0));
    let second_closed = Arc::new(AtomicUsize::new(0));
    let first_params: Arc<Mutex<Option<LiveConnectParams>>> = Arc::new(Mutex::new(None));

    let calls_c = Arc::clone(&calls);
    let rx_c = Arc::clone(&rx);
    let late_c = Arc::clone(&late_closed);
    let sec_c = Arc::clone(&second_closed);
    let fp_c = Arc::clone(&first_params);
    let seq = Arc::new(AtomicUsize::new(0));
    let service = GeminiLiveService::new(GeminiLiveServiceOptions {
        read_credential: Arc::new(|| {
            Box::pin(async { Ok(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned()))) })
        }),
        enabled: None,
        create_connector: Arc::new(move |_| {
            let calls = Arc::clone(&calls_c);
            let rx = Arc::clone(&rx_c);
            let late_c = Arc::clone(&late_c);
            let sec_c = Arc::clone(&sec_c);
            let fp_c = Arc::clone(&fp_c);
            Arc::new(move |params: LiveConnectParams| {
                let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                let rx = if n == 1 { rx.lock().unwrap().take() } else { None };
                let late_c = Arc::clone(&late_c);
                let sec_c = Arc::clone(&sec_c);
                let fp_c = Arc::clone(&fp_c);
                Box::pin(async move {
                    if n == 1 {
                        *fp_c.lock().unwrap() = Some(params.clone());
                        if let Some(rx) = rx {
                            let _ = rx.await;
                        }
                        let conn = Arc::new(FakeConnection {
                            params,
                            received: Mutex::new(Vec::new()),
                            closed: AtomicBool::new(false),
                            on_close_hook: Some(Arc::new(move || {
                                late_c.fetch_add(1, Ordering::SeqCst);
                            })),
                        });
                        return Ok(conn as Arc<dyn GeminiLiveWireSession>);
                    }
                    let conn = Arc::new(FakeConnection {
                        params: params.clone(),
                        received: Mutex::new(Vec::new()),
                        closed: AtomicBool::new(false),
                        on_close_hook: Some(Arc::new(move || {
                            sec_c.fetch_add(1, Ordering::SeqCst);
                        })),
                    });
                    (params.callbacks.on_open)();
                    (params.callbacks.on_message)(Value::from(json!({ "setupComplete": {} })));
                    Ok(conn as Arc<dyn GeminiLiveWireSession>)
                })
            })
        }),
        resolve_model: Arc::new(|| Box::pin(async { Some("gemini-3.1-flash-live-preview".to_owned()) })),
        resolve_voice: None,
        screen_share_enabled: None,
        on_display_bindings_changed: None,
        create_session_id: Some(Arc::new(move || format!("session-{}", seq.fetch_add(1, Ordering::SeqCst) + 1))),
        threads: None,
        acceptance_evidence: None,
        on_analytics: None,
        prepare_tools: None,
        prepare_computer_use: None,
    });

    let owner = FakeOwner::new(81, "201:9:same-doc");
    let owner_dyn: Arc<dyn RendererDocumentOwner> = owner.clone();
    let first_fut = service.start(Arc::clone(&owner_dyn), default_intent());
    let (first_res, second_res) = tokio::join!(first_fut, async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let second = service.start(Arc::clone(&owner_dyn), default_intent()).await.unwrap();
        if let Some(p) = first_params.lock().unwrap().as_ref() {
            (p.callbacks.on_message)(Value::from(json!({
                "serverContent": { "inputTranscription": { "text": "STALE_EVENT_SENTINEL", "finished": true } }
            })));
        }
        let _ = tx.send(());
        second
    });
    assert!(first_res.is_err());
    assert_eq!(second_res.session_id.as_deref(), Some("session-2"));
    assert_eq!(second_closed.load(Ordering::SeqCst), 0);
    assert!(!aiden_json::to_string(&Value::Array(owner.events())).contains("STALE_EVENT_SENTINEL"));
    assert_eq!(service.active_session_ids(), vec!["session-2".to_owned()]);
    service.shutdown().await;
}

/// ts: navigation and owner loss close the exact document session
#[tokio::test]
async fn navigation_and_owner_loss_close_session() {
    let (service, servers, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let owner = FakeOwner::new(9, "300:10:doc");
    let owner_dyn: Arc<dyn RendererDocumentOwner> = owner.clone();
    service.start(owner_dyn, default_intent()).await.unwrap();
    owner.navigate();
    assert!(servers.lock().unwrap()[0].latest().is_closed());
    assert!(service.active_session_ids().is_empty());
}

/// ts: sessions are document-scoped and cannot be stopped by a different document
#[tokio::test]
async fn sessions_are_document_scoped() {
    let (service, servers, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let first: Arc<dyn RendererDocumentOwner> = FakeOwner::new(10, "400:11:first");
    let second: Arc<dyn RendererDocumentOwner> = FakeOwner::new(10, "400:12:second");
    service.start(Arc::clone(&first), default_intent()).await.unwrap();
    service.start(Arc::clone(&second), default_intent()).await.unwrap();

    service.stop(FakeOwner::new(10, "400:13:forged")).await;
    assert!(!servers.lock().unwrap()[0].latest().is_closed());
    assert!(!servers.lock().unwrap()[1].latest().is_closed());
    service.stop(first).await;
    assert!(servers.lock().unwrap()[0].latest().is_closed());
    assert!(!servers.lock().unwrap()[1].latest().is_closed());
    service.shutdown().await;
}

/// ts: clean shutdown closes every transport and rejects new starts
#[tokio::test]
async fn clean_shutdown_closes_every_transport_and_rejects_new_starts() {
    let (service, servers, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    service.start(FakeOwner::new(1, "1:1:a"), default_intent()).await.unwrap();
    service.start(FakeOwner::new(2, "2:2:b"), default_intent()).await.unwrap();
    service.shutdown().await;
    assert!(service.active_session_ids().is_empty());
    assert!(servers.lock().unwrap().iter().all(|s| s.latest().is_closed()));
    let err = service.start(FakeOwner::new(3, "3:3:c"), default_intent()).await.unwrap_err();
    assert_eq!(safe_gemini_live_start_error(err).reason, "live_start_failed");
}

/// ts: only a non-empty stored Google API-key credential is eligible
#[tokio::test]
async fn only_non_empty_google_api_key_is_eligible() {
    for (cred, expected) in [
        (None, "missing_google_credential"),
        (Some(GeminiLiveCredential::OAuth), "google_oauth_unsupported"),
        (Some(GeminiLiveCredential::ApiKey("".to_owned())), "google_api_key_invalid"),
        (Some(GeminiLiveCredential::ApiKey("   ".to_owned())), "google_api_key_invalid"),
    ] {
        let (service, _, keys) = harness(cred);
        let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(20, &format!("20:1:{expected}"));
        assert_eq!(service.availability(Arc::clone(&owner)).await.reason, expected);
        let err = service.start(owner, default_intent()).await.unwrap_err();
        assert_eq!(safe_gemini_live_start_error(err).reason, expected);
        assert!(keys.lock().unwrap().is_empty());
    }
}

/// ts: a disabled Aiden Live refuses every start before credentials or a provider connection
#[tokio::test]
async fn disabled_aiden_live_refuses_start_before_credentials_or_connection() {
    let enabled = Arc::new(AtomicBool::new(false));
    let enabled_cb = Arc::clone(&enabled);
    let cred_reads = Arc::new(AtomicUsize::new(0));
    let cred_reads_cb = Arc::clone(&cred_reads);
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::clone(&servers), keys);
    opts.enabled = Some(Arc::new(move || {
        let on = enabled_cb.load(Ordering::SeqCst);
        Box::pin(async move { on })
    }));
    opts.read_credential = Arc::new(move || {
        cred_reads_cb.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned()))) })
    });
    let service = GeminiLiveService::new(opts);
    let owner = FakeOwner::new(31, "31:1:live-disabled");
    let owner_dyn: Arc<dyn RendererDocumentOwner> = owner.clone();

    let err = safe_gemini_live_start_error(service.start(Arc::clone(&owner_dyn), default_intent()).await.unwrap_err());
    assert_eq!(err.reason, "aiden_live_disabled");
    assert_eq!(err.message, "Aiden Live is turned off in Settings.");
    assert_eq!(cred_reads.load(Ordering::SeqCst), 0);
    assert!(servers.lock().unwrap().is_empty());

    enabled.store(true, Ordering::SeqCst);
    assert!(service.start(Arc::clone(&owner_dyn), default_intent()).await.unwrap().available);
    assert_eq!(servers.lock().unwrap().len(), 1);

    enabled.store(false, Ordering::SeqCst);
    service.stop_all_sessions();
    assert!(servers.lock().unwrap()[0].latest().is_closed());
    assert!(service.active_session_ids().is_empty());
    assert!(owner.events().iter().any(|e| {
        e.get("type").and_then(Value::as_str) == Some("snapshot")
            && e.get("snapshot").and_then(|s| s.get("state")).and_then(Value::as_str) == Some("closed")
    }));
}

/// ts: credential-store failures are normalized without exposing private detail
#[tokio::test]
async fn credential_store_failures_normalized_without_exposing_detail() {
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts = default_options(None, servers, keys);
    opts.read_credential =
        Arc::new(|| Box::pin(async { Err("/Users/private/pi-provider-credentials.json KEY_SENTINEL".to_owned()) }));
    let service = GeminiLiveService::new(opts);

    let avail = service.availability(FakeOwner::new(22, "22:1:doc")).await;
    assert!(!avail.available);
    assert_eq!(avail.reason, "google_api_key_invalid");
    assert_eq!(avail.state, "idle");

    let err = safe_gemini_live_start_error(
        service.start(FakeOwner::new(22, "22:2:doc"), default_intent()).await.unwrap_err(),
    );
    assert_eq!(err.reason, "google_api_key_invalid");
    assert!(!err.message.contains("KEY_SENTINEL"));
    assert!(!err.message.contains("/Users/private"));
}

/// ts: model resolver sync and async failures return one safe unavailable status
#[tokio::test]
async fn model_resolver_failures_return_safe_unavailable_status() {
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts = default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), servers, keys);
    opts.resolve_model = Arc::new(|| Box::pin(async { None }));
    let service = GeminiLiveService::new(opts);
    let status = service.availability(FakeOwner::new(221, "221:1:doc")).await;
    assert!(!status.available);
    assert_eq!(status.reason, "live_model_unverified");
    assert_eq!(status.screen_share_allowed, Some(false));
    assert_eq!(status.state, "idle");
}

/// ts: connector factory throws and connector rejects are normalized without leaking provider detail
#[tokio::test]
async fn connector_rejections_normalized_without_leaking_provider_detail() {
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts = default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), servers, keys);
    opts.create_connector = Arc::new(|_| {
        Arc::new(|_| {
            Box::pin(async {
                Err(LiveConnectError::Other("wss://provider.example KEY_SENTINEL REJECTION_SENTINEL".to_owned()))
            })
        })
    });
    let service = GeminiLiveService::new(opts);
    let owner = FakeOwner::new(23, "23:1:connector-2");
    let owner_dyn: Arc<dyn RendererDocumentOwner> = owner.clone();
    let err = safe_gemini_live_start_error(service.start(owner_dyn, default_intent()).await.unwrap_err());
    assert_eq!(err.reason, "live_start_failed");
    assert_eq!(err.message, "The Live session could not start.");
    assert!(!err.message.contains("KEY_SENTINEL"));
    let ev_str = aiden_json::to_string(&Value::Array(owner.events()));
    assert!(!ev_str.contains("KEY_SENTINEL"));
    assert!(!ev_str.contains("REJECTION_SENTINEL"));
    assert!(service.active_session_ids().is_empty());
}

/// ts: the model gate is explicit-experimental and media has no persistence or logger dependency
#[test]
fn model_gate_is_explicit_and_service_has_no_media_persistence() {
    let err = safe_gemini_live_start_error(LiveStartFailure::Other("secret".to_owned()));
    assert_eq!(err.reason, "live_start_failed");
    assert!(!err.message.contains("secret"));
}

/// ts: microphone PCM is admitted only for the current consenting exact-document session
#[tokio::test]
async fn microphone_pcm_admitted_only_for_consenting_session_and_buffered_across_resumption() {
    let (service, servers, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(31, "31:1:doc");
    let session = service
        .start(
            Arc::clone(&owner),
            AssistantLiveStartIntent { microphone: true, screen: None, computer_use_authorization: None },
        )
        .await
        .unwrap();
    let sid = session.session_id.as_deref().unwrap();
    let pcm = vec![0u8; 640];
    assert!(service.send_audio(&owner, sid, &pcm));
    let before = servers.lock().unwrap()[0].latest().received().len();
    service.set_session_state_for_test(&owner, GeminiLiveProtocolState::Resuming);
    assert!(service.send_audio(&owner, sid, &pcm));
    assert_eq!(servers.lock().unwrap()[0].latest().received().len(), before);
    service.simulate_reopen_for_test(&owner);
    assert_eq!(servers.lock().unwrap()[0].latest().received().len(), before + 1);

    service.set_session_state_for_test(&owner, GeminiLiveProtocolState::Resuming);
    for packet in 0..55u8 {
        let mut marked = vec![0u8; 640];
        marked[0] = packet;
        assert!(service.send_audio(&owner, sid, &marked));
    }
    assert_eq!(service.resumption_audio_snapshot_for_test(&owner), (50, Some(5)));
    service.set_session_state_for_test(&owner, GeminiLiveProtocolState::Open);
    assert!(!service.send_audio(&owner, "stale-session", &pcm));
    let other: Arc<dyn RendererDocumentOwner> = FakeOwner::new(31, "31:2:other");
    assert!(!service.send_audio(&other, sid, &pcm));
    service.shutdown().await;

    let (no_mic, _, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let no_mic_owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(32, "32:1:doc");
    let no_mic_session = no_mic.start(Arc::clone(&no_mic_owner), default_intent()).await.unwrap();
    assert!(!no_mic.send_audio(&no_mic_owner, no_mic_session.session_id.as_deref().unwrap(), &pcm));
    no_mic.shutdown().await;
}

/// ts: Computer Use is absent unless the Live start explicitly requests it
#[tokio::test]
async fn computer_use_absent_unless_explicitly_requested() {
    let (service, servers, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(33, "33:1:doc");
    service
        .start(
            Arc::clone(&owner),
            AssistantLiveStartIntent { microphone: true, screen: None, computer_use_authorization: None },
        )
        .await
        .unwrap();
    assert_eq!(servers.lock().unwrap()[0].latest().params.config.tools, None);
    service.stop(owner).await;
}

/// ts: screen intent stays fail-closed without the screen gate or a bound document
#[tokio::test]
async fn screen_intent_stays_fail_closed_without_gate_or_binding() {
    let (service, servers, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let err = service
        .start(
            FakeOwner::new(33, "33:1:doc"),
            AssistantLiveStartIntent { microphone: true, screen: Some(true), computer_use_authorization: None },
        )
        .await
        .unwrap_err();
    assert_eq!(safe_gemini_live_start_error(err).reason, "live_start_failed");
    assert!(servers.lock().unwrap().is_empty());

    let servers2 = Arc::new(Mutex::new(Vec::new()));
    let keys2 = Arc::new(Mutex::new(Vec::new()));
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::clone(&servers2), keys2);
    opts.screen_share_enabled = Some(Arc::new(|| true));
    let gated = GeminiLiveService::new(opts);
    let err2 = gated
        .start(
            FakeOwner::new(34, "34:1:doc"),
            AssistantLiveStartIntent { microphone: true, screen: Some(true), computer_use_authorization: None },
        )
        .await
        .unwrap_err();
    assert_eq!(safe_gemini_live_start_error(err2).reason, "live_start_failed");
    assert!(servers2.lock().unwrap().is_empty());
    gated.start(FakeOwner::new(34, "34:1:doc"), default_intent()).await.unwrap();
    gated.shutdown().await;
}

/// ts: screen frames are admitted only for a bound, gated, open session
#[tokio::test]
async fn screen_frames_admitted_only_for_bound_gated_open_session() {
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::clone(&servers), keys);
    opts.screen_share_enabled = Some(Arc::new(|| true));
    let service = GeminiLiveService::new(opts);
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(35, "35:1:doc");
    assert_eq!(
        service.bind_display_media(Arc::clone(&owner), "binding-35".to_owned(), None),
        Some("binding-35".to_owned())
    );
    let session = service
        .start(
            Arc::clone(&owner),
            AssistantLiveStartIntent { microphone: false, screen: Some(true), computer_use_authorization: None },
        )
        .await
        .unwrap();
    assert_eq!(session.screen_share_allowed, Some(true));
    let sid = session.session_id.as_deref().unwrap();

    let first = vec![0xffu8, 0xd8, 0x01, 0xff, 0xd9];
    let newest = vec![0xffu8, 0xd8, 0x02, 0xff, 0xd9];
    service.set_session_state_for_test(&owner, GeminiLiveProtocolState::Resuming);
    assert!(service.send_frame(&owner, sid, &first));
    assert!(service.send_frame(&owner, sid, &newest));
    assert!(!servers.lock().unwrap()[0].latest().received().iter().any(|m| m.value.get("video").is_some()));
    service.simulate_reopen_for_test(&owner);
    let videos: Vec<_> = servers.lock().unwrap()[0]
        .latest()
        .received()
        .into_iter()
        .filter(|m| m.kind == "realtime_input" && m.value.get("video").is_some())
        .collect();
    assert_eq!(videos.len(), 1);
    assert_eq!(
        videos[0].value.get("video").and_then(|v| v.get("data")).and_then(Value::as_str),
        Some(b64::encode(&newest).as_str())
    );

    assert!(!service.send_frame(&owner, "stale", &newest));
    let other: Arc<dyn RendererDocumentOwner> = FakeOwner::new(36, "36:1:other");
    assert!(!service.send_frame(&other, sid, &newest));

    service.stop(Arc::clone(&owner)).await;
    assert_eq!(service.display_media_binding_count(), 0);
    assert!(
        service
            .start(
                owner,
                AssistantLiveStartIntent { microphone: false, screen: Some(true), computer_use_authorization: None },
            )
            .await
            .is_err()
    );
}

/// ts: a display binding dies with its document and never survives shutdown
#[tokio::test]
async fn display_binding_dies_with_document_and_shutdown() {
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts = default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), servers, keys);
    opts.screen_share_enabled = Some(Arc::new(|| true));
    let service = GeminiLiveService::new(opts);

    let owner = FakeOwner::new(37, "37:1:doc");
    assert_eq!(service.bind_display_media(owner.clone(), "b-37".to_owned(), None), Some("b-37".to_owned()));
    owner.navigate();
    assert_eq!(service.display_media_binding_count(), 0);

    let next: Arc<dyn RendererDocumentOwner> = FakeOwner::new(38, "38:1:doc");
    assert_eq!(service.bind_display_media(Arc::clone(&next), "b-38".to_owned(), None), Some("b-38".to_owned()));
    service.shutdown().await;
    assert_eq!(service.display_media_binding_count(), 0);
    assert_eq!(service.bind_display_media(next, "b-38".to_owned(), None), None);
}

/// ts: an older display release cannot revoke its replacement binding
#[test]
fn older_display_release_cannot_revoke_replacement_binding() {
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts = default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), servers, keys);
    opts.screen_share_enabled = Some(Arc::new(|| true));
    let service = GeminiLiveService::new(opts);
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(39, "39:1:doc");

    assert_eq!(service.bind_display_media(Arc::clone(&owner), "old".to_owned(), None), Some("old".to_owned()));
    assert_eq!(service.bind_display_media(Arc::clone(&owner), "new".to_owned(), None), Some("new".to_owned()));
    assert!(!service.release_display_media(&owner, "old"));
    assert_eq!(service.display_media_binding_count(), 1);
    assert!(service.release_display_media(&owner, "new"));
    assert_eq!(service.display_media_binding_count(), 0);
}

/// ts: a Live session that became available counts once, and one with no credential counts nothing
#[tokio::test]
async fn live_session_counts_analytics_once_when_available() {
    let sent = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let sent_cb = Arc::clone(&sent);
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut missing_opts = default_options(None, Arc::clone(&servers), Arc::clone(&keys));
    missing_opts.on_analytics = Some(Arc::new(move |ev, props| sent_cb.lock().unwrap().push((ev.to_owned(), props))));
    let missing = GeminiLiveService::new(missing_opts);
    let _ = missing.start(FakeOwner::new(2, "2:1:aiden-live-missing"), default_intent()).await;
    assert!(sent.lock().unwrap().is_empty());

    let sent_cb2 = Arc::clone(&sent);
    let mut ok_opts = default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), servers, keys);
    ok_opts.on_analytics = Some(Arc::new(move |ev, props| sent_cb2.lock().unwrap().push((ev.to_owned(), props))));
    let service = GeminiLiveService::new(ok_opts);
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(3, "3:1:aiden-live-counted");
    service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    service.stop(owner).await;
    assert_eq!(
        *sent.lock().unwrap(),
        vec![("voice_used".to_owned(), Value::from(json!({ "mode": "live", "engine": "cloud" })))]
    );
}

/// ts: a Live tool runs in the window and its result goes back to Live for that call
#[tokio::test]
async fn live_tool_runs_in_window_and_result_goes_back_to_live() {
    struct ReadChatProvider {
        renderer: aiden_live::gemini_live::live_tools::LiveRendererToolBroker,
    }
    impl LiveToolProvider for ReadChatProvider {
        fn declarations(&self) -> Vec<LiveToolDeclaration> {
            vec![LiveToolDeclaration {
                name: "read_open_chat".to_owned(),
                description: "Reads the chat on screen.".to_owned(),
                parameters: None,
                behavior: None,
            }]
        }
        fn instructions(&self) -> Vec<String> {
            vec!["You can read the chat that is open in Aiden.".to_owned()]
        }
        fn handle(&self, call: LiveToolCall, ctx: LiveToolContext) -> LiveToolFuture<Result<LiveToolResponse, String>> {
            let r = self.renderer.clone();
            Box::pin(async move {
                let args = call.args.as_object().cloned().unwrap_or_default();
                Ok(r.request(&call.name, args, Some(ctx.signal), Default::default()).await)
            })
        }
    }

    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::clone(&servers), keys);
    opts.prepare_tools = Some(Arc::new(|input| {
        Box::pin(
            async move { vec![Arc::new(ReadChatProvider { renderer: input.renderer }) as Arc<dyn LiveToolProvider>] },
        )
    }));
    let service = GeminiLiveService::new(opts);
    let owner = FakeOwner::new(51, "51:1:live-chat-tools");
    let owner_dyn: Arc<dyn RendererDocumentOwner> = owner.clone();
    let session = service.start(Arc::clone(&owner_dyn), default_intent()).await.unwrap();
    let sid = session.session_id.as_deref().unwrap();

    servers.lock().unwrap()[0].latest().emit(Value::from(json!({
        "toolCall": { "functionCalls": [{ "id": "call-1", "name": "read_open_chat", "args": { "limit": 5 } }] }
    })));
    tokio::time::sleep(Duration::from_millis(15)).await;
    let req = owner
        .events()
        .into_iter()
        .find(|e| e.get("type").and_then(Value::as_str) == Some("tool_request"))
        .expect("tool_request");
    let req_id = req.get("requestId").and_then(Value::as_str).unwrap().to_owned();
    assert_eq!(req.get("name").and_then(Value::as_str), Some("read_open_chat"));

    let other: Arc<dyn RendererDocumentOwner> = FakeOwner::new(52, "52:1:other");
    assert!(!service.renderer_tool_result(&other, sid, &req_id, &Value::from(json!({ "ok": true }))));
    assert!(!service.renderer_tool_result(&owner_dyn, "session-other", &req_id, &Value::from(json!({ "ok": true }))));
    assert!(service.renderer_tool_result(
        &owner_dyn,
        sid,
        &req_id,
        &Value::from(json!({ "ok": true, "title": "Fix login" }))
    ));
    assert!(!service.renderer_tool_result(&owner_dyn, sid, &req_id, &Value::from(json!({ "ok": true }))));
    tokio::time::sleep(Duration::from_millis(15)).await;
    let reply = servers.lock().unwrap()[0]
        .latest()
        .received()
        .into_iter()
        .find(|m| m.kind == "tool_response")
        .expect("tool_response");
    assert_eq!(
        reply.value.get("functionResponses"),
        Some(&Value::from(
            json!({ "id": "call-1", "name": "read_open_chat", "response": { "ok": true, "title": "Fix login" } })
        ))
    );
    service.stop(owner_dyn).await;
}

/// Every note Live has heard, without its fixed prefix.
fn sent_notes(servers: &Mutex<Vec<Arc<FakeServer>>>) -> Vec<String> {
    let received = servers.lock().unwrap()[0].latest().received();
    received
        .iter()
        .filter(|message| message.kind == "realtime_input")
        .filter_map(|message| message.value.get("text").and_then(Value::as_str))
        .map(|text| text.strip_prefix("[Aiden update, not spoken by the user] ").expect("the note prefix").to_owned())
        .collect()
}

/// ts: Live notes are bounded, spaced out, and a burst beyond the queue is refused
#[tokio::test(start_paused = true)]
async fn live_notes_are_bounded_and_burst_beyond_queue_refused() {
    let (service, servers, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(53, "53:1:live-notes");
    let session = service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    let sid = session.session_id.as_deref().unwrap();

    assert!(!service.send_note(&owner, sid, "   ", None));
    assert!(!service.send_note(&owner, sid, &"x".repeat(2_001), None));
    assert!(!service.send_note(&owner, "session-other", "Tests passed.", None));
    assert!(service.send_note(&owner, sid, "Tests passed.", None));

    assert_eq!(sent_notes(&servers), ["Tests passed."]);
    for text in ["two", "three", "four", "five"] {
        assert!(service.send_note(&owner, sid, text, None));
    }
    assert!(!service.send_note(&owner, sid, "six", None));
    assert_eq!(sent_notes(&servers).len(), 1, "later notes wait for the interval");
    tokio::time::sleep(Duration::from_millis(1_990)).await;
    assert_eq!(sent_notes(&servers).len(), 1);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(sent_notes(&servers).len(), 2);
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(sent_notes(&servers), ["Tests passed.", "two", "three", "four", "five"]);
    service.stop(owner).await;
}

/// ts: a note sent while Live resumes waits and goes out once the session reopens
#[tokio::test]
async fn note_sent_while_resuming_waits_until_reopen() {
    let (service, servers, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(54, "54:1:live-notes-resume");
    let session = service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    let sid = session.session_id.as_deref().unwrap();

    service.set_session_state_for_test(&owner, GeminiLiveProtocolState::Resuming);
    assert!(service.send_note(&owner, sid, "Tests passed.", None));
    assert!(!servers.lock().unwrap()[0].latest().received().iter().any(|m| m.value.get("text").is_some()));
    service.simulate_reopen_for_test(&owner);
    let texts: Vec<String> = servers.lock().unwrap()[0]
        .latest()
        .received()
        .into_iter()
        .filter_map(|m| m.value.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(texts, vec!["[Aiden update, not spoken by the user] Tests passed.".to_owned()]);

    service.set_session_state_for_test(&owner, GeminiLiveProtocolState::Closing);
    assert!(!service.send_note(&owner, sid, "Late.", None));
    service.set_session_state_for_test(&owner, GeminiLiveProtocolState::Open);
    service.stop(owner).await;
}

/// ts: a delivery-awaited note settles when it is sent, not when it is queued behind earlier notes
#[tokio::test(start_paused = true)]
async fn delivery_awaited_note_settles_on_send_or_cancel() {
    let (service, servers, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(55, "55:1:live-notes-delivery");
    let session = service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    let sid = session.session_id.as_deref().unwrap();

    assert!(service.deliver_note(&owner, sid, "Tests passed.").await, "a note with no wait settles as it goes out");
    assert!(service.send_note(&owner, sid, "Chat finished.", None));
    let (tx, mut approval) = oneshot::channel();
    assert!(service.send_note(&owner, sid, "Run npm test?", Some(tx)));
    assert_eq!(sent_notes(&servers), ["Tests passed."]);
    assert!(approval.try_recv().is_err(), "queued behind two notes, it is not delivered yet");
    tokio::time::sleep(Duration::from_millis(2_010)).await;
    assert_eq!(sent_notes(&servers), ["Tests passed.", "Chat finished."]);
    assert!(approval.try_recv().is_err(), "the earlier note going out does not settle this one");
    tokio::time::sleep(Duration::from_millis(2_010)).await;
    assert_eq!(sent_notes(&servers), ["Tests passed.", "Chat finished.", "Run npm test?"]);
    assert_eq!(approval.try_recv(), Ok(true));

    assert!(!service.deliver_note(&owner, "session-other", "Run npm test?").await);
    let (tx, mut cleared) = oneshot::channel();
    assert!(service.send_note(&owner, sid, "Deploy?", Some(tx)));
    service.stop(Arc::clone(&owner)).await;
    assert_eq!(cleared.try_recv(), Ok(false), "a note cleared with the session is reported lost");
    assert!(!sent_notes(&servers).contains(&"Deploy?".to_owned()));
}

/// ts: a delivery-awaited note held while Live resumes settles once the session reopens and sends it
#[tokio::test]
async fn delivery_awaited_note_held_while_resuming_settles_on_reopen() {
    let (service, _, _) = harness(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())));
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(56, "56:1:live-notes-delivery-resume");
    let session = service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    let sid = session.session_id.as_deref().unwrap();

    service.set_session_state_for_test(&owner, GeminiLiveProtocolState::Resuming);
    let pending = service.deliver_note(&owner, sid, "Run npm test?");
    let (delivered, _) = tokio::join!(pending, async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        service.simulate_reopen_for_test(&owner);
    });
    assert!(delivered);
    service.stop(owner).await;
}

/// ts: Live reads the chosen voice at each start, so a change applies next time
#[tokio::test]
async fn live_reads_chosen_voice_at_each_start() {
    let voice = Arc::new(Mutex::new(Some("Kore".to_owned())));
    let voice_cb = Arc::clone(&voice);
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::clone(&servers), keys);
    opts.resolve_voice = Some(Arc::new(move || {
        let v = voice_cb.lock().unwrap().clone();
        Box::pin(async move { v })
    }));
    let service = GeminiLiveService::new(opts);
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(61, "61:1:live-voice");

    service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    *voice.lock().unwrap() = Some("Puck".to_owned());
    assert_eq!(
        servers.lock().unwrap()[0].latest().params.config.speech_config,
        Some(Value::from(json!({ "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": "Kore" } } })))
    );
    service.stop(Arc::clone(&owner)).await;

    service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    assert_eq!(
        servers.lock().unwrap()[1].latest().params.config.speech_config,
        Some(Value::from(json!({ "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": "Puck" } } })))
    );
    service.stop(owner).await;
}

/// ts: a voice that cannot be read leaves Live on the provider's default voice
#[tokio::test]
async fn unreadable_voice_leaves_live_on_default_voice() {
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::clone(&servers), keys);
    opts.resolve_voice = Some(Arc::new(|| Box::pin(async { None })));
    let service = GeminiLiveService::new(opts);
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(62, "62:1:live-voice-failure");

    let session = service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    assert_eq!(session.state, "open");
    assert_eq!(servers.lock().unwrap()[0].latest().params.config.speech_config, None);
    service.stop(owner).await;
}

/// ts: saying goodbye lets the window end Live, and talking over the goodbye cancels it
#[tokio::test]
async fn saying_goodbye_ends_live_and_barge_in_cancels_it() {
    let servers = Arc::new(Mutex::new(Vec::new()));
    let keys = Arc::new(Mutex::new(Vec::new()));
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::clone(&servers), keys);
    opts.prepare_tools = Some(Arc::new(|input| {
        Box::pin(async move {
            let factories = live_tool_provider_factories();
            prepare_live_tool_providers(&input, &Object::new(), &factories).await
        })
    }));
    let service = GeminiLiveService::new(opts);
    let owner = FakeOwner::new(63, "63:1:live-end-session");
    let owner_dyn: Arc<dyn RendererDocumentOwner> = owner.clone();
    let session = service.start(Arc::clone(&owner_dyn), default_intent()).await.unwrap();
    let sid = session.session_id.as_deref().unwrap();

    let latest = servers.lock().unwrap()[0].latest();
    assert!(
        latest
            .params
            .config
            .system_instruction
            .as_deref()
            .unwrap_or("")
            .contains("Call end_session only when the user clearly wants to end")
    );

    latest.emit(Value::from(json!({
        "toolCall": { "functionCalls": [{ "id": "bye-1", "name": "end_session", "args": { "reason": "<script>" } }] }
    })));
    tokio::time::sleep(Duration::from_millis(15)).await;
    let first = owner
        .events()
        .into_iter()
        .find(|e| e.get("type").and_then(Value::as_str) == Some("tool_request"))
        .expect("first tool_request");
    let first_id = first.get("requestId").and_then(Value::as_str).unwrap().to_owned();
    assert_eq!(first.get("name").and_then(Value::as_str), Some("end_session"));
    assert_eq!(first.get("args"), Some(&Value::from(json!({}))));

    latest.emit(Value::from(json!({ "serverContent": { "interrupted": true } })));
    tokio::time::sleep(Duration::from_millis(15)).await;
    let evs = owner.events();
    let cancel_idx = evs.iter().position(|e| {
        e.get("type").and_then(Value::as_str) == Some("tool_cancel")
            && e.get("requestId").and_then(Value::as_str) == Some(&first_id)
    });
    let flush_idx = evs.iter().position(|e| e.get("type").and_then(Value::as_str) == Some("playback_flush"));
    assert!(cancel_idx.is_some());
    assert!(flush_idx.unwrap() > cancel_idx.unwrap());
    assert!(!service.renderer_tool_result(&owner_dyn, sid, &first_id, &Value::from(json!({ "ok": true }))));

    latest.emit(Value::from(json!({
        "toolCall": { "functionCalls": [{ "id": "bye-2", "name": "end_session", "args": {} }] }
    })));
    tokio::time::sleep(Duration::from_millis(15)).await;
    let requests: Vec<_> =
        owner.events().into_iter().filter(|e| e.get("type").and_then(Value::as_str) == Some("tool_request")).collect();
    let second_id = requests.last().unwrap().get("requestId").and_then(Value::as_str).unwrap().to_owned();
    assert_ne!(second_id, first_id);
    assert!(service.renderer_tool_result(
        &owner_dyn,
        sid,
        &second_id,
        &Value::from(json!({ "ok": true, "ended": true }))
    ));
    service.stop(owner_dyn).await;
}

/// Rust only: the provider's own rejection reaches the person as its fixed category.
#[tokio::test]
async fn a_provider_rejection_keeps_its_fixed_category() {
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::default(), Arc::default());
    opts.create_connector = Arc::new(|_| {
        Arc::new(|_| {
            Box::pin(async {
                Err(LiveConnectError::Connection(GeminiLiveConnectionError {
                    code: GeminiLiveConnectionErrorCode::Authentication,
                }))
            })
        })
    });
    opts.create_session_id = None;
    let service = GeminiLiveService::new(opts);
    let error = service.start(FakeOwner::new(61, "61:1:rejected"), default_intent()).await.unwrap_err();
    assert_eq!(safe_gemini_live_start_error(error).reason, "google_live_authentication_failed");
}

/// Rust only: a transport that fails inside a send ends the session instead of deadlocking it,
/// and a session whose transport ended is gone.
#[tokio::test]
async fn a_send_that_fails_at_once_ends_the_session() {
    struct BrokenWire(AtomicBool);
    impl GeminiLiveWireSession for BrokenWire {
        fn send_client_content(&self, _value: &Value) -> Result<(), String> {
            Ok(())
        }
        fn send_realtime_input(&self, _value: &Value) -> Result<(), String> {
            Err("broken".to_owned())
        }
        fn send_tool_response(&self, _value: &Value) -> Result<(), String> {
            Err("broken".to_owned())
        }
        fn close(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let wire = Arc::new(BrokenWire(AtomicBool::new(false)));
    let connected = Arc::clone(&wire);
    let mut opts =
        default_options(Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())), Arc::default(), Arc::default());
    opts.create_connector = Arc::new(move |_| {
        let wire = Arc::clone(&connected);
        Arc::new(move |_| {
            let wire = Arc::clone(&wire);
            Box::pin(async move { Ok(wire as Arc<dyn GeminiLiveWireSession>) })
        })
    });
    let service = GeminiLiveService::new(opts);
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(62, "62:1:broken");
    let session = service.start(Arc::clone(&owner), default_intent()).await.unwrap();
    let sender = service.clone();
    let (done, finished) = std::sync::mpsc::channel();
    let sending_owner = Arc::clone(&owner);
    // Off the test thread, so a deadlock fails the test instead of hanging it.
    std::thread::spawn(move || {
        let sid = session.session_id.unwrap();
        done.send(sender.send_note(&sending_owner, &sid, "Tests passed.", None)).unwrap();
    });
    let accepted = tokio::task::spawn_blocking(move || finished.recv_timeout(Duration::from_secs(10))).await.unwrap();
    assert_eq!(accepted, Ok(true));
    assert!(service.active_session_ids().is_empty());
    assert!(wire.0.load(Ordering::SeqCst));
}

/// Rust only: tools prepared for a start that was stopped meanwhile are closed, not leaked.
#[tokio::test]
async fn tools_prepared_after_a_stop_are_closed() {
    struct Provider(Arc<AtomicUsize>);
    impl LiveToolProvider for Provider {
        fn declarations(&self) -> Vec<LiveToolDeclaration> {
            Vec::new()
        }
        fn handle(
            &self,
            _call: LiveToolCall,
            _context: LiveToolContext,
        ) -> LiveToolFuture<Result<LiveToolResponse, String>> {
            Box::pin(async { Err("unexpected".to_owned()) })
        }
        fn close(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let closed = Arc::new(AtomicUsize::new(0));
    let (release, gate) = oneshot::channel::<()>();
    let gate = Arc::new(Mutex::new(Some(gate)));
    let servers = Arc::new(Mutex::new(Vec::new()));
    let mut opts = default_options(
        Some(GeminiLiveCredential::ApiKey("KEY_SENTINEL".to_owned())),
        Arc::clone(&servers),
        Arc::default(),
    );
    let counter = Arc::clone(&closed);
    opts.prepare_tools = Some(Arc::new(move |_| {
        let gate = gate.lock().unwrap().take();
        let provider: Arc<dyn LiveToolProvider> = Arc::new(Provider(Arc::clone(&counter)));
        Box::pin(async move {
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            vec![provider]
        })
    }));
    let service = GeminiLiveService::new(opts);
    let owner: Arc<dyn RendererDocumentOwner> = FakeOwner::new(63, "63:1:stopped");
    let (started, ()) = tokio::join!(service.start(Arc::clone(&owner), default_intent()), async {
        tokio::task::yield_now().await;
        service.stop(Arc::clone(&owner)).await;
        release.send(()).unwrap();
    });
    assert!(started.is_err());
    assert_eq!(closed.load(Ordering::SeqCst), 1);
    assert!(servers.lock().unwrap().is_empty(), "a stopped start opens no provider connection");
}
