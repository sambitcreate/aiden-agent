//! port-of: main/services/mcp-oauth-flow.test.ts
//!
//! The real MCP OAuth provider and attended sign-in against a fake OAuth + MCP server on
//! `127.0.0.1`. The fake server's observed requests and accept/reject verdicts are the oracle; the
//! store is in memory but goes through the same JSON + parse round trip as the encrypted store, so
//! a new provider reading it sees what Aiden sees after a restart.

#![allow(clippy::type_complexity, reason = "the flow cases record heterogeneous closures")]

mod concurrent_sign_ins;
mod sign_in_secrets;

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, RandomIds, SystemClock};
use aiden_json::Value;
use aiden_mcp::fetch_policy::{FetchRequest, McpFetchPolicy, McpFetchPolicyOptions, SystemFetch};
use aiden_mcp::http_transport::McpHttpTransport;
use aiden_mcp::rpc::{CallOptions, McpClient, McpError, McpRequester};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::client::McpOAuthFailure;
use aiden_mcp_oauth::hook::{McpHttpConnectionPorts, McpOAuthAuthProvider};
use aiden_mcp_oauth::http::{HttpClient, HttpResponse};
use aiden_mcp_oauth::identity::mcp_oauth_binding_for_server;
use aiden_mcp_oauth::operation::McpOAuthOperationGate;
use aiden_mcp_oauth::provider::{
    AuthorizeOptions, BackgroundAuthError, CredentialScope, McpOAuthAuthorizationResult, McpOAuthConnectionPorts,
    McpOAuthLoopbackConfig, McpOAuthProvider, McpOAuthRuntime, McpOAuthStatusSink, ProbeOutcome, RefreshLocks,
    authorize_mcp_server, background_provider, background_provider_with_observer, read_mcp_oauth_sign_in_state,
};
use aiden_mcp_oauth::session::{
    ClientInformation, McpOAuthSession, McpOAuthSignInState, OAuthTokens, mcp_authorization_binding, mcp_scope_tokens,
    session_for_mcp_authorization_attempt, session_with_mcp_client_information, session_with_saved_mcp_tokens,
};
use aiden_mcp_oauth::store::{McpOAuthSessionSource, McpOAuthSessionStore, McpOAuthStoreError};

use crate::fake_oauth_server::{
    CannedResponse, FakeOAuthServer, FakeOAuthServerOptions, FakeTokenRequest, MetadataRedirect,
};
use crate::support::MemoryStore;

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a test runtime").block_on(future)
}

/// The loopback store: the in-memory encrypted store, with the TS fixture's two update shapes.
struct TestStore {
    inner: MemoryStore,
    atomic: bool,
}

impl TestStore {
    fn new(atomic: bool) -> Self {
        Self { inner: MemoryStore::default(), atomic }
    }
}

impl McpOAuthSessionSource for TestStore {
    fn read_map(&self) -> Result<BTreeMap<String, String>, McpOAuthStoreError> {
        self.inner.read_map()
    }

    fn decrypt(&self, ciphertext: &str) -> Result<McpOAuthSession, McpOAuthStoreError> {
        self.inner.decrypt(ciphertext)
    }
}

impl McpOAuthSessionStore for TestStore {
    fn get(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<McpOAuthSession, McpOAuthStoreError> {
        self.inner.get(server_id, is_current)
    }

    fn set(
        &self,
        server_id: &str,
        session: &McpOAuthSession,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        self.inner.set(server_id, session, is_current)
    }

    fn clear(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        self.inner.clear(server_id, is_current)
    }

    fn update(
        &self,
        server_id: &str,
        mutate: &mut dyn FnMut(&McpOAuthSession) -> Option<McpOAuthSession>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        if self.atomic {
            return self.inner.update(server_id, mutate, is_current);
        }
        let current = self.get(server_id, is_current)?;
        if let Some(next) = mutate(&current) {
            self.set(server_id, &next, is_current)?;
        }
        Ok(())
    }
}

/// `McpLiveStatusRegistry`'s OAuth half: needs-sign-in is "a server that was signed in".
#[derive(Default)]
struct RecordingStatus {
    needs_sign_in: Mutex<Vec<String>>,
    auth_failures: Mutex<Vec<String>>,
}

impl RecordingStatus {
    fn needs_sign_in(&self, server_id: &str) -> bool {
        self.needs_sign_in.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|id| id == server_id)
    }
}

impl McpOAuthStatusSink for RecordingStatus {
    fn clear_auth_failure(&self, server_id: &str) {
        self.needs_sign_in.lock().unwrap_or_else(PoisonError::into_inner).retain(|id| id != server_id);
    }

    fn auth_failure(&self, server_id: &str, _reason: aiden_mcp_oauth::provider::AuthFailureReason) {
        self.auth_failures.lock().unwrap_or_else(PoisonError::into_inner).push(server_id.to_owned());
    }

    fn background_sign_in_required(&self, server_id: &str, had_stored_sign_in: bool) {
        if had_stored_sign_in {
            let mut needs = self.needs_sign_in.lock().unwrap_or_else(PoisonError::into_inner);
            if !needs.iter().any(|id| id == server_id) {
                needs.push(server_id.to_owned());
            }
        }
    }
}

/// The browser: follow the consent page back to Aiden's loopback and keep the page Aiden answers.
fn browse(url: &str) -> String {
    (|| -> Result<String, String> {
        let (status, location, _) = crate::fake_oauth_server::http_get(url).map_err(|error| error.to_string())?;
        let Some(location) = location else { return Ok(format!("consent page {status}")) };
        let (_, _, body) = crate::fake_oauth_server::http_get(&location).map_err(|error| error.to_string())?;
        Ok(body)
    })()
    .unwrap_or_else(|error| format!("browser failed: {error}"))
}

#[derive(Default, Clone)]
struct ServerOverrides {
    headers: BTreeMap<String, String>,
    oauth_client_id: Option<String>,
    oauth_client_secret: Option<String>,
    url: Option<String>,
    oauth: bool,
}

#[derive(Default)]
struct Extra {
    server: ServerOverrides,
    client_metadata_url: Option<String>,
    atomic_store: bool,
}

struct Harness {
    fake: Arc<FakeOAuthServer>,
    store: Arc<dyn McpOAuthSessionStore>,
    status: Arc<RecordingStatus>,
    runtime: Arc<McpOAuthRuntime>,
    server: McpServer,
    opened: Arc<Mutex<Vec<url::Url>>>,
    pages: Arc<Mutex<Vec<Option<std::sync::mpsc::Receiver<String>>>>>,
}

impl Harness {
    fn setup(options: FakeOAuthServerOptions, extra: Extra) -> Self {
        let fake = FakeOAuthServer::start(options);
        let store_inner = TestStore::new(extra.atomic_store);
        let store: Arc<dyn McpOAuthSessionStore> = Arc::new(store_inner);
        let status = Arc::new(RecordingStatus::default());
        let opened = Arc::new(Mutex::new(Vec::new()));
        let pages: Arc<Mutex<Vec<Option<std::sync::mpsc::Receiver<String>>>>> = Arc::new(Mutex::new(Vec::new()));
        let server = McpServer {
            id: "custom-fake".to_owned(),
            name: "Fake".to_owned(),
            transport: McpTransport::Http,
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some(extra.server.url.clone().unwrap_or_else(|| fake.service_url.clone())),
            headers: extra.server.headers.clone(),
            oauth: extra.server.oauth || true,
            auth_server_metadata_url: None,
            oauth_client_id: extra.server.oauth_client_id.clone(),
            oauth_client_secret: extra.server.oauth_client_secret.clone(),
            enabled: true,
            exposure: aiden_mcp::exposure::McpExposure::Auto,
            ..McpServer::default()
        };
        let runtime = Arc::new(McpOAuthRuntime {
            store: Arc::clone(&store),
            gate: Arc::new(McpOAuthOperationGate::new()),
            status: status.clone(),
            http: Arc::new(
                aiden_mcp_oauth::http::UreqHttp::with_service_headers(
                    server.url.clone().unwrap_or_else(|| fake.service_url.clone()),
                    server.headers.clone(),
                )
                .expect("OAuth HTTP client"),
            ),
            ids: Arc::new(RandomIds),
            clock: Arc::new(SystemClock::new()),
            open_browser: {
                let opened = Arc::clone(&opened);
                let pages = Arc::clone(&pages);
                Arc::new(move |url: &str| {
                    let (sender, receiver) = channel();
                    {
                        let mut opened = opened.lock().unwrap_or_else(PoisonError::into_inner);
                        opened.push(url::Url::parse(url).map_err(|error| error.to_string())?);
                        pages.lock().unwrap_or_else(PoisonError::into_inner).push(Some(receiver));
                    }
                    let url = url.to_owned();
                    std::thread::spawn(move || drop(sender.send(browse(&url))));
                    Ok(())
                })
            },
            connection: Arc::new(McpHttpConnectionPorts::new()),
            client_version: "0.0.0-test".to_owned(),
            loopback: McpOAuthLoopbackConfig {
                port: 0,
                redirect_uri: "http://127.0.0.1:0/callback".to_owned(),
                timeout: Duration::from_secs(10),
                host: "127.0.0.1".to_owned(),
            },
            client_metadata_url: extra.client_metadata_url.clone(),
            refresh_locks: Arc::new(RefreshLocks::default()),
            publish: Arc::new(|_server_id, operation| operation()),
        });
        Self { fake, store, status, runtime, server, opened, pages }
    }

    fn authorize(&self, target: &McpServer) -> Result<McpOAuthAuthorizationResult, String> {
        authorize_mcp_server(&self.runtime, target, AuthorizeOptions::default()).map_err(|error| error.message)
    }

    fn authorize_default(&self) -> Result<McpOAuthAuthorizationResult, String> {
        self.authorize(&self.server)
    }

    fn provider(&self, target: &McpServer) -> Arc<McpOAuthProvider> {
        Arc::new(background_provider(Arc::clone(&self.runtime), target, None).expect("background provider"))
    }

    /// A chat-turn style connection: stored tokens only, then `tools/list`.
    fn background_connect(&self, target: &McpServer) -> Result<Vec<Value>, FlowFailure> {
        let provider = self.provider(target);
        self.connect_with_provider(target, provider)
    }

    fn connect_with_provider(
        &self,
        target: &McpServer,
        provider: Arc<McpOAuthProvider>,
    ) -> Result<Vec<Value>, FlowFailure> {
        self.connect_with_auth(target, Arc::new(McpOAuthAuthProvider::new(provider)))
    }

    fn connect_with_auth(
        &self,
        target: &McpServer,
        auth: Arc<dyn aiden_mcp::http_transport::HttpAuthProvider>,
    ) -> Result<Vec<Value>, FlowFailure> {
        let url = target.url.clone().ok_or_else(|| FlowFailure::Other("no URL".to_owned()))?;
        let policy = McpFetchPolicy::new(McpFetchPolicyOptions::new(url.clone(), SystemFetch::new()))
            .map_err(|error| FlowFailure::Other(error.message().to_owned()))?;
        let transport = McpHttpTransport::with_auth(url, policy, auth);
        let client = Arc::new(McpClient::new("background-test", "1"));
        block_on(async {
            match tokio::time::timeout(Duration::from_secs(10), async {
                client.connect(transport.clone()).await?;
                client.request("tools/list", None, CallOptions::default()).await
            })
            .await
            {
                Ok(Ok(value)) => Ok(value.get("tools").and_then(Value::as_array).cloned().unwrap_or_default()),
                Ok(Err(error)) => Err(FlowFailure::from_mcp(error)),
                Err(_) => Err(FlowFailure::Other("the connection timed out".to_owned())),
            }
        })
    }

    fn session(&self) -> McpOAuthSession {
        self.store.get(&self.server.id, &|| true).expect("stored session")
    }

    fn seed(&self, session: &McpOAuthSession) {
        self.store.set(&self.server.id, session, &|| true).expect("seed the session");
    }

    fn store_is_empty(&self) -> bool {
        let session = self.session();
        session.authorization_binding.is_none()
            && session.client_information.is_none()
            && session.tokens.is_none()
            && session.grant_id.is_none()
            && session.code_verifier.is_none()
            && session.granted_scope.is_none()
    }

    fn sign_in_state(&self, target: &McpServer) -> McpOAuthSignInState {
        read_mcp_oauth_sign_in_state(self.store.as_ref(), &self.server.id, Some(target)).expect("sign-in state")
    }

    fn page(&self, index: usize) -> String {
        let receiver = self
            .pages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(index)
            .and_then(Option::take)
            .expect("the page was opened");
        receiver.recv_timeout(Duration::from_secs(10)).expect("the browser page was answered")
    }

    fn binding(&self, target: &McpServer) -> String {
        mcp_oauth_binding_for_server(target).expect("binding")
    }

    fn background_connect_default(&self) -> Result<Vec<Value>, FlowFailure> {
        self.background_connect(&self.server)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum FlowFailure {
    SignInRequired,
    RefreshUnavailable,
    Other(String),
}

impl FlowFailure {
    fn from_mcp(error: McpError) -> Self {
        match error.class_name() {
            "McpAuthRequiredError" => Self::SignInRequired,
            "McpOAuthRefreshUnavailableError" => Self::RefreshUnavailable,
            _ => Self::Other(error.message().to_owned()),
        }
    }
}

fn refresh_verdicts(fake: &FakeOAuthServer) -> Vec<(u16, Option<String>)> {
    fake.seen
        .token_requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|request: &&FakeTokenRequest| request.grant == "refresh_token")
        .map(|request| (request.status, request.error.clone()))
        .collect()
}

fn token_traffic(fake: &FakeOAuthServer) -> (usize, usize, usize) {
    (
        fake.seen.registrations.lock().unwrap_or_else(PoisonError::into_inner).len(),
        fake.seen.token_requests.lock().unwrap_or_else(PoisonError::into_inner).len(),
        fake.seen.authorizations.lock().unwrap_or_else(PoisonError::into_inner).len(),
    )
}

/// `holdNextRefresh`: the rotated tokens and a release lever for the held response.
struct HeldRefresh {
    rotated: Receiver<crate::fake_oauth_server::FakeTokens>,
    release: Sender<()>,
}

fn hold_next_refresh(fake: &Arc<FakeOAuthServer>) -> HeldRefresh {
    let (rotated_tx, rotated) = channel();
    let (release, released) = channel::<()>();
    let mut slot = fake.control.before_refresh_response.lock().unwrap_or_else(PoisonError::into_inner);
    let mut released = Some(released);
    *slot = Some(Box::new(move |tokens| {
        rotated_tx.send(tokens.clone()).ok();
        released.take()
    }));
    HeldRefresh { rotated, release }
}

/// Client B as another process sees it: its own runtime (gate and refresh locks), the same store.
fn other_process_refresh(harness: &Harness) -> Result<String, FlowFailure> {
    let runtime = Arc::new(McpOAuthRuntime {
        store: Arc::clone(&harness.store),
        gate: Arc::new(McpOAuthOperationGate::new()),
        status: Arc::new(RecordingStatus::default()),
        http: Arc::clone(&harness.runtime.http),
        ids: Arc::clone(&harness.runtime.ids),
        clock: Arc::clone(&harness.runtime.clock),
        open_browser: Arc::new(|_url: &str| Ok(())),
        connection: Arc::new(McpHttpConnectionPorts::new()),
        client_version: "0.0.0-test".to_owned(),
        loopback: harness.runtime.loopback.clone(),
        client_metadata_url: None,
        refresh_locks: Arc::new(RefreshLocks::default()),
        publish: Arc::new(|_server_id, operation| operation()),
    });
    let provider = background_provider(runtime, &harness.server, None).expect("another process's provider");
    match provider.refresh() {
        Ok(_) => Ok("AUTHORIZED".to_owned()),
        Err(BackgroundAuthError::SignInRequired(_)) => Err(FlowFailure::SignInRequired),
        Err(BackgroundAuthError::RefreshUnavailable(error)) => Err(FlowFailure::Other(error.to_string())),
        Err(BackgroundAuthError::Other(message)) => Err(FlowFailure::Other(message)),
    }
}

fn stored_token_expires_in(harness: &Harness, in_ms: Option<i64>) {
    let mut session = harness.session();
    session.expires_at = in_ms.map(|in_ms| (SystemClock::new().now_ms() + in_ms) as f64);
    harness.seed(&session);
}

fn unused_non_ephemeral_port() -> u16 {
    let start = 18_000 + (std::process::id() % 12_000) as u16;
    for offset in 0..64u16 {
        let candidate = 18_000 + ((start - 18_000 + offset) % 12_000);
        if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", candidate)) {
            drop(listener);
            return candidate;
        }
    }
    panic!("Could not find an unused non-ephemeral loopback port.");
}

fn register_guard() -> std::sync::MutexGuard<'static, ()> {
    crate::support::sockets_and_spawns()
}

/// ts: a confidential-only server completes sign-in with the issued secret and refreshes after a restart
#[test]
fn a_confidential_only_server_completes_sign_in_with_the_issued_secret_and_refreshes_after_a_restart() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            issue_secret: true,
            require_secret: true,
            auth_methods: vec!["client_secret_basic".to_owned(), "client_secret_post".to_owned()],
            ..FakeOAuthServerOptions::default()
        },
        Extra::default(),
    );
    assert_eq!(h.authorize_default().expect("authorized").authorized, true);
    assert!(h.page(0).contains("Connected"));
    let exchange = h
        .fake
        .seen
        .token_requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|request| request.grant == "authorization_code")
        .cloned()
        .expect("the code exchange");
    assert_eq!(exchange.status, 200);
    assert!(exchange.presented_secret);
    assert_eq!(exchange.auth_method, "basic");
    let stored = h.session();
    assert_eq!(stored.client_information.as_ref().and_then(|client| client.client_secret.as_deref()), Some("secret-1"));
    assert!(stored.tokens.as_ref().and_then(|tokens| tokens.refresh_token.clone()).is_some());

    // Restart: the access token expired; a background provider refreshes with the stored secret.
    h.fake.expire_access_tokens();
    assert_eq!(h.background_connect_default().expect("reconnected").len(), 1);
    assert_eq!(refresh_verdicts(&h.fake), vec![(200, None)]);
    assert_eq!(
        h.fake
            .seen
            .token_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|r| r.grant == "refresh_token")
            .unwrap()
            .presented_secret,
        true
    );
    assert_eq!(
        h.fake.seen.registrations.lock().unwrap_or_else(PoisonError::into_inner).len(),
        1,
        "the stored registration is reused"
    );
    assert_ne!(
        h.session().tokens.as_ref().map(|tokens| tokens.access_token.clone()),
        stored.tokens.map(|tokens| tokens.access_token)
    );
}

/// ts: a public-only server registers a native Aiden Agent client and exchanges without a secret
#[test]
fn a_public_only_server_registers_a_native_aiden_agent_client_and_exchanges_without_a_secret() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions { auth_methods: vec!["none".to_owned()], ..FakeOAuthServerOptions::default() },
        Extra::default(),
    );
    h.authorize_default().expect("authorized");
    let registrations = h.fake.seen.registrations.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let registration = &registrations[0];
    assert_eq!(registration.get("client_name").and_then(Value::as_str), Some("Aiden Agent"));
    assert_eq!(registration.get("token_endpoint_auth_method").and_then(Value::as_str), Some("none"));
    assert_eq!(registration.get("application_type").and_then(Value::as_str), Some("native"));
    let redirect = registration
        .get("redirect_uris")
        .and_then(Value::as_array)
        .and_then(|uris| uris[0].as_str())
        .unwrap_or_default();
    assert!(
        redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/callback"),
        "the loopback redirect URI: {redirect}"
    );
    let authorizations = h.fake.seen.authorizations.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let consent = &authorizations[0];
    let query: BTreeMap<String, String> =
        consent.query_pairs().map(|(name, value)| (name.into_owned(), value.into_owned())).collect();
    assert_eq!(query.get("redirect_uri").map(String::as_str), Some(redirect));
    let verdicts: Vec<(String, String, u16)> = h
        .fake
        .seen
        .token_requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|request| (request.grant.clone(), request.auth_method.clone(), request.status))
        .collect();
    assert_eq!(verdicts, vec![("authorization_code".to_owned(), "none".to_owned(), 200)]);
    assert!(h.sign_in_state(&h.server).authorized);
}

/// ts: a server that supports client metadata documents gets Aiden's document URL instead of a registration
#[test]
fn a_server_that_supports_client_metadata_documents_gets_aidens_document_url_instead_of_a_registration() {
    let _serial = register_guard();
    let document_url = "https://aiden.example/mcp/client-metadata.json";
    let h = Harness::setup(
        FakeOAuthServerOptions { cimd_client_id: Some(document_url.to_owned()), ..FakeOAuthServerOptions::default() },
        Extra { client_metadata_url: Some(document_url.to_owned()), ..Extra::default() },
    );
    h.authorize_default().expect("authorized");
    assert_eq!(h.fake.seen.registrations.lock().unwrap_or_else(PoisonError::into_inner).len(), 0);
    let authorizations = h.fake.seen.authorizations.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(
        authorizations[0].query_pairs().find(|(name, _)| name == "client_id").map(|(_, value)| value.into_owned()),
        Some(document_url.to_owned())
    );
    assert_eq!(
        h.fake.seen.token_requests.lock().unwrap_or_else(PoisonError::into_inner)[0].client_id.as_deref(),
        Some(document_url)
    );
    assert!(h.session().tokens.is_some());
    // Background refresh identifies with the same document, still without registering.
    h.fake.expire_access_tokens();
    h.background_connect_default().expect("reconnected");
    assert_eq!(h.fake.seen.registrations.lock().unwrap_or_else(PoisonError::into_inner).len(), 0);
    let last = h
        .fake
        .seen
        .token_requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .last()
        .cloned()
        .expect("a token request");
    assert_eq!(
        (last.grant.as_str(), last.client_id.as_deref(), last.status),
        ("refresh_token", Some(document_url), 200)
    );
}

/// ts: without document support the same configuration falls back to dynamic registration
#[test]
fn without_document_support_the_same_configuration_falls_back_to_dynamic_registration() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions::default(),
        Extra {
            client_metadata_url: Some("https://aiden.example/mcp/client-metadata.json".to_owned()),
            ..Extra::default()
        },
    );
    h.authorize_default().expect("authorized");
    assert_eq!(h.fake.seen.registrations.lock().unwrap_or_else(PoisonError::into_inner).len(), 1);
    let authorizations = h.fake.seen.authorizations.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(
        authorizations[0].query_pairs().find(|(name, _)| name == "client_id").map(|(_, value)| value.into_owned()),
        Some("client-1".to_owned())
    );
}

/// ts: a stale client_id sends the background connection to sign-in, and Authorize registers and stores a new client
#[test]
fn a_stale_client_id_sends_the_background_connection_to_sign_in_and_authorize_registers_and_stores_a_new_client() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    h.authorize_default().expect("authorized");
    h.fake.forget_clients();
    h.fake.expire_access_tokens();
    let before = token_traffic(&h.fake);
    assert_eq!(h.background_connect_default().expect_err("needs sign-in"), FlowFailure::SignInRequired);
    let refresh = h
        .fake
        .seen
        .token_requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .last()
        .cloned()
        .expect("a token request");
    assert_eq!((refresh.grant.as_str(), refresh.error.as_deref()), ("refresh_token", Some("invalid_client")));
    assert_eq!(token_traffic(&h.fake).0, before.0, "a background connection never registers");
    assert_eq!(token_traffic(&h.fake).2, before.2);
    assert!(h.status.needs_sign_in(&h.server.id));
    let after = h.sign_in_state(&h.server);
    assert_eq!(
        (after.authorized, after.needs_sign_in, after.has_session),
        (false, true, true),
        "needs sign-in is read from the store, so it survives a restart"
    );

    h.authorize(&h.server).expect("re-authorized");
    assert_eq!(h.fake.seen.registrations.lock().unwrap_or_else(PoisonError::into_inner).len(), 2);
    let authorizations = h.fake.seen.authorizations.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(
        authorizations.last().and_then(|url| url
            .query_pairs()
            .find(|(name, _)| name == "client_id")
            .map(|(_, value)| value.into_owned())),
        Some("client-2".to_owned())
    );
    assert_eq!(
        h.session().client_information.as_ref().map(|client| client.client_id.clone()),
        Some("client-2".to_owned())
    );
    let state = h.sign_in_state(&h.server);
    assert_eq!((state.authorized, state.needs_sign_in, state.has_session), (true, false, true));
    assert!(!h.status.needs_sign_in(&h.server.id));
}

/// ts: protected-resource metadata follows a same-origin redirect without the server's credentials
#[test]
fn protected_resource_metadata_follows_a_same_origin_redirect_without_the_servers_credentials() {
    let _serial = register_guard();
    let mut headers = BTreeMap::new();
    headers.insert("x-api-key".to_owned(), "service-secret".to_owned());
    let h = Harness::setup(
        FakeOAuthServerOptions {
            metadata_redirect: Some(MetadataRedirect::SameOrigin),
            ..FakeOAuthServerOptions::default()
        },
        Extra { server: ServerOverrides { headers, ..ServerOverrides::default() }, ..Extra::default() },
    );
    h.authorize_default().expect("authorized");
    let original = h.fake.seen.requests_under("/.well-known/oauth-protected-resource");
    assert_eq!(
        original[0].headers.get("x-api-key").map(String::as_str),
        Some("service-secret"),
        "the configured header goes to the service origin"
    );
    let moved = h.fake.seen.requests_to("/moved/oauth-protected-resource");
    assert!(!moved.is_empty(), "the redirect was followed");
    assert_eq!(moved[0].headers.get("x-api-key"), None, "a redirect hop never carries configured headers");
    assert_eq!(moved[0].headers.get("authorization"), None);
    assert!(h.session().tokens.is_some());
}

/// ts: a cross-origin protected-resource redirect is a discovery miss, so discovery falls back to the server's origin
#[test]
fn a_cross_origin_protected_resource_redirect_is_a_discovery_miss_so_discovery_falls_back_to_the_servers_origin() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            metadata_redirect: Some(MetadataRedirect::CrossOrigin),
            ..FakeOAuthServerOptions::default()
        },
        Extra::default(),
    );
    h.authorize_default().expect("authorized");
    assert_eq!(h.fake.seen.requests_to("/moved/oauth-protected-resource").len(), 0, "the other origin is never asked");
    assert!(
        !h.fake.seen.requests_under("/.well-known/oauth-authorization-server").is_empty(),
        "the server origin's metadata was used"
    );
    assert!(h.session().tokens.is_some());
}

/// rust-only: Pi asks an authorization server without a metadata document at `/register`, `/authorize`
/// and `/token` of its origin (`@earendil-works/pi-mcp` `oauth/flow.js`)
#[test]
fn an_authorization_server_without_a_document_is_asked_at_the_default_addresses() {
    let _serial = register_guard();
    let options = FakeOAuthServerOptions { undescribed: true, ..FakeOAuthServerOptions::default() };
    let h = Harness::setup(options, Extra::default());
    h.authorize_default().expect("authorized");
    for path in ["/register", "/authorize", "/token"] {
        assert_eq!(h.fake.seen.requests_to(path).len(), 1, "{path}");
    }
    h.fake.expire_access_tokens();
    assert_eq!(h.background_connect_default().expect("renewed").len(), 1);
    assert_eq!(h.fake.seen.requests_to("/token").len(), 2);
}

/// ts: an unreachable authorization server is reported by host and cause
#[test]
fn an_unreachable_authorization_server_is_reported_by_host_and_cause() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    let closed_port = unused_non_ephemeral_port();
    let server = McpServer { url: Some(format!("http://127.0.0.1:{closed_port}/mcp")), ..h.server.clone() };
    let error = h.authorize(&server).expect_err("unreachable");
    assert!(
        error.contains(&format!("Could not reach 127.0.0.1:{closed_port}: ECONNREFUSED")),
        "the host and cause: {error}"
    );
}

/// ts: a denied consent shows the provider's reason in Aiden and on a failure page, and stores nothing
#[test]
fn a_denied_consent_shows_the_providers_reason_in_aiden_and_on_a_failure_page_and_stores_nothing() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            deny_authorization: Some((
                "access_denied".to_owned(),
                Some("The workspace admin blocked this app.\u{7}".to_owned()),
            )),
            ..FakeOAuthServerOptions::default()
        },
        Extra::default(),
    );
    let error = h.authorize_default().expect_err("denied");
    assert!(error.contains("denied"), "{error}");
    assert!(error.contains("The workspace admin blocked this app."), "{error}");
    let page = h.page(0);
    assert!(page.contains("Sign-in failed"), "{page}");
    assert!(!page.contains("Connected"));
    assert!(page.contains("workspace admin blocked this app"), "{page}");
    assert_eq!(h.fake.seen.token_requests.lock().unwrap_or_else(PoisonError::into_inner).len(), 0);
    assert!(h.store_is_empty());
}

/// ts: a failed code exchange answers the browser with a failure page, not Connected
#[test]
fn a_failed_code_exchange_answers_the_browser_with_a_failure_page_not_connected() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions { require_secret: true, ..FakeOAuthServerOptions::default() },
        Extra::default(),
    );
    let error = h.authorize_default().expect_err("the exchange fails");
    assert!(error.contains("Client ID and client secret are required"), "{error}");
    let verdicts: Vec<(String, u16)> = h
        .fake
        .seen
        .token_requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|request| (request.grant.clone(), request.status))
        .collect();
    assert_eq!(verdicts, vec![("authorization_code".to_owned(), 401)]);
    let page = h.page(0);
    assert!(page.contains("Sign-in failed"), "{page}");
    assert!(!page.contains("Connected"));
    assert!(h.store_is_empty());
}

/// ts: a 5xx refresh keeps the stored sign-in and reports a transient connection failure
#[test]
fn a_5xx_refresh_keeps_the_stored_sign_in_and_reports_a_transient_connection_failure() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    h.authorize_default().expect("authorized");
    let signed_in = h.session();
    h.fake.expire_access_tokens();
    *h.fake.control.refresh_status.lock().unwrap_or_else(PoisonError::into_inner) = Some(503);
    assert_eq!(h.background_connect_default().expect_err("transient"), FlowFailure::RefreshUnavailable);
    assert_eq!(h.session().tokens, signed_in.tokens, "the stored tokens are kept");
    assert!(!h.status.needs_sign_in(&h.server.id));
    assert!(!h.sign_in_state(&h.server).needs_sign_in);
    assert_eq!(h.opened.lock().unwrap_or_else(PoisonError::into_inner).len(), 1, "no new browser sign-in");

    *h.fake.control.refresh_status.lock().unwrap_or_else(PoisonError::into_inner) = None;
    assert_eq!(h.background_connect_default().expect("the next connection refreshes").len(), 1);
}

/// ts: a rejected refresh token needs sign-in, durably
#[test]
fn a_rejected_refresh_token_needs_sign_in_durably() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    h.authorize_default().expect("authorized");
    h.fake.expire_access_tokens();
    h.fake.revoke_refresh_tokens();
    assert_eq!(h.background_connect_default().expect_err("needs sign-in"), FlowFailure::SignInRequired);
    assert_eq!(
        h.fake
            .seen
            .token_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last()
            .and_then(|r| r.error.clone())
            .as_deref(),
        Some("invalid_grant")
    );
    let stored = h.session();
    assert!(stored.tokens.is_none());
    assert!(stored.grant_id.is_some());
    let state = h.sign_in_state(&h.server);
    assert_eq!((state.authorized, state.needs_sign_in, state.has_session), (false, true, true));
}

/// ts: re-authorizing keeps earlier granted scopes when the token response omits scope
#[test]
fn re_authorizing_keeps_earlier_granted_scopes_when_the_token_response_omits_scope() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            scopes_supported: Some(vec!["files.read".to_owned()]),
            omit_token_scope: true,
            empty_challenge_scope: true,
            ..FakeOAuthServerOptions::default()
        },
        Extra::default(),
    );
    let binding = h.binding(&h.server);
    h.seed(&McpOAuthSession {
        authorization_binding: Some(binding),
        granted_scope: Some("files.write".to_owned()),
        grant_id: Some("earlier".to_owned()),
        ..McpOAuthSession::default()
    });
    h.authorize_default().expect("authorized");
    let authorizations = h.fake.seen.authorizations.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let scope = authorizations[0].query_pairs().find(|(name, _)| name == "scope").map(|(_, value)| value.into_owned());
    let mut tokens = mcp_scope_tokens(&[scope.as_deref()]);
    tokens.sort();
    assert_eq!(tokens, vec!["files.read".to_owned(), "files.write".to_owned()]);
    let session = h.session();
    let mut stored = mcp_scope_tokens(&[session.tokens.as_ref().and_then(|tokens| tokens.scope.as_deref())]);
    stored.sort();
    assert_eq!(stored, vec!["files.read".to_owned(), "files.write".to_owned()]);
}

/// ts: a granted offline_access scope merged into a re-authorization still asks for consent
#[test]
fn a_granted_offline_access_scope_merged_into_a_re_authorization_still_asks_for_consent() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            scopes_supported: Some(vec!["files.read".to_owned()]),
            ..FakeOAuthServerOptions::default()
        },
        Extra::default(),
    );
    let binding = h.binding(&h.server);
    h.seed(&McpOAuthSession {
        authorization_binding: Some(binding),
        granted_scope: Some("offline_access".to_owned()),
        grant_id: Some("earlier".to_owned()),
        ..McpOAuthSession::default()
    });
    h.authorize_default().expect("authorized");
    let authorizations = h.fake.seen.authorizations.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let consent = &authorizations[0];
    let query: BTreeMap<String, String> =
        consent.query_pairs().map(|(name, value)| (name.into_owned(), value.into_owned())).collect();
    let mut scopes = mcp_scope_tokens(&[query.get("scope").map(String::as_str)]);
    scopes.sort();
    assert_eq!(scopes, vec!["files.read".to_owned(), "offline_access".to_owned()]);
    assert_eq!(query.get("prompt").map(String::as_str), Some("consent"));
}

/// ts: a server that accepts anonymous initialize still signs in before Authorized
#[test]
fn a_server_that_accepts_anonymous_initialize_still_signs_in_before_authorized() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions { anonymous_initialize: true, ..FakeOAuthServerOptions::default() },
        Extra::default(),
    );
    assert_eq!(h.authorize_default().expect("authorized").authorized, true);
    assert_eq!(h.opened.lock().unwrap_or_else(PoisonError::into_inner).len(), 1);
    let verdicts: Vec<(String, u16)> = h
        .fake
        .seen
        .token_requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|request| (request.grant.clone(), request.status))
        .collect();
    assert_eq!(verdicts, vec![("authorization_code".to_owned(), 200)]);
    assert!(h.session().tokens.is_some(), "Authorized always means stored tokens");
}

/// ts: a background connection without stored tokens never discovers, registers or stores a verifier
#[test]
fn a_background_connection_without_stored_tokens_never_discovers_registers_or_stores_a_verifier() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    assert_eq!(h.background_connect_default().expect_err("sign-in"), FlowFailure::SignInRequired);
    let paths: Vec<String> = h
        .fake
        .seen
        .requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|request| request.path.clone())
        .collect();
    assert_eq!(paths, vec!["/mcp".to_owned()], "only the MCP request that got 401");
    assert!(h.store_is_empty());
    assert_eq!(h.opened.lock().unwrap_or_else(PoisonError::into_inner).len(), 0);
    assert!(!h.status.needs_sign_in(&h.server.id), "a server never signed in is not 'expired'");
}

/// ts: an expired client secret sends a background connection to sign-in without registering
#[test]
fn an_expired_client_secret_sends_a_background_connection_to_sign_in_without_registering() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            issue_secret: true,
            require_secret: true,
            auth_methods: vec!["client_secret_post".to_owned()],
            ..FakeOAuthServerOptions::default()
        },
        Extra::default(),
    );
    h.authorize_default().expect("authorized");
    let session = h.session();
    let mut expired = session.clone();
    if let Some(client) = &mut expired.client_information {
        client.client_secret_expires_at = Some(1.0);
    }
    h.seed(&expired);
    h.fake.expire_access_tokens();
    let before = token_traffic(&h.fake);
    // A Bot's connect card reads the stored sign-in the way the desktop wires it for "notion".
    let sees_connected = |h: &Harness| h.sign_in_state(&h.server).authorized;
    assert!(sees_connected(&h));
    assert_eq!(h.background_connect_default().expect_err("sign-in"), FlowFailure::SignInRequired);
    assert_eq!(token_traffic(&h.fake), before);
    // After a restart only the store is left: it reads needs-sign-in and a new connection stops.
    let state = h.sign_in_state(&h.server);
    assert_eq!((state.authorized, state.needs_sign_in, state.has_session), (false, true, true));
    assert_eq!(h.session().grant_id, session.grant_id, "the grant id stays");
    assert!(!sees_connected(&h));
    let requests = h.fake.seen.requests.lock().unwrap_or_else(PoisonError::into_inner).len();
    assert_eq!(h.background_connect_default().expect_err("sign-in"), FlowFailure::SignInRequired);
    let paths: Vec<String> = h
        .fake
        .seen
        .requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .skip(requests)
        .map(|request| request.path.clone())
        .collect();
    assert_eq!(paths, vec!["/mcp".to_owned()]);
}

/// ts: an expired client secret keeps newer tokens another client saved meanwhile
#[test]
fn an_expired_client_secret_keeps_newer_tokens_another_client_saved_meanwhile() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            issue_secret: true,
            require_secret: true,
            auth_methods: vec!["client_secret_post".to_owned()],
            ..FakeOAuthServerOptions::default()
        },
        Extra::default(),
    );
    h.authorize_default().expect("authorized");
    let signed_in = h.session();
    let mut expired = signed_in.clone();
    if let Some(client) = &mut expired.client_information {
        client.client_secret_expires_at = Some(1.0);
    }
    h.seed(&expired);
    let provider = h.provider(&h.server);
    provider.tokens().expect("the connection reads its tokens");
    // Another client stores newer tokens after this connection read its own.
    let newer = McpOAuthSession {
        tokens: Some(OAuthTokens {
            access_token: "newer-access".to_owned(),
            token_type: "Bearer".to_owned(),
            refresh_token: Some("newer-refresh".to_owned()),
            ..OAuthTokens::default()
        }),
        ..expired.clone()
    };
    h.seed(&newer);
    assert!(matches!(provider.client_information(), Err(BackgroundAuthError::SignInRequired(_))));
    assert_eq!(h.session(), newer);
}

/// ts: invalid_client with no tokens left still drops the dead registration and the rejected-refresh marker
#[test]
fn invalid_client_with_no_tokens_left_still_drops_the_dead_registration_and_the_rejected_refresh_marker() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            issue_secret: true,
            require_secret: true,
            auth_methods: vec!["client_secret_post".to_owned()],
            ..FakeOAuthServerOptions::default()
        },
        Extra::default(),
    );
    h.authorize_default().expect("authorized");
    h.fake.expire_access_tokens();
    h.fake.revoke_refresh_tokens();
    // invalid_grant first: the tokens go, the registration and a marker stay.
    assert_eq!(h.background_connect_default().expect_err("sign-in"), FlowFailure::SignInRequired);
    let after_grant = h.session();
    assert!(after_grant.tokens.is_none());
    assert!(after_grant.client_information.is_some() && after_grant.rejected_refresh.is_some());
    // Then the server rejects the client itself.
    let provider = h.provider(&h.server);
    provider.tokens().expect("the connection reads its tokens");
    provider.invalidate_credentials(CredentialScope::All).expect("invalidate");
    let session = h.session();
    assert!(session.client_information.is_none());
    assert!(session.rejected_refresh.is_none());
    assert_eq!(session.grant_id, after_grant.grant_id, "the grant id stays, so Settings still reads needs sign-in");
    let state = h.sign_in_state(&h.server);
    assert_eq!((state.authorized, state.needs_sign_in, state.has_session), (false, true, true));
}

/// ts: a pre-registered client signs in without registration using its secret
#[test]
fn a_pre_registered_client_signs_in_without_registration_using_its_secret() {
    let _serial = register_guard();
    let h = Harness::setup(
        FakeOAuthServerOptions {
            registration: false,
            pre_registered: Some(("manual-client".to_owned(), Some("manual-secret".to_owned()))),
            require_secret: true,
            auth_methods: vec!["client_secret_post".to_owned()],
            ..FakeOAuthServerOptions::default()
        },
        Extra {
            server: ServerOverrides {
                oauth_client_id: Some("manual-client".to_owned()),
                oauth_client_secret: Some("manual-secret".to_owned()),
                ..ServerOverrides::default()
            },
            ..Extra::default()
        },
    );
    h.authorize_default().expect("authorized");
    assert_eq!(h.fake.seen.registrations.lock().unwrap_or_else(PoisonError::into_inner).len(), 0);
    let authorizations = h.fake.seen.authorizations.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(
        authorizations[0].query_pairs().find(|(name, _)| name == "client_id").map(|(_, value)| value.into_owned()),
        Some("manual-client".to_owned())
    );
    let verdicts: Vec<(Option<String>, String, u16)> = h
        .fake
        .seen
        .token_requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|request| (request.client_id.clone(), request.auth_method.clone(), request.status))
        .collect();
    assert_eq!(verdicts, vec![(Some("manual-client".to_owned()), "post".to_owned(), 200)]);
    assert!(h.session().client_information.is_none(), "the configured client is not copied into the session");
    // Another client ID is another client: the stored sign-in no longer applies.
    let other = McpServer { oauth_client_id: Some("other-client".to_owned()), ..h.server.clone() };
    assert!(!h.sign_in_state(&other).authorized);
    assert!(h.sign_in_state(&h.server).authorized);
}

/// ts: a client secret that is still a keychain marker is never sent
#[test]
fn a_client_secret_that_is_still_a_keychain_marker_is_never_sent() {
    let _serial = register_guard();
    let marker = format!("aiden-secret:v1:{}", "a".repeat(32));
    let h = Harness::setup(
        FakeOAuthServerOptions {
            registration: false,
            pre_registered: Some(("manual-client".to_owned(), Some("manual-secret".to_owned()))),
            require_secret: true,
            ..FakeOAuthServerOptions::default()
        },
        Extra {
            server: ServerOverrides {
                oauth_client_id: Some("manual-client".to_owned()),
                oauth_client_secret: Some(marker),
                ..ServerOverrides::default()
            },
            ..Extra::default()
        },
    );
    let error = h.authorize_default().expect_err("the marker is refused");
    assert!(error.contains("client secret") && error.contains("missing"), "{error}");
    assert_eq!(h.fake.seen.token_requests.lock().unwrap_or_else(PoisonError::into_inner).len(), 0);
}

/// ts: verification after sign-in never opens a second browser tab and fails when the server rejects the tokens
#[test]
fn verification_after_sign_in_never_opens_a_second_browser_tab_and_fails_when_the_server_rejects_the_tokens() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    // The authorization server issues tokens, but the MCP endpoint rejects them.
    *h.fake.control.after_code_exchange.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new({
        let fake = Arc::clone(&h.fake);
        move || *fake.control.reject_all_tokens.lock().unwrap_or_else(PoisonError::into_inner) = true
    }));
    let error = h.authorize_default().expect_err("rejected");
    assert!(error.contains("did not accept the new sign-in"), "{error}");
    let grants: Vec<String> = h
        .fake
        .seen
        .token_requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|request| request.grant.clone())
        .collect();
    assert_eq!(
        grants,
        vec!["authorization_code".to_owned(), "refresh_token".to_owned()],
        "verification may refresh, but never authorizes again"
    );
    assert_eq!(h.opened.lock().unwrap_or_else(PoisonError::into_inner).len(), 1, "one consent tab only");
    assert!(h.store_is_empty());
    assert!(h.page(0).contains("Sign-in failed"));
}

/// ts: verification that fails for a non-auth reason keeps the new sign-in and reports the connection error
#[test]
fn verification_that_fails_for_a_non_auth_reason_keeps_the_new_sign_in_and_reports_the_connection_error() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    *h.fake.control.after_code_exchange.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new({
        let fake = Arc::clone(&h.fake);
        move || *fake.control.mcp_status.lock().unwrap_or_else(PoisonError::into_inner) = 503
    }));
    let result = h.authorize_default().expect("the sign-in is stored");
    assert!(result.authorized);
    assert!(result.connection_error.as_deref().unwrap_or_default().contains("503"), "{:?}", result.connection_error);
    assert!(h.session().tokens.is_some());
    assert!(h.page(0).contains("Connected"));
}

/// ts: a background provider shows tokens to its observer before using or persisting them
#[test]
fn a_background_provider_shows_tokens_to_its_observer_before_using_or_persisting_them() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    h.authorize_default().expect("authorized");
    h.fake.expire_access_tokens();
    let observed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_unseen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let store = Arc::new(ObservingStore {
        inner: Arc::clone(&h.store),
        observed: Arc::clone(&observed),
        persisted_unseen: Arc::clone(&persisted_unseen),
    });
    let runtime = Arc::new(McpOAuthRuntime {
        store: store.clone(),
        gate: Arc::clone(&h.runtime.gate),
        status: Arc::clone(&h.runtime.status),
        http: Arc::clone(&h.runtime.http),
        ids: Arc::clone(&h.runtime.ids),
        clock: Arc::clone(&h.runtime.clock),
        open_browser: Arc::clone(&h.runtime.open_browser),
        connection: Arc::clone(&h.runtime.connection),
        client_version: h.runtime.client_version.clone(),
        loopback: h.runtime.loopback.clone(),
        client_metadata_url: h.runtime.client_metadata_url.clone(),
        refresh_locks: Arc::clone(&h.runtime.refresh_locks),
        publish: Arc::clone(&h.runtime.publish),
    });
    let provider = Arc::new(
        background_provider_with_observer(
            Arc::clone(&runtime),
            &h.server,
            None,
            Some({
                let observed = Arc::clone(&observed);
                Arc::new(move |tokens: &OAuthTokens| {
                    observed.lock().unwrap_or_else(PoisonError::into_inner).push(tokens.access_token.clone())
                })
            }),
        )
        .expect("provider"),
    );
    let first_request = h.fake.seen.requests.lock().unwrap_or_else(PoisonError::into_inner).len();
    let result = h.connect_with_provider(&h.server, provider);
    assert!(result.is_ok(), "the connection succeeds: {result:?}");
    let sent_before_observed: Vec<String> = h
        .fake
        .seen
        .requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .skip(first_request)
        .filter(|request| request.path == "/mcp")
        .filter_map(|request| {
            let header = request.headers.get("authorization")?;
            Some(header.trim_start_matches("Bearer ").to_owned())
        })
        .filter(|token| !observed.lock().unwrap_or_else(PoisonError::into_inner).contains(token))
        .collect();
    assert!(
        h.fake
            .seen
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .skip(first_request)
            .any(|request| request.path == "/mcp" && request.headers.contains_key("authorization")),
        "the connection sent tokens"
    );
    let refreshed = h.session().tokens.expect("tokens").access_token;
    assert!(observed.lock().unwrap().contains(&refreshed), "the refreshed token was observed");
    sign_in_secrets::assert_masked(&refreshed);
    assert_eq!(*persisted_unseen.lock().unwrap_or_else(PoisonError::into_inner), Vec::<String>::new());
    assert_eq!(sent_before_observed, Vec::<String>::new());
}

/// A store that records a token reaching disk before its observer knew it.
struct ObservingStore {
    inner: Arc<dyn McpOAuthSessionStore>,
    observed: Arc<Mutex<Vec<String>>>,
    persisted_unseen: Arc<Mutex<Vec<String>>>,
}

impl McpOAuthSessionStore for ObservingStore {
    fn get(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<McpOAuthSession, McpOAuthStoreError> {
        self.inner.get(server_id, is_current)
    }

    fn set(
        &self,
        server_id: &str,
        session: &McpOAuthSession,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        if let Some(tokens) = &session.tokens
            && !self.observed.lock().unwrap_or_else(PoisonError::into_inner).contains(&tokens.access_token)
        {
            self.persisted_unseen.lock().unwrap_or_else(PoisonError::into_inner).push(tokens.access_token.clone());
        }
        self.inner.set(server_id, session, is_current)
    }

    fn clear(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        self.inner.clear(server_id, is_current)
    }
}

/// ts: token-endpoint errors reach the browser and Settings as one bounded line, never a raw body
#[test]
fn token_endpoint_errors_reach_the_browser_and_settings_as_one_bounded_line_never_a_raw_body() {
    let _serial = register_guard();
    let html = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    *html.fake.control.code_exchange_response.lock().unwrap_or_else(PoisonError::into_inner) = Some(CannedResponse {
        status: 502,
        content_type: "text/html".to_owned(),
        body: format!("<html><body>{}<script>x</script>\n</body></html>", "Bad gateway ".repeat(200)),
    });
    let error = html.authorize_default().expect_err("502");
    assert_eq!(error, "The authorization server answered HTTP 502.");
    let page = html.page(0);
    assert!(page.contains("answered HTTP 502"), "{page}");
    assert!(!page.contains("Bad gateway") && !page.contains("<script>"), "{page}");

    let json = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    *json.fake.control.code_exchange_response.lock().unwrap_or_else(PoisonError::into_inner) = Some(CannedResponse {
        status: 400,
        content_type: "application/json".to_owned(),
        body: aiden_json::to_string(&aiden_json::json!({
            "error": "invalid_request",
            "error_description": format!("line one\nline two\r\n{}", "x".repeat(600)),
        })),
    });
    let error = json.authorize_default().expect_err("400");
    assert!(error.starts_with("The authorization server returned “invalid_request”: line one line two x"), "{error}");
    assert!(error.ends_with('…'), "{error}");
    assert!(error.len() < 400, "{error}");
    assert!(!json.page(0).contains("line one\n"));
}

/// ts: an expired access token without a refresh token needs sign-in after a restart too
#[test]
fn an_expired_access_token_without_a_refresh_token_needs_sign_in_after_a_restart_too() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    *h.fake.control.without_refresh_tokens.lock().unwrap_or_else(PoisonError::into_inner) = true;
    h.authorize_default().expect("authorized");
    h.fake.expire_access_tokens();
    assert_eq!(h.background_connect_default().expect_err("sign-in"), FlowFailure::SignInRequired);
    // After a restart only the store is left: it reads "needs sign-in", and a new provider agrees.
    let state = h.sign_in_state(&h.server);
    assert_eq!((state.authorized, state.needs_sign_in, state.has_session), (false, true, true));
    let requests = h.fake.seen.requests.lock().unwrap_or_else(PoisonError::into_inner).len();
    assert_eq!(h.background_connect_default().expect_err("sign-in"), FlowFailure::SignInRequired);
    let paths: Vec<String> = h
        .fake
        .seen
        .requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .skip(requests)
        .map(|request| request.path.clone())
        .collect();
    assert_eq!(paths, vec!["/mcp".to_owned()], "no discovery for a sign-in that is known to be gone");
}

/// ts: a refresh rejected without an OAuth error document needs sign-in durably
#[test]
fn a_refresh_rejected_without_an_oauth_error_document_needs_sign_in_durably() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    h.authorize_default().expect("authorized");
    h.fake.expire_access_tokens();
    *h.fake.control.refresh_response.lock().unwrap_or_else(PoisonError::into_inner) = Some(CannedResponse {
        status: 400,
        content_type: "text/html".to_owned(),
        body: "<h1>Bad Request</h1>".to_owned(),
    });
    assert_eq!(h.background_connect_default().expect_err("sign-in"), FlowFailure::SignInRequired);
    let state = h.sign_in_state(&h.server);
    assert_eq!((state.authorized, state.needs_sign_in, state.has_session), (false, true, true));
}

/// ts: a step-up for more scope keeps the stored tokens
#[test]
fn a_step_up_for_more_scope_keeps_the_stored_tokens() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    h.authorize_default().expect("authorized");
    let before = h.session().tokens;
    let provider = h.provider(&h.server);
    // The transport's insufficient_scope recovery reads the grant, then starts a flow without a refresh.
    provider.tokens().expect("tokens");
    provider.discovery_state().expect("discovery");
    assert!(matches!(provider.state(), Err(BackgroundAuthError::SignInRequired(_))));
    assert_eq!(h.session().tokens, before);
}

/// ts: a token endpoint that is temporarily unavailable with an OAuth error keeps the sign-in
#[test]
fn a_token_endpoint_that_is_temporarily_unavailable_with_an_oauth_error_keeps_the_sign_in() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    h.authorize_default().expect("authorized");
    let signed_in = h.session();
    h.fake.expire_access_tokens();
    *h.fake.control.refresh_response.lock().unwrap_or_else(PoisonError::into_inner) = Some(CannedResponse {
        status: 503,
        content_type: "application/json".to_owned(),
        body: aiden_json::to_string(&aiden_json::json!({"error": "temporarily_unavailable"})),
    });
    assert_eq!(h.background_connect_default().expect_err("transient"), FlowFailure::RefreshUnavailable);
    assert_eq!(h.session().tokens, signed_in.tokens);
    assert!(!h.sign_in_state(&h.server).needs_sign_in);
}

/// ts: a negative token lifetime is dropped instead of making the stored sign-in unreadable
#[test]
fn a_negative_token_lifetime_is_dropped_instead_of_making_the_stored_sign_in_unreadable() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    *h.fake.control.expires_in.lock().unwrap_or_else(PoisonError::into_inner) = Some(-5);
    h.authorize_default().expect("authorized");
    let session = h.session();
    assert!(session.tokens.is_some());
    assert_eq!(session.tokens.and_then(|tokens| tokens.expires_in), None);
    assert!(h.sign_in_state(&h.server).authorized);
}

/// ts: a refresh rejected because another client just rotated the token keeps that rotation (${storeKind})
#[test]
fn a_refresh_rejected_because_another_client_just_rotated_the_token_keeps_that_rotation_dynamic_store() {
    rotation_case(false);
    rotation_case(true);
}

fn rotation_case(atomic: bool) {
    let _serial = register_guard();
    let h =
        Arc::new(Harness::setup(FakeOAuthServerOptions::default(), Extra { atomic_store: atomic, ..Extra::default() }));
    h.authorize_default().expect("authorized");
    let signed_in = h.session();
    h.fake.expire_access_tokens();
    // A presents the stored refresh token; the server rotates it and the response is held.
    let held = hold_next_refresh(&h.fake);
    let a = {
        let h = Arc::clone(&h);
        std::thread::spawn(move || h.background_connect_default())
    };
    let rotated = held.rotated.recv_timeout(Duration::from_secs(10)).expect("the rotation happened");
    // B presents the same, now consumed, refresh token: invalid_grant, and the pair is removed.
    assert_eq!(other_process_refresh(&h).expect_err("B needs sign-in"), FlowFailure::SignInRequired);
    assert_eq!(refresh_verdicts(&h.fake), vec![(200, None), (400, Some("invalid_grant".to_owned()))]);
    assert!(h.session().tokens.is_none());
    // A's rotation arrives and lands: it is the grant's only live refresh token.
    held.release.send(()).expect("release the held response");
    assert_eq!(a.join().expect("A finished").expect("A reconnects").len(), 1);
    let session = h.session();
    let tokens = session.tokens.expect("tokens");
    assert_eq!(
        Some(tokens.access_token.clone()),
        Some(rotated.access_token.clone()),
        "the rotation's access token landed"
    );
    assert_eq!(tokens.refresh_token.as_deref(), rotated.refresh_token.as_deref());
    assert_eq!(session.grant_id, signed_in.grant_id);
    let state = h.sign_in_state(&h.server);
    assert_eq!((state.authorized, state.needs_sign_in, state.has_session), (true, false, true));
    // Both clients connect again on the rotated grant, without another refresh or sign-in.
    assert_eq!(h.background_connect_default().expect("reconnected").len(), 1);
    assert_eq!(other_process_refresh(&h).expect("B is authorized"), "AUTHORIZED");
    assert_eq!(h.background_connect_default().expect("reconnected").len(), 1);
    assert_eq!(refresh_verdicts(&h.fake).len(), 3, "B's flow refreshed the restored grant once");
    assert_eq!(h.opened.lock().unwrap_or_else(PoisonError::into_inner).len(), 1, "no new browser sign-in");
}

/// ts: a refresh that arrives after a sign-out does not sign back in (${storeKind})
#[test]
fn a_refresh_that_arrives_after_a_sign_out_does_not_sign_back_in_dynamic_store() {
    sign_out_case(false);
    sign_out_case(true);
}

fn sign_out_case(atomic: bool) {
    let _serial = register_guard();
    let h =
        Arc::new(Harness::setup(FakeOAuthServerOptions::default(), Extra { atomic_store: atomic, ..Extra::default() }));
    h.authorize_default().expect("authorized");
    h.fake.expire_access_tokens();
    let held = hold_next_refresh(&h.fake);
    let a = {
        let h = Arc::clone(&h);
        std::thread::spawn(move || h.background_connect_default())
    };
    held.rotated.recv_timeout(Duration::from_secs(10)).expect("the rotation happened");
    assert_eq!(other_process_refresh(&h).expect_err("B needs sign-in"), FlowFailure::SignInRequired);
    // Sign out from another process (this process's operation gate never hears of it).
    h.store.clear(&h.server.id, &|| true).expect("sign out");
    held.release.send(()).expect("release the held response");
    assert!(a.join().expect("A finished").is_err(), "A cannot sign back in");
    let state = h.sign_in_state(&h.server);
    assert_eq!((state.authorized, state.needs_sign_in, state.has_session), (false, false, false));
}

/// ts: a refresh that arrives after a re-authorization keeps the new grant (${storeKind})
#[test]
fn a_refresh_that_arrives_after_a_re_authorization_keeps_the_new_grant_dynamic_store() {
    reauthorization_case(false);
    reauthorization_case(true);
}

fn reauthorization_case(atomic: bool) {
    let _serial = register_guard();
    let h =
        Arc::new(Harness::setup(FakeOAuthServerOptions::default(), Extra { atomic_store: atomic, ..Extra::default() }));
    h.authorize_default().expect("authorized");
    h.fake.expire_access_tokens();
    let held = hold_next_refresh(&h.fake);
    let a = {
        let h = Arc::clone(&h);
        std::thread::spawn(move || h.background_connect_default())
    };
    let rotated = held.rotated.recv_timeout(Duration::from_secs(10)).expect("the rotation happened");
    assert_eq!(other_process_refresh(&h).expect_err("B needs sign-in"), FlowFailure::SignInRequired);
    // Authorize again from another process (its own operation gate).
    h.authorize(&h.server).expect("re-authorized");
    let reauthorized = h.session();
    held.release.send(()).expect("release the held response");
    drop(a.join().expect("A finished"));
    let session = h.session();
    assert_eq!(session.grant_id, reauthorized.grant_id);
    assert_eq!(session.tokens, reauthorized.tokens);
    assert_ne!(session.tokens.as_ref().and_then(|tokens| tokens.refresh_token.clone()), rotated.refresh_token);
}

/// ts: two clients holding the same expired token renew it once and both connect
#[test]
fn two_clients_holding_the_same_expired_token_renew_it_once_and_both_connect() {
    let _serial = register_guard();
    let h = Arc::new(Harness::setup(FakeOAuthServerOptions::default(), Extra::default()));
    h.authorize_default().expect("authorized");
    let signed_in = h.session();
    h.fake.expire_access_tokens();
    let rejected_before = h.fake.seen.unauthorized.lock().unwrap_or_else(PoisonError::into_inner).len();
    // Hold the renewal until both clients were turned away with the old token.
    {
        let fake = Arc::clone(&h.fake);
        let before = rejected_before;
        *h.fake.control.before_refresh_response.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Box::new(move |_tokens| {
                assert!(
                    fake.seen.wait_unauthorized_at_least(before + 2, Duration::from_secs(5)),
                    "both clients were turned away before the renewal answered"
                );
                None
            }));
    }
    let start = |h: Arc<Harness>| std::thread::spawn(move || h.background_connect_default());
    let a = start(Arc::clone(&h));
    let b = start(Arc::clone(&h));
    assert_eq!(a.join().expect("A finished").expect("A connects").len(), 1);
    assert_eq!(b.join().expect("B finished").expect("B connects").len(), 1);
    assert_eq!(refresh_verdicts(&h.fake), vec![(200, None)]);
    let session = h.session();
    assert_ne!(
        session.tokens.as_ref().and_then(|tokens| tokens.refresh_token.clone()),
        signed_in.tokens.as_ref().and_then(|tokens| tokens.refresh_token.clone())
    );
    assert_eq!(session.grant_id, signed_in.grant_id);
    let state = h.sign_in_state(&h.server);
    assert_eq!((state.authorized, state.needs_sign_in, state.has_session), (true, false, true));
}

/// ts: a token within 30 seconds of its expiry is renewed before it is sent, so the server never rejects it
#[test]
fn a_token_within_30_seconds_of_its_expiry_is_renewed_before_it_is_sent_so_the_server_never_rejects_it() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    h.authorize_default().expect("authorized");
    let signed_in = h.session();
    assert!(signed_in.expires_at.is_some(), "the sign-in stores when its token expires");
    let rejected_before = h.fake.seen.unauthorized.lock().unwrap_or_else(PoisonError::into_inner).len();
    // A minute left: not due yet.
    stored_token_expires_in(&h, Some(60_000));
    assert_eq!(h.background_connect_default().expect("reconnected").len(), 1);
    assert_eq!(refresh_verdicts(&h.fake), Vec::new());
    // Ten seconds left: renewed first.
    stored_token_expires_in(&h, Some(10_000));
    assert_eq!(h.background_connect_default().expect("reconnected").len(), 1);
    assert_eq!(refresh_verdicts(&h.fake), vec![(200, None)]);
    assert_eq!(
        h.fake.seen.unauthorized.lock().unwrap_or_else(PoisonError::into_inner).len(),
        rejected_before,
        "no request was answered with 401"
    );
    let session = h.session();
    assert_ne!(
        session.tokens.as_ref().map(|tokens| tokens.access_token.clone()),
        signed_in.tokens.map(|tokens| tokens.access_token)
    );
    assert!(
        session.expires_at.is_some_and(|expires| expires > (SystemClock::new().now_ms() + 3_000_000) as f64),
        "the new token's expiry is stored"
    );
    assert_eq!(h.opened.lock().unwrap_or_else(PoisonError::into_inner).len(), 1, "no new browser sign-in");
}

/// ts: an early renewal the token endpoint answers with 503 keeps the sign-in and sends the current token
#[test]
fn an_early_renewal_the_token_endpoint_answers_with_503_keeps_the_sign_in_and_sends_the_current_token() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    h.authorize_default().expect("authorized");
    let signed_in = h.session();
    stored_token_expires_in(&h, Some(10_000));
    *h.fake.control.refresh_status.lock().unwrap_or_else(PoisonError::into_inner) = Some(503);
    assert_eq!(h.background_connect_default().expect("reconnected").len(), 1);
    assert_eq!(refresh_verdicts(&h.fake), vec![(503, None)], "one attempt for the connection, not one per request");
    assert_eq!(h.session().tokens, signed_in.tokens);
    let state = h.sign_in_state(&h.server);
    assert_eq!((state.authorized, state.needs_sign_in, state.has_session), (true, false, true));
}

/// ts: an early renewal answered with invalid_grant signs out
#[test]
fn an_early_renewal_answered_with_invalid_grant_signs_out() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    h.authorize_default().expect("authorized");
    stored_token_expires_in(&h, Some(10_000));
    h.fake.revoke_refresh_tokens();
    assert_eq!(h.background_connect_default().expect_err("sign-in"), FlowFailure::SignInRequired);
    assert_eq!(refresh_verdicts(&h.fake), vec![(400, Some("invalid_grant".to_owned()))]);
    assert!(h.session().tokens.is_none());
    assert!(h.sign_in_state(&h.server).needs_sign_in);
}

/// ts: a sign-in stored before expiries were recorded is still renewed after a 401
#[test]
fn a_sign_in_stored_before_expiries_were_recorded_is_still_renewed_after_a_401() {
    let _serial = register_guard();
    let h = Harness::setup(FakeOAuthServerOptions::default(), Extra::default());
    h.authorize_default().expect("authorized");
    stored_token_expires_in(&h, None);
    h.fake.expire_access_tokens();
    let rejected_before = h.fake.seen.unauthorized.lock().unwrap_or_else(PoisonError::into_inner).len();
    assert_eq!(h.background_connect_default().expect("reconnected").len(), 1);
    assert_eq!(h.fake.seen.unauthorized.lock().unwrap_or_else(PoisonError::into_inner).len(), rejected_before + 1);
    assert_eq!(refresh_verdicts(&h.fake), vec![(200, None)]);
    assert!(h.session().expires_at.is_some(), "the renewed tokens record their expiry");
}

/// ts: remote HTTPS MCP OAuth blocks WWW-Authenticate resource_metadata SSRF, loopback POST SSRF, and plaintext or credentialed browser URLs
///
/// Ported against the production fetch policy with an injected resolver and dispatcher instead of
/// a real TLS server: a canary "listener" is never reachable because the policy refuses the
/// address before any dispatch. Every refused target is asserted to have dispatched nothing.
#[test]
fn remote_https_mcp_oauth_blocks_www_authenticate_resource_metadata_ssrf_loopback_post_ssrf_and_plaintext_or_credentialed_browser_urls()
 {
    use std::net::IpAddr;

    use aiden_mcp::fetch_policy::{DnsLookup, FetchResponse, FetchSend, McpFetch};
    use aiden_mcp::rpc::McpFuture;

    const SERVICE: &str = "https://remote-mcp.example:8443/mcp";
    const PUBLIC: &str = "93.184.216.34";

    struct CountingFetch {
        dispatched: Arc<Mutex<Vec<String>>>,
        metadata: Arc<Mutex<Value>>,
    }

    impl McpFetch for CountingFetch {
        fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
            self.dispatched.lock().unwrap_or_else(PoisonError::into_inner).push(request.url.clone());
            if request.url.contains("oauth-protected-resource") {
                return Box::pin(async { Ok(FetchResponse::empty(404)) });
            }
            if request.url.contains("/.well-known/") {
                let metadata = self.metadata.lock().unwrap_or_else(PoisonError::into_inner).clone();
                return Box::pin(async move {
                    Ok(FetchResponse::bytes(200, aiden_json::to_string(&metadata).into_bytes())
                        .header("content-type", "application/json"))
                });
            }
            Box::pin(async { Ok(FetchResponse::empty(404)) })
        }

        fn pins_sockets(&self) -> bool {
            true
        }
    }

    let lookup: Arc<dyn DnsLookup> = Arc::new(|host: &str| -> std::io::Result<Vec<IpAddr>> {
        Ok(vec![match host {
            "remote-mcp.example" | "remote-auth.example" => PUBLIC.parse().unwrap(),
            "evil-loopback.example" => "127.0.0.1".parse().unwrap(),
            other => return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("ENOTFOUND {other}"))),
        }])
    });

    struct PolicyHttp {
        policy: Arc<McpFetchPolicy>,
    }

    impl HttpClient for PolicyHttp {
        fn send(&self, request: &aiden_mcp_oauth::http::HttpRequest) -> Result<HttpResponse, McpOAuthFailure> {
            let mut fetch = match request.method {
                aiden_mcp_oauth::http::HttpMethod::Get => FetchRequest::get(&request.url),
                aiden_mcp_oauth::http::HttpMethod::Post => {
                    FetchRequest::post(&request.url, request.body.clone().unwrap_or_default())
                }
            };
            for (name, value) in &request.headers {
                fetch.headers.set(name.as_str(), value.as_str());
            }
            let response =
                block_on(self.policy.call(fetch)).map_err(|error| McpOAuthFailure::network(error.message()))?;
            let status = response.status;
            let headers =
                response.headers.entries().iter().map(|(name, value)| (name.clone(), value.clone())).collect();
            let body = block_on(response.read_all()).map_err(|error| McpOAuthFailure::network(error.message()))?;
            Ok(HttpResponse { status, headers, body, truncated: false })
        }
    }

    struct SignInPorts;

    impl McpOAuthConnectionPorts for SignInPorts {
        fn probe(&self, _server: &McpServer) -> ProbeOutcome {
            ProbeOutcome::SignInRequired
        }

        fn verify(&self, _server: &McpServer, _tokens: &OAuthTokens) -> ProbeOutcome {
            ProbeOutcome::Authorized
        }
    }

    let dispatched = Arc::new(Mutex::new(Vec::new()));
    let metadata = Arc::new(Mutex::new(aiden_json::json!({
        "issuer": "https://remote-mcp.example:8443",
        "authorization_endpoint": "https://remote-auth.example:8443/authorize",
        "token_endpoint": "https://remote-auth.example:8443/token",
        "response_types_supported": ["code"],
        "code_challenge_methods_supported": ["S256"],
    })));
    let policy = {
        let mut options = McpFetchPolicyOptions::new(
            SERVICE,
            Arc::new(CountingFetch { dispatched: Arc::clone(&dispatched), metadata: Arc::clone(&metadata) }),
        );
        options.lookup = Some(lookup);
        McpFetchPolicy::new(options).expect("policy")
    };
    let opened = Arc::new(Mutex::new(Vec::<String>::new()));
    let store = Arc::new(TestStore::new(false));
    let status = Arc::new(RecordingStatus::default());
    let runtime = Arc::new(McpOAuthRuntime {
        store: store.clone(),
        gate: Arc::new(McpOAuthOperationGate::new()),
        status,
        http: Arc::new(PolicyHttp { policy: Arc::clone(&policy) }),
        ids: Arc::new(RandomIds),
        clock: Arc::new(SystemClock::new()),
        open_browser: {
            let opened = Arc::clone(&opened);
            Arc::new(move |url: &str| {
                opened.lock().unwrap_or_else(PoisonError::into_inner).push(url.to_owned());
                Ok(())
            })
        },
        connection: Arc::new(SignInPorts),
        client_version: "0.0.0-test".to_owned(),
        loopback: McpOAuthLoopbackConfig {
            port: 0,
            redirect_uri: "http://127.0.0.1:0/callback".to_owned(),
            timeout: Duration::from_secs(5),
            host: "127.0.0.1".to_owned(),
        },
        client_metadata_url: None,
        refresh_locks: Arc::new(RefreshLocks::default()),
        publish: Arc::new(|_server_id, operation| operation()),
    });
    let server = McpServer {
        id: "custom-remote-ssrf".to_owned(),
        name: "Remote Canary".to_owned(),
        transport: McpTransport::Http,
        command: None,
        args: Vec::new(),
        env: BTreeMap::new(),
        url: Some(SERVICE.to_owned()),
        headers: BTreeMap::new(),
        oauth: true,
        auth_server_metadata_url: None,
        oauth_client_id: None,
        oauth_client_secret: None,
        enabled: true,
        exposure: aiden_mcp::exposure::McpExposure::Auto,
        ..McpServer::default()
    };

    // 1. A 401's resource_metadata URL is validated before any discovery: loopback is refused.
    let provider = Arc::new(background_provider(Arc::clone(&runtime), &server, None).expect("provider"));
    let hook = McpOAuthAuthProvider::new(provider);
    let challenge = aiden_mcp::http_transport::AuthChallenge {
        status: 401,
        www_authenticate: Some("Bearer resource_metadata=\"http://127.0.0.1:9/canary-resource-metadata\"".to_owned()),
        service_url: SERVICE.to_owned(),
        token: None,
    };
    let error =
        aiden_mcp::http_transport::HttpAuthProvider::on_unauthorized(&hook, &challenge).expect_err("insecure URL");
    assert_eq!(error.class_name(), "OAuthInsecureEndpointError");
    assert_eq!(dispatched.lock().unwrap_or_else(PoisonError::into_inner).len(), 0, "no discovery went out");

    // 2. A metadata document naming a credentialed plaintext authorization endpoint never opens a browser.
    for bad_authorize in [
        "http://canary-user:canary-pass@remote-auth.example/authorize",
        "https://canary-user:canary-pass@remote-auth.example:8443/authorize",
    ] {
        *metadata.lock().unwrap_or_else(PoisonError::into_inner) = aiden_json::json!({
            "issuer": "https://remote-mcp.example:8443",
            "authorization_endpoint": bad_authorize,
            "token_endpoint": "https://remote-auth.example:8443/token",
            "response_types_supported": ["code"],
            "code_challenge_methods_supported": ["S256"],
        });
        let error = authorize_mcp_server(&runtime, &server, AuthorizeOptions::default()).expect_err("refused");
        assert!(
            error.message.contains("HTTPS")
                || error.message.to_ascii_lowercase().contains("insecure")
                || error.message.to_ascii_lowercase().contains("credentials"),
            "{}",
            error.message
        );
        assert_eq!(opened.lock().unwrap_or_else(PoisonError::into_inner).len(), 0, "no browser tab opened");
    }

    // 3. A refreshable session whose token endpoint is loopback (or resolves to it) is never POSTed to.
    let binding = mcp_authorization_binding(SERVICE, None, None).expect("binding");
    let attempt = session_for_mcp_authorization_attempt(&McpOAuthSession::default(), &binding, "seeded-grant");
    let with_client = session_with_mcp_client_information(
        &attempt,
        &binding,
        &ClientInformation {
            client_id: "seeded-client".to_owned(),
            redirect_uris: vec!["http://127.0.0.1:49152/callback".to_owned()],
            ..ClientInformation::default()
        },
    );
    let with_tokens = session_with_saved_mcp_tokens(
        &with_client,
        &binding,
        &OAuthTokens {
            access_token: "expired-access".to_owned(),
            token_type: "Bearer".to_owned(),
            refresh_token: Some("seeded-refresh".to_owned()),
            expires_in: Some(60.0),
            ..OAuthTokens::default()
        },
        None,
        (SystemClock::new().now_ms() - 120_000) as f64,
    );
    for bad_token in [
        "http://127.0.0.1:9/canary-bg-token",
        "https://127.0.0.1:9/canary-bg-token",
        "https://evil-loopback.example:9/canary-bg-token",
    ] {
        store.set(&server.id, &with_tokens, &|| true).expect("seed");
        *metadata.lock().unwrap_or_else(PoisonError::into_inner) = aiden_json::json!({
            "issuer": "https://remote-mcp.example:8443",
            "authorization_endpoint": "https://remote-auth.example:8443/authorize",
            "token_endpoint": bad_token,
            "response_types_supported": ["code"],
            "code_challenge_methods_supported": ["S256"],
        });
        let provider = Arc::new(background_provider(Arc::clone(&runtime), &server, None).expect("provider"));
        let error = provider.refresh().expect_err("the token endpoint is refused");
        let message = error.to_string();
        assert!(
            message.contains("HTTPS")
                || message.to_ascii_lowercase().contains("insecure")
                || message.to_ascii_lowercase().contains("invalid")
                || message.contains("Could not reach"),
            "{bad_token}: {message}"
        );
        assert_eq!(opened.lock().unwrap_or_else(PoisonError::into_inner).len(), 0);
    }
    let canary = dispatched.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert!(
        canary.iter().all(|url| !url.contains("/canary-") && !url.contains("127.0.0.1")),
        "no canary request was dispatched: {canary:?}"
    );
}
