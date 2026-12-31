//! `main/services/mcp-oauth-test-server.ts`: a local OAuth authorization server plus a protected
//! MCP endpoint on `127.0.0.1`, configurable per case. What it observed (requests, registrations,
//! token requests and their verdicts) is the oracle for the MCP OAuth flow tests; nothing here
//! imports production OAuth code.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::Value;
use base64::Engine as _;
use url::Url;

/// `metadataRedirect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataRedirect {
    /// A 307 to a path of the same origin.
    SameOrigin,
    /// A 307 to `localhost` (another origin).
    CrossOrigin,
}

/// `FakeOAuthServerOptions`.
#[derive(Debug, Clone)]
pub struct FakeOAuthServerOptions {
    /// `token_endpoint_auth_methods_supported`.
    pub auth_methods: Vec<String>,
    /// Registration responses include a client secret.
    pub issue_secret: bool,
    /// The token endpoint rejects clients that do not present their secret.
    pub require_secret: bool,
    /// Offer dynamic registration.
    pub registration: bool,
    /// The authorization server has no metadata document.
    pub undescribed: bool,
    /// Refuse to register a client that names one of these redirect hosts, with this status and body.
    pub refuse_redirect_hosts: Option<(Vec<&'static str>, u16, &'static str)>,
    /// Advertise `client_id_metadata_document_supported` and accept this URL as a client id.
    pub cimd_client_id: Option<String>,
    /// A client registered by hand.
    pub pre_registered: Option<(String, Option<String>)>,
    /// `scopes_supported` in the protected-resource metadata.
    pub scopes_supported: Option<Vec<String>>,
    /// Token responses leave out `scope`.
    pub omit_token_scope: bool,
    /// The MCP endpoint accepts requests without a token.
    pub anonymous_initialize: bool,
    /// The 401 challenge carries `scope=""`.
    pub empty_challenge_scope: bool,
    /// The scope that the 401 challenge names.
    pub challenge_scope: Option<&'static str>,
    /// The only place of the protected-resource metadata document, which the 401 challenge names.
    pub named_metadata_path: Option<&'static str>,
    /// The protected-resource metadata document answers with a redirect.
    pub metadata_redirect: Option<MetadataRedirect>,
    /// `/authorize` sends the browser back with this OAuth error instead of a code.
    pub deny_authorization: Option<(String, Option<String>)>,
    /// The path of the advertised authorization server (`/organizations/v2.0`).
    pub authorization_server_path: &'static str,
    /// The path of the `issuer` its metadata names instead of its origin.
    pub metadata_issuer: Option<&'static str>,
    /// The path of the `iss` that `/authorize` sends the browser back with.
    pub callback_issuer: Option<&'static str>,
    /// Advertise `authorization_response_iss_parameter_supported: true`.
    pub issuer_parameter_supported: bool,
}

impl Default for FakeOAuthServerOptions {
    fn default() -> Self {
        Self {
            auth_methods: vec!["none".to_owned()],
            issue_secret: false,
            require_secret: false,
            registration: true,
            undescribed: false,
            refuse_redirect_hosts: None,
            cimd_client_id: None,
            pre_registered: None,
            scopes_supported: None,
            omit_token_scope: false,
            anonymous_initialize: false,
            empty_challenge_scope: false,
            challenge_scope: None,
            named_metadata_path: None,
            metadata_redirect: None,
            deny_authorization: None,
            authorization_server_path: "",
            metadata_issuer: None,
            callback_issuer: None,
            issuer_parameter_supported: false,
        }
    }
}

/// `FakeTokenRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeTokenRequest {
    /// `grant_type`.
    pub grant: String,
    /// The client id the request named.
    pub client_id: Option<String>,
    /// Whether a secret was presented.
    pub presented_secret: bool,
    /// `basic`, `post` or `none`.
    pub auth_method: String,
    /// The answer.
    pub status: u16,
    /// The OAuth `error`, when refused.
    pub error: Option<String>,
    /// The `resource` it asked for.
    pub resource: Option<String>,
}

/// `FakeRequest`.
#[derive(Debug, Clone)]
pub struct FakeRequest {
    /// Path (no query).
    pub path: String,
    /// Request headers, names lowercased.
    pub headers: BTreeMap<String, String>,
}

/// A canned response body.
#[derive(Debug, Clone)]
pub struct CannedResponse {
    /// Status.
    pub status: u16,
    /// `content-type`.
    pub content_type: String,
    /// Body.
    pub body: String,
}

/// The tokens one refresh granted.
#[derive(Debug, Clone)]
pub struct FakeTokens {
    /// The new access token.
    pub access_token: String,
    /// The new refresh token, unless the server issues none.
    pub refresh_token: Option<String>,
}

type BeforeRefresh = Box<dyn FnMut(&FakeTokens) -> Option<Receiver<()>> + Send>;

/// `control`.
pub struct Control {
    /// Answer refresh-token requests with this HTTP status.
    pub refresh_status: Mutex<Option<u16>>,
    /// Status the MCP endpoint answers authorized requests with.
    pub mcp_status: Mutex<u16>,
    /// The MCP endpoint rejects every token.
    pub reject_all_tokens: Mutex<bool>,
    /// Runs once an authorization code was exchanged, before the response is sent.
    pub after_code_exchange: Mutex<Option<Box<dyn FnMut() + Send>>>,
    /// Answer code exchanges with this response instead of tokens.
    pub code_exchange_response: Mutex<Option<CannedResponse>>,
    /// Answer refresh requests with this response instead of tokens.
    pub refresh_response: Mutex<Option<CannedResponse>>,
    /// `expires_in` of issued tokens (`None` leaves it out).
    pub expires_in: Mutex<Option<i64>>,
    /// Issue no refresh tokens.
    pub without_refresh_tokens: Mutex<bool>,
    /// Holds the refresh response until the receiver is dropped.
    pub before_refresh_response: Mutex<Option<BeforeRefresh>>,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            refresh_status: Mutex::new(None),
            mcp_status: Mutex::new(200),
            reject_all_tokens: Mutex::new(false),
            after_code_exchange: Mutex::new(None),
            code_exchange_response: Mutex::new(None),
            refresh_response: Mutex::new(None),
            expires_in: Mutex::new(None),
            without_refresh_tokens: Mutex::new(false),
            before_refresh_response: Mutex::new(None),
        }
    }
}

impl Control {
    fn mcp_status(&self) -> u16 {
        *self.mcp_status.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `seen`.
#[derive(Default)]
pub struct Seen {
    /// Every request.
    pub requests: Mutex<Vec<FakeRequest>>,
    /// Every registration body.
    pub registrations: Mutex<Vec<Value>>,
    /// Every authorization URL.
    pub authorizations: Mutex<Vec<Url>>,
    /// Every token request and its verdict.
    pub token_requests: Mutex<Vec<FakeTokenRequest>>,
    /// The bearer token (or none) of each MCP request answered with 401.
    pub unauthorized: Mutex<Vec<Option<String>>>,
    /// Signalled on every 401 (`waitUnauthorizedAtLeast`).
    pub unauthorized_changed: std::sync::Condvar,
}

impl Seen {
    /// `requestsTo(path)`.
    pub fn requests_to(&self, path: &str) -> Vec<FakeRequest> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|r| r.path == path)
            .cloned()
            .collect()
    }

    /// Wait until `count` MCP requests were answered with 401.
    pub fn wait_unauthorized_at_least(&self, count: usize, timeout: std::time::Duration) -> bool {
        let guard = self.unauthorized.lock().unwrap_or_else(PoisonError::into_inner);
        let (guard, waited) = self
            .unauthorized_changed
            .wait_timeout_while(guard, timeout, |list| list.len() < count)
            .unwrap_or_else(PoisonError::into_inner);
        !waited.timed_out() && guard.len() >= count
    }

    /// The requests whose path starts with `prefix`.
    pub fn requests_under(&self, prefix: &str) -> Vec<FakeRequest> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|r| r.path.starts_with(prefix))
            .cloned()
            .collect()
    }
}

#[derive(Clone)]
struct Client {
    secret: Option<String>,
    redirect_uris: Vec<String>,
}

struct Code {
    client_id: String,
    challenge: String,
    redirect_uri: String,
    scope: Option<String>,
}

#[derive(Default)]
struct State {
    clients: HashMap<String, Client>,
    codes: HashMap<String, Code>,
    access_tokens: Vec<String>,
    refresh_tokens: HashMap<String, (String, Option<String>)>,
    issued: usize,
}

/// The fake server.
pub struct FakeOAuthServer {
    /// `http://127.0.0.1:<port>`.
    pub base: String,
    /// `<base>/mcp`.
    pub service_url: String,
    options: FakeOAuthServerOptions,
    state: Mutex<State>,
    /// The observations.
    pub seen: Seen,
    /// The switches.
    pub control: Control,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl std::fmt::Debug for FakeOAuthServer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FakeOAuthServer").field("base", &self.base).finish_non_exhaustive()
    }
}

fn json(value: &Value) -> String {
    aiden_json::to_string(value)
}

fn request_authorization(headers: &BTreeMap<String, String>) -> Option<String> {
    headers.get("authorization").map(|value| value.trim().to_owned())
}

fn bearer_token(headers: &BTreeMap<String, String>) -> Option<String> {
    let value = headers.get("authorization")?;
    let rest = value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer "))?;
    (!rest.trim().is_empty()).then(|| rest.trim().to_owned())
}

/// An HTTP response the fake writes.
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn json(status: u16, value: &Value) -> Self {
        Self { status, headers: vec![("content-type".to_owned(), "application/json".to_owned())], body: json(value) }
    }

    fn text(status: u16, body: impl Into<String>) -> Self {
        Self { status, headers: vec![("content-type".to_owned(), "text/plain".to_owned())], body: body.into() }
    }

    fn empty(status: u16) -> Self {
        Self { status, headers: Vec::new(), body: String::new() }
    }

    fn redirect(location: &str) -> Self {
        Self { status: 302, headers: vec![("location".to_owned(), location.to_owned())], body: String::new() }
    }
}

impl FakeOAuthServer {
    /// Start on a free loopback port.
    pub fn start(options: FakeOAuthServerOptions) -> Arc<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind the fake OAuth server");
        let port = listener.local_addr().expect("addr").port();
        let base = format!("http://127.0.0.1:{port}");
        let server = Arc::new(Self {
            base: base.clone(),
            service_url: format!("{base}/mcp"),
            options,
            state: Mutex::new(State::default()),
            seen: Seen::default(),
            control: Control::default(),
            stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        {
            let mut state = server.state.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((client_id, secret)) = &server.options.pre_registered {
                state.clients.insert(client_id.clone(), Client { secret: secret.clone(), redirect_uris: Vec::new() });
            }
        }
        {
            let server = Arc::clone(&server);
            let stop = Arc::clone(&server.stop);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let server = Arc::clone(&server);
                    std::thread::spawn(move || server.serve(stream));
                }
            });
        }
        server
    }

    /// Every issued access token stops working.
    pub fn expire_access_tokens(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).access_tokens.clear();
    }

    /// Every issued refresh token is revoked.
    pub fn revoke_refresh_tokens(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).refresh_tokens.clear();
    }

    /// The server drops every registered client.
    pub fn forget_clients(&self) {
        let keep = self.options.pre_registered.as_ref().map(|(id, _)| id.clone());
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.clients.retain(|id, _| Some(id) == keep.as_ref());
    }

    /// `base` with `localhost` instead of `127.0.0.1` (another origin, same server).
    pub fn alt_base(&self) -> String {
        self.base.replacen("127.0.0.1", "localhost", 1)
    }

    fn serve(&self, mut stream: TcpStream) {
        let Some((method, target, headers, body)) = read_request(&mut stream) else { return };
        let url = Url::parse(&format!("{}{}", self.base, target)).or_else(|_| Url::parse(&target)).ok();
        let path = url.as_ref().map(|url| url.path().to_owned()).unwrap_or_default();
        self.seen
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(FakeRequest { path: path.clone(), headers: headers.clone() });
        let reply = if path == "/mcp" {
            self.handle_mcp(&method, &headers, &body)
        } else if self.options.named_metadata_path == Some(path.as_str()) {
            Reply::json(200, &self.protected_resource())
        } else if path.starts_with("/.well-known/oauth-protected-resource")
            && self.options.named_metadata_path.is_none()
        {
            self.handle_protected_resource()
        } else if path == "/moved/oauth-protected-resource" {
            Reply::json(200, &self.protected_resource())
        } else if path.starts_with("/.well-known/oauth-authorization-server") && !self.options.undescribed {
            Reply::json(200, &self.authorization_server_metadata())
        } else if path.starts_with("/.well-known/") {
            Reply::empty(404)
        } else if path == "/register" && method == "POST" && self.options.registration {
            self.handle_register(&body)
        } else if path == "/authorize" {
            self.handle_authorize(url.expect("authorize URL"))
        } else if path == "/token" && method == "POST" {
            self.handle_token(&headers, &body)
        } else {
            Reply::empty(404)
        };
        let mut head =
            format!("HTTP/1.1 {} X\r\ncontent-length: {}\r\nconnection: close\r\n", reply.status, reply.body.len());
        for (name, value) in &reply.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes()).ok();
        stream.write_all(reply.body.as_bytes()).ok();
        stream.flush().ok();
    }

    fn protected_resource(&self) -> Value {
        let mut metadata = aiden_json::json!({
            "resource": self.service_url,
            "authorization_servers": [format!("{}{}", self.base, self.options.authorization_server_path)],
        });
        if let Some(scopes) = &self.options.scopes_supported
            && let Value::Object(object) = &mut metadata
        {
            object.insert(
                "scopes_supported".to_owned(),
                Value::Array(scopes.iter().map(|s| Value::from(s.as_str())).collect()),
            );
        }
        metadata
    }

    fn handle_protected_resource(&self) -> Reply {
        match self.options.metadata_redirect {
            Some(MetadataRedirect::SameOrigin) => Reply {
                status: 307,
                headers: vec![("location".to_owned(), "/moved/oauth-protected-resource".to_owned())],
                body: String::new(),
            },
            Some(MetadataRedirect::CrossOrigin) => Reply {
                status: 307,
                headers: vec![("location".to_owned(), format!("{}/moved/oauth-protected-resource", self.alt_base()))],
                body: String::new(),
            },
            None => Reply::json(200, &self.protected_resource()),
        }
    }

    fn authorization_server_metadata(&self) -> Value {
        let mut metadata = aiden_json::json!({
            "issuer": format!("{}{}", self.base, self.options.metadata_issuer.unwrap_or_default()),
            "authorization_endpoint": format!("{}/authorize", self.base),
            "token_endpoint": format!("{}/token", self.base),
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
        });
        if let Value::Object(object) = &mut metadata {
            object.insert(
                "token_endpoint_auth_methods_supported",
                Value::Array(self.options.auth_methods.iter().map(|method| Value::from(method.as_str())).collect()),
            );
            if self.options.registration {
                object.insert("registration_endpoint".to_owned(), Value::from(format!("{}/register", self.base)));
            }
            if self.options.issuer_parameter_supported {
                object.insert("authorization_response_iss_parameter_supported".to_owned(), Value::from(true));
            }
            if let Some(client_id) = &self.options.cimd_client_id {
                object.insert("client_id_metadata_document_supported".to_owned(), Value::from(true));
                object.insert("cimd_client_id".to_owned(), Value::from(client_id.as_str()));
            }
        }
        metadata
    }

    fn handle_register(&self, body: &str) -> Reply {
        let metadata = aiden_json::parse(body).unwrap_or(Value::Null);
        let client_id = {
            let mut registrations = self.seen.registrations.lock().unwrap_or_else(PoisonError::into_inner);
            registrations.push(metadata.clone());
            format!("client-{}", registrations.len())
        };
        if let Some((hosts, status, refusal)) = &self.options.refuse_redirect_hosts
            && let uris = metadata.get("redirect_uris").map(aiden_json::to_string).unwrap_or_default()
            && hosts.iter().any(|host| uris.contains(host))
        {
            return Reply::text(*status, *refusal);
        }
        let secret = self.options.issue_secret.then(|| format!("secret-{}", client_id.trim_start_matches("client-")));
        let redirect_uris = metadata
            .get("redirect_uris")
            .and_then(Value::as_array)
            .map(|uris| uris.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clients
            .insert(client_id.clone(), Client { secret: secret.clone(), redirect_uris });
        let mut response = metadata;
        if let Value::Object(object) = &mut response {
            object.insert("client_id".to_owned(), Value::from(client_id));
            if let Some(secret) = &secret {
                object.insert("client_secret".to_owned(), Value::from(secret.as_str()));
                object.insert("client_secret_expires_at".to_owned(), Value::from(0));
            }
        }
        let mut reply = Reply::json(201, &response);
        reply.status = 201;
        reply
    }

    fn known_client(&self, client_id: &str) -> Option<Client> {
        if self.options.cimd_client_id.as_deref() == Some(client_id) {
            return Some(Client { secret: None, redirect_uris: Vec::new() });
        }
        self.state.lock().unwrap_or_else(PoisonError::into_inner).clients.get(client_id).cloned()
    }

    fn handle_authorize(&self, url: Url) -> Reply {
        self.seen.authorizations.lock().unwrap_or_else(PoisonError::into_inner).push(url.clone());
        let params: HashMap<String, String> =
            url.query_pairs().map(|(name, value)| (name.into_owned(), value.into_owned())).collect();
        let client_id = params.get("client_id").cloned().unwrap_or_default();
        let redirect_uri = params.get("redirect_uri").cloned().unwrap_or_default();
        let Some(client) = self.known_client(&client_id) else {
            return Reply::text(400, "Unknown client");
        };
        if !client.redirect_uris.is_empty() && !client.redirect_uris.contains(&redirect_uri) {
            return Reply::text(400, "Unknown client");
        }
        let Ok(mut callback) = Url::parse(&redirect_uri) else { return Reply::text(400, "Unknown client") };
        callback.query_pairs_mut().append_pair("state", params.get("state").map(String::as_str).unwrap_or_default());
        if let Some(issuer) = self.options.callback_issuer {
            callback.query_pairs_mut().append_pair("iss", &format!("{}{issuer}", self.base));
        }
        if let Some((error, description)) = &self.options.deny_authorization {
            callback.query_pairs_mut().append_pair("error", error);
            if let Some(description) = description {
                callback.query_pairs_mut().append_pair("error_description", description);
            }
        } else {
            let code = {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                state.issued += 1;
                let code = format!("code-{}", state.issued);
                state.codes.insert(
                    code.clone(),
                    Code {
                        client_id,
                        challenge: params.get("code_challenge").cloned().unwrap_or_default(),
                        redirect_uri,
                        scope: params.get("scope").cloned(),
                    },
                );
                code
            };
            callback.query_pairs_mut().append_pair("code", &code);
        }
        Reply::redirect(callback.as_str())
    }

    fn handle_token(&self, headers: &BTreeMap<String, String>, body: &str) -> Reply {
        let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
        let grant = form.get("grant_type").cloned().unwrap_or_default();
        let mut client_id = form.get("client_id").cloned();
        let mut secret = form.get("client_secret").cloned();
        let mut auth_method = if secret.is_some() { "post" } else { "none" };
        if let Some(basic) =
            request_authorization(headers).and_then(|value| value.strip_prefix("Basic ").map(str::to_owned)).or_else(
                || request_authorization(headers).and_then(|value| value.strip_prefix("basic ").map(str::to_owned)),
            )
        {
            let decoded = base64::engine::general_purpose::STANDARD.decode(basic).unwrap_or_default();
            let decoded = String::from_utf8_lossy(&decoded).into_owned();
            let (id, value) = decoded.split_once(':').unwrap_or((decoded.as_str(), ""));
            client_id = Some(percent_decode(id));
            secret = (!value.is_empty()).then(|| percent_decode(value));
            auth_method = "basic";
        }
        let record = |status: u16, error: Option<&str>| {
            self.seen.token_requests.lock().unwrap_or_else(PoisonError::into_inner).push(FakeTokenRequest {
                grant: grant.clone(),
                client_id: client_id.clone(),
                presented_secret: secret.is_some(),
                auth_method: auth_method.to_owned(),
                status,
                error: error.map(str::to_owned),
                resource: form.get("resource").cloned(),
            });
        };
        let fail = |status: u16, error: &str, description: Option<&str>| {
            record(status, Some(error));
            let mut value = aiden_json::json!({"error": error});
            if let (Value::Object(object), Some(description)) = (&mut value, description) {
                object.insert("error_description".to_owned(), Value::from(description));
            }
            Reply::json(status, &value)
        };
        let Some(client) = self.known_client(client_id.as_deref().unwrap_or_default()) else {
            return fail(401, "invalid_client", Some("Unknown client"));
        };
        if self.options.require_secret
            && secret.as_deref().is_none_or(|secret| Some(secret) != client.secret.as_deref())
        {
            return fail(401, "invalid_client", Some("Client ID and client secret are required"));
        }
        let canned = match grant.as_str() {
            "authorization_code" => {
                self.control.code_exchange_response.lock().unwrap_or_else(PoisonError::into_inner).clone()
            }
            "refresh_token" => self.control.refresh_response.lock().unwrap_or_else(PoisonError::into_inner).clone(),
            _ => None,
        };
        if let Some(canned) = canned {
            record(canned.status, None);
            return Reply {
                status: canned.status,
                headers: vec![("content-type".to_owned(), canned.content_type)],
                body: canned.body,
            };
        }
        if grant == "authorization_code" {
            let code_value = form.get("code").cloned().unwrap_or_default();
            let code = self.state.lock().unwrap_or_else(PoisonError::into_inner).codes.remove(&code_value);
            let Some(code) = code else { return fail(400, "invalid_grant", None) };
            if client_id.as_deref() != Some(code.client_id.as_str()) {
                return fail(400, "invalid_grant", None);
            }
            if s256(&form.get("code_verifier").cloned().unwrap_or_default()) != code.challenge {
                return fail(400, "invalid_grant", Some("PKCE verification failed"));
            }
            if form.get("redirect_uri").cloned().unwrap_or_default() != code.redirect_uri {
                return fail(400, "invalid_grant", Some("redirect_uri mismatch"));
            }
            record(200, None);
            if let Some(after) =
                self.control.after_code_exchange.lock().unwrap_or_else(PoisonError::into_inner).as_mut()
            {
                after();
            }
            return Reply::json(200, &self.issue_tokens(&code.client_id, code.scope.as_deref()));
        }
        if grant == "refresh_token" {
            if let Some(status) = *self.control.refresh_status.lock().unwrap_or_else(PoisonError::into_inner) {
                record(status, None);
                return Reply {
                    status,
                    headers: vec![("content-type".to_owned(), "text/plain".to_owned())],
                    body: "temporarily unavailable".to_owned(),
                };
            }
            let presented = form.get("refresh_token").cloned().unwrap_or_default();
            let owner = {
                let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                state.refresh_tokens.get(&presented).cloned()
            };
            let Some((owner_client, scope)) = owner else { return fail(400, "invalid_grant", None) };
            if client_id.as_deref() != Some(owner_client.as_str()) {
                return fail(400, "invalid_grant", None);
            }
            self.state.lock().unwrap_or_else(PoisonError::into_inner).refresh_tokens.remove(&presented);
            record(200, None);
            let tokens = self.issue_tokens(&owner_client, scope.as_deref());
            let hold = self
                .control
                .before_refresh_response
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
                .and_then(|mut hold| {
                    hold(&FakeTokens {
                        access_token: tokens.get("access_token").and_then(Value::as_str).unwrap_or_default().to_owned(),
                        refresh_token: tokens.get("refresh_token").and_then(Value::as_str).map(str::to_owned),
                    })
                });
            if let Some(receiver) = hold {
                let _ = receiver.recv();
            }
            return Reply::json(200, &tokens);
        }
        fail(400, "unsupported_grant_type", None)
    }

    fn issue_tokens(&self, client_id: &str, scope: Option<&str>) -> Value {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.issued += 1;
        let issued = state.issued;
        let access = format!("access-{issued}");
        let refresh = format!("refresh-{issued}-{:08x}", issued.wrapping_mul(2_654_435_761));
        state.access_tokens.push(access.clone());
        let without_refresh = *self.control.without_refresh_tokens.lock().unwrap_or_else(PoisonError::into_inner);
        if !without_refresh {
            state.refresh_tokens.insert(refresh.clone(), (client_id.to_owned(), scope.map(str::to_owned)));
        }
        drop(state);
        let mut tokens = aiden_json::json!({
            "access_token": access,
            "token_type": "Bearer",
        });
        if let Some(expires_in) = *self.control.expires_in.lock().unwrap_or_else(PoisonError::into_inner)
            && let Value::Object(object) = &mut tokens
        {
            object.insert("expires_in".to_owned(), Value::from(expires_in));
        } else if let Value::Object(object) = &mut tokens {
            object.insert("expires_in".to_owned(), Value::from(3600));
        }
        if !without_refresh && let Value::Object(object) = &mut tokens {
            object.insert("refresh_token".to_owned(), Value::from(refresh));
        }
        if let (Value::Object(object), Some(scope)) = (&mut tokens, scope.filter(|_| !self.options.omit_token_scope)) {
            object.insert("scope".to_owned(), Value::from(scope));
        }
        tokens
    }

    fn handle_mcp(&self, method: &str, headers: &BTreeMap<String, String>, body: &str) -> Reply {
        if method == "GET" {
            return Reply::empty(405);
        }
        if method == "DELETE" {
            return Reply::empty(200);
        }
        let token = bearer_token(headers);
        let authorized = {
            !*self.control.reject_all_tokens.lock().unwrap_or_else(PoisonError::into_inner)
                && token.as_ref().is_some_and(|token| {
                    self.state.lock().unwrap_or_else(PoisonError::into_inner).access_tokens.contains(token)
                })
        };
        if !authorized && !self.options.anonymous_initialize {
            self.seen.unauthorized.lock().unwrap_or_else(PoisonError::into_inner).push(token);
            self.seen.unauthorized_changed.notify_all();
            let scope = if self.options.empty_challenge_scope { Some("") } else { self.options.challenge_scope };
            let scope = scope.map(|scope| format!(", scope=\"{scope}\"")).unwrap_or_default();
            let metadata = self.options.named_metadata_path.unwrap_or("/.well-known/oauth-protected-resource/mcp");
            return Reply {
                status: 401,
                headers: vec![(
                    "www-authenticate".to_owned(),
                    format!("Bearer resource_metadata=\"{}{metadata}\"{scope}", self.base),
                )],
                body: String::new(),
            };
        }
        let status = self.control.mcp_status();
        if status != 200 {
            return Reply::text(status, "upstream unavailable");
        }
        let message = aiden_json::parse(body).unwrap_or(Value::Null);
        let Some(id) = message.get("id").cloned() else { return Reply::empty(202) };
        let method = message.get("method").and_then(Value::as_str).unwrap_or_default();
        let result = match method {
            "initialize" => aiden_json::json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "fake", "version": "1"},
            }),
            "tools/list" => aiden_json::json!({
                "tools": [{"name": "echo", "inputSchema": {"type": "object", "properties": {}}}],
            }),
            _ => aiden_json::json!({}),
        };
        Reply::json(200, &aiden_json::json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
}

fn percent_decode(value: &str) -> String {
    url::form_urlencoded::parse(format!("v={value}").as_bytes())
        .next()
        .map(|(_, decoded)| decoded.into_owned())
        .unwrap_or_default()
}

fn s256(verifier: &str) -> String {
    aiden_mcp_oauth::client::Pkce::for_verifier(verifier.to_owned()).challenge
}

fn read_request(stream: &mut TcpStream) -> Option<(String, String, BTreeMap<String, String>, String)> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).ok();
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(position) = find_headers_end(&buffer) {
            break position;
        }
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let length: usize = headers.get("content-length").and_then(|value| value.parse().ok()).unwrap_or(0);
    let mut body = buffer[(header_end + 4).min(buffer.len())..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(length);
    Some((method, target, headers, String::from_utf8_lossy(&body).into_owned()))
}

fn find_headers_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

/// A minimal browser: GET `url` without following redirects; return `(status, location, body)`.
pub fn http_get(url: &str) -> std::io::Result<(u16, Option<String>, String)> {
    let parsed =
        Url::parse(url).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error.to_string()))?;
    let host = parsed.host_str().unwrap_or("127.0.0.1");
    let port = parsed.port_or_known_default().unwrap_or(80);
    let mut stream = TcpStream::connect((host, port))?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).ok();
    let path = match parsed.query() {
        Some(query) => format!("{}?{query}", parsed.path()),
        None => parsed.path().to_owned(),
    };
    stream.write_all(
        format!("GET {path} HTTP/1.1\r\nhost: {host}:{port}\r\nconnection: close\r\naccept: */*\r\n\r\n").as_bytes(),
    )?;
    stream.flush()?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    let (head, body) = response.split_once("\r\n\r\n").unwrap_or((response.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .unwrap_or(0);
    let location = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim().eq_ignore_ascii_case("location").then(|| value.trim().to_owned())
    });
    Ok((status, location, body.to_owned()))
}
