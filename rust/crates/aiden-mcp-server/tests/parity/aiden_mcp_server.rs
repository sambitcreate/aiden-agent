//! port-of: main/services/aiden-mcp-server.test.ts
//!
//! A real Remote registry, chat service and stream service behind a real MCP listener on
//! loopback. Only the model run is fake: it either answers at once or stays running until the
//! test finishes it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreOptions, NewChat};
use aiden_json::json as ajson;
use aiden_mcp_server::AidenMcpAccessLevel::{Read, Supervised};
use aiden_mcp_server::tools::{AnalyticsReport, BoxFuture};
use aiden_mcp_server::{
    AIDEN_MCP_BODY_LIMIT, AidenMcpApp, AidenMcpHost, AidenMcpHostOptions, AidenMcpLimits, AidenMcpProvenanceLog,
    AidenMcpServerProblem, AidenMcpServices, AidenMcpToolDependencies, AidenMcpToolRunner, McpError,
    McpPendingApproval, McpResult, McpStreamStatus, RecordedTarget, RegistryMcpStateStore, RemoteMcpServices,
};
use aiden_remote_crypto::{CryptoError, RandomSource};
use aiden_remote_host::HostResult;
use aiden_remote_host::ports::{ModelsPort, WorkspacesPort};
use aiden_remote_host::revocation::{DeviceResource, RevocationResources, revoke_runtime_device};
use aiden_remote_host::state::{
    BotsSupported, DeviceType, IssueDeviceInput, StateDependencies, StateRegistry, StateStorage, create_default_state,
};
use aiden_remote_host::streams::{StreamOptions, StreamOwner, StreamService};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::Capability;
use aiden_remote_proto::dto::ApprovalDecision;
use aiden_remote_server::chats::{ChatService, ChatServiceDeps, TurnRefusal, TurnRunner, TurnStart};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------

/// `WORKSPACES`.
fn workspaces() -> Vec<aiden_json::Value> {
    vec![
        ajson!({"id": "workspace-1", "name": "Website", "permission": "ask", "memoryEnabled": true, "hasFolder": true,
            "isManagedWorktree": false, "createdAt": "2026-11-01T00:00:00.000Z", "updatedAt": "2026-11-01T00:00:00.000Z",
            "revision": "workspace-rev-1"}),
        ajson!({"id": "no-workspace-1", "name": "Chat folder", "permission": "ask", "memoryEnabled": false,
            "hasFolder": true, "isManagedWorktree": false, "noWorkspace": true, "createdAt": "2026-11-01T00:00:00.000Z",
            "updatedAt": "2026-11-01T00:00:00.000Z", "revision": "workspace-rev-2"}),
        ajson!({"id": "assistant", "name": "Assistant", "permission": "ask", "memoryEnabled": false, "hasFolder": false,
            "isManagedWorktree": false, "createdAt": "2026-11-01T00:00:00.000Z", "updatedAt": "2026-11-01T00:00:00.000Z",
            "revision": "workspace-rev-3"}),
    ]
}

struct Workspaces;

impl WorkspacesPort for Workspaces {
    fn list(&self) -> HostResult<Vec<aiden_json::Value>> {
        Ok(workspaces())
    }
}

struct MemStorage(Mutex<aiden_json::Value>);

impl StateStorage for MemStorage {
    fn load(&self) -> BoxFut<'_, HostResult<aiden_json::Value>> {
        Box::pin(async move { Ok(self.0.lock().unwrap().clone()) })
    }
    fn save(&self, document: aiden_json::Value) -> BoxFut<'_, HostResult<()>> {
        Box::pin(async move {
            *self.0.lock().unwrap() = document;
            Ok(())
        })
    }
}

struct Deps {
    clock: Arc<AtomicI64>,
    random: AtomicU8,
}

impl StateDependencies for Deps {
    fn now(&self) -> i64 {
        self.clock.load(Ordering::SeqCst)
    }
    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        Ok(vec![self.random.fetch_add(1, Ordering::SeqCst).wrapping_add(1); size])
    }
    fn derive_credential_digest(&self, credential: String, salt: Vec<u8>) -> BoxFut<'static, HostResult<Vec<u8>>> {
        Box::pin(async move {
            let mut digest = vec![0_u8; 32];
            for (index, byte) in credential.bytes().chain(salt).enumerate() {
                digest[index % 32] = digest[index % 32].wrapping_mul(31).wrapping_add(byte);
            }
            Ok(digest)
        })
    }
}

struct CountingRandom(AtomicU64);

impl RandomSource for CountingRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        let seed = self.0.fetch_add(1, Ordering::SeqCst);
        for (index, byte) in buf.iter_mut().enumerate() {
            *byte = (seed as u8).wrapping_mul(31).wrapping_add(index as u8);
        }
        Ok(())
    }
}

struct Catalog;

impl ModelsPort for Catalog {
    fn list(&self) -> HostResult<aiden_json::Value> {
        Ok(ajson!({
            "providers": [
                {"id": "provider-1", "models": [{"id": "model-1", "thinkingLevels": ["low", "high"], "supportsImages": true}]},
                {"id": "provider-2", "models": [{"id": "model-2", "thinkingLevels": ["low", "high"], "supportsImages": true}]},
            ],
            "defaults": {"providerId": "provider-1", "modelId": "model-1"},
        }))
    }
}

struct HeldRun {
    chat_id: String,
    owner: StreamOwner,
    finished: bool,
}

/// The fake model run: answers at once, or holds until [`Fixture::finish`].
struct Runs {
    hold: bool,
    store: Arc<ChatStore>,
    held: Mutex<HashMap<String, HeldRun>>,
    cancelled: Mutex<Vec<String>>,
    settled: Mutex<Vec<(String, ApprovalDecision)>>,
    starts: AtomicUsize,
}

impl Runs {
    fn finish(&self, stream_id: &str, text: &str) {
        let mut held = self.held.lock().unwrap();
        let Some(run) = held.get_mut(stream_id) else { return };
        // A run whose owner was released (its app was disconnected) reports nothing more.
        if run.finished || run.owner.is_invalidated() {
            return;
        }
        run.finished = true;
        let message = ajson!({"id": format!("assistant-{stream_id}"), "role": "assistant", "content": text, "createdAt": 4_000.0});
        self.store
            .append_message(&run.chat_id, &message, AppendMeta { auto_title: false, ..Default::default() })
            .unwrap();
        run.owner.send("chat:done", &ajson!({"streamId": stream_id, "chat": {"messages": [message]}})).ok();
    }

    fn approval(&self, stream_id: &str, approval_id: &str) {
        let held = self.held.lock().unwrap();
        let run = held.get(stream_id).unwrap();
        run.owner
            .send(
                "chat:approval",
                &ajson!({"approvalId": approval_id, "toolCallId": format!("call-{approval_id}"), "toolName": "bash",
                    "summary": "Run the test suite"}),
            )
            .unwrap();
    }
}

struct Turns(Arc<Runs>);

impl TurnRunner for Turns {
    fn is_busy(&self, _chat_id: &str) -> bool {
        false
    }
    fn start(&self, start: TurnStart) -> BoxFut<'_, Result<(), TurnRefusal>> {
        Box::pin(async move {
            self.0.starts.fetch_add(1, Ordering::SeqCst);
            let stream_id = start.stream_id.clone();
            self.0.held.lock().unwrap().insert(
                stream_id.clone(),
                HeldRun { chat_id: start.chat_id.clone(), owner: start.owner, finished: false },
            );
            if !self.0.hold {
                self.0.finish(&stream_id, "Answer");
            }
            Ok(())
        })
    }
    fn cancel(&self, stream_id: &str, _owner: &str) -> bool {
        self.0.cancelled.lock().unwrap().push(stream_id.to_owned());
        // The model stops and reports it, as a real run does.
        let runs = Arc::clone(&self.0);
        let stream_id = stream_id.to_owned();
        tokio::spawn(async move { runs.finish(&stream_id, "Answer") });
        true
    }
    fn approve(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
        _owner: &str,
        _scope: Option<aiden_remote_proto::dto::ApprovalScope>,
    ) -> bool {
        self.0.settled.lock().unwrap().push((approval_id.to_owned(), decision));
        true
    }
}

type Gate = Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Default)]
struct Options {
    hold: bool,
    /// Awaited before a chat's provenance is recorded: between its durable create and its first turn.
    before_provenance: Option<Gate>,
    limits: Option<AidenMcpLimits>,
    unsupported: bool,
    stored: Option<aiden_json::Value>,
}

struct NoOwners;

impl DeviceResource for NoOwners {
    fn revoke_device(&self, _device_id: &str) {}
}

struct Fixture {
    registry: Arc<StateRegistry>,
    storage: Arc<MemStorage>,
    host: AidenMcpHost,
    streams: StreamService,
    store: Arc<ChatStore>,
    runs: Arc<Runs>,
    clock: Arc<AtomicI64>,
    events: Arc<Mutex<Vec<(String, Value)>>>,
    provenance: AidenMcpProvenanceLog,
    _dir: tempfile::TempDir,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

async fn harness(options: Options) -> Fixture {
    let clock = Arc::new(AtomicI64::new(1_000_000));
    let stored = options
        .stored
        .clone()
        .unwrap_or_else(|| create_default_state(&mut |size| vec![7; size], None, None).unwrap().to_value());
    let storage = Arc::new(MemStorage(Mutex::new(stored)));
    let registry = Arc::new(StateRegistry::new(
        Arc::clone(&storage) as Arc<dyn StateStorage>,
        Arc::new(Deps { clock: Arc::clone(&clock), random: AtomicU8::new(0) }),
        Arc::new(BotsSupported),
    ));
    registry.initialize().await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("chats")).unwrap();
    let store = Arc::new(ChatStore::new(
        dir.path().join("chats"),
        ChatStoreOptions {
            clock: Some(Arc::new(aiden_core::FakeClock::new(5_000))),
            ids: Some(Arc::new(aiden_core::SequentialIds::new(1, 1))),
            ..ChatStoreOptions::default()
        },
    ));
    let runs = Arc::new(Runs {
        hold: options.hold,
        store: Arc::clone(&store),
        held: Mutex::new(HashMap::new()),
        cancelled: Mutex::new(Vec::new()),
        settled: Mutex::new(Vec::new()),
        starts: AtomicUsize::new(0),
    });
    let turns = Arc::new(Turns(Arc::clone(&runs)));
    let system = aiden_core::SystemClock::new();
    let wall = Arc::new(move || aiden_core::Clock::now_ms(&system)) as Arc<dyn Fn() -> i64 + Send + Sync>;
    let (cancel_turns, approve_turns) = (Arc::clone(&turns), Arc::clone(&turns));
    let streams = StreamService::new(StreamOptions::new(
        Arc::clone(&wall),
        Arc::new(move |stream, owner| cancel_turns.cancel(stream, owner)),
        Arc::new(move |approval, decision, owner, scope| approve_turns.approve(approval, decision, owner, scope)),
    ))
    .unwrap();
    let uuid = Arc::new(AtomicU64::new(0));
    let chats = Arc::new(
        ChatService::new(ChatServiceDeps {
            store: Arc::clone(&store) as Arc<dyn aiden_remote_server::chats::ChatBackend>,
            streams: streams.clone(),
            models: Arc::new(Catalog),
            turns,
            now: wall,
            random: Arc::new(CountingRandom(AtomicU64::new(1))),
            uuid: Arc::new(move || format!("{:08}", uuid.fetch_add(1, Ordering::SeqCst) + 1)),
        })
        .unwrap(),
    );

    let provenance = AidenMcpProvenanceLog::in_memory(1_000);
    let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let analytics: AnalyticsReport = {
        let events = Arc::clone(&events);
        Arc::new(move |event: &str, props: Value| events.lock().unwrap().push((event.to_owned(), props)))
    };
    let services: Arc<dyn AidenMcpServices> = Arc::new(RemoteMcpServices {
        chats: Arc::clone(&chats),
        streams: streams.clone(),
        workspaces: Arc::new(Workspaces),
    });
    let acquire_registry = Arc::clone(&registry);
    let record_log = provenance.clone();
    let gate = options.before_provenance.clone();
    let now_clock = Arc::clone(&clock);
    let tools = Arc::new(AidenMcpToolRunner::new(AidenMcpToolDependencies {
        services: Arc::new(move || {
            let services = Arc::clone(&services);
            Box::pin(async move { Ok(services) })
        }),
        acquire_authorization: Arc::new(move |app_id: &str, tracks: bool| {
            let authorization =
                acquire_registry.acquire_device_authorization(app_id, tracks).map_err(|error| error.to_string())?;
            Ok(Box::new(move || {
                let mut authorization = authorization;
                authorization.release();
            }) as Box<dyn FnOnce() + Send>)
        }),
        record_provenance: Some(Arc::new(move |chat_id: String, entry| {
            let log = record_log.clone();
            let gate = gate.clone();
            Box::pin(async move {
                if let Some(gate) = gate {
                    gate(chat_id.clone()).await;
                }
                log.record(&chat_id, entry).await.unwrap();
            })
        })),
        app_version: "9.9.9".to_owned(),
        host_name: Arc::new(|| Box::pin(async { "Studio Mac".to_owned() })),
        now: Some(Arc::new(move || now_clock.load(Ordering::SeqCst))),
        limits: options.limits,
        analytics: Some(Arc::clone(&analytics)),
    }));
    let revoke_registry = Arc::clone(&registry);
    let revoke_streams = streams.clone();
    let revoke_chats = Arc::clone(&chats);
    let host = AidenMcpHost::new(AidenMcpHostOptions {
        state: Arc::new(RegistryMcpStateStore {
            registry: Arc::clone(&registry),
            revoke: Arc::new(move |device_id: String| {
                let (registry, streams, chats) =
                    (Arc::clone(&revoke_registry), revoke_streams.clone(), Arc::clone(&revoke_chats));
                Box::pin(async move {
                    let resources = RevocationResources {
                        state: &registry,
                        streams: Some(&streams),
                        chats: Some(&*chats as &dyn DeviceResource),
                        workspace_owners: &NoOwners,
                    };
                    revoke_runtime_device(&resources, &device_id).await.map_err(|error| error.to_string())
                })
            }),
        }),
        tools,
        supported: !options.unsupported,
        default_port: free_port(),
        app_version: "9.9.9".to_owned(),
        log: None,
        analytics: Some(analytics),
    });
    Fixture { registry, storage, host, streams, store, runs, clock, events, provenance, _dir: dir }
}

impl Fixture {
    async fn enable(&self) -> aiden_mcp_server::AidenMcpServerStatus {
        let status = self.host.set_enabled(true).await.unwrap();
        assert!(status.running);
        status
    }

    async fn port(&self) -> u16 {
        self.host.status().await.port.unwrap()
    }

    async fn issue(&self, name: &str, access: aiden_mcp_server::AidenMcpAccessLevel) -> (String, String) {
        let issued = self.host.issue_app(name, access).await.unwrap();
        (issued.credential, issued.app.id)
    }

    /// An outside app, connected the way Claude Code or Codex connects.
    async fn connect(&self, credential: &str) -> Client {
        let client =
            Client { port: self.port().await, token: credential.to_owned(), next: Arc::new(AtomicU64::new(1)) };
        client.rpc("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test-app", "version": "1.0.0"}})).await.unwrap();
        client
    }

    fn stored(&self) -> aiden_json::Value {
        self.storage.0.lock().unwrap().clone()
    }

    fn chat_count(&self) -> usize {
        aiden_remote_server::chats::ChatBackend::list_all(&*self.store).unwrap().len()
    }

    fn generation_starts(&self) -> usize {
        self.runs.starts.load(Ordering::SeqCst)
    }

    fn cancelled(&self) -> Vec<String> {
        self.runs.cancelled.lock().unwrap().clone()
    }

    fn mcp_events(&self) -> Vec<(String, Value)> {
        self.events.lock().unwrap().iter().filter(|(event, _)| event.starts_with("mcp_")).cloned().collect()
    }

    fn chats_started(&self) -> usize {
        self.mcp_events().iter().filter(|(event, _)| event == "mcp_chat_started").count()
    }

    fn advance(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    async fn close(&self) {
        self.host.stop().await;
    }
}

#[derive(Clone)]
struct Client {
    port: u16,
    token: String,
    next: Arc<AtomicU64>,
}

impl Client {
    async fn rpc(&self, method: &str, params: Value) -> Result<Value, (u16, String)> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        let response = raw(
            self.port,
            Raw {
                headers: vec![("authorization".to_owned(), format!("Bearer {}", self.token))],
                body: body.into_bytes(),
                ..Raw::default()
            },
        )
        .await;
        if response.status != 200 {
            return Err((response.status, response.body));
        }
        let text = response
            .body
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .map_or(response.body.clone(), str::to_owned);
        let value: Value = serde_json::from_str(&text).unwrap();
        if let Some(error) = value.get("error") {
            return Err((200, error.to_string()));
        }
        Ok(value["result"].clone())
    }

    async fn list_tools(&self) -> Result<Vec<Value>, (u16, String)> {
        Ok(self.rpc("tools/list", json!({})).await?["tools"].as_array().unwrap().clone())
    }

    async fn call(&self, name: &str, arguments: Value) -> Result<Value, (u16, String)> {
        self.rpc("tools/call", json!({"name": name, "arguments": arguments})).await
    }

    async fn ok(&self, name: &str, arguments: Value) -> Value {
        structured(&self.call(name, arguments).await.unwrap())
    }

    async fn refused(&self, name: &str, arguments: Value) -> String {
        refusal(&self.call(name, arguments).await.unwrap())
    }

    async fn start(&self, id: &str) -> Value {
        self.call("aiden_chat_start", json!({"clientRequestId": id, "workspaceId": "workspace-1", "text": "Go"}))
            .await
            .unwrap()
    }
}

fn structured(result: &Value) -> Value {
    assert_ne!(result.get("isError"), Some(&Value::Bool(true)), "{result}");
    result["structuredContent"].clone()
}

fn refusal(result: &Value) -> String {
    assert_eq!(result.get("isError"), Some(&Value::Bool(true)), "{result}");
    assert_eq!(result["content"][0]["type"], "text");
    result["content"][0]["text"].as_str().unwrap().to_owned()
}

fn initialize_body() -> Vec<u8> {
    json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "raw", "version": "1"}}})
    .to_string()
    .into_bytes()
}

#[derive(Default)]
struct Raw {
    method: Option<&'static str>,
    host: Option<String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    chunked: bool,
}

struct RawResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

/// A raw request, so tests can send the Host and Origin headers a browser would.
async fn raw(port: u16, request: Raw) -> RawResponse {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let host = request.host.unwrap_or_else(|| format!("127.0.0.1:{port}"));
    let mut head = format!(
        "{} /mcp HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\naccept: application/json, text/event-stream\r\nconnection: close\r\n",
        request.method.unwrap_or("POST")
    );
    if request.chunked {
        head.push_str("transfer-encoding: chunked\r\n");
    } else {
        head.push_str(&format!("content-length: {}\r\n", request.body.len()));
    }
    for (name, value) in &request.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    let (mut reader, mut writer) = stream.into_split();
    let upload = tokio::spawn(async move {
        if request.chunked {
            // An upload that never declares its length; the server may hang up once it answers.
            let piece = vec![b' '; 64 * 1024];
            let mut sent = 0;
            while sent < AIDEN_MCP_BODY_LIMIT + piece.len() {
                let frame = format!("{:x}\r\n", piece.len());
                if writer.write_all(frame.as_bytes()).await.is_err()
                    || writer.write_all(&piece).await.is_err()
                    || writer.write_all(b"\r\n").await.is_err()
                {
                    return writer;
                }
                sent += piece.len();
            }
            writer.write_all(b"0\r\n\r\n").await.ok();
        } else {
            writer.write_all(&request.body).await.ok();
        }
        // Kept open until the answer is read: a half-closed socket is a hang-up to the server.
        writer
    });
    let mut bytes = Vec::new();
    drop(reader.read_to_end(&mut bytes).await);
    drop(upload.await);
    let text = String::from_utf8_lossy(&bytes).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status = lines.next().and_then(|line| line.split_whitespace().nth(1)).and_then(|s| s.parse().ok()).unwrap_or(0);
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect::<HashMap<_, _>>();
    let body =
        if headers.get("transfer-encoding").is_some_and(|v| v == "chunked") { dechunk(body) } else { body.to_owned() };
    RawResponse { status, headers, body }
}

fn dechunk(mut body: &str) -> String {
    let mut out = String::new();
    while let Some((size, rest)) = body.split_once("\r\n") {
        let Ok(size) = usize::from_str_radix(size.trim(), 16) else { break };
        if size == 0 || rest.len() < size {
            break;
        }
        out.push_str(&rest[..size]);
        body = rest[size..].trim_start_matches("\r\n");
    }
    out
}

fn auth(credential: &str) -> Vec<(String, String)> {
    vec![("authorization".to_owned(), format!("Bearer {credential}"))]
}

async fn until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// A gate every `before_provenance` call waits on until released.
fn held_gate() -> (Gate, Arc<tokio::sync::Notify>, Arc<AtomicBool>) {
    let notify = Arc::new(tokio::sync::Notify::new());
    let open = Arc::new(AtomicBool::new(false));
    let (n, o) = (Arc::clone(&notify), Arc::clone(&open));
    let gate: Gate = Arc::new(move |_chat_id: String| {
        let (n, o) = (Arc::clone(&n), Arc::clone(&o));
        Box::pin(async move {
            while !o.load(Ordering::SeqCst) {
                let notified = n.notified();
                if o.load(Ordering::SeqCst) {
                    break;
                }
                notified.await;
            }
        })
    });
    (gate, notify, open)
}

fn release(notify: &tokio::sync::Notify, open: &AtomicBool) {
    open.store(true, Ordering::SeqCst);
    notify.notify_waiters();
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

/// ts: the MCP server is off until turned on, keeps its port, and reports a busy saved port
#[tokio::test(flavor = "multi_thread")]
async fn the_mcp_server_is_off_until_turned_on_keeps_its_port_and_reports_a_busy_saved_port() {
    let first = harness(Options::default()).await;
    let off = first.host.status().await;
    assert_eq!((off.supported, off.enabled, off.running, off.port, off.url), (true, false, false, None, None));
    let on = first.enable().await;
    assert!(on.enabled);
    assert_eq!(on.url, Some(format!("http://127.0.0.1:{}/mcp", on.port.unwrap())));
    let off = first.host.set_enabled(false).await.unwrap();
    assert!(!off.running);
    assert_eq!(off.port, on.port);
    first.enable().await;
    first.close().await;

    // After a restart the same URL keeps working for every connected app.
    let saved = first.stored();
    let saved_port =
        saved.get("mcpServer").and_then(|m| m.get("port")).and_then(aiden_json::Value::as_f64).unwrap() as u16;
    let second = harness(Options { stored: Some(saved.clone()), ..Options::default() }).await;
    let status = second.host.initialize().await;
    assert!(status.running);
    assert_eq!(status.port, Some(saved_port));
    second.close().await;

    // Another app took the saved port: Aiden says so instead of moving silently.
    let squatter = std::net::TcpListener::bind(("127.0.0.1", saved_port)).unwrap();
    let third = harness(Options { stored: Some(saved), ..Options::default() }).await;
    let status = third.host.initialize().await;
    assert!(!status.running);
    assert_eq!(status.problem, Some(AidenMcpServerProblem::PortInUse));
    assert_eq!(status.port, Some(saved_port));
    third.close().await;
    drop(squatter);
}

/// ts: the MCP server's port is Aiden's own while it listens
#[tokio::test(flavor = "multi_thread")]
async fn the_mcp_server_s_port_is_aiden_s_own_while_it_listens() {
    let fixture = harness(Options::default()).await;
    let port = fixture.enable().await.port.unwrap();
    assert!(aiden_remote_server::loopback_ports::aiden_loopback_ports().has(port));
    fixture.host.set_enabled(false).await.unwrap();
    assert!(!aiden_remote_server::loopback_ports::aiden_loopback_ports().has(port));
    fixture.close().await;
}

/// ts: a host without the MCP capability never starts the server or connects an app
#[tokio::test(flavor = "multi_thread")]
async fn a_host_without_the_mcp_capability_never_starts_the_server_or_connects_an_app() {
    let unsupported = harness(Options { unsupported: true, ..Options::default() }).await;
    let error = unsupported.host.set_enabled(true).await.unwrap_err();
    assert!(error.contains("cannot run Aiden's MCP server"), "{error}");
    let error = unsupported.host.issue_app("Codex", Read).await.unwrap_err();
    assert!(error.contains("cannot run"), "{error}");
    let status = unsupported.host.status().await;
    assert_eq!((status.supported, status.enabled, status.running, status.port), (false, false, false, None));
    // An app that was never connected is not counted.
    assert_eq!(unsupported.mcp_events(), vec![]);
    unsupported.close().await;
}

/// ts: a missing, wrong or revoked token gets 401 and no tool runs
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_wrong_or_revoked_token_gets_401_and_no_tool_runs() {
    let fixture = harness(Options::default()).await;
    let port = fixture.enable().await.port.unwrap();
    let (credential, app_id) = fixture.issue("Claude Code", Supervised).await;
    let wrong = format!("Bearer {}", "x".repeat(43));
    let basic = format!("Basic {credential}");
    for authorization in [None, Some(wrong.as_str()), Some(basic.as_str()), Some(credential.as_str())] {
        let headers = authorization.map(|a| vec![("authorization".to_owned(), a.to_owned())]).unwrap_or_default();
        let response = raw(port, Raw { headers, body: initialize_body(), ..Raw::default() }).await;
        assert_eq!(response.status, 401);
        assert!(response.headers["www-authenticate"].starts_with("Bearer "));
    }
    let client = fixture.connect(&credential).await;
    assert!(!client.list_tools().await.unwrap().is_empty());

    assert!(fixture.host.revoke_app(&app_id).await.unwrap());
    let after = raw(port, Raw { headers: auth(&credential), body: initialize_body(), ..Raw::default() }).await;
    assert_eq!(after.status, 401);
    assert!(client.list_tools().await.is_err());
    assert_eq!(fixture.generation_starts(), 0);
    fixture.close().await;
}

/// ts: a phone's or a Mac's Remote credential is refused on /mcp, and cannot be revoked as an app
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_s_or_a_mac_s_remote_credential_is_refused_on_mcp_and_cannot_be_revoked_as_an_app() {
    let fixture = harness(Options::default()).await;
    let port = fixture.enable().await.port.unwrap();
    for (name, device_type) in [("iphone", DeviceType::Iphone), ("mac", DeviceType::Mac)] {
        let paired = fixture
            .registry
            .issue_device(IssueDeviceInput {
                name: name.to_owned(),
                device_type: Some(device_type),
                client_version: "1".to_owned(),
                capabilities: Some(
                    ["server:read", "chat:read", "chat:write"].iter().map(|c| Capability::parse(c).unwrap()).collect(),
                ),
                ..IssueDeviceInput::default()
            })
            .await
            .unwrap();
        let response =
            raw(port, Raw { headers: auth(&paired.credential), body: initialize_body(), ..Raw::default() }).await;
        assert_eq!(response.status, 401);
        // The app controls only disconnect outside apps.
        assert!(!fixture.host.revoke_app(&paired.device.id).await.unwrap());
        assert!(!fixture.registry.authenticate(&paired.credential).await.unwrap().unwrap().revoked);
    }
    fixture.close().await;
}

/// ts: a foreign Host or Origin is refused, so a web page cannot reach the server by DNS rebinding
#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_host_or_origin_is_refused_so_a_web_page_cannot_reach_the_server_by_dns_rebinding() {
    let fixture = harness(Options::default()).await;
    let port = fixture.enable().await.port.unwrap();
    let (credential, _) = fixture.issue("Codex", Read).await;
    let refused: Vec<(String, Option<String>)> = vec![
        (format!("attacker.example:{port}"), None),
        ("127.0.0.1".to_owned(), None),
        (format!("127.0.0.1:{}", port + 1), None),
        (format!("127.0.0.1:{port}"), Some("https://attacker.example".to_owned())),
        (format!("127.0.0.1:{port}"), Some(format!("http://attacker.example:{port}"))),
        (format!("127.0.0.1:{port}"), Some("null".to_owned())),
    ];
    for (host, origin) in refused {
        let mut headers = auth(&credential);
        if let Some(origin) = &origin {
            headers.push(("origin".to_owned(), origin.clone()));
        }
        let response =
            raw(port, Raw { host: Some(host.clone()), headers, body: initialize_body(), ..Raw::default() }).await;
        assert_eq!(response.status, 403, "{host} {origin:?}");
        assert_eq!(response.headers.get("access-control-allow-origin"), None);
    }
    // A browser preflight gets no CORS grant either.
    let preflight = raw(
        port,
        Raw {
            method: Some("OPTIONS"),
            headers: vec![
                ("origin".to_owned(), "https://attacker.example".to_owned()),
                ("access-control-request-method".to_owned(), "POST".to_owned()),
            ],
            ..Raw::default()
        },
    )
    .await;
    assert_eq!(preflight.status, 403);
    assert_eq!(preflight.headers.get("access-control-allow-origin"), None);

    for host in [format!("localhost:{port}"), format!("127.0.0.1:{port}")] {
        let mut headers = auth(&credential);
        headers.push(("origin".to_owned(), format!("http://{host}")));
        let response = raw(port, Raw { host: Some(host), headers, body: initialize_body(), ..Raw::default() }).await;
        assert_eq!(response.status, 200);
        assert_eq!(response.headers.get("access-control-allow-origin"), None);
    }
    fixture.close().await;
}

/// ts: a request body over 1 MiB is refused before any tool runs
#[tokio::test(flavor = "multi_thread")]
async fn a_request_body_over_1_mib_is_refused_before_any_tool_runs() {
    let fixture = harness(Options::default()).await;
    let port = fixture.enable().await.port.unwrap();
    let (credential, _) = fixture.issue("Codex", Supervised).await;
    let oversized = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "aiden_chat_start",
        "arguments": {"clientRequestId": "request-0001", "workspaceId": "workspace-1", "text": "x".repeat(AIDEN_MCP_BODY_LIMIT)}}});
    let declared =
        raw(port, Raw { headers: auth(&credential), body: oversized.to_string().into_bytes(), ..Raw::default() }).await;
    assert_eq!(declared.status, 413);
    // An upload that never declares its length is cut off at the limit too.
    let streamed = raw(port, Raw { headers: auth(&credential), chunked: true, ..Raw::default() }).await;
    assert_eq!(streamed.status, 413);
    let malformed = raw(port, Raw { headers: auth(&credential), body: b"{".to_vec(), ..Raw::default() }).await;
    assert_eq!(malformed.status, 400);
    assert_eq!(serde_json::from_str::<Value>(&malformed.body).unwrap()["error"]["code"], -32700);
    assert_eq!(fixture.chat_count(), 0);
    assert_eq!(fixture.generation_starts(), 0);
    fixture.close().await;
}

/// ts: a Read app sees only read tools and cannot start, send or stop a turn
#[tokio::test(flavor = "multi_thread")]
async fn a_read_app_sees_only_read_tools_and_cannot_start_send_or_stop_a_turn() {
    let fixture = harness(Options { hold: true, ..Options::default() }).await;
    fixture.enable().await;
    let writer = fixture.connect(&fixture.issue("Writer", Supervised).await.0).await;
    let started = writer
        .ok(
            "aiden_chat_start",
            json!({"clientRequestId": "writer-request-1", "workspaceId": "workspace-1", "text": "Hello"}),
        )
        .await;

    let reader = fixture.connect(&fixture.issue("Reader", Read).await.0).await;
    let listed = reader.list_tools().await.unwrap();
    let mut names: Vec<&str> = listed.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec!["aiden_chat_list", "aiden_chat_read", "aiden_chat_wait", "aiden_server_info", "aiden_workspace_list"]
    );
    assert!(listed.iter().all(|tool| tool["annotations"]["readOnlyHint"] == true));
    let info = reader.ok("aiden_server_info", json!({})).await;
    assert_eq!(info["app"], json!({"name": "Reader", "access": "read"}));
    assert_eq!(info["computer"], "Studio Mac");

    let read_only = "This app is connected to Aiden with Read access, so it cannot start, send or stop turns.";
    assert_eq!(
        reader
            .refused(
                "aiden_chat_start",
                json!({"clientRequestId": "reader-request-1", "workspaceId": "workspace-1", "text": "Hi"})
            )
            .await,
        read_only
    );
    assert_eq!(
        reader
            .refused(
                "aiden_chat_send",
                json!({"clientRequestId": "reader-request-2", "chatId": started["chatId"], "text": "Hi"})
            )
            .await,
        read_only
    );
    assert_eq!(
        reader.refused("aiden_chat_stop", json!({"chatId": started["chatId"], "runId": started["runId"]})).await,
        read_only
    );
    assert_eq!(fixture.chat_count(), 1);
    assert_eq!(fixture.generation_starts(), 1);
    assert_eq!(fixture.cancelled(), Vec::<String>::new());
    // Each app is counted with its access level only; the refused start is not a chat.
    assert_eq!(
        fixture.mcp_events(),
        vec![
            ("mcp_app_connected".to_owned(), json!({"access": "supervised"})),
            ("mcp_chat_started".to_owned(), json!({"model_choice": "default"})),
            ("mcp_app_connected".to_owned(), json!({"access": "read"})),
        ]
    );

    // Reads work, and the no-workspace folders Aiden makes for one chat are not offered.
    let listed = reader.ok("aiden_workspace_list", json!({})).await;
    assert_eq!(
        listed["workspaces"],
        json!([{"id": "workspace-1", "name": "Website", "hasFolder": true, "toolPermission": "ask"}])
    );
    assert_eq!(
        reader.refused("aiden_chat_read", json!({"chatId": "chat 1"})).await,
        "The arguments do not match the tool's schema."
    );
    fixture.close().await;
}

/// ts: aiden_chat_start with the same clientRequestId starts one chat and one turn
#[tokio::test(flavor = "multi_thread")]
async fn aiden_chat_start_with_the_same_client_request_id_starts_one_chat_and_one_turn() {
    let fixture = harness(Options::default()).await;
    fixture.enable().await;
    let (credential, app_id) = fixture.issue("Claude Code", Supervised).await;
    let client = fixture.connect(&credential).await;
    let args =
        json!({"clientRequestId": "retry-request-1", "workspaceId": "workspace-1", "text": "Summarize the README"});
    let (first, second) =
        tokio::join!(client.call("aiden_chat_start", args.clone()), client.call("aiden_chat_start", args.clone()));
    let third = client.call("aiden_chat_start", args.clone()).await.unwrap();
    let first = structured(&first.unwrap());
    assert_eq!(structured(&second.unwrap()), first);
    assert_eq!(structured(&third), first);
    assert_eq!(fixture.chat_count(), 1);
    assert_eq!(fixture.generation_starts(), 1);
    assert_eq!(first["state"], "running");
    // One chat is counted once, however often the app retried it.
    assert_eq!(
        fixture.mcp_events(),
        vec![
            ("mcp_app_connected".to_owned(), json!({"access": "supervised"})),
            ("mcp_chat_started".to_owned(), json!({"model_choice": "default"})),
        ]
    );

    let finished = client.ok("aiden_chat_wait", json!({"chatId": first["chatId"], "runId": first["runId"]})).await;
    assert_eq!(finished["state"], "done");
    assert_eq!(finished["outcome"], "completed");
    assert_eq!(finished["reply"]["text"], "Answer");

    let read = client.ok("aiden_chat_read", json!({"chatId": first["chatId"]})).await;
    let pairs: Vec<(String, String)> = read["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["role"].as_str().unwrap().to_owned(), m["text"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(
        pairs,
        vec![("user".to_owned(), "Summarize the README".to_owned()), ("assistant".to_owned(), "Answer".to_owned())]
    );

    // Which app started the chat is noted on this computer only, never in what any client reads.
    let chat_id = first["chatId"].as_str().unwrap();
    let noted = fixture.provenance.get(chat_id).await.unwrap();
    assert_eq!(
        (noted.kind.as_str(), noted.app_id.as_str(), noted.name.as_str()),
        ("app", app_id.as_str(), "Claude Code")
    );
    let list = client.call("aiden_chat_list", json!({})).await.unwrap();
    assert!(!list.to_string().contains(&app_id));
    assert!(!read.to_string().contains(&app_id));

    // Continuing a chat is not a new one.
    client
        .ok("aiden_chat_send", json!({"clientRequestId": "retry-send-1", "chatId": chat_id, "text": "And the tests?"}))
        .await;
    // A different id is a different request.
    let mut other = args.clone();
    other["clientRequestId"] = json!("retry-request-2");
    other["providerId"] = json!("provider-2");
    other["modelId"] = json!("model-2");
    let another = client.ok("aiden_chat_start", other).await;
    assert_ne!(another["chatId"], first["chatId"]);
    assert_eq!(fixture.generation_starts(), 3);
    let sent = fixture.mcp_events();
    assert_eq!(sent[2..].to_vec(), vec![("mcp_chat_started".to_owned(), json!({"model_choice": "chosen"}))]);
    // Nothing the app or the person typed, and no id, reaches the report.
    let report = format!("{sent:?}");
    for secret in ["Summarize", "Claude Code", "workspace-1", "provider-2", "model-2", chat_id, &app_id, &credential] {
        assert!(!report.contains(secret), "{secret}");
    }
    fixture.close().await;
}

/// ts: an approval waits for the person in Aiden; the app can see it but never answer it
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_waits_for_the_person_in_aiden_the_app_can_see_it_but_never_answer_it() {
    let fixture = harness(Options { hold: true, ..Options::default() }).await;
    fixture.enable().await;
    let (credential, _) = fixture.issue("Claude Code", Supervised).await;
    let device = fixture.registry.authenticate(&credential).await.unwrap().unwrap();
    assert!(!device.has(Capability::parse("approval:respond").unwrap()));
    let client = fixture.connect(&credential).await;
    let started = client
        .ok(
            "aiden_chat_start",
            json!({"clientRequestId": "approval-request-1", "workspaceId": "workspace-1", "text": "Run the tests"}),
        )
        .await;
    let run_id = started["runId"].as_str().unwrap().to_owned();
    let chat_id = started["chatId"].as_str().unwrap().to_owned();
    let waiting = {
        let client = client.clone();
        let args = json!({"chatId": chat_id, "runId": run_id, "timeoutSeconds": 20});
        tokio::spawn(async move { client.call("aiden_chat_wait", args).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    fixture.runs.approval(&run_id, "approval-1");
    let approval = structured(&waiting.await.unwrap().unwrap());
    assert_eq!(approval["state"], "waiting_for_approval");
    assert_eq!(approval["approveIn"], "Aiden on Studio Mac");
    assert_eq!(approval["approval"]["toolName"], "bash");

    // There is no tool for it, and naming one does nothing.
    let tools = client.list_tools().await.unwrap();
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        assert!(!["approv", "question", "answer", "respond"].iter().any(|word| name.contains(word)), "{name}");
    }
    for name in ["aiden_approval_respond", "aiden_chat_approve"] {
        assert_eq!(
            client.refused(name, json!({"approvalId": "approval-1", "decision": "allow"})).await,
            "Aiden has no tool with that name."
        );
    }
    // Waiting again does not settle it either.
    let still = client.ok("aiden_chat_wait", json!({"chatId": chat_id, "runId": run_id, "timeoutSeconds": 1})).await;
    assert_eq!(still["state"], "waiting_for_approval");
    assert!(fixture.runs.settled.lock().unwrap().is_empty());

    // The person allows it in Aiden on this computer, and the run carries on.
    assert!(fixture.streams.respond_approval_from_host(&chat_id, "approval-1", ApprovalDecision::Allow, None));
    assert_eq!(*fixture.runs.settled.lock().unwrap(), vec![("approval-1".to_owned(), ApprovalDecision::Allow)]);
    fixture.runs.finish(&run_id, "All green");
    let done = client.ok("aiden_chat_wait", json!({"chatId": chat_id, "runId": run_id})).await;
    assert_eq!(done["state"], "done");
    assert_eq!(done["reply"]["text"], "All green");
    fixture.close().await;
}

/// ts: an app stops only its own runs, and another app cannot see them
#[tokio::test(flavor = "multi_thread")]
async fn an_app_stops_only_its_own_runs_and_another_app_cannot_see_them() {
    let fixture = harness(Options { hold: true, ..Options::default() }).await;
    fixture.enable().await;
    let owner = fixture.connect(&fixture.issue("Owner", Supervised).await.0).await;
    let other = fixture.connect(&fixture.issue("Other", Supervised).await.0).await;
    let started = owner
        .ok(
            "aiden_chat_start",
            json!({"clientRequestId": "stop-request-1", "workspaceId": "workspace-1", "text": "Long job"}),
        )
        .await;
    let target = json!({"chatId": started["chatId"], "runId": started["runId"]});
    let not_tracked = "Aiden no longer tracks this run. Read the chat with aiden_chat_read for its result.";
    assert_eq!(other.refused("aiden_chat_stop", target.clone()).await, not_tracked);
    let mut timed = target.clone();
    timed["timeoutSeconds"] = json!(1);
    assert_eq!(other.refused("aiden_chat_wait", timed).await, not_tracked);
    assert_eq!(fixture.cancelled(), Vec::<String>::new());

    let mut expected = target.clone();
    expected["stopped"] = json!(true);
    assert_eq!(owner.ok("aiden_chat_stop", target.clone()).await, expected);
    assert_eq!(fixture.cancelled(), vec![started["runId"].as_str().unwrap().to_owned()]);
    let stopped = owner.ok("aiden_chat_wait", target.clone()).await;
    assert_eq!(stopped["state"], "done");
    assert_eq!(stopped["outcome"], "stopped");
    // Stopping a finished run does nothing.
    let mut finished = target.clone();
    finished["stopped"] = json!(false);
    finished["state"] = json!("done");
    assert_eq!(owner.ok("aiden_chat_stop", target).await, finished);
    assert_eq!(fixture.cancelled(), vec![started["runId"].as_str().unwrap().to_owned()]);
    fixture.close().await;
}

/// ts: disconnecting an app ends its wait, stops its run and retires its token
#[tokio::test(flavor = "multi_thread")]
async fn disconnecting_an_app_ends_its_wait_stops_its_run_and_retires_its_token() {
    let fixture = harness(Options { hold: true, ..Options::default() }).await;
    fixture.enable().await;
    let (credential, app_id) = fixture.issue("Claude Code", Supervised).await;
    let client = fixture.connect(&credential).await;
    let started = client
        .ok(
            "aiden_chat_start",
            json!({"clientRequestId": "revoke-request-1", "workspaceId": "workspace-1", "text": "Long job"}),
        )
        .await;
    let begun = Instant::now();
    let waiting = {
        let client = client.clone();
        let args = json!({"chatId": started["chatId"], "runId": started["runId"], "timeoutSeconds": 30});
        tokio::spawn(async move { client.call("aiden_chat_wait", args).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(fixture.host.revoke_app(&app_id).await.unwrap());
    assert_eq!(refusal(&waiting.await.unwrap().unwrap()), "This app was disconnected from Aiden.");
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert_eq!(fixture.cancelled(), vec![started["runId"].as_str().unwrap().to_owned()]);
    let apps = fixture.host.list_apps().await.unwrap();
    assert!(apps.iter().find(|app| app.id == app_id).unwrap().revoked_at.is_some());
    assert!(client.call("aiden_chat_list", json!({})).await.is_err());
    fixture.close().await;
}

/// ts: each app has its own turn rate limit and run cap, and a retry does not count twice
#[tokio::test(flavor = "multi_thread")]
async fn each_app_has_its_own_turn_rate_limit_and_run_cap_and_a_retry_does_not_count_twice() {
    let limits = AidenMcpLimits { turns_per_minute: 3, concurrent_runs: 2, ..AidenMcpLimits::default() };
    let fixture = harness(Options { hold: true, limits: Some(limits), ..Options::default() }).await;
    fixture.enable().await;
    let client = fixture.connect(&fixture.issue("Busy", Supervised).await.0).await;

    let first = structured(&client.start("limit-request-1").await);
    let second = structured(&client.start("limit-request-2").await);
    // Replaying a request it already made is not a new turn.
    assert_eq!(structured(&client.start("limit-request-2").await), second);
    assert_eq!(
        refusal(&client.start("limit-request-3").await),
        "This app already has 2 runs going in Aiden. Wait for one to finish or stop one first."
    );
    fixture.runs.finish(first["runId"].as_str().unwrap(), "Answer");
    client.ok("aiden_chat_wait", json!({"chatId": first["chatId"], "runId": first["runId"]})).await;
    let third = structured(&client.start("limit-request-3").await);
    fixture.runs.finish(third["runId"].as_str().unwrap(), "Answer");
    client.ok("aiden_chat_wait", json!({"chatId": third["chatId"], "runId": third["runId"]})).await;

    let limited = "This app started 3 turns in the last minute. Try again in 60 seconds.";
    assert_eq!(refusal(&client.start("limit-request-4").await), limited);
    assert_eq!(
        client
            .refused(
                "aiden_chat_send",
                json!({"clientRequestId": "limit-send-1", "chatId": first["chatId"], "text": "More"})
            )
            .await,
        limited
    );
    assert_eq!(fixture.generation_starts(), 3);

    // Another app is not held back by this one.
    let neighbour = fixture.connect(&fixture.issue("Calm", Supervised).await.0).await;
    neighbour
        .ok(
            "aiden_chat_start",
            json!({"clientRequestId": "neighbour-request-1", "workspaceId": "workspace-1", "text": "Hi"}),
        )
        .await;

    fixture.advance(61_000);
    structured(&client.start("limit-request-4").await);
    assert_eq!(fixture.generation_starts(), 5);
    fixture.close().await;
}

/// ts: a retry the server's request cache has forgotten still replays, without counting as a new turn
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_the_server_s_request_cache_has_forgotten_still_replays_without_counting_as_a_new_turn() {
    // Room for exactly the first start, its send and 128 more: then the rate limit is spent.
    let limits = AidenMcpLimits { turns_per_minute: 130, concurrent_runs: 130, ..AidenMcpLimits::default() };
    let fixture = harness(Options { limits: Some(limits), ..Options::default() }).await;
    fixture.enable().await;
    let client = fixture.connect(&fixture.issue("Retrier", Supervised).await.0).await;
    let first = structured(&client.start("evicted-start-1").await);
    client.ok("aiden_chat_wait", json!({"chatId": first["chatId"], "runId": first["runId"]})).await;
    let send_args = json!({"clientRequestId": "evicted-send-1", "chatId": first["chatId"], "text": "More"});
    let sent = client.ok("aiden_chat_send", send_args.clone()).await;
    // 128 newer requests push both out of the in-memory cache.
    for index in 0..128 {
        structured(&client.start(&format!("filler-start-{index}")).await);
    }
    assert_eq!(fixture.generation_starts(), 130);
    assert_eq!(fixture.chats_started(), 129);

    assert_eq!(structured(&client.start("evicted-start-1").await), first);
    assert_eq!(client.ok("aiden_chat_send", send_args).await, sent);
    assert_eq!(fixture.generation_starts(), 130);
    // A new request is still held to the limit.
    assert!(refusal(&client.start("fresh-start-1").await).contains("started 130 turns in the last minute"));
    // Neither the replay from Aiden's durable record nor the refused start is counted.
    assert_eq!(fixture.chats_started(), 129);
    fixture.close().await;
}

/// ts: a start still running when 128 newer requests arrive is joined by its retry and counted once
#[tokio::test(flavor = "multi_thread")]
async fn a_start_still_running_when_128_newer_requests_arrive_is_joined_by_its_retry_and_counted_once() {
    let (inner, notify, open) = held_gate();
    // Only the original call waits: a retry that ran on its own would pass straight through.
    let gated = Arc::new(AtomicBool::new(false));
    let gate: Gate = Arc::new(move |chat_id: String| {
        if gated.swap(true, Ordering::SeqCst) {
            return Box::pin(async {});
        }
        inner(chat_id)
    });
    let limits = AidenMcpLimits { turns_per_minute: 200, concurrent_runs: 200, ..AidenMcpLimits::default() };
    let fixture = harness(Options { limits: Some(limits), before_provenance: Some(gate), ..Options::default() }).await;
    fixture.enable().await;
    let client = fixture.connect(&fixture.issue("Retrier", Supervised).await.0).await;

    // The first start has created its chat and waits before its first turn.
    let first = {
        let client = client.clone();
        tokio::spawn(async move { client.start("slow-start-1").await })
    };
    until(|| fixture.chat_count() == 1).await;
    for index in 0..128 {
        structured(&client.start(&format!("filler-start-{index}")).await);
    }
    // The retry gets as long as an independent start would need; it must not finish on its own.
    let retry = {
        let client = client.clone();
        tokio::spawn(async move { client.start("slow-start-1").await })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    release(&notify, &open);
    let (original, retried) = (first.await.unwrap(), retry.await.unwrap());
    assert_eq!(structured(&retried), structured(&original));
    assert_eq!(fixture.generation_starts(), 129);
    assert_eq!(fixture.chats_started(), 129);
    fixture.close().await;
}

/// ts: an app with 8 starts still unanswered is refused a new one, while a retry of a held start still joins it
#[tokio::test(flavor = "multi_thread")]
async fn an_app_with_8_starts_still_unanswered_is_refused_a_new_one_while_a_retry_of_a_held_start_still_joins_it() {
    // Every start stalls after creating its chat, as a stuck store or a vanished client would leave it.
    let (gate, notify, open) = held_gate();
    let limits = AidenMcpLimits { turns_per_minute: 200, concurrent_runs: 200, ..AidenMcpLimits::default() };
    let fixture = harness(Options { limits: Some(limits), before_provenance: Some(gate), ..Options::default() }).await;
    fixture.enable().await;
    let client = fixture.connect(&fixture.issue("Flooder", Supervised).await.0).await;

    let stalled: Vec<_> = (0..8)
        .map(|index| {
            let client = client.clone();
            tokio::spawn(async move { client.start(&format!("stalled-start-{index}")).await })
        })
        .collect();
    until(|| fixture.chat_count() == 8).await;
    assert_eq!(
        refusal(&client.start("one-too-many").await),
        "This app has 8 requests Aiden is still answering. Wait for one to finish, then try again."
    );
    let retry = {
        let client = client.clone();
        tokio::spawn(async move { client.start("stalled-start-0").await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    release(&notify, &open);
    let mut answers = Vec::new();
    for task in stalled {
        answers.push(task.await.unwrap());
    }
    assert_eq!(structured(&retry.await.unwrap()), structured(&answers[0]));
    assert_eq!(fixture.generation_starts(), 8, "the refused start never ran");

    // Once they are answered the app may start again.
    structured(&client.start("after-the-flood").await);
    assert_eq!(fixture.generation_starts(), 9);
    fixture.close().await;
}

/// ts: unanswered requests of a revoked app still count toward the host's limit until they finish
#[tokio::test(flavor = "multi_thread")]
async fn unanswered_requests_of_a_revoked_app_still_count_toward_the_host_s_limit_until_they_finish() {
    let (gate, notify, open) = held_gate();
    let limits = AidenMcpLimits {
        turns_per_minute: 200,
        concurrent_runs: 200,
        host_pending_requests: 3,
        ..AidenMcpLimits::default()
    };
    let fixture =
        Arc::new(harness(Options { limits: Some(limits), before_provenance: Some(gate), ..Options::default() }).await);
    fixture.enable().await;
    let (old_credential, old_id) = fixture.issue("Old", Supervised).await;
    let old = fixture.connect(&old_credential).await;
    let stalled: Vec<_> = ["old-start-1", "old-start-2"]
        .into_iter()
        .map(|id| {
            let old = old.clone();
            tokio::spawn(async move { old.start(id).await })
        })
        .collect();
    until(|| fixture.chat_count() == 2).await;
    // Revocation waits for the stalled writes to drain; the replacement is connected meanwhile.
    let revoked = {
        let fixture = Arc::clone(&fixture);
        tokio::spawn(async move { fixture.host.revoke_app(&old_id).await })
    };
    let new = fixture.connect(&fixture.issue("New", Supervised).await.0).await;
    let third = {
        let new = new.clone();
        tokio::spawn(async move { new.start("new-start-1").await })
    };
    until(|| fixture.chat_count() == 3).await;
    assert_eq!(
        refusal(&new.start("new-start-2").await),
        "Aiden is still answering too many requests from apps. Try again in a moment."
    );
    release(&notify, &open);
    for task in stalled {
        drop(task.await);
    }
    drop(revoked.await);
    structured(&third.await.unwrap());
    // With the old app's work finished there is room again.
    structured(&new.start("new-start-3").await);
    fixture.close().await;
}

fn hidden_chat(
    fixture: &Fixture,
    workspace_id: &str,
    bot_id: Option<&str>,
    owner: Option<aiden_json::Value>,
) -> String {
    let chat = fixture
        .store
        .create(NewChat {
            title: Some("Private".to_owned()),
            workspace_id: Some(workspace_id.to_owned()),
            bot_id: bot_id.map(str::to_owned),
            owner,
            provider_id: Some("provider-1".to_owned()),
            model: Some("model-1".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let id = chat.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    fixture
        .store
        .append_message(
            &id,
            &ajson!({"id": format!("{id}-message"), "role": "assistant", "content": "Private note", "createdAt": 1_500.0}),
            AppendMeta { auto_title: false, ..Default::default() },
        )
        .unwrap();
    id
}

fn message_count(fixture: &Fixture, chat_id: &str) -> usize {
    let chat = fixture.store.get(chat_id).unwrap().unwrap();
    chat.get("messages").and_then(aiden_json::Value::as_array).map_or(0, Vec::len)
}

/// ts: Bot chats and the folders Aiden makes for one chat are out of an app's reach
#[tokio::test(flavor = "multi_thread")]
async fn bot_chats_and_the_folders_aiden_makes_for_one_chat_are_out_of_an_app_s_reach() {
    let fixture = harness(Options::default()).await;
    fixture.enable().await;
    let bot_chat = hidden_chat(&fixture, "workspace-1", Some("bot-1"), None);
    let client = fixture.connect(&fixture.issue("Codex", Supervised).await.0).await;

    assert_eq!(client.ok("aiden_chat_list", json!({})).await["chats"], json!([]));
    let missing = "This Aiden chat no longer exists.";
    assert_eq!(client.refused("aiden_chat_read", json!({"chatId": bot_chat})).await, missing);
    assert_eq!(
        client
            .refused(
                "aiden_chat_send",
                json!({"clientRequestId": "bot-send-0001", "chatId": bot_chat, "text": "Hi Ada"})
            )
            .await,
        missing
    );
    for workspace_id in ["no-workspace-1", "assistant", "workspace-missing"] {
        assert_eq!(
            client
                .refused(
                    "aiden_chat_start",
                    json!({"clientRequestId": format!("hidden-{workspace_id}"), "workspaceId": workspace_id, "text": "Hi"}),
                )
                .await,
            "Aiden has no workspace with that id. List them with aiden_workspace_list."
        );
    }
    assert_eq!(fixture.chat_count(), 1);
    assert_eq!(message_count(&fixture, &bot_chat), 1);
    assert_eq!(fixture.generation_starts(), 0);
    fixture.close().await;
}

/// ts: assistant and design-project chats answer every chat tool exactly as an unknown chat does
#[tokio::test(flavor = "multi_thread")]
async fn assistant_and_design_project_chats_answer_every_chat_tool_exactly_as_an_unknown_chat_does() {
    let fixture = harness(Options::default()).await;
    fixture.enable().await;
    let hidden = vec![
        hidden_chat(&fixture, "assistant", None, None),
        hidden_chat(&fixture, "workspace-1", None, Some(ajson!({"kind": "design-project", "projectId": "project-1"}))),
    ];
    let client = fixture.connect(&fixture.issue("Codex", Supervised).await.0).await;
    assert_eq!(client.ok("aiden_chat_list", json!({})).await["chats"], json!([]));

    let answers = |chat_id: String| {
        let client = client.clone();
        async move {
            vec![
                client.refused("aiden_chat_read", json!({"chatId": chat_id})).await,
                client
                    .refused("aiden_chat_wait", json!({"chatId": chat_id, "runId": "run-1", "timeoutSeconds": 1}))
                    .await,
                client
                    .refused(
                        "aiden_chat_send",
                        json!({"clientRequestId": format!("send-{chat_id}"), "chatId": chat_id, "text": "Hi"}),
                    )
                    .await,
                client.refused("aiden_chat_stop", json!({"chatId": chat_id, "runId": "run-1"})).await,
            ]
        }
    };
    let unknown = answers("chat-that-never-existed".to_owned()).await;
    assert_eq!(unknown, vec!["This Aiden chat no longer exists.".to_owned(); 4]);
    for id in &hidden {
        assert_eq!(answers(id.clone()).await, unknown, "{id}");
    }
    for id in &hidden {
        assert_eq!(message_count(&fixture, id), 1);
    }
    assert_eq!(fixture.generation_starts(), 0);
    fixture.close().await;
}

/// The stub services of the runner test (`services: async () => ({ ... })`).
struct StubServices {
    state: Mutex<&'static str>,
    watch_detached: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl AidenMcpServices for StubServices {
    async fn list_workspaces(&self) -> McpResult<Vec<Value>> {
        Ok(workspaces().iter().map(|w| serde_json::from_str(&aiden_json::to_string(w)).unwrap()).collect())
    }
    async fn list_summaries(&self, _limit: u32, _cursor: Option<&str>) -> McpResult<Value> {
        Ok(json!({"summaries": []}))
    }
    async fn messages_window(&self, _chat_id: &str, _before: Option<&str>, _limit: u32) -> McpResult<Value> {
        Ok(json!({"chatId": "chat-1", "workspaceId": "ws-1", "title": "Test", "revision": "rev-1",
            "createdAt": "2026-11-24T00:00:00.000Z", "updatedAt": "2026-11-24T00:00:00.000Z", "messages": [], "hasOlder": false}))
    }
    async fn classify(&self, _chat_id: &str) -> McpResult<Option<String>> {
        Ok(None)
    }
    async fn is_listed_chat(&self, _chat_id: &str) -> McpResult<bool> {
        Ok(true)
    }
    fn has_recorded_request(&self, _device_id: &str, _target: RecordedTarget<'_>, _key: &str) -> bool {
        false
    }
    async fn create(&self, _device_id: &str, _key: &str, _input: Value) -> McpResult<Value> {
        // `throw new Error("raw internal secret path /tmp/private")`.
        Err(McpError::Internal)
    }
    async fn start_turn(&self, _device_id: &str, _chat_id: &str, _key: &str, _input: Value) -> McpResult<Value> {
        Ok(json!({"turnId": "t1", "streamId": "run-1", "status": "accepted",
            "message": {"id": "m1", "role": "user", "text": "Hello", "createdAt": "2026-11-24T00:00:00.000Z"}}))
    }
    fn stream_status(&self, _owner: &str, _run_id: &str) -> McpResult<McpStreamStatus> {
        Ok(McpStreamStatus { chat_id: "chat-1".to_owned(), state: (*self.state.lock().unwrap()).to_owned() })
    }
    fn pending_approval(&self, _owner: &str, _run_id: &str) -> Option<McpPendingApproval> {
        None
    }
    fn pending_question(&self, _owner: &str, _run_id: &str) -> bool {
        false
    }
    async fn cancel(&self, _owner: &str, _run_id: &str, _key: &str) -> McpResult<()> {
        Ok(())
    }
    fn watch(
        &self,
        _owner: &str,
        _run_id: &str,
        _on_change: Arc<tokio::sync::Notify>,
    ) -> McpResult<Box<dyn FnOnce() + Send>> {
        let detached = Arc::clone(&self.watch_detached);
        Ok(Box::new(move || detached.store(true, Ordering::SeqCst)))
    }
}

/// ts: AidenMcpToolRunner releases write authorization on unexpected errors, stops finished runs cleanly, and ends aborted waits
#[tokio::test(flavor = "multi_thread")]
async fn aiden_mcp_tool_runner_releases_write_authorization_on_unexpected_errors_stops_finished_runs_cleanly_and_ends_aborted_waits()
 {
    let releases = Arc::new(AtomicUsize::new(0));
    let acquired: Arc<Mutex<Vec<(String, bool)>>> = Arc::default();
    let services = Arc::new(StubServices { state: Mutex::new("running"), watch_detached: Arc::default() });
    let (acquired_log, release_count, provided) = (Arc::clone(&acquired), Arc::clone(&releases), Arc::clone(&services));
    let runner = AidenMcpToolRunner::new(AidenMcpToolDependencies {
        services: Arc::new(move || {
            let services = Arc::clone(&provided) as Arc<dyn AidenMcpServices>;
            Box::pin(async move { Ok(services) })
        }),
        acquire_authorization: Arc::new(move |app_id: &str, tracks: bool| {
            acquired_log.lock().unwrap().push((app_id.to_owned(), tracks));
            let release_count = Arc::clone(&release_count);
            Ok(Box::new(move || {
                release_count.fetch_add(1, Ordering::SeqCst);
            }) as Box<dyn FnOnce() + Send>)
        }),
        record_provenance: None,
        app_version: "0.69.0".to_owned(),
        host_name: Arc::new(|| Box::pin(async { "Studio Mac".to_owned() })),
        now: None,
        limits: None,
        analytics: Some(Arc::new(|_: &str, _: Value| {})),
    });
    let app = AidenMcpApp {
        id: "app-1".to_owned(),
        name: "Codex".to_owned(),
        capabilities: ["server:read", "chat:read", "chat:write"].into_iter().map(str::to_owned).collect(),
    };
    let result = |call: aiden_mcp_server::McpCallToolResult| serde_json::to_value(call).unwrap();

    // 1. Unexpected throw inside write handler releases authorization and redacts raw error message.
    let failed_start = result(
        runner
            .call_tool(
                &app,
                "aiden_chat_start",
                &json!({"clientRequestId": "req-boom-0001", "workspaceId": "workspace-1", "text": "Hello"}),
                CancellationToken::new(),
            )
            .await,
    );
    assert_eq!(refusal(&failed_start), "Aiden could not complete this request.");
    assert_eq!(releases.load(Ordering::SeqCst), 1);
    assert_eq!(acquired.lock().unwrap()[0], ("app-1".to_owned(), true));

    // 2. Stopping an already-finished run reports stopped: false without invoking cancel().
    *services.state.lock().unwrap() = "done";
    let stopped = result(
        runner
            .call_tool(
                &app,
                "aiden_chat_stop",
                &json!({"chatId": "chat-1", "runId": "run-1"}),
                CancellationToken::new(),
            )
            .await,
    );
    assert_eq!(structured(&stopped), json!({"chatId": "chat-1", "runId": "run-1", "stopped": false, "state": "done"}));
    assert_eq!(releases.load(Ordering::SeqCst), 2);

    // 3. Aborting the request during aiden_chat_wait ends the wait cleanly, detaches the watcher,
    //    and releases authorization.
    *services.state.lock().unwrap() = "running";
    let abort = CancellationToken::new();
    let waiting = {
        let abort = abort.clone();
        let app = app.clone();
        let runner = &runner;
        async move {
            runner
                .call_tool(
                    &app,
                    "aiden_chat_wait",
                    &json!({"chatId": "chat-1", "runId": "run-1", "timeoutSeconds": 10}),
                    abort,
                )
                .await
        }
    };
    let canceller = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        abort.cancel();
    };
    let (wait_result, ()) = tokio::join!(waiting, canceller);
    assert_eq!(refusal(&result(wait_result)), "The wait ended because the request closed.");
    assert!(services.watch_detached.load(Ordering::SeqCst));
    assert_eq!(releases.load(Ordering::SeqCst), 3);
}
