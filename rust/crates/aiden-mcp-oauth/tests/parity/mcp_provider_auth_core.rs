//! port-of: main/services/mcp-provider-auth-core.test.ts

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::http::{HttpRequest, HttpResponse};
use aiden_mcp_oauth::provider_auth::{
    McpProviderAuthPorts, McpProviderAuthScope, McpProviderAuthenticatedFetch, McpProviderCredentialSource,
    McpProviderExecutionContext, McpProviderKeyRefusedError, McpProviderKeySharingStore, McpProviderStoredCredential,
    ProviderFetchRequest, ProviderTokenError, admit_mcp_provider_auth_servers, can_use_provider_authenticated_mcp,
    mcp_provider_grant_binding, mcp_provider_key_fingerprint, parse_mcp_provider_key_sharing,
    resolve_mcp_provider_shared_key, serialize_mcp_provider_key_sharing, with_mcp_provider_operation,
};
use aiden_mcp_oauth::signal::{AbortReason, AbortSignal};

fn server() -> McpServer {
    McpServer {
        id: "docs".to_owned(),
        name: "Docs".to_owned(),
        enabled: true,
        transport: McpTransport::Http,
        url: Some("https://mcp.example.test/api?tenant=one".to_owned()),
        auth_provider: Some("openai".to_owned()),
        ..McpServer::default()
    }
}

type Resolver = Box<dyn Fn() -> Result<Option<String>, ProviderTokenError> + Send + Sync>;
type Sender = Box<dyn Fn(&HttpRequest) -> Result<HttpResponse, String> + Send + Sync>;

/// The ports a test drives: a grant, a current check, token resolution and dispatch.
#[derive(Default)]
struct TestPorts {
    grant: Mutex<Option<String>>,
    current: Mutex<Option<String>>,
    resolve: Mutex<Option<Resolver>>,
    send: Mutex<Option<Sender>>,
    grant_reads: AtomicUsize,
    dispatches: AtomicUsize,
    received: Mutex<Vec<Option<String>>>,
    invalidated: Mutex<Option<AbortSignal>>,
}

impl TestPorts {
    fn set_grant(&self, grant: Option<String>) {
        *self.grant.lock().unwrap_or_else(PoisonError::into_inner) = grant;
    }

    fn set_resolve(&self, resolve: Resolver) {
        *self.resolve.lock().unwrap_or_else(PoisonError::into_inner) = Some(resolve);
    }

    fn set_current_error(&self, message: Option<&str>) {
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = message.map(str::to_owned);
    }

    fn set_send(&self, send: Sender) {
        *self.send.lock().unwrap_or_else(PoisonError::into_inner) = Some(send);
    }

    fn received(&self) -> Vec<Option<String>> {
        self.received.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl McpProviderAuthPorts for TestPorts {
    fn read_grant(&self) -> Result<Option<String>, String> {
        self.grant_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.grant.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }

    fn resolve_token(&self, _provider_id: &str) -> Result<Option<String>, ProviderTokenError> {
        let resolve = self.resolve.lock().unwrap_or_else(PoisonError::into_inner);
        match resolve.as_ref() {
            Some(resolve) => resolve(),
            None => Ok(Some("token".to_owned())),
        }
    }

    fn assert_current(&self) -> Result<(), String> {
        if let Some(reason) =
            self.invalidated.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(AbortSignal::reason)
        {
            return Err(reason.message().to_owned());
        }
        match self.current.lock().unwrap_or_else(PoisonError::into_inner).as_deref() {
            Some(message) => Err(message.to_owned()),
            None => Ok(()),
        }
    }

    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
        self.dispatches.fetch_add(1, Ordering::SeqCst);
        let authorization = request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .map(|(_, value)| value.clone());
        self.received.lock().unwrap_or_else(PoisonError::into_inner).push(authorization);
        let send = self.send.lock().unwrap_or_else(PoisonError::into_inner);
        match send.as_ref() {
            Some(send) => send(request),
            None => Ok(HttpResponse::json(200, "{}")),
        }
    }
}

fn request(url: &str) -> ProviderFetchRequest {
    ProviderFetchRequest { url: url.to_owned(), headers: Vec::new(), body: None }
}

fn server_url(server: &McpServer) -> String {
    server.url.clone().unwrap_or_default()
}

/// ts: portable provider references grant no access, and requests resolve rotated credentials only for the exact approved URL
#[test]
fn portable_provider_references_grant_no_access_and_requests_resolve_rotated_credentials_only_for_the_exact_approved_url()
 {
    let server = server();
    let ports = Arc::new(TestPorts::default());
    let resolutions = Arc::new(AtomicUsize::new(0));
    {
        let resolutions = Arc::clone(&resolutions);
        ports.set_resolve(Box::new(move || {
            let tokens = ["first-token", "rotated-token"];
            let index = resolutions.fetch_add(1, Ordering::SeqCst);
            Ok(Some(tokens[index].to_owned()))
        }));
    }
    ports.set_send(Box::new(|_| Ok(HttpResponse::json(200, "{\"ok\":true}"))));
    let fetch = McpProviderAuthenticatedFetch::new(&server).unwrap();
    let error = fetch.fetch(&*ports, &request(&server_url(&server)), None).unwrap_err();
    assert!(error.contains("Approve"), "{error}");
    assert_eq!(resolutions.load(Ordering::SeqCst), 0);
    ports.set_grant(Some(mcp_provider_grant_binding(&server).unwrap()));
    for endpoint in [
        "https://other.test/api?tenant=one",
        "https://mcp.example.test/api?tenant=two",
        "https://mcp.example.test/other?tenant=one",
    ] {
        let error = fetch.fetch(&*ports, &request(endpoint), None).unwrap_err();
        assert!(error.contains("exact approved"), "{error}");
    }
    assert_eq!(resolutions.load(Ordering::SeqCst), 0);
    let with_stale = ProviderFetchRequest {
        url: server_url(&server),
        headers: vec![
            ("Authorization".to_owned(), "stale".to_owned()),
            ("Accept".to_owned(), "application/json".to_owned()),
        ],
        body: None,
    };
    fetch.fetch(&*ports, &with_stale, None).unwrap();
    fetch.fetch(&*ports, &request(&server_url(&server)), None).unwrap();
    assert_eq!(ports.received(), [Some("Bearer first-token".to_owned()), Some("Bearer rotated-token".to_owned())]);
    ports.set_grant(None);
    let next_operation = Arc::new(TestPorts::default());
    let fetch = McpProviderAuthenticatedFetch::new(&server).unwrap();
    assert!(fetch.fetch(&*next_operation, &request(&server_url(&server)), None).unwrap_err().contains("Approve"));
    assert_eq!(ports.received().len(), 2);
}

/// ts: an operation verifies its grant once, and a published revocation still fences its later requests
#[test]
fn an_operation_verifies_its_grant_once_and_a_published_revocation_still_fences_its_later_requests() {
    let server = server();
    let ports = Arc::new(TestPorts::default());
    ports.set_grant(Some(mcp_provider_grant_binding(&server).unwrap()));
    ports.set_send(Box::new(|_| Ok(HttpResponse::json(200, "{}"))));
    let fetch = McpProviderAuthenticatedFetch::new(&server).unwrap();
    // initialize, initialized notification and the operation's request
    for _ in 0..3 {
        fetch.fetch(&*ports, &request(&server_url(&server)), None).unwrap();
    }
    assert_eq!(ports.dispatches.load(Ordering::SeqCst), 3);
    assert_eq!(
        ports.grant_reads.load(Ordering::SeqCst),
        2,
        "checked before and after the first credential resolution only"
    );
    ports.set_current_error(Some("Configuration changed"));
    let error = fetch.fetch(&*ports, &request(&server_url(&server)), None).unwrap_err();
    assert!(error.contains("Configuration changed"), "{error}");
    assert_eq!(ports.dispatches.load(Ordering::SeqCst), 3);
}

/// ts: grant revocation and configuration changes during asynchronous credential resolution prevent dispatch
#[test]
fn grant_revocation_and_configuration_changes_during_asynchronous_credential_resolution_prevent_dispatch() {
    let server = server();
    for change in ["grant", "configuration", "abort"] {
        let ports = Arc::new(TestPorts::default());
        ports.set_grant(Some(mcp_provider_grant_binding(&server).unwrap()));
        ports.set_send(Box::new(|_| Ok(HttpResponse::json(200, "{}"))));
        let signal = AbortSignal::new();
        {
            let captured = Arc::clone(&ports);
            let signal = signal.clone();
            let change = change.to_owned();
            ports.set_resolve(Box::new(move || {
                match change.as_str() {
                    "grant" => captured.set_grant(None),
                    "configuration" => captured.set_current_error(Some("Configuration changed")),
                    _ => signal.abort(AbortReason::Message("aborted by the owner".to_owned())),
                }
                Ok(Some("secret-token".to_owned()))
            }));
        }
        let fetch = McpProviderAuthenticatedFetch::new(&server).unwrap();
        let error = fetch.fetch(&*ports, &request(&server_url(&server)), Some(&signal)).unwrap_err();
        assert!(
            error.contains("revoked")
                || error.contains("Configuration changed")
                || error.to_lowercase().contains("abort"),
            "{change}: {error}"
        );
        assert_eq!(ports.dispatches.load(Ordering::SeqCst), 0);
    }
    assert_ne!(
        mcp_provider_grant_binding(&server).unwrap(),
        mcp_provider_grant_binding(&McpServer { auth_provider: Some("anthropic".to_owned()), ..server.clone() })
            .unwrap()
    );
    assert_ne!(
        mcp_provider_grant_binding(&server).unwrap(),
        mcp_provider_grant_binding(&McpServer { url: Some("https://other.test/api".to_owned()), ..server.clone() })
            .unwrap()
    );
}

/// ts: unsupported bearer credentials and provider/network errors never leak credential material
#[test]
fn unsupported_bearer_credentials_and_provider_network_errors_never_leak_credential_material() {
    let server = server();
    for token in [None, Some(String::new()), Some("bad\r\ntoken".to_owned()), Some("x".repeat(32_769))] {
        let ports = Arc::new(TestPorts::default());
        ports.set_grant(Some(mcp_provider_grant_binding(&server).unwrap()));
        ports.set_resolve(Box::new(move || Ok(token.clone())));
        ports.set_send(Box::new(|_| Err("must not dispatch".to_owned())));
        let fetch = McpProviderAuthenticatedFetch::new(&server).unwrap();
        let error = fetch.fetch(&*ports, &request(&server_url(&server)), None).unwrap_err();
        assert!(error.contains("usable bearer credential"), "{error}");
    }
    for phase in ["resolve", "fetch"] {
        let ports = Arc::new(TestPorts::default());
        ports.set_grant(Some(mcp_provider_grant_binding(&server).unwrap()));
        if phase == "resolve" {
            ports.set_resolve(Box::new(|| Err(ProviderTokenError::Unavailable)));
        }
        ports.set_send(Box::new(|_| Err("SECRET_FROM_PROVIDER".to_owned())));
        let fetch = McpProviderAuthenticatedFetch::new(&server).unwrap();
        let error = fetch.fetch(&*ports, &request(&server_url(&server)), None).unwrap_err();
        assert!(!error.contains("SECRET"), "{phase}: {error}");
    }
}

/// ts: provider-backed MCP stays out of Bot, scheduled, remote and child scopes even after foreground admission
#[test]
fn provider_backed_mcp_stays_out_of_bot_scheduled_remote_and_child_scopes_even_after_foreground_admission() {
    let desktop = McpProviderAuthScope {
        renderer_owner: true,
        workspace: true,
        assistant: false,
        bot: false,
        permission: "ask".to_owned(),
        usage_source: None,
        interaction_surface: None,
    };
    assert_eq!(can_use_provider_authenticated_mcp(&desktop), true);
    let excluded = [
        McpProviderAuthScope { permission: "none".to_owned(), ..desktop.clone() },
        McpProviderAuthScope { bot: true, ..desktop.clone() },
        McpProviderAuthScope { assistant: true, ..desktop.clone() },
        McpProviderAuthScope { renderer_owner: false, ..desktop.clone() },
        McpProviderAuthScope { workspace: false, ..desktop.clone() },
        McpProviderAuthScope { usage_source: Some("scheduled".to_owned()), ..desktop.clone() },
        McpProviderAuthScope { interaction_surface: Some("telegram".to_owned()), ..desktop.clone() },
        McpProviderAuthScope { interaction_surface: Some("remote".to_owned()), ..desktop.clone() },
    ];
    for scope in excluded {
        assert_eq!(can_use_provider_authenticated_mcp(&scope), false, "{scope:?}");
    }
    let regular = McpServer { id: "ordinary".to_owned(), auth_provider: None, ..server() };
    let servers = [server(), regular];
    let ids = |servers: Vec<McpServer>| servers.into_iter().map(|server| server.id).collect::<Vec<_>>();
    assert_eq!(ids(admit_mcp_provider_auth_servers(&servers, true, true).unwrap()), ["docs", "ordinary"]);
    assert_eq!(ids(admit_mcp_provider_auth_servers(&servers, false, false).unwrap()), ["ordinary"]);
    assert!(admit_mcp_provider_auth_servers(&[server()], false, true).unwrap_err().contains("open in Aiden Agent"));
}

/// ts: remote rejection bodies and headers cannot echo the bearer credential into SDK errors
#[test]
fn remote_rejection_bodies_and_headers_cannot_echo_the_bearer_credential_into_sdk_errors() {
    let server = server();
    let ports = Arc::new(TestPorts::default());
    ports.set_grant(Some(mcp_provider_grant_binding(&server).unwrap()));
    ports.set_resolve(Box::new(|| Ok(Some("SECRET".to_owned()))));
    ports.set_send(Box::new(|_| {
        Ok(HttpResponse {
            status: 403,
            headers: vec![("x-secret".to_owned(), "SECRET".to_owned())],
            body: b"SECRET rejected".to_vec(),
            truncated: false,
        })
    }));
    let fetch = McpProviderAuthenticatedFetch::new(&server).unwrap();
    let result = fetch.fetch(&*ports, &request(&server_url(&server)), None).unwrap();
    assert_eq!(result.status, 403);
    assert_eq!(result.header("x-secret"), None);
    assert!(!result.text().contains("SECRET"));
}

/// ts: operation teardown revokes pending credential refresh and later reconnects before closing the client
#[test]
fn operation_teardown_revokes_pending_credential_refresh_and_later_reconnects_before_closing_the_client() {
    let server = server();
    let signal = AbortSignal::new();
    let resolutions = Arc::new(AtomicUsize::new(0));
    let dispatches = Arc::new(AtomicUsize::new(0));
    let (started_tx, started_rx) = channel::<()>();
    let (release_tx, release_rx) = channel();
    let release_rx = Arc::new(Mutex::new(Some(release_rx)));
    let ports = Arc::new(TestPorts::default());
    ports.set_grant(Some(mcp_provider_grant_binding(&server).unwrap()));
    {
        let resolutions = Arc::clone(&resolutions);
        let release_rx = Arc::clone(&release_rx);
        ports.set_resolve(Box::new(move || {
            let count = resolutions.fetch_add(1, Ordering::SeqCst) + 1;
            if count == 2 {
                started_tx.send(()).unwrap();
                let receiver = release_rx.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(receiver) = receiver.as_ref() {
                    let _received: Result<(), _> = receiver.recv();
                }
            }
            Ok(Some("token".to_owned()))
        }));
    }
    {
        let dispatches = Arc::clone(&dispatches);
        ports.set_send(Box::new(move |_| {
            dispatches.fetch_add(1, Ordering::SeqCst);
            Ok(HttpResponse::json(200, "{}"))
        }));
    }
    let late: Mutex<Option<std::thread::JoinHandle<Result<Option<String>, ProviderTokenError>>>> = Mutex::new(None);
    let result = with_mcp_provider_operation(
        McpProviderExecutionContext {
            signal: &signal,
            is_current: &|| true,
            invalidated: None,
            timeout: Duration::from_secs(60),
        },
        || (),
        |(), operation| {
            operation.assert_current()?;
            let fetch = McpProviderAuthenticatedFetch::new(&server).unwrap();
            fetch.fetch(&*ports, &request(&server_url(&server)), None).map(|_| ())
        },
        |(), operation| {
            // The SDK reconnects (starts a refresh) while the final RPC settles.
            operation.assert_current()?;
            let ports = Arc::clone(&ports);
            let handle = std::thread::spawn(move || ports.resolve_token("openai"));
            *late.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
            started_rx.recv().unwrap();
            Ok("complete".to_owned())
        },
        |(), operation| {
            release_tx.send(()).unwrap();
            let handle = late.lock().unwrap_or_else(PoisonError::into_inner).take().unwrap();
            assert_eq!(handle.join().unwrap().unwrap(), Some("token".to_owned()));
            // Teardown revoked the old operation before closing: the late refresh cannot dispatch.
            let error = operation.assert_current().unwrap_err();
            assert!(error.contains("completed") || error.contains("retired"), "{error}");
        },
    );
    assert_eq!(result.unwrap(), "complete");
    assert_eq!(resolutions.load(Ordering::SeqCst), 2);
    assert_eq!(dispatches.load(Ordering::SeqCst), 1);
}

/// ts: owner revocation aborts a live operation's transport before credential refresh can dispatch
#[test]
fn owner_revocation_aborts_a_live_operation_transport_before_credential_refresh_can_dispatch() {
    let server = server();
    let signal = AbortSignal::new();
    let invalidated = AbortSignal::new();
    let (started_tx, started_rx) = channel::<()>();
    let (release_tx, release_rx) = channel();
    let dispatches = Arc::new(AtomicUsize::new(0));
    let closed = Cell::new(0);
    let ports = Arc::new(TestPorts::default());
    ports.set_grant(Some(mcp_provider_grant_binding(&server).unwrap()));
    *ports.invalidated.lock().unwrap_or_else(PoisonError::into_inner) = Some(invalidated.clone());
    {
        let release_rx = Arc::new(Mutex::new(Some(release_rx)));
        ports.set_resolve(Box::new(move || {
            started_tx.send(()).unwrap();
            let receiver = release_rx.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(receiver) = receiver.as_ref() {
                let _received: Result<(), _> = receiver.recv();
            }
            Ok(Some("token".to_owned()))
        }));
    }
    {
        let dispatches = Arc::clone(&dispatches);
        ports.set_send(Box::new(move |_| {
            dispatches.fetch_add(1, Ordering::SeqCst);
            Ok(HttpResponse::json(200, "{}"))
        }));
    }
    let invalidated_thread = invalidated.clone();
    let revoker = std::thread::spawn(move || {
        started_rx.recv().unwrap();
        invalidated_thread.abort(AbortReason::Message("The attended MCP owner closed.".to_owned()));
        release_tx.send(()).unwrap();
    });
    let ports_ref = Arc::clone(&ports);
    let result: Result<(), String> = with_mcp_provider_operation(
        McpProviderExecutionContext {
            signal: &signal,
            is_current: &|| true,
            invalidated: Some(&invalidated),
            timeout: Duration::from_secs(60),
        },
        || (),
        |(), operation| {
            operation.assert_current()?;
            let fetch = McpProviderAuthenticatedFetch::new(&server).unwrap();
            fetch.fetch(&*ports_ref, &request(&server_url(&server)), None).map(|_| ())
        },
        |(), _| panic!("revoked connection cannot publish tools"),
        |(), _| closed.set(closed.get() + 1),
    );
    revoker.join().unwrap();
    let error = result.unwrap_err();
    assert!(error.contains("owner closed"), "{error}");
    assert_eq!(dispatches.load(Ordering::SeqCst), 0);
    assert!(closed.get() >= 1);
}

struct CredentialSource {
    stored: Mutex<BTreeMap<String, Option<McpProviderStoredCredential>>>,
    sharing: Mutex<BTreeMap<String, String>>,
    reads: AtomicUsize,
}

impl CredentialSource {
    fn new(stored: &[(&str, Option<McpProviderStoredCredential>)], sharing: &[(&str, String)]) -> Self {
        Self {
            stored: Mutex::new(stored.iter().map(|(id, credential)| ((*id).to_owned(), credential.clone())).collect()),
            sharing: Mutex::new(
                sharing.iter().map(|(id, fingerprint)| ((*id).to_owned(), fingerprint.clone())).collect(),
            ),
            reads: AtomicUsize::new(0),
        }
    }

    fn set(&self, id: &str, credential: Option<McpProviderStoredCredential>) {
        self.stored.lock().unwrap_or_else(PoisonError::into_inner).insert(id.to_owned(), credential);
    }
}

impl McpProviderCredentialSource for CredentialSource {
    fn is_builtin(&self, provider_id: &str) -> bool {
        provider_id != "custom-local"
    }

    fn stored_credential(&self, provider_id: &str) -> Result<Option<McpProviderStoredCredential>, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.stored.lock().unwrap_or_else(PoisonError::into_inner).get(provider_id).cloned().flatten())
    }

    fn shared_fingerprint(&self, provider_id: &str) -> Result<Option<String>, String> {
        Ok(self.sharing.lock().unwrap_or_else(PoisonError::into_inner).get(provider_id).cloned())
    }
}

fn refusal<T>(result: Result<T, McpProviderKeyRefusedError>) -> String {
    match result {
        Ok(_) => panic!("expected a refusal"),
        Err(error) => error.message,
    }
}

/// ts: only the opted-in saved API key may reach a custom connector; sign-in and subscription credentials never do
#[test]
fn only_the_opted_in_saved_api_key_may_reach_a_custom_connector_sign_in_and_subscription_credentials_never_do() {
    let source = CredentialSource::new(
        &[
            ("openai", Some(McpProviderStoredCredential::ApiKey(Some("sk-first".to_owned())))),
            ("groq", Some(McpProviderStoredCredential::ApiKey(Some("gsk".to_owned())))),
            ("anthropic", Some(McpProviderStoredCredential::OAuth)),
            ("github-copilot", Some(McpProviderStoredCredential::OAuth)),
            ("openai-codex", Some(McpProviderStoredCredential::OAuth)),
            ("env-only", Some(McpProviderStoredCredential::ApiKey(None))),
        ],
        &[
            ("openai", mcp_provider_key_fingerprint("sk-first")),
            ("anthropic", mcp_provider_key_fingerprint("anything")),
            ("openai-codex", mcp_provider_key_fingerprint("anything")),
        ],
    );
    assert_eq!(resolve_mcp_provider_shared_key("openai", &source, true).unwrap().key, "sk-first");
    assert_eq!(source.reads.load(Ordering::SeqCst), 1, "type and key come from one read");
    assert!(refusal(resolve_mcp_provider_shared_key("anthropic", &source, true)).contains("never shared"));
    assert!(refusal(resolve_mcp_provider_shared_key("github-copilot", &source, true)).contains("never shared"));
    assert!(
        refusal(resolve_mcp_provider_shared_key("openai-codex", &source, true)).contains("built-in provider’s API key"),
        "the ChatGPT subscription never qualifies"
    );
    assert!(
        refusal(resolve_mcp_provider_shared_key("groq", &source, true))
            .contains("Settings → Models & Providers → Providers"),
        "an API key still needs the provider's opt-in"
    );
    assert_eq!(
        resolve_mcp_provider_shared_key("groq", &source, false).unwrap().fingerprint,
        mcp_provider_key_fingerprint("gsk")
    );
    assert!(refusal(resolve_mcp_provider_shared_key("env-only", &source, true)).contains("no saved API key"));
    assert!(refusal(resolve_mcp_provider_shared_key("mistral", &source, true)).contains("no saved API key"));
    assert!(refusal(resolve_mcp_provider_shared_key("custom-local", &source, true)).contains("built-in"));
}

/// ts: an opt-in covers only the key it was given: a replaced key, a sign-in or a logout is not shared
#[test]
fn an_opt_in_covers_only_the_key_it_was_given_a_replaced_key_a_sign_in_or_a_logout_is_not_shared() {
    let source = CredentialSource::new(
        &[("openai", Some(McpProviderStoredCredential::ApiKey(Some("sk-first".to_owned()))))],
        &[("openai", mcp_provider_key_fingerprint("sk-first"))],
    );
    assert_eq!(resolve_mcp_provider_shared_key("openai", &source, true).unwrap().key, "sk-first");
    source.set("openai", Some(McpProviderStoredCredential::ApiKey(Some("sk-replaced".to_owned()))));
    assert!(
        refusal(resolve_mcp_provider_shared_key("openai", &source, true))
            .contains("Settings → Models & Providers → Providers")
    );
    source.set("openai", Some(McpProviderStoredCredential::OAuth));
    assert!(refusal(resolve_mcp_provider_shared_key("openai", &source, true)).contains("never shared"));
    source.set("openai", None);
    assert!(refusal(resolve_mcp_provider_shared_key("openai", &source, true)).contains("no saved API key"));
    source.set("openai", Some(McpProviderStoredCredential::ApiKey(Some("sk-first".to_owned()))));
    assert_eq!(resolve_mcp_provider_shared_key("openai", &source, true).unwrap().key, "sk-first");
}

/// ts: a refused provider key stops the request with its reason, and nothing is dispatched
#[test]
fn a_refused_provider_key_stops_the_request_with_its_reason_and_nothing_is_dispatched() {
    let server = server();
    let ports = Arc::new(TestPorts::default());
    ports.set_grant(Some(mcp_provider_grant_binding(&server).unwrap()));
    ports.set_resolve(Box::new(|| {
        Err(ProviderTokenError::Refused(McpProviderKeyRefusedError::new(
            "Sign-in and subscription credentials are never shared with connectors.",
        )))
    }));
    ports.set_send(Box::new(|_| Ok(HttpResponse::json(200, "{}"))));
    let fetch = McpProviderAuthenticatedFetch::new(&server).unwrap();
    let error = fetch.fetch(&*ports, &request(&server_url(&server)), None).unwrap_err();
    assert!(error.contains("never shared with connectors"), "{error}");
    assert_eq!(ports.dispatches.load(Ordering::SeqCst), 0);
}

/// ts: the opt-in record round-trips and ignores malformed entries
#[test]
fn the_opt_in_record_round_trips_and_ignores_malformed_entries() {
    let fingerprint = mcp_provider_key_fingerprint("k");
    let mut sharing = BTreeMap::new();
    sharing.insert("openai".to_owned(), fingerprint.clone());
    sharing.insert("groq".to_owned(), fingerprint.clone());
    assert_eq!(parse_mcp_provider_key_sharing(Some(&serialize_mcp_provider_key_sharing(&sharing))), sharing);
    assert!(parse_mcp_provider_key_sharing(None).is_empty());
    assert!(parse_mcp_provider_key_sharing(Some("{not json")).is_empty());
    assert!(parse_mcp_provider_key_sharing(Some("[\"openai\"]")).is_empty(), "the earlier id-only list shares nothing");
    let only_valid = parse_mcp_provider_key_sharing(Some(&format!(
        "{{\"openai\":\"{fingerprint}\",\"groq\":\"short\",\"\":\"{fingerprint}\"}}"
    )));
    assert_eq!(only_valid.len(), 1);
    assert_eq!(only_valid.get("openai"), Some(&fingerprint));
    let store = McpProviderKeySharingStore::from_record(None);
    store.set("openai", true, fingerprint.clone());
    assert_eq!(store.fingerprint("openai"), Some(fingerprint));
    store.set("openai", false, String::new());
    assert_eq!(store.fingerprint("openai"), None);
}
