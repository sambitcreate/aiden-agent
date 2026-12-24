//! port-of: main/services/mcp-remote-transport.test.ts
//!
//! The send-fence cases (a child's isolated MCP client over the real Streamable HTTP transport
//! and the real background OAuth provider) and the provider-key case (the app's
//! `ProviderAuthHeader` over the same transport). The service `fetch` is an in-process fake
//! behind Aiden's fetch policy and the OAuth endpoints an in-process `HttpClient`: no socket, no
//! real network, no Keychain. The transport, reconnect and refresh-race cases live in
//! `crates/aiden-mcp-oauth/tests/parity/mcp_remote_transport.rs`.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use aiden_chat_orchestration::mcp::controls::{McpSecretStore as _, MemoryMcpSecretStore};
use aiden_chat_orchestration::mcp::provider_auth::{McpProviderAuthService, ProviderAuthHeader};
use aiden_core::{RandomIds, SystemClock};
use aiden_json::{Object, Value, json};
use aiden_mcp::fetch_policy::{FetchBody, FetchResponse, FetchSend, McpFetch, McpFetchPolicy, McpFetchPolicyOptions};
use aiden_mcp::http_transport::{AuthChallenge, HttpAuthProvider, McpHttpTransport};
use aiden_mcp::inventory::{
    McpGuardedCallOptions, McpToolCallParams, guarded_mcp_tool_call, read_guarded_mcp_inventory,
};
use aiden_mcp::rpc::{CallOptions, McpClient, McpError, McpFuture, McpRequester as _, Transport};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::client::McpOAuthFailure;
use aiden_mcp_oauth::hook::McpOAuthAuthProvider;
use aiden_mcp_oauth::http::{HttpClient, HttpRequest, HttpResponse};
use aiden_mcp_oauth::operation::McpOAuthOperationGate;
use aiden_mcp_oauth::provider::{
    McpOAuthLoopbackConfig, McpOAuthProvider, McpOAuthRuntime, McpOAuthStatusSink, NoConnectionPorts, RefreshLocks,
    background_provider,
};
use aiden_mcp_oauth::provider_auth::{
    McpProviderCredentialSource, McpProviderStoredCredential, mcp_provider_grant_binding, mcp_provider_grant_key,
    mcp_provider_key_fingerprint,
};
use aiden_mcp_oauth::session::{ClientInformation, McpOAuthSession, OAuthTokens, mcp_authorization_binding};
use aiden_mcp_oauth::store::{McpOAuthSessionStore, McpOAuthStoreError};
use aiden_subagent_tools::mcp::client_core::{
    IsolatedMcpRequestOptions, IsolatedSubagentMcpClient, IsolatedSubagentMcpClientDependencies, MakeTransportOptions,
    McpClientIsolatedAdapter, SubagentMcpConfigurationLease, with_isolated_subagent_mcp_client_core,
};
use aiden_subagent_tools::mcp::credential_core::SubagentMcpCredentialBoundary;
use aiden_subagent_tools::mcp::read::FenceFn;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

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

async fn until(predicate: impl Fn() -> bool, attempts: usize) {
    for _ in 0..attempts {
        if predicate() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!("MCP transport did not reach the expected state");
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type Handler = Arc<dyn Fn(FetchSend) -> McpFuture<'static, Result<FetchResponse, McpError>> + Send + Sync>;

struct FnFetch(Handler);

impl McpFetch for FnFetch {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        (self.0)(request)
    }
}

fn fetch_fn<F, Fut>(handler: F) -> Arc<dyn McpFetch>
where
    F: Fn(FetchSend) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<FetchResponse, McpError>> + Send + 'static,
{
    Arc::new(FnFetch(Arc::new(move |request| Box::pin(handler(request)))))
}

fn json_response(body: &Value, headers: &[(&str, &str)]) -> FetchResponse {
    let mut response =
        FetchResponse::bytes(200, aiden_json::to_string(body)).header("content-type", "application/json");
    for (name, value) in headers {
        response = response.header(*name, *value);
    }
    response
}

fn rpc(request: &FetchSend) -> Value {
    aiden_json::parse(&String::from_utf8_lossy(request.body.as_deref().unwrap_or_default())).expect("JSON-RPC body")
}

fn has_id(request: &Value) -> bool {
    request.get("id").is_some_and(|id| !id.is_null())
}

fn method_of(request: &Value) -> String {
    request.get("method").and_then(Value::as_str).unwrap_or_default().to_owned()
}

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

#[derive(Clone)]
struct StreamController(Arc<Mutex<Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>>>);

impl StreamController {
    fn enqueue(&self, text: &str) {
        if let Some(sender) = lock(&self.0).as_ref() {
            sender.send(text.as_bytes().to_vec()).ok();
        }
    }
}

fn sse_response() -> (FetchResponse, StreamController) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let body: Arc<dyn FetchBody> = Arc::new(StreamBody { receiver: tokio::sync::Mutex::new(receiver) });
    let mut response = FetchResponse::empty(200).header("content-type", "text/event-stream");
    response.body = Some(body);
    (response, StreamController(Arc::new(Mutex::new(Some(sender)))))
}

/// `createMcpRemoteTransport({ serviceUrl, fetch, authProvider })`.
fn remote_transport(fetch: Arc<dyn McpFetch>, auth: Arc<dyn HttpAuthProvider>) -> Arc<McpHttpTransport> {
    let policy = McpFetchPolicy::new(McpFetchPolicyOptions::new(SERVICE_URL, fetch)).expect("fetch policy");
    McpHttpTransport::with_auth(SERVICE_URL, policy, auth)
}

// ---------------------------------------------------------------------------------------------
// `storeBackedProvider` and `rotatingAuthority`.
// ---------------------------------------------------------------------------------------------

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
        allowed_workspace_ids: Vec::new(),
    }
}

#[derive(Clone)]
struct SharedSession(Arc<Mutex<McpOAuthSession>>);

impl SharedSession {
    fn new(tokens: OAuthTokens) -> Self {
        let binding = mcp_authorization_binding(SERVICE_URL, None, None).expect("binding");
        Self(Arc::new(Mutex::new(McpOAuthSession {
            tokens: Some(tokens),
            client_information: Some(ClientInformation {
                redirect_uris: vec!["http://127.0.0.1:41432/callback".to_owned()],
                ..ClientInformation::new("fixture-client")
            }),
            ..McpOAuthSession::bound(binding)
        })))
    }

    fn access_token(&self) -> String {
        lock(&self.0).tokens.clone().expect("stored tokens").access_token
    }
}

impl McpOAuthSessionStore for SharedSession {
    fn get(&self, _server_id: &str, _is_current: &dyn Fn() -> bool) -> Result<McpOAuthSession, McpOAuthStoreError> {
        Ok(lock(&self.0).clone())
    }

    fn set(
        &self,
        _server_id: &str,
        session: &McpOAuthSession,
        _is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        *lock(&self.0) = session.clone();
        Ok(())
    }

    fn clear(&self, _server_id: &str, _is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        *lock(&self.0) = McpOAuthSession::default();
        Ok(())
    }
}

struct NoStatus;

impl McpOAuthStatusSink for NoStatus {
    fn clear_auth_failure(&self, _server_id: &str) {}
    fn auth_failure(&self, _server_id: &str, _reason: aiden_mcp_oauth::provider::AuthFailureReason) {}
    fn background_sign_in_required(&self, _server_id: &str, _had_stored_sign_in: bool) {}
}

fn in_process_refresh_locks() -> Arc<RefreshLocks> {
    static LOCKS: OnceLock<Arc<RefreshLocks>> = OnceLock::new();
    Arc::clone(LOCKS.get_or_init(|| Arc::new(RefreshLocks::default())))
}

fn store_backed_provider(store: &SharedSession, http: Arc<dyn HttpClient>) -> Arc<McpOAuthProvider> {
    let runtime = Arc::new(McpOAuthRuntime {
        store: Arc::new(store.clone()),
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

struct ClosureHttp<F>(F);

impl<F> HttpClient for ClosureHttp<F>
where
    F: Fn(&HttpRequest) -> Result<HttpResponse, McpOAuthFailure> + Send + Sync,
{
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, McpOAuthFailure> {
        (self.0)(request)
    }
}

fn http_json(status: u16, body: &Value) -> HttpResponse {
    HttpResponse::json(status, &aiden_json::to_string(body))
}

#[derive(Default)]
struct AuthorityState {
    generation: u32,
    expired: bool,
    refresh_posts: usize,
    held: bool,
}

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

    fn accepts(&self, request: &FetchSend) -> bool {
        let state = lock(&self.state.0);
        request.headers.get("authorization")
            == Some(format!("Bearer {}-access-{}", self.grant, state.generation).as_str())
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
        OAuthTokens {
            access_token: format!("{}-access-{generation}", self.grant),
            token_type: "Bearer".to_owned(),
            refresh_token: Some(format!("{}-refresh-{generation}", self.grant)),
            ..OAuthTokens::default()
        }
    }

    fn http(&self) -> Arc<dyn HttpClient> {
        let authority = self.clone();
        Arc::new(ClosureHttp(move |request: &HttpRequest| {
            if request.url.contains("oauth-protected-resource") {
                return Ok(http_json(
                    200,
                    &json!({ "resource": SERVICE_URL, "authorization_servers": ["https://auth.example"] }),
                ));
            }
            if request.url == "https://auth.example/token" {
                let (mutex, released) = &*authority.state;
                let mut state = lock(mutex);
                state.refresh_posts += 1;
                let body = request.body.as_deref().unwrap_or_default();
                let presented = url::form_urlencoded::parse(body)
                    .find(|(key, _)| key == "refresh_token")
                    .map(|(_, value)| value.into_owned());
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
            Ok(http_json(
                200,
                &json!({
                    "issuer": "https://auth.example",
                    "authorization_endpoint": "https://auth.example/authorize",
                    "token_endpoint": "https://auth.example/token",
                    "response_types_supported": ["code"],
                    "code_challenge_methods_supported": ["S256"],
                }),
            ))
        }))
    }
}

/// A one-shot pause the test releases (`await gate`).
#[derive(Default)]
struct Gate {
    hold: AtomicBool,
    paused: AtomicBool,
    released: Mutex<bool>,
    wake: Condvar,
}

impl Gate {
    /// Pause here when a hold was requested (once).
    fn pass(&self) {
        if !self.hold.swap(false, Ordering::SeqCst) {
            return;
        }
        self.paused.store(true, Ordering::SeqCst);
        let mut released = lock(&self.released);
        while !*released {
            released = self.wake.wait(released).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn release(&self) {
        *lock(&self.released) = true;
        self.wake.notify_all();
    }
}

/// `provider.tokens = async () => { if (holdTokens) { ...; await gate; } return tokens(); }`: the
/// transport's token read through the real adapter, paused once on demand.
struct HeldTokens {
    inner: McpOAuthAuthProvider,
    gate: Arc<Gate>,
}

impl HttpAuthProvider for HeldTokens {
    fn token(&self) -> Result<Option<String>, McpError> {
        self.gate.pass();
        self.inner.token()
    }

    fn on_unauthorized(&self, challenge: &AuthChallenge) -> Result<(), McpError> {
        self.inner.on_unauthorized(challenge)
    }
}

// ---------------------------------------------------------------------------------------------
// The isolated child client's dependencies.
// ---------------------------------------------------------------------------------------------

struct Lease(CancellationToken);

impl SubagentMcpConfigurationLease for Lease {
    fn signal(&self) -> CancellationToken {
        self.0.clone()
    }

    fn assert_current(&self) -> Result<(), String> {
        Ok(())
    }
}

/// `{ createClient: () => client, makeTransport: () => transport, withConfigured: (_s, use) =>
/// use(), resolveAuth: async server => server, resolveCredentialBoundary: async () => ({ revision:
/// "fixture", redactText: text => text }) }`.
struct Dependencies {
    client: Arc<dyn IsolatedSubagentMcpClient>,
    transport: Mutex<Option<Arc<dyn Transport>>>,
}

#[async_trait]
impl IsolatedSubagentMcpClientDependencies for Dependencies {
    fn create_client(&self) -> Arc<dyn IsolatedSubagentMcpClient> {
        Arc::clone(&self.client)
    }

    async fn resolve_auth(
        &self,
        server: &McpServer,
        _active: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<McpServer, String> {
        Ok(server.clone())
    }

    async fn resolve_credential_boundary(
        &self,
        _server: &McpServer,
        _signal: &CancellationToken,
    ) -> Result<SubagentMcpCredentialBoundary, String> {
        Ok(SubagentMcpCredentialBoundary::from_parts("fixture", Arc::new(|text: &str| text.to_owned())))
    }

    fn make_transport(
        &self,
        _server: &McpServer,
        _active: Arc<dyn Fn() -> bool + Send + Sync>,
        _options: MakeTransportOptions,
    ) -> Result<Box<dyn std::any::Any + Send>, String> {
        let transport = lock(&self.transport).take().ok_or_else(|| "no transport".to_owned())?;
        Ok(Box::new(transport))
    }

    async fn with_configured(
        &self,
        _server: &McpServer,
        _active: Arc<dyn Fn() -> bool + Send + Sync>,
        operation: Pin<Box<dyn Future<Output = Result<Box<dyn std::any::Any + Send>, String>> + Send>>,
    ) -> Result<Box<dyn std::any::Any + Send>, String> {
        operation.await
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Path {
    Read,
    Mutation,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Headers,
    Refresh,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    Unchanged,
    Withdrawn,
    Revoked,
}

async fn http_call_during_oauth(path: Path, stage: Stage, change: Change) {
    let label = format!(
        "{}-{}-{}",
        if path == Path::Read { "read" } else { "mutation" },
        if stage == Stage::Headers { "headers" } else { "refresh" },
        match change {
            Change::Unchanged => "unchanged",
            Change::Withdrawn => "withdrawn",
            Change::Revoked => "revoked",
        }
    );
    let withdraw = change == Change::Withdrawn;
    let authority = RotatingAuthority::new(&label);
    let store = SharedSession::new(authority.initial_tokens());
    let provider = store_backed_provider(&store, authority.http());
    let tokens_gate = Arc::new(Gate::default());
    let stream: Arc<Mutex<Option<StreamController>>> = Arc::new(Mutex::new(None));
    let changed = Arc::new(AtomicBool::new(false));
    let charges = Arc::new(AtomicUsize::new(0));
    let grant_current = Arc::new(AtomicBool::new(true));
    let rpc_ids: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let pi = Arc::new(McpClient::new("send-fence", "1"));
    let client: Arc<dyn IsolatedSubagentMcpClient> = Arc::new(McpClientIsolatedAdapter::new(Arc::clone(&pi)));
    {
        let changed = Arc::clone(&changed);
        pi.on_notification(
            "notifications/tools/list_changed",
            Arc::new(move |_| changed.store(true, Ordering::SeqCst)),
        );
    }
    let (service, opened, listed_changed, ids) =
        (authority.clone(), Arc::clone(&stream), Arc::clone(&changed), Arc::clone(&rpc_ids));
    let fetch = fetch_fn(move |request| {
        let (authority, opened, changed, ids) =
            (service.clone(), Arc::clone(&opened), Arc::clone(&listed_changed), Arc::clone(&ids));
        async move {
            if request.method == "GET" {
                let (response, controller) = sse_response();
                *lock(&opened) = Some(controller);
                return Ok(response);
            }
            let body = rpc(&request);
            if !has_id(&body) {
                return Ok(FetchResponse::empty(202));
            }
            let method = method_of(&body);
            if method == "tools/call" {
                lock(&ids).push(body.get("id").cloned().unwrap_or(Value::Null));
                if !authority.accepts(&request) {
                    return Ok(FetchResponse::empty(401).header("www-authenticate", "Bearer"));
                }
            }
            let result = match method.as_str() {
                "initialize" => {
                    let mut result = initialized();
                    if let Value::Object(object) = &mut result {
                        object.insert("capabilities", json!({ "tools": { "listChanged": true } }));
                    }
                    result
                }
                "tools/list" => json!({ "tools": if changed.load(Ordering::SeqCst) { json!([]) } else { tools() } }),
                _ => json!({ "content": [] }),
            };
            Ok(json_response(
                &json!({ "jsonrpc": "2.0", "id": body.get("id").cloned(), "result": result }),
                &[("mcp-session-id", "send-fence")],
            ))
        }
    });
    let auth: Arc<dyn HttpAuthProvider> = Arc::new(HeldTokens {
        inner: McpOAuthAuthProvider::new(Arc::clone(&provider)),
        gate: Arc::clone(&tokens_gate),
    });
    let transport: Arc<dyn Transport> = remote_transport(fetch, auth);
    let signal = CancellationToken::new();
    let deps = Arc::new(Dependencies { client, transport: Mutex::new(Some(transport)) });
    let operation_signal = signal.clone();
    let outcome = with_isolated_subagent_mcp_client_core(
        &oauth_server(),
        &signal,
        Arc::new(Lease(signal.clone())),
        deps,
        move |port| async move {
            let signal = operation_signal;
            port.list_tools(&signal).await?;
            until(|| lock(&stream).is_some(), 500).await;
            if stage == Stage::Refresh {
                authority.expire();
                authority.hold();
            } else {
                tokens_gate.hold.store(true, Ordering::SeqCst);
            }
            let charge: FenceFn = {
                let charges = Arc::clone(&charges);
                Arc::new(move || {
                    charges.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            };
            let check_grant: FenceFn =
                {
                    let grant_current = Arc::clone(&grant_current);
                    Arc::new(move || {
                        if grant_current.load(Ordering::SeqCst) { Ok(()) } else { Err("Grant expired".to_owned()) }
                    })
                };
            let call = {
                let (port, signal) = (Arc::clone(&port), signal.clone());
                tokio::spawn(async move {
                    match path {
                        Path::Read => {
                            port.call_tool("example", Object::new(), &signal, Some(charge), Some(check_grant)).await
                        }
                        Path::Mutation => {
                            port.call_tool_raw("example", Object::new(), &signal, charge, Some(check_grant)).await
                        }
                    }
                })
            };
            if stage == Stage::Headers {
                until(|| tokens_gate.paused.load(Ordering::SeqCst), 500).await;
            } else {
                until(|| authority.refresh_posts() == 1, 500).await;
            }
            let staged = if stage == Stage::Refresh { 1 } else { 0 };
            let checked = (charges.load(Ordering::SeqCst), lock(&rpc_ids).len());
            if change == Change::Revoked {
                grant_current.store(false, Ordering::SeqCst);
            }
            if withdraw {
                lock(&stream).clone().expect("the GET stream opened").enqueue(
                    "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n",
                );
                until(|| changed.load(Ordering::SeqCst), 500).await;
            }
            tokens_gate.release();
            authority.release();
            assert_eq!(checked.0, staged);
            assert_eq!(checked.1, staged);
            let result = call.await.expect("call task");
            if withdraw {
                let error = result.expect_err("the withdrawn call rejects");
                assert!(error.contains("inventory changed"), "{error}");
            } else if !grant_current.load(Ordering::SeqCst) {
                let error = result.expect_err("the revoked call rejects");
                assert!(error.contains("Grant expired"), "{error}");
            } else {
                result.expect("the call succeeds");
            }
            let expected = staged + usize::from(change == Change::Unchanged);
            let ids = lock(&rpc_ids).clone();
            assert_eq!(ids.len(), expected);
            assert_eq!(charges.load(Ordering::SeqCst), expected.min(1));
            if stage == Stage::Refresh && change == Change::Unchanged {
                assert_eq!(ids[0], ids[1]);
            }
            if stage == Stage::Refresh {
                assert_eq!(store.access_token(), authority.valid());
            }
            Ok(())
        },
    )
    .await;
    outcome.expect("the operation completes");
}

/// ts: ${path} HTTP call with ${change} authority during OAuth ${stage}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_http_call_with_unchanged_authority_during_oauth_headers() {
    http_call_during_oauth(Path::Read, Stage::Headers, Change::Unchanged).await;
}

/// ts: ${path} HTTP call with ${change} authority during OAuth ${stage}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_http_call_with_withdrawn_authority_during_oauth_headers() {
    http_call_during_oauth(Path::Read, Stage::Headers, Change::Withdrawn).await;
}

/// ts: ${path} HTTP call with ${change} authority during OAuth ${stage}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_http_call_with_unchanged_authority_during_oauth_refresh() {
    http_call_during_oauth(Path::Read, Stage::Refresh, Change::Unchanged).await;
}

/// ts: ${path} HTTP call with ${change} authority during OAuth ${stage}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_http_call_with_withdrawn_authority_during_oauth_refresh() {
    http_call_during_oauth(Path::Read, Stage::Refresh, Change::Withdrawn).await;
}

/// ts: ${path} HTTP call with ${change} authority during OAuth ${stage}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_http_call_with_revoked_authority_during_oauth_refresh() {
    http_call_during_oauth(Path::Read, Stage::Refresh, Change::Revoked).await;
}

/// ts: ${path} HTTP call with ${change} authority during OAuth ${stage}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mutation_http_call_with_unchanged_authority_during_oauth_headers() {
    http_call_during_oauth(Path::Mutation, Stage::Headers, Change::Unchanged).await;
}

/// ts: ${path} HTTP call with ${change} authority during OAuth ${stage}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mutation_http_call_with_withdrawn_authority_during_oauth_headers() {
    http_call_during_oauth(Path::Mutation, Stage::Headers, Change::Withdrawn).await;
}

/// ts: ${path} HTTP call with ${change} authority during OAuth ${stage}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mutation_http_call_with_unchanged_authority_during_oauth_refresh() {
    http_call_during_oauth(Path::Mutation, Stage::Refresh, Change::Unchanged).await;
}

/// ts: ${path} HTTP call with ${change} authority during OAuth ${stage}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mutation_http_call_with_withdrawn_authority_during_oauth_refresh() {
    http_call_during_oauth(Path::Mutation, Stage::Refresh, Change::Withdrawn).await;
}

/// ts: ${path} HTTP call with ${change} authority during OAuth ${stage}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mutation_http_call_with_revoked_authority_during_oauth_refresh() {
    http_call_during_oauth(Path::Mutation, Stage::Refresh, Change::Revoked).await;
}

// ---------------------------------------------------------------------------------------------
// The provider-key connection.
// ---------------------------------------------------------------------------------------------

/// The saved provider key, with `resolveToken` paused once on demand.
struct FixtureCredentials {
    gate: Arc<Gate>,
}

impl McpProviderCredentialSource for FixtureCredentials {
    fn is_builtin(&self, _provider_id: &str) -> bool {
        true
    }

    fn stored_credential(&self, _provider_id: &str) -> Result<Option<McpProviderStoredCredential>, String> {
        self.gate.pass();
        Ok(Some(McpProviderStoredCredential::ApiKey(Some("fixture".to_owned()))))
    }

    fn shared_fingerprint(&self, _provider_id: &str) -> Result<Option<String>, String> {
        Ok(Some(mcp_provider_key_fingerprint("fixture")))
    }
}

/// ts: a newer listing on a non-notifying server withdraws a provider-key call held during credential lookup
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_newer_listing_on_a_non_notifying_server_withdraws_a_provider_key_call_held_during_credential_lookup() {
    let server = McpServer {
        id: "custom".to_owned(),
        name: "Custom".to_owned(),
        auth_provider: Some("openai".to_owned()),
        oauth: false,
        ..oauth_server()
    };
    let pi = Arc::new(McpClient::new("provider-send", "1"));
    let offered = Arc::new(Mutex::new(vec!["withdrawn".to_owned(), "current".to_owned()]));
    let gate = Arc::new(Gate::default());
    let received: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let probed = Arc::new(AtomicBool::new(false));
    let secrets = Arc::new(MemoryMcpSecretStore::new());
    secrets
        .set_internal(
            &mcp_provider_grant_key(&server.id),
            &mcp_provider_grant_binding(&server).expect("grant binding"),
            1_024,
        )
        .expect("the connection's grant");
    let service =
        Arc::new(McpProviderAuthService::new(secrets, Arc::new(FixtureCredentials { gate: Arc::clone(&gate) })));
    let header = ProviderAuthHeader::new(service, &server, Arc::new(|| true)).expect("provider auth header");
    let (shown, names, get_seen) = (Arc::clone(&offered), Arc::clone(&received), Arc::clone(&probed));
    let fetch = fetch_fn(move |request| {
        let (offered, received, probed) = (Arc::clone(&shown), Arc::clone(&names), Arc::clone(&get_seen));
        async move {
            assert_eq!(request.headers.get("authorization"), Some("Bearer fixture"));
            if request.method == "GET" {
                probed.store(true, Ordering::SeqCst);
                return Ok(FetchResponse::empty(405));
            }
            let body = rpc(&request);
            if !has_id(&body) {
                return Ok(FetchResponse::empty(202));
            }
            let method = method_of(&body);
            if method == "tools/call" {
                let name = body.get("params").and_then(|params| params.get("name")).and_then(Value::as_str);
                lock(&received).push(name.unwrap_or_default().to_owned());
            }
            let result = match method.as_str() {
                "initialize" => initialized(),
                "tools/list" => {
                    let names = lock(&offered).clone();
                    json!({ "tools": names.iter().map(|name| json!({ "name": name, "inputSchema": { "type": "object" } })).collect::<Vec<_>>() })
                }
                _ => json!({ "content": [] }),
            };
            Ok(json_response(
                &json!({ "jsonrpc": "2.0", "id": body.get("id").cloned(), "result": result }),
                &[("mcp-session-id", "provider-send")],
            ))
        }
    });
    pi.connect(remote_transport(fetch, Arc::new(header))).await.expect("connect");
    let client_id = Arc::as_ptr(&pi) as usize;
    let list = || {
        let pi = Arc::clone(&pi);
        read_guarded_mcp_inventory(
            client_id,
            async move {
                let listed = pi.request("tools/list", None, CallOptions::default()).await?;
                Ok(listed.get("tools").and_then(Value::as_array).cloned().unwrap_or_default())
            },
            Arc::new(|| Ok(())),
        )
    };
    let original = list().await.expect("the original listing");
    // The optional server-to-client stream probe reads the key too; let it settle first.
    until(|| probed.load(Ordering::SeqCst), 500).await;
    gate.hold.store(true, Ordering::SeqCst);
    let stale = {
        let (guard, pi) = (original.guard.clone(), Arc::clone(&pi));
        tokio::spawn(async move {
            guarded_mcp_tool_call(
                &guard,
                pi.as_ref(),
                McpToolCallParams { name: "withdrawn".to_owned(), arguments: None },
                McpGuardedCallOptions::default(),
            )
            .await
        })
    };
    until(|| gate.paused.load(Ordering::SeqCst), 500).await;
    *lock(&offered) = vec!["current".to_owned()];
    let latest = list().await.expect("the newer listing");
    let current = guarded_mcp_tool_call(
        &latest.guard,
        pi.as_ref(),
        McpToolCallParams { name: "current".to_owned(), arguments: None },
        McpGuardedCallOptions::default(),
    )
    .await;
    gate.release();
    current.expect("the current call succeeds");
    stale.await.expect("stale call task").expect_err("the held call is withdrawn");
    assert_eq!(lock(&received).clone(), vec!["current".to_owned()]);
    pi.close().await.ok();
}

/// `mcpAppToolVisibleToModel`: a helper is a model too, so it never sees an MCP App's app-only tools.
// rust-only: main offers them to helpers (subagent-mcp-client-core.ts:45), an Electron defect
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_is_never_offered_an_app_only_tool() {
    let fetch = fetch_fn(|request| async move {
        if request.method != "POST" {
            return Ok(FetchResponse::bytes(405, ""));
        }
        let body = rpc(&request);
        if !has_id(&body) {
            return Ok(FetchResponse::bytes(202, ""));
        }
        let result = match method_of(&body).as_str() {
            "initialize" => initialized(),
            _ => json!({ "tools": [
                { "name": "show_widget", "inputSchema": { "type": "object" } },
                { "name": "refresh", "inputSchema": { "type": "object" }, "_meta": { "ui": { "visibility": ["app"] } } },
            ] }),
        };
        let id = body.get("id").cloned().unwrap_or(Value::Null);
        Ok(json_response(&json!({ "jsonrpc": "2.0", "id": id, "result": result }), &[]))
    });
    let policy = McpFetchPolicy::new(McpFetchPolicyOptions::new(SERVICE_URL, fetch)).expect("fetch policy");
    let transport: Arc<dyn Transport> = McpHttpTransport::new(SERVICE_URL, policy);
    let client = McpClientIsolatedAdapter::new(Arc::new(McpClient::new("helper", "1")));
    let options = || IsolatedMcpRequestOptions { signal: CancellationToken::new(), timeout_ms: 5_000 };
    client.connect(Box::new(transport), options()).await.expect("connect");
    let page = client.list_tools(None, options()).await.expect("list");
    assert_eq!(page.tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(), ["show_widget"]);
}
