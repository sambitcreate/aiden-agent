//! port-of: main/services/mcp-remote-transport.test.ts
//!
//! The Streamable HTTP transport (`McpHttpTransport`) behind the app's MCP manager and OAuth
//! connections, driven exactly as the TS file drives `createMcpRemoteTransport`: the service
//! `fetch` is an in-process fake behind Aiden's fetch policy (no socket, no real network), OAuth
//! endpoints are an in-process `HttpClient`, and the background provider is the real
//! `background_provider` over a shared in-memory session store. The send-fence and provider-key
//! cases (which need the isolated subagent client core) live in
//! `crates/aiden-subagent-tools/tests/parity/mcp_remote_transport.rs`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use aiden_core::{RandomIds, SystemClock};
use aiden_json::{Value, json};
use aiden_mcp::connection::GenerationBoundConnectionCache;
use aiden_mcp::fetch_policy::{FetchBody, FetchResponse, FetchSend, McpFetch, McpFetchPolicy, McpFetchPolicyOptions};
use aiden_mcp::http_transport::{HttpAuthProvider, McpHttpTransport};
use aiden_mcp::inventory::{McpToolCallParams, call_mcp_tool};
use aiden_mcp::rpc::{AbortSignal, CallOptions, McpClient, McpError, McpFuture, McpRequester as _, Transport as _};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::client::McpOAuthFailure;
use aiden_mcp_oauth::hook::McpOAuthAuthProvider;
use aiden_mcp_oauth::http::{HttpClient, HttpRequest, HttpResponse};
use aiden_mcp_oauth::operation::McpOAuthOperationGate;
use aiden_mcp_oauth::provider::{
    McpOAuthLoopbackConfig, McpOAuthProvider, McpOAuthRuntime, McpOAuthStatusSink, NoConnectionPorts, RefreshLocks,
    background_provider,
};
use aiden_mcp_oauth::session::{
    ClientInformation, McpOAuthSession, OAuthTokens, ObservedTokens, mcp_authorization_binding,
    session_after_token_invalidation, session_with_saved_mcp_tokens,
};
use aiden_mcp_oauth::store::{McpOAuthSessionStore, McpOAuthStoreError};

const SERVICE_URL: &str = "https://mcp.example/mcp";

fn initialized() -> Value {
    json!({
        "protocolVersion": "2025-11-25",
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "fixture", "version": "1" },
    })
}

fn tools() -> Value {
    json!([{ "name": "example", "inputSchema": { "type": "object" } }])
}

/// `until`: poll every 2 ms, up to `attempts` times.
async fn until(predicate: impl Fn() -> bool, attempts: usize) {
    for _ in 0..attempts {
        if predicate() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!("MCP transport did not reach the expected state");
}

async fn delay(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------------------------------
// The service `fetch` fake.
// ---------------------------------------------------------------------------------------------

type Handler = Arc<dyn Fn(FetchSend) -> McpFuture<'static, Result<FetchResponse, McpError>> + Send + Sync>;

/// `fetch` as the TS fixtures write it: one async function of the request.
struct FnFetch(Handler);

impl McpFetch for FnFetch {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        (self.0)(request)
    }
}

fn fetch_fn<F, Fut>(handler: F) -> Arc<dyn McpFetch>
where
    F: Fn(FetchSend) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<FetchResponse, McpError>> + Send + 'static,
{
    Arc::new(FnFetch(Arc::new(move |request| Box::pin(handler(request)))))
}

/// `Response.json(body, { status, headers })`.
fn json_response(status: u16, body: &Value, headers: &[(&str, &str)]) -> FetchResponse {
    let mut response =
        FetchResponse::bytes(status, aiden_json::to_string(body)).header("content-type", "application/json");
    for (name, value) in headers {
        response = response.header(*name, *value);
    }
    response
}

fn empty(status: u16) -> FetchResponse {
    FetchResponse::empty(status)
}

/// `new TypeError(...)` thrown by `fetch`.
fn network_error(message: &str) -> McpError {
    McpError::io(message).with_class("TypeError")
}

/// The JSON-RPC request a POST carries.
fn rpc(request: &FetchSend) -> Value {
    aiden_json::parse(&String::from_utf8_lossy(request.body.as_deref().unwrap_or_default())).expect("JSON-RPC body")
}

fn has_id(request: &Value) -> bool {
    request.get("id").is_some_and(|id| !id.is_null())
}

fn header<'a>(request: &'a FetchSend, name: &str) -> Option<&'a str> {
    request.headers.get(name)
}

/// A `ReadableStream` the test controls (`controller.enqueue` / `controller.close`).
struct StreamBody {
    receiver: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>>,
}

impl FetchBody for StreamBody {
    fn next_chunk<'a>(&'a self) -> McpFuture<'a, Result<Option<Vec<u8>>, McpError>> {
        Box::pin(async move { Ok(self.receiver.lock().await.recv().await) })
    }

    fn cancel(&self, _reason: McpError) {
        if let Ok(mut receiver) = self.receiver.try_lock() {
            receiver.close();
        }
    }
}

/// The stream's controller.
#[derive(Clone)]
struct StreamController(Arc<Mutex<Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>>>);

impl StreamController {
    fn enqueue(&self, text: &str) {
        if let Some(sender) = lock(&self.0).as_ref() {
            sender.send(text.as_bytes().to_vec()).ok();
        }
    }

    fn close(&self) {
        lock(&self.0).take();
    }
}

/// `new Response(new ReadableStream({ start(controller) { ... } }), { headers: SSE })`.
fn sse_response(first: Option<&str>) -> (FetchResponse, StreamController) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let controller = StreamController(Arc::new(Mutex::new(Some(sender))));
    if let Some(first) = first {
        controller.enqueue(first);
    }
    let body: Arc<dyn FetchBody> = Arc::new(StreamBody { receiver: tokio::sync::Mutex::new(receiver) });
    let mut response = FetchResponse::empty(200).header("content-type", "text/event-stream");
    response.body = Some(body);
    (response, controller)
}

// ---------------------------------------------------------------------------------------------
// `createMcpRemoteTransport` and the generation-bound harness.
// ---------------------------------------------------------------------------------------------

/// `createMcpRemoteTransport({ serviceUrl, fetch, authProvider, isCurrent, onTerminalFailure })`.
fn remote_transport(
    fetch: Arc<dyn McpFetch>,
    auth: Option<Arc<dyn HttpAuthProvider>>,
    is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    on_terminal_failure: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Arc<McpHttpTransport> {
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.is_current = is_current;
    let policy = McpFetchPolicy::new(options).expect("fetch policy");
    let transport = match auth {
        Some(auth) => McpHttpTransport::with_auth(SERVICE_URL, policy, auth),
        None => McpHttpTransport::new(SERVICE_URL, policy),
    };
    if let Some(on_terminal_failure) = on_terminal_failure {
        transport.set_terminal_failure_listener(on_terminal_failure);
    }
    transport
}

/// `harness(fetch, authProvider)`: clients cached per generation, as the app's MCP manager does.
struct Harness {
    cache: GenerationBoundConnectionCache<McpClient, McpError>,
    errors: Arc<Mutex<Vec<McpError>>>,
    created: Arc<AtomicUsize>,
    fetch: Arc<dyn McpFetch>,
    auth: Option<Arc<dyn HttpAuthProvider>>,
}

impl Harness {
    fn new(fetch: Arc<dyn McpFetch>, auth: Option<Arc<dyn HttpAuthProvider>>) -> Self {
        Self {
            cache: GenerationBoundConnectionCache::default(),
            errors: Arc::new(Mutex::new(Vec::new())),
            created: Arc::new(AtomicUsize::new(0)),
            fetch,
            auth,
        }
    }

    async fn acquire(&self) -> Arc<McpClient> {
        let created = Arc::clone(&self.created);
        let errors = Arc::clone(&self.errors);
        let fetch = Arc::clone(&self.fetch);
        let auth = self.auth.clone();
        self.cache
            .get_or_connect(
                "server",
                move || {
                    created.fetch_add(1, Ordering::SeqCst);
                    McpClient::new("remote-regression", "1")
                },
                move |client, is_current, on_closed| {
                    let sink = Arc::clone(&errors);
                    client.on_error(Arc::new(move |error| lock(&sink).push(error)));
                    client.on_close(Arc::clone(&on_closed));
                    Box::pin(async move {
                        client.connect(remote_transport(fetch, auth, Some(is_current), Some(on_closed))).await
                    })
                },
                |client| {
                    Box::pin(async move {
                        client.close().await.ok();
                    })
                },
                None,
            )
            .await
            .expect("acquire a connected client")
    }

    fn created(&self) -> usize {
        self.created.load(Ordering::SeqCst)
    }

    fn errors(&self) -> Vec<McpError> {
        lock(&self.errors).clone()
    }
}

async fn list_tools(client: &McpClient) -> Result<Vec<Value>, McpError> {
    let listed = client.request("tools/list", None, CallOptions::default()).await?;
    Ok(listed.get("tools").and_then(Value::as_array).cloned().unwrap_or_default())
}

async fn call_tool(client: &McpClient, name: &str) -> Result<aiden_mcp::inventory::CallToolResult, McpError> {
    call_mcp_tool(
        client,
        McpToolCallParams { name: name.to_owned(), arguments: Some(json!({})) },
        CallOptions::default(),
    )
    .await
}

fn tool_name(tool: &Value) -> &str {
    tool.get("name").and_then(Value::as_str).unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// Session failures and the GET stream.
// ---------------------------------------------------------------------------------------------

async fn session_failure_preserves_transient_errors_and_never_replays_calls(stateful: bool) {
    let failure = Arc::new(Mutex::new(0u16));
    let calls = Arc::new(AtomicUsize::new(0));
    let (fail, called) = (Arc::clone(&failure), Arc::clone(&calls));
    let fixture = Harness::new(
        fetch_fn(move |request| {
            let failure = *lock(&fail);
            let called = Arc::clone(&called);
            async move {
                if request.method == "GET" {
                    return Ok(empty(405));
                }
                let body = rpc(&request);
                let method = body.get("method").and_then(Value::as_str).unwrap_or_default().to_owned();
                if method == "initialize" {
                    let headers: &[(&str, &str)] =
                        if stateful { &[("mcp-session-id", "fixture-session")] } else { &[] };
                    return Ok(json_response(
                        200,
                        &json!({ "jsonrpc": "2.0", "id": body.get("id").cloned(), "result": initialized() }),
                        headers,
                    ));
                }
                if method == "tools/call" {
                    called.fetch_add(1, Ordering::SeqCst);
                }
                if !has_id(&body) {
                    return Ok(empty(202));
                }
                if failure != 0 {
                    return Ok(FetchResponse::bytes(failure, "fixture failure"));
                }
                Ok(json_response(
                    200,
                    &json!({ "jsonrpc": "2.0", "id": body.get("id").cloned(), "result": { "tools": tools() } }),
                    &[],
                ))
            }
        }),
        None,
    );
    let first = fixture.acquire().await;
    assert_eq!(list_tools(&first).await.expect("listed").len(), 1);
    *lock(&failure) = 503;
    let error = list_tools(&first).await.expect_err("a 503 rejects");
    assert!(error.message().contains("503") || error.message().contains("fixture failure"), "{}", error.message());
    assert!(Arc::ptr_eq(&fixture.acquire().await, &first), "a temporary POST failure keeps the session");
    *lock(&failure) = 0;
    assert_eq!(list_tools(&first).await.expect("listed").len(), 1);
    *lock(&failure) = 404;
    call_tool(&first, "example").await.expect_err("the call fails");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the failed call is never replayed");
    *lock(&failure) = 0;
    let next = fixture.acquire().await;
    assert_eq!(Arc::ptr_eq(&next, &first), !stateful, "only an established session's 404 proves session loss");
    assert_eq!(list_tools(&next).await.expect("listed").len(), 1);
    assert_eq!(fixture.created(), if stateful { 2 } else { 1 });
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    fixture.cache.disconnect("server").await;
}

/// ts: HTTP ${stateful ? "session" : "stateless"} failure preserves transient errors and never replays calls
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn http_session_failure_preserves_transient_errors_and_never_replays_calls() {
    session_failure_preserves_transient_errors_and_never_replays_calls(true).await;
}

/// ts: HTTP ${stateful ? "session" : "stateless"} failure preserves transient errors and never replays calls
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn http_stateless_failure_preserves_transient_errors_and_never_replays_calls() {
    session_failure_preserves_transient_errors_and_never_replays_calls(false).await;
}

async fn get_reconnect(terminal: bool) {
    let stream: Arc<Mutex<Option<StreamController>>> = Arc::new(Mutex::new(None));
    let gets = Arc::new(AtomicUsize::new(0));
    let fail_next_get = Arc::new(AtomicBool::new(false));
    let (opened, counted, failing) = (Arc::clone(&stream), Arc::clone(&gets), Arc::clone(&fail_next_get));
    let fixture = Harness::new(
        fetch_fn(move |request| {
            let (opened, counted, failing) = (Arc::clone(&opened), Arc::clone(&counted), Arc::clone(&failing));
            async move {
                if request.method == "GET" {
                    counted.fetch_add(1, Ordering::SeqCst);
                    if failing.swap(false, Ordering::SeqCst) {
                        return Ok(empty(if terminal { 404 } else { 503 }));
                    }
                    let (response, controller) = sse_response(Some("retry: 1\n\n"));
                    *lock(&opened) = Some(controller);
                    return Ok(response);
                }
                let body = rpc(&request);
                if !has_id(&body) {
                    return Ok(empty(202));
                }
                let result = if body.get("method").and_then(Value::as_str) == Some("initialize") {
                    initialized()
                } else {
                    json!({ "tools": tools() })
                };
                Ok(json_response(
                    200,
                    &json!({ "jsonrpc": "2.0", "id": body.get("id").cloned(), "result": result }),
                    &[("mcp-session-id", "fixture-session")],
                ))
            }
        }),
        None,
    );
    let first = fixture.acquire().await;
    until(|| gets.load(Ordering::SeqCst) == 1 && lock(&stream).is_some(), 500).await;
    fail_next_get.store(true, Ordering::SeqCst);
    lock(&stream).clone().expect("the GET stream opened").close();
    // Session loss is reported; a transient status is retried quietly.
    if terminal {
        until(|| fixture.errors().iter().any(|error| error.class_name() == "McpSessionExpiredError"), 500).await;
    } else {
        until(|| gets.load(Ordering::SeqCst) == 3, 500).await;
    }
    let next = fixture.acquire().await;
    assert_eq!(Arc::ptr_eq(&next, &first), !terminal);
    assert_eq!(list_tools(&next).await.expect("listed").len(), 1);
    assert_eq!(fixture.created(), if terminal { 2 } else { 1 });
    until(|| gets.load(Ordering::SeqCst) == 3, 500).await;
    delay(20).await;
    assert_eq!(gets.load(Ordering::SeqCst), 3, "no abandoned old-session retry outlives terminal teardown");
    if terminal {
        assert!(first.is_closed());
    }
    fixture.cache.disconnect("server").await;
}

/// ts: HTTP GET reconnect ${terminal ? "session loss evicts and cancels retries" : "transient failure keeps the session"}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn http_get_reconnect_session_loss_evicts_and_cancels_retries() {
    get_reconnect(true).await;
}

/// ts: HTTP GET reconnect ${terminal ? "session loss evicts and cancels retries" : "transient failure keeps the session"}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn http_get_reconnect_transient_failure_keeps_the_session() {
    get_reconnect(false).await;
}

/// ts: HTTP tools/list POST succeeds on the same session after optional GET retries are exhausted
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn http_tools_list_post_succeeds_on_the_same_session_after_optional_get_retries_are_exhausted() {
    let stream: Arc<Mutex<Option<StreamController>>> = Arc::new(Mutex::new(None));
    let gets = Arc::new(AtomicUsize::new(0));
    let discovery_sessions: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let (opened, counted, sessions) = (Arc::clone(&stream), Arc::clone(&gets), Arc::clone(&discovery_sessions));
    let fixture = Harness::new(
        fetch_fn(move |request| {
            let (opened, counted, sessions) = (Arc::clone(&opened), Arc::clone(&counted), Arc::clone(&sessions));
            async move {
                if request.method == "GET" {
                    if counted.fetch_add(1, Ordering::SeqCst) + 1 > 1 {
                        return Ok(empty(503));
                    }
                    let (response, controller) = sse_response(Some("retry: 1\n\n"));
                    *lock(&opened) = Some(controller);
                    return Ok(response);
                }
                let body = rpc(&request);
                if !has_id(&body) {
                    return Ok(empty(202));
                }
                let method = body.get("method").and_then(Value::as_str).unwrap_or_default();
                if method == "tools/list" {
                    assert_eq!(request.method, "POST");
                    lock(&sessions).push(header(&request, "mcp-session-id").map(str::to_owned));
                }
                let result = if method == "initialize" { initialized() } else { json!({ "tools": tools() }) };
                Ok(json_response(
                    200,
                    &json!({ "jsonrpc": "2.0", "id": body.get("id").cloned(), "result": result }),
                    &[("mcp-session-id", "retained-session")],
                ))
            }
        }),
        None,
    );
    let first = fixture.acquire().await;
    assert_eq!(list_tools(&first).await.expect("listed").len(), 1);
    until(|| gets.load(Ordering::SeqCst) == 1 && lock(&stream).is_some(), 500).await;
    lock(&stream).clone().expect("the GET stream opened").close();
    until(
        || fixture.errors().iter().any(|error| error.message().contains("stream dropped and could not be reopened")),
        500,
    )
    .await;
    assert_eq!(gets.load(Ordering::SeqCst), 6, "the optional GET stream made every retry before exhausting");
    let cached = fixture.acquire().await;
    assert!(Arc::ptr_eq(&cached, &first));
    assert_eq!(tool_name(&list_tools(&cached).await.expect("listed")[0]), "example");
    assert_eq!(
        lock(&discovery_sessions).clone(),
        vec![Some("retained-session".to_owned()), Some("retained-session".to_owned())]
    );
    assert_eq!(fixture.created(), 1, "no new initialization was needed for successful discovery");
    assert!(!first.is_closed(), "the session remains attached after optional stream exhaustion");
    fixture.cache.disconnect("server").await;
}

// ---------------------------------------------------------------------------------------------
// The store-backed background provider (`storeBackedProvider`).
// ---------------------------------------------------------------------------------------------

/// `oauthServer`.
fn oauth_server() -> McpServer {
    McpServer {
        id: "server".to_owned(),
        name: "Fixture".to_owned(),
        transport: McpTransport::Http,
        command: None,
        args: Vec::new(),
        env: BTreeMap::new(),
        url: Some(SERVICE_URL.to_owned()),
        headers: BTreeMap::new(),
        oauth: true,
        auth_server_metadata_url: None,
        oauth_client_id: None,
        oauth_client_secret: None,
        description: None,
        auth_provider: None,
        preset_id: None,
        enabled: true,
        exposure: aiden_mcp::exposure::McpExposure::Auto,
        hidden_tools: Vec::new(),
    }
}

fn binding() -> String {
    mcp_authorization_binding(SERVICE_URL, None, None).expect("binding")
}

fn oauth_tokens(access: &str, refresh: &str) -> OAuthTokens {
    OAuthTokens {
        access_token: access.to_owned(),
        token_type: "Bearer".to_owned(),
        refresh_token: Some(refresh.to_owned()),
        ..OAuthTokens::default()
    }
}

/// `store = { session }`: one session another client may change at any time.
#[derive(Clone)]
struct SharedSession(Arc<Mutex<McpOAuthSession>>);

impl SharedSession {
    fn new(tokens: OAuthTokens) -> Self {
        Self(Arc::new(Mutex::new(McpOAuthSession { tokens: Some(tokens), ..McpOAuthSession::bound(binding()) })))
    }

    fn get(&self) -> McpOAuthSession {
        lock(&self.0).clone()
    }

    fn set(&self, session: McpOAuthSession) {
        *lock(&self.0) = session;
    }

    fn tokens(&self) -> OAuthTokens {
        self.get().tokens.expect("stored tokens")
    }
}

/// The provider's view of the shared session; `before_tokens` holds its third read open.
struct CountingStore {
    session: SharedSession,
    reads: AtomicUsize,
    before_tokens: Option<Box<dyn Fn() + Send + Sync>>,
}

impl McpOAuthSessionStore for CountingStore {
    fn get(&self, _server_id: &str, _is_current: &dyn Fn() -> bool) -> Result<McpOAuthSession, McpOAuthStoreError> {
        let snapshot = self.session.get();
        if self.reads.fetch_add(1, Ordering::SeqCst) + 1 == 3
            && let Some(before_tokens) = &self.before_tokens
        {
            before_tokens();
        }
        Ok(snapshot)
    }

    fn set(
        &self,
        _server_id: &str,
        session: &McpOAuthSession,
        _is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        self.session.set(session.clone());
        Ok(())
    }

    fn clear(&self, _server_id: &str, _is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        self.session.set(McpOAuthSession::default());
        Ok(())
    }
}

struct NoStatus;

impl McpOAuthStatusSink for NoStatus {
    fn clear_auth_failure(&self, _server_id: &str) {}
    fn auth_failure(&self, _server_id: &str, _reason: aiden_mcp_oauth::provider::AuthFailureReason) {}
    fn background_sign_in_required(&self, _server_id: &str, _had_stored_sign_in: bool) {}
}

/// `withInProcessMcpRefreshLock`: one lock map for the whole process.
fn in_process_refresh_locks() -> Arc<RefreshLocks> {
    static LOCKS: OnceLock<Arc<RefreshLocks>> = OnceLock::new();
    Arc::clone(LOCKS.get_or_init(|| Arc::new(RefreshLocks::default())))
}

/// `storeBackedProvider(store, beforeTokens)`: Aiden's real background provider over the shared
/// session, with the authority's OAuth endpoints as its HTTP client.
fn store_backed_provider(
    store: &SharedSession,
    http: Arc<dyn HttpClient>,
    before_tokens: Option<Box<dyn Fn() + Send + Sync>>,
) -> Arc<McpOAuthProvider> {
    {
        let mut session = lock(&store.0);
        if session.client_information.is_none() {
            session.client_information = Some(ClientInformation {
                redirect_uris: vec!["http://127.0.0.1:41432/callback".to_owned()],
                ..ClientInformation::new("fixture-client")
            });
        }
    }
    let runtime = Arc::new(McpOAuthRuntime {
        store: Arc::new(CountingStore { session: store.clone(), reads: AtomicUsize::new(0), before_tokens }),
        gate: Arc::new(McpOAuthOperationGate::new()),
        status: Arc::new(NoStatus),
        http,
        ids: Arc::new(RandomIds),
        clock: Arc::new(SystemClock::new()),
        open_browser: Arc::new(|_url: &str| Err("A background connection must not open a browser.".to_owned())),
        connection: Arc::new(NoConnectionPorts),
        client_version: "test".to_owned(),
        loopback: McpOAuthLoopbackConfig {
            port: 41432,
            redirect_uri: "http://127.0.0.1:41432/callback".to_owned(),
            timeout: Duration::from_secs(1),
            host: "127.0.0.1".to_owned(),
        },
        client_metadata_url: None,
        refresh_locks: in_process_refresh_locks(),
        publish: Arc::new(|_server_id, operation| operation()),
    });
    Arc::new(background_provider(runtime, &oauth_server(), None).expect("background provider"))
}

fn auth_of(provider: &Arc<McpOAuthProvider>) -> Arc<dyn HttpAuthProvider> {
    Arc::new(McpOAuthAuthProvider::new(Arc::clone(provider)))
}

fn http_json(status: u16, body: &Value) -> HttpResponse {
    HttpResponse::json(status, &aiden_json::to_string(body))
}

fn protected_resource() -> HttpResponse {
    http_json(200, &json!({ "resource": SERVICE_URL, "authorization_servers": ["https://auth.example"] }))
}

fn authorization_server_metadata() -> HttpResponse {
    http_json(
        200,
        &json!({
            "issuer": "https://auth.example",
            "authorization_endpoint": "https://auth.example/authorize",
            "token_endpoint": "https://auth.example/token",
            "response_types_supported": ["code"],
            "code_challenge_methods_supported": ["S256"],
        }),
    )
}

fn form_value(request: &HttpRequest, name: &str) -> Option<String> {
    let body = request.body.as_deref().unwrap_or_default();
    url::form_urlencoded::parse(body).find(|(key, _)| key == name).map(|(_, value)| value.into_owned())
}

struct ClosureHttp<F>(F);

impl<F> HttpClient for ClosureHttp<F>
where
    F: Fn(&HttpRequest) -> Result<HttpResponse, McpOAuthFailure> + Send + Sync,
{
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, McpOAuthFailure> {
        (self.0)(request)
    }
}

// ---------------------------------------------------------------------------------------------
// Stream reauthentication.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Failed,
    Successful,
    Transient,
}

#[derive(Default)]
struct AuthenticatedState {
    reject_old_token: bool,
    refresh_fails: bool,
    transient: bool,
    stream: Option<StreamController>,
    receives: bool,
    gets: usize,
    refreshes: usize,
}

/// `authenticatedFixture(mode)`.
struct AuthenticatedFixture {
    state: Arc<Mutex<AuthenticatedState>>,
    provider: Arc<McpOAuthProvider>,
    fetch: Arc<dyn McpFetch>,
}

impl AuthenticatedFixture {
    fn new(mode: Mode) -> Self {
        let label = match mode {
            Mode::Failed => "failed",
            Mode::Successful => "successful",
            Mode::Transient => "transient",
        };
        // A distinct grant per fixture: identical concurrent refreshes are shared process-wide.
        let store = SharedSession::new(oauth_tokens("old-token", &format!("refresh-token-{label}")));
        let state = Arc::new(Mutex::new(AuthenticatedState {
            refresh_fails: mode == Mode::Failed,
            transient: mode == Mode::Transient,
            ..AuthenticatedState::default()
        }));
        let oauth_state = Arc::clone(&state);
        let http: Arc<dyn HttpClient> = Arc::new(ClosureHttp(move |request: &HttpRequest| {
            if request.url.contains("oauth-protected-resource") {
                return Ok(protected_resource());
            }
            if request.url == "https://auth.example/token" {
                let mut state = lock(&oauth_state);
                state.refreshes += 1;
                return Ok(if state.refresh_fails {
                    http_json(503, &json!({ "error": "server_error" }))
                } else {
                    http_json(200, &json!({ "access_token": "fresh-token", "token_type": "Bearer" }))
                });
            }
            Ok(authorization_server_metadata())
        }));
        let provider = store_backed_provider(&store, http, None);
        let service_state = Arc::clone(&state);
        let fetch = fetch_fn(move |request| {
            let state = Arc::clone(&service_state);
            async move {
                let old_token = header(&request, "authorization") == Some("Bearer old-token");
                if request.method != "POST" {
                    let mut state = lock(&state);
                    state.gets += 1;
                    if state.reject_old_token && old_token {
                        return Ok(empty(401).header(
                            "www-authenticate",
                            "Bearer resource_metadata=\"https://mcp.example/.well-known/oauth-protected-resource\"",
                        ));
                    }
                    if state.reject_old_token && state.transient {
                        state.transient = false;
                        return Err(network_error("temporary stream fetch failure"));
                    }
                    state.receives = true;
                    let (response, controller) = sse_response(Some("retry: 1\n\n"));
                    state.stream = Some(controller);
                    return Ok(response);
                }
                if lock(&state).reject_old_token && old_token {
                    return Ok(empty(401));
                }
                let body = rpc(&request);
                let result = if body.get("method").and_then(Value::as_str) == Some("initialize") {
                    initialized()
                } else {
                    json!({ "tools": tools() })
                };
                if has_id(&body) {
                    return Ok(json_response(
                        200,
                        &json!({ "jsonrpc": "2.0", "id": body.get("id").cloned(), "result": result }),
                        &[("mcp-session-id", "authenticated-session")],
                    ));
                }
                Ok(empty(202))
            }
        });
        Self { state, provider, fetch }
    }

    fn interrupt(&self) {
        let stream = {
            let mut state = lock(&self.state);
            state.reject_old_token = true;
            state.receives = false;
            state.stream.clone()
        };
        stream.expect("the GET stream opened").close();
    }

    fn recover_authorization(&self) {
        lock(&self.state).refresh_fails = false;
    }

    fn receives(&self) -> bool {
        lock(&self.state).receives
    }

    fn refreshes(&self) -> usize {
        lock(&self.state).refreshes
    }
}

async fn stream_reauthentication(mode: Mode) {
    let remote = AuthenticatedFixture::new(mode);
    let fixture = Harness::new(Arc::clone(&remote.fetch), Some(auth_of(&remote.provider)));
    let first = fixture.acquire().await;
    assert_eq!(list_tools(&first).await.expect("listed").len(), 1);
    until(|| lock(&remote.state).stream.is_some(), 500).await;
    remote.interrupt();
    if mode == Mode::Failed {
        // The refresh failed for a transient reason: the optional GET stream stops, the sign-in stays.
        until(|| fixture.errors().iter().any(|error| error.class_name() == "McpOAuthRefreshUnavailableError"), 500)
            .await;
        remote.recover_authorization();
    } else {
        until(|| remote.receives(), 2500).await;
    }
    let next = fixture.acquire().await;
    assert!(Arc::ptr_eq(&next, &first), "only the optional stream failed; POSTs reauthenticate");
    assert_eq!(tool_name(&list_tools(&next).await.expect("listed")[0]), "example");
    assert_eq!(fixture.created(), 1);
    assert!(remote.refreshes() > 0, "the refresh ran through the adapted OAuth provider");
    fixture.cache.disconnect("server").await;
}

/// ts: ${mode} stream reauthentication keeps the cached client usable
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_stream_reauthentication_keeps_the_cached_client_usable() {
    stream_reauthentication(Mode::Failed).await;
}

/// ts: ${mode} stream reauthentication keeps the cached client usable
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn successful_stream_reauthentication_keeps_the_cached_client_usable() {
    stream_reauthentication(Mode::Successful).await;
}

/// ts: ${mode} stream reauthentication keeps the cached client usable
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transient_stream_reauthentication_keeps_the_cached_client_usable() {
    stream_reauthentication(Mode::Transient).await;
}

// ---------------------------------------------------------------------------------------------
// The rotating authority and refresh races.
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct AuthorityState {
    generation: u32,
    expired: bool,
    refresh_posts: usize,
    held: bool,
}

/// `rotatingAuthority(grant)`: each refresh token works exactly once.
#[derive(Clone)]
struct RotatingAuthority {
    grant: String,
    state: Arc<(Mutex<AuthorityState>, Condvar)>,
}

impl RotatingAuthority {
    fn new(grant: &str) -> Self {
        Self {
            grant: grant.to_owned(),
            state: Arc::new((
                Mutex::new(AuthorityState { generation: 1, ..AuthorityState::default() }),
                Condvar::new(),
            )),
        }
    }

    fn valid(&self) -> String {
        format!("{}-access-{}", self.grant, lock(&self.state.0).generation)
    }

    fn refresh_posts(&self) -> usize {
        lock(&self.state.0).refresh_posts
    }

    /// Only the newest access token works, and the first one stops working once expired.
    fn accepts(&self, request: &FetchSend) -> bool {
        let state = lock(&self.state.0);
        header(request, "authorization") == Some(format!("Bearer {}-access-{}", self.grant, state.generation).as_str())
            && !(state.expired && state.generation == 1)
    }

    fn expire(&self) {
        lock(&self.state.0).expired = true;
    }

    fn hold(&self) {
        lock(&self.state.0).held = true;
    }

    fn release(&self) {
        lock(&self.state.0).held = false;
        self.state.1.notify_all();
    }

    fn initial_tokens(&self) -> OAuthTokens {
        let generation = lock(&self.state.0).generation;
        oauth_tokens(&format!("{}-access-{generation}", self.grant), &format!("{}-refresh-{generation}", self.grant))
    }

    /// The OAuth endpoints (`authority.fetch` for every URL it serves).
    fn http(&self) -> Arc<dyn HttpClient> {
        let authority = self.clone();
        Arc::new(ClosureHttp(move |request: &HttpRequest| {
            if request.url.contains("oauth-protected-resource") {
                return Ok(protected_resource());
            }
            if request.url == "https://auth.example/token" {
                let (mutex, released) = &*authority.state;
                let mut state = lock(mutex);
                state.refresh_posts += 1;
                let presented = form_value(request, "refresh_token");
                while state.held {
                    state = released.wait(state).unwrap_or_else(PoisonError::into_inner);
                }
                if presented.as_deref() != Some(format!("{}-refresh-{}", authority.grant, state.generation).as_str()) {
                    return Ok(http_json(400, &json!({ "error": "invalid_grant" })));
                }
                state.generation += 1;
                let generation = state.generation;
                return Ok(http_json(
                    200,
                    &json!({
                        "access_token": format!("{}-access-{generation}", authority.grant),
                        "refresh_token": format!("{}-refresh-{generation}", authority.grant),
                        "token_type": "Bearer",
                    }),
                ));
            }
            Ok(authorization_server_metadata())
        }))
    }
}

fn result_for(body: &Value, result: Value) -> FetchResponse {
    json_response(200, &json!({ "jsonrpc": "2.0", "id": body.get("id").cloned(), "result": result }), &[])
}

fn unauthorized_bearer() -> FetchResponse {
    empty(401).header("www-authenticate", "Bearer")
}

/// ts: concurrent 401s from separate clients share one rotating refresh and keep the saved tokens
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_401s_from_separate_clients_share_one_rotating_refresh_and_keep_the_saved_tokens() {
    let authority = RotatingAuthority::new("concurrent");
    let store = SharedSession::new(authority.initial_tokens());
    let service = authority.clone();
    let fetch = fetch_fn(move |request| {
        let authority = service.clone();
        async move {
            if request.method == "GET" {
                return Ok(empty(405));
            }
            if !authority.accepts(&request) {
                return Ok(unauthorized_bearer());
            }
            let body = rpc(&request);
            if !has_id(&body) {
                return Ok(empty(202));
            }
            let initialize = body.get("method").and_then(Value::as_str) == Some("initialize");
            Ok(result_for(&body, if initialize { initialized() } else { json!({ "tools": tools() }) }))
        }
    });
    let clients: Vec<Arc<McpClient>> = (0..2).map(|_| Arc::new(McpClient::new("refresh-regression", "1"))).collect();
    for client in &clients {
        let provider = store_backed_provider(&store, authority.http(), None);
        client
            .connect(remote_transport(Arc::clone(&fetch), Some(auth_of(&provider)), None, None))
            .await
            .expect("connect");
    }
    authority.expire();
    authority.hold();
    let listed: Vec<_> = clients
        .iter()
        .map(|client| {
            let client = Arc::clone(client);
            tokio::spawn(async move { list_tools(&client).await })
        })
        .collect();
    until(|| authority.refresh_posts() >= 1, 500).await;
    delay(20).await;
    authority.release();
    let mut lengths = Vec::new();
    for listing in listed {
        lengths.push(listing.await.expect("listing task").expect("listed").len());
    }
    assert_eq!(lengths, vec![1, 1]);
    assert_eq!(authority.refresh_posts(), 1, "both clients shared one refresh_token POST");
    assert_eq!(store.tokens().access_token, "concurrent-access-2");
    assert_eq!(store.tokens().refresh_token.as_deref(), Some("concurrent-refresh-2"));
    for client in &clients {
        client.close().await.ok();
    }
}

/// ts: a stale invalid_grant never deletes tokens another client already rotated
#[test]
fn a_stale_invalid_grant_never_deletes_tokens_another_client_already_rotated() {
    let binding = binding();
    let store = SharedSession::new(oauth_tokens("stale-access", "stale-refresh"));
    let posts = Arc::new(AtomicUsize::new(0));
    let (rotating, counted, bound) = (store.clone(), Arc::clone(&posts), binding.clone());
    let http: Arc<dyn HttpClient> = Arc::new(ClosureHttp(move |request: &HttpRequest| {
        if request.url.contains("oauth-protected-resource") {
            return Ok(protected_resource());
        }
        if request.url == "https://auth.example/token" {
            counted.fetch_add(1, Ordering::SeqCst);
            let presented = form_value(request, "refresh_token");
            if presented.as_deref() == Some("stale-refresh") {
                // Another client rotated first and saved its result while this request was in flight.
                let rotated = session_with_saved_mcp_tokens(
                    &rotating.get(),
                    &bound,
                    &oauth_tokens("rotated-access", "rotated-refresh"),
                    None,
                    SystemClock::new().now_ms_f64(),
                );
                rotating.set(rotated);
                return Ok(http_json(400, &json!({ "error": "invalid_grant" })));
            }
            assert_eq!(presented.as_deref(), Some("rotated-refresh"));
            return Ok(http_json(
                200,
                &json!({ "access_token": "next-access", "refresh_token": "next-refresh", "token_type": "Bearer" }),
            ));
        }
        Ok(authorization_server_metadata())
    }));
    let provider = store_backed_provider(&store, http, None);
    assert!(provider.authorize_mcp().is_ok(), "AUTHORIZED");
    assert_eq!(posts.load(Ordering::SeqCst), 2);
    assert_eq!(store.tokens().access_token, "next-access");
    // Whereas the tokens a provider itself observed are still revocable.
    let observed = ObservedTokens {
        access_token: "next-access".to_owned(),
        refresh_token: Some("next-refresh".to_owned()),
        grant_id: None,
    };
    assert!(
        session_after_token_invalidation(&store.get(), Some(&observed), SystemClock::new().now_ms_f64())
            .and_then(|session| session.tokens)
            .is_none()
    );
}

/// ts: a delayed refresh holding a consumed token never rolls back tokens two later rotations saved
#[test]
fn a_delayed_refresh_holding_a_consumed_token_never_rolls_back_tokens_two_later_rotations_saved() {
    let authority = RotatingAuthority::new("delayed");
    let store = SharedSession::new(authority.initial_tokens());
    let (seen, captured) = std::sync::mpsc::channel::<()>();
    let held = Arc::new((Mutex::new(true), Condvar::new()));
    // This client reads refresh token 1, then stalls before presenting it.
    let gate = Arc::clone(&held);
    let delayed_provider = store_backed_provider(
        &store,
        authority.http(),
        Some(Box::new(move || {
            seen.send(()).ok();
            let (holding, released) = &*gate;
            let mut holding = lock(holding);
            while *holding {
                holding = released.wait(holding).unwrap_or_else(PoisonError::into_inner);
            }
        })),
    );
    let delayed = std::thread::spawn(move || delayed_provider.authorize_mcp().is_ok());
    captured.recv_timeout(Duration::from_secs(1)).expect("MCP transport did not reach the expected state");
    // Meanwhile other clients rotate 1 -> 2 -> 3 and persist each result.
    assert!(store_backed_provider(&store, authority.http(), None).authorize_mcp().is_ok(), "AUTHORIZED");
    assert!(store_backed_provider(&store, authority.http(), None).authorize_mcp().is_ok(), "AUTHORIZED");
    assert_eq!(store.tokens().refresh_token.as_deref(), Some("delayed-refresh-3"));
    *lock(&held.0) = false;
    held.1.notify_all();
    assert!(delayed.join().expect("the delayed refresh"), "AUTHORIZED");
    let latest = authority.initial_tokens();
    assert_eq!(
        store.tokens().refresh_token,
        latest.refresh_token,
        "the stored refresh token is the authority's newest"
    );
    assert_eq!(store.tokens().access_token, latest.access_token);
    // And it still works for the next rotation.
    let before = authority.refresh_posts();
    assert!(store_backed_provider(&store, authority.http(), None).authorize_mcp().is_ok(), "AUTHORIZED");
    assert_eq!(authority.refresh_posts(), before + 1);
    assert_eq!(store.tokens().refresh_token, authority.initial_tokens().refresh_token);
}

/// ts: a request cancelled while its 401 refresh is pending is never re-sent
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_cancelled_while_its_401_refresh_is_pending_is_never_re_sent() {
    let authority = RotatingAuthority::new("cancelled");
    let store = SharedSession::new(authority.initial_tokens());
    let tool_calls: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let cancellations: Arc<Mutex<Vec<(Value, bool)>>> = Arc::new(Mutex::new(Vec::new()));
    let (service, calls, cancelled) = (authority.clone(), Arc::clone(&tool_calls), Arc::clone(&cancellations));
    let fetch = fetch_fn(move |request| {
        let (authority, calls, cancelled) = (service.clone(), Arc::clone(&calls), Arc::clone(&cancelled));
        async move {
            if request.method == "GET" {
                return Ok(empty(405));
            }
            let body = rpc(&request);
            let method = body.get("method").and_then(Value::as_str).unwrap_or_default();
            if method == "tools/call" {
                lock(&calls).push(body.get("id").cloned().unwrap_or(Value::Null));
            }
            if method == "notifications/cancelled" {
                let request_id = body.get("params").and_then(|params| params.get("requestId")).cloned();
                lock(&cancelled).push((request_id.unwrap_or(Value::Null), authority.accepts(&request)));
            }
            if !authority.accepts(&request) {
                return Ok(unauthorized_bearer());
            }
            if !has_id(&body) {
                return Ok(empty(202));
            }
            Ok(result_for(&body, if method == "initialize" { initialized() } else { json!({ "content": [] }) }))
        }
    });
    let client = Arc::new(McpClient::new("cancel-regression", "1"));
    client.on_error(Arc::new(|_error| {}));
    let provider = store_backed_provider(&store, authority.http(), None);
    client.connect(remote_transport(fetch, Some(auth_of(&provider)), None, None)).await.expect("connect");
    authority.expire();
    authority.hold();
    let controller = AbortSignal::new();
    let call = {
        let (client, signal) = (Arc::clone(&client), controller.clone());
        tokio::spawn(async move {
            call_mcp_tool(
                client.as_ref(),
                McpToolCallParams { name: "example".to_owned(), arguments: Some(json!({})) },
                CallOptions { signal: Some(signal), ..CallOptions::default() },
            )
            .await
        })
    };
    until(|| authority.refresh_posts() >= 1, 500).await;
    controller.abort(McpError::io("caller cancelled"));
    let error = call.await.expect("call task").expect_err("the call rejects");
    assert!(error.message().contains("caller cancelled"), "{}", error.message());
    authority.release();
    // The cancellation waits for the pending refresh and goes out once, with the new token.
    until(|| !lock(&cancellations).is_empty(), 500).await;
    delay(20).await;
    let calls = lock(&tool_calls).clone();
    assert_eq!(calls.len(), 1, "the cancelled tools/call reached the server only once, before the refresh");
    assert_eq!(
        lock(&cancellations).clone(),
        vec![(calls[0].clone(), true)],
        "one cancellation, for that call, with the refreshed token"
    );
    assert_eq!(store.tokens().access_token, authority.valid(), "refreshed tokens persist");
    // The connection itself remains usable after the refresh.
    assert_eq!(call_tool(&client, "example").await.expect("called").content, Vec::<Value>::new());
    client.close().await.ok();
}

/// `SystemClock::now_ms` as the session helpers take it.
trait NowMs {
    fn now_ms_f64(&self) -> f64;
}

impl NowMs for SystemClock {
    fn now_ms_f64(&self) -> f64 {
        use aiden_core::Clock as _;
        self.now_ms() as f64
    }
}
