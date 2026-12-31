//! `main/services/mcp-oauth-client-metadata.ts` and the OAuth client itself: client metadata,
//! PKCE, RFC 7591 dynamic client registration, RFC 8414/9728 discovery, the authorization-code
//! exchange and refresh, and the readable Settings lines for failures.

use std::time::Duration;

use crate::urls::is_mcp_loopback_service_host;
use aiden_json::{Object, Value};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

use crate::http::{HttpClient, HttpRequest, HttpResponse, TRANSPORT_LIMIT_EXCEEDED};
use crate::issuer::accepts_discovered_mcp_oauth_issuer;
use crate::metadata::{
    AuthorizationServerMetadata, DiscoveryState, MetadataOverrideOptions, ProtectedResourceMetadata,
    discover_protected_resource_metadata, is_discovery_miss, load_mcp_oauth_metadata_override,
};
use crate::session::{McpOAuthSession, OAuthTokens, mcp_oauth_display_text};
use crate::urls::parse_mcp_oauth_endpoint_url;

/// `DEFAULT_MCP_OAUTH_CLIENT_NAME`: every registration uses this name.
pub const DEFAULT_MCP_OAUTH_CLIENT_NAME: &str = "Aiden Agent";

/// `AIDEN_MCP_CLIENT_METADATA_URL`: stays unset until the document is hosted at a stable URL.
pub const AIDEN_MCP_CLIENT_METADATA_URL: Option<&str> = None;

/// `McpOAuthClientMetadata`: the native public client Aiden registers as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthClientMetadata {
    /// `client_name`.
    pub client_name: String,
    /// `redirect_uris`.
    pub redirect_uris: Vec<String>,
    /// `grant_types`.
    pub grant_types: Vec<String>,
    /// `response_types`.
    pub response_types: Vec<String>,
    /// `token_endpoint_auth_method`.
    pub token_endpoint_auth_method: String,
    /// `application_type`.
    pub application_type: String,
}

impl McpOAuthClientMetadata {
    /// `mcpOAuthClientMetadata`: a native PKCE loopback client.
    pub fn new(client_name: Option<&str>, redirect_uri: &str) -> Self {
        let name = client_name.map(str::trim).filter(|name| !name.is_empty()).unwrap_or(DEFAULT_MCP_OAUTH_CLIENT_NAME);
        Self {
            client_name: name.to_owned(),
            redirect_uris: vec![redirect_uri.to_owned()],
            grant_types: vec!["authorization_code".to_owned(), "refresh_token".to_owned()],
            response_types: vec!["code".to_owned()],
            token_endpoint_auth_method: "none".to_owned(),
            application_type: "native".to_owned(),
        }
    }

    /// The registration body, in the TS field order.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("client_name".to_owned(), Value::from(self.client_name.as_str()));
        object.insert(
            "redirect_uris".to_owned(),
            Value::Array(self.redirect_uris.iter().map(|uri| Value::from(uri.as_str())).collect()),
        );
        object.insert(
            "grant_types".to_owned(),
            Value::Array(self.grant_types.iter().map(|kind| Value::from(kind.as_str())).collect()),
        );
        object.insert(
            "response_types".to_owned(),
            Value::Array(self.response_types.iter().map(|kind| Value::from(kind.as_str())).collect()),
        );
        object.insert("token_endpoint_auth_method".to_owned(), Value::from(self.token_endpoint_auth_method.as_str()));
        object.insert("application_type".to_owned(), Value::from(self.application_type.as_str()));
        Value::Object(object)
    }
}

/// Why an OAuth step failed, in the shapes Settings and the browser tab report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureKind {
    /// RFC 7591 dynamic client registration was refused.
    Registration {
        /// The HTTP status.
        status: u16,
        /// The response body (never shown as is).
        body: String,
    },
    /// The authorization server answered with an OAuth error document.
    OAuth {
        /// `error`, or `server_error` for a response that is not an OAuth error document.
        code: String,
    },
    /// RFC 8414: the metadata named a different issuer than the server it came from.
    IssuerMismatch,
    /// The host could not be reached.
    Network,
    /// Any other failure (a malformed document, a refused endpoint, a cancellation).
    Message,
}

/// A failed OAuth step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthFailure {
    kind: FailureKind,
    message: String,
    http_status: Option<u16>,
    /// The server named the OAuth error itself, in its answer's body.
    named: bool,
    /// The address that answered was only guessed: the server describes itself nowhere.
    guessed: bool,
}

impl McpOAuthFailure {
    /// A plain failure with `message`.
    pub fn plain(message: impl Into<String>) -> Self {
        Self { kind: FailureKind::Message, message: message.into(), http_status: None, named: false, guessed: false }
    }

    /// A network failure.
    pub fn network(message: impl Into<String>) -> Self {
        Self { kind: FailureKind::Network, message: message.into(), http_status: None, named: false, guessed: false }
    }

    /// A registration refusal.
    pub fn registration(status: u16, body: impl Into<String>) -> Self {
        let body = body.into();
        let message = format!("Registration failed (HTTP {status}).");
        Self {
            kind: FailureKind::Registration { status, body },
            message,
            http_status: Some(status),
            named: false,
            guessed: false,
        }
    }

    /// An OAuth error document (`code`, and the bounded description as the message).
    pub fn oauth(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: FailureKind::OAuth { code: code.into() },
            message: message.into(),
            http_status: None,
            named: false,
            guessed: false,
        }
    }

    /// A mismatched issuer.
    pub fn issuer_mismatch() -> Self {
        Self {
            kind: FailureKind::IssuerMismatch,
            message: "OAuth metadata issuer does not match the selected authorization server.".to_owned(),
            http_status: None,
            named: false,
            guessed: false,
        }
    }

    /// Keep the readable line but name what was wrong underneath (a refused endpoint, say).
    #[must_use]
    pub fn with_detail(self, detail: impl AsRef<str>) -> Self {
        Self { message: format!("{} {}", self.message, detail.as_ref()), ..self }
    }

    /// The failure category.
    pub fn kind(&self) -> &FailureKind {
        &self.kind
    }

    /// The failure line.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The HTTP status the failure came from, when it came from a response.
    pub fn status(&self) -> Option<u16> {
        self.http_status
    }

    /// Attach the response status.
    #[must_use]
    pub fn with_status(mut self, status: u16) -> Self {
        self.http_status = Some(status);
        self
    }

    /// Mark an answer of an address Aiden only `guessed` ([`DiscoveryState::is_guessed`]).
    #[must_use]
    pub fn from_guessed_address(mut self, guessed: bool) -> Self {
        self.guessed = guessed;
        self
    }

    /// Whether the address that answered was only guessed.
    pub fn is_from_guessed_address(&self) -> bool {
        self.guessed
    }

    /// Whether the grant or the client is dead, which only the authorization server can say.
    pub fn names_dead_grant(&self) -> bool {
        matches!(self.code(), Some("invalid_grant" | "invalid_client" | "unauthorized_client"))
    }

    /// Whether this answer to a refresh ends the stored sign-in, as Pi's `authorizeMcp` and
    /// `refusedRedirect` decide: the grant or the client is dead, or the server refused without
    /// naming an OAuth error. Any other named error, and a server that is unavailable, keep it.
    /// Unlike in main, so does a refusal without an OAuth error from an address that was only
    /// guessed: it may be the wrong address, or a server that hides everything for a moment.
    pub fn ends_sign_in(&self) -> bool {
        let undocumented_refusal =
            self.code().is_some() && !self.named && matches!(self.http_status, Some(400..=407 | 409..=428 | 430..=499));
        self.names_dead_grant() || (undocumented_refusal && !self.guessed)
    }

    /// The OAuth `error` code, when the failure carries one.
    pub fn code(&self) -> Option<&str> {
        match &self.kind {
            FailureKind::OAuth { code } => Some(code),
            _ => None,
        }
    }
}

impl std::fmt::Display for McpOAuthFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for McpOAuthFailure {}

/// The line shown for a failure, plus the original failure for logs (TS `cause`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainedMcpOAuthFailure {
    /// Settings' and the failure page's line.
    pub message: String,
    /// The failure this line describes; `None` when the line is the failure's own message.
    pub cause: Option<McpOAuthFailure>,
}

fn oauth_description(body: &str) -> String {
    let Ok(parsed) = aiden_json::parse(body) else { return ".".to_owned() };
    let value = if let Some(description) = parsed.get("error_description").and_then(Value::as_str) {
        Some(description)
    } else {
        parsed.get("error").and_then(Value::as_str)
    };
    match mcp_oauth_display_text(value, crate::session::MAX_CALLBACK_DESCRIPTION_CHARS) {
        Some(text) => format!(": {text}"),
        None => ".".to_owned(),
    }
}

const HTTP_STATUS: &[u8] = b"HTTP ";

fn http_status_in(message: &str) -> Option<u16> {
    let bytes = message.as_bytes();
    let mut start = 0;
    while let Some(index) = find(&bytes[start..], HTTP_STATUS) {
        let after = start + index + HTTP_STATUS.len();
        let digits: String = message[after..].chars().take_while(char::is_ascii_digit).collect();
        if digits.len() == 3
            && let Ok(status) = digits.parse()
        {
            return Some(status);
        }
        start = after;
    }
    None
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// `explainMcpOAuthFailure`: a readable line for a failure users can act on. Registration and
/// token-endpoint bodies never reach it; only a status, the OAuth error and a bounded one-line
/// description do.
pub fn explain_mcp_oauth_failure(error: &McpOAuthFailure) -> ExplainedMcpOAuthFailure {
    match error.kind() {
        FailureKind::Registration { status: 403, .. } => ExplainedMcpOAuthFailure {
            message: "This server only lets approved apps sign in, and it hasn’t approved Aiden (HTTP 403). Use another way to connect if the service offers one, such as a local server or an API key.".to_owned(),
            cause: Some(error.clone()),
        },
        FailureKind::Registration { status, body } => ExplainedMcpOAuthFailure {
            message: format!("This MCP server rejected OAuth client registration (HTTP {status}){}", oauth_description(body)),
            cause: Some(error.clone()),
        },
        FailureKind::OAuth { code } => {
            if code == "server_error"
                && let Some(status) = http_status_in(error.message())
            {
                return ExplainedMcpOAuthFailure {
                    message: format!("The authorization server answered HTTP {status}."),
                    cause: Some(error.clone()),
                };
            }
            let description = mcp_oauth_display_text(Some(error.message()), crate::session::MAX_CALLBACK_DESCRIPTION_CHARS);
            let message = match description {
                Some(description) if description != *code => {
                    format!("The authorization server returned “{code}”: {description}")
                }
                _ => format!("The authorization server returned “{code}”."),
            };
            ExplainedMcpOAuthFailure { message, cause: Some(error.clone()) }
        }
        FailureKind::IssuerMismatch => ExplainedMcpOAuthFailure {
            message: "This MCP server's authorization server reported a different issuer than expected, so sign-in was stopped. For a custom server, set its Authorization metadata URL in Settings → Skills & Connectors → Connectors to the provider's own metadata document, then try Authorize again.".to_owned(),
            cause: Some(error.clone()),
        },
        FailureKind::Network | FailureKind::Message => {
            ExplainedMcpOAuthFailure { message: error.message().to_owned(), cause: None }
        }
    }
}

/// `parseMcpAuthorizationServerMetadata`: RFC 8414 metadata, structurally checked; unknown members
/// are kept.
pub fn parse_authorization_server_metadata(value: &Value) -> Option<AuthorizationServerMetadata> {
    let object = value.as_object()?;
    let issuer = object.get("issuer")?.as_str()?.to_owned();
    let authorization_endpoint = object.get("authorization_endpoint")?.as_str()?.to_owned();
    let token_endpoint = object.get("token_endpoint")?.as_str()?.to_owned();
    // A required member may not be null or empty (`required registration and metadata members
    // stay strict`); a JSON null optional member is simply absent.
    if issuer.is_empty() || authorization_endpoint.is_empty() || token_endpoint.is_empty() {
        return None;
    }
    let response_types_supported = string_array(object.get("response_types_supported"))?;
    if response_types_supported.is_empty() || response_types_supported.iter().any(String::is_empty) {
        return None;
    }
    for key in ["registration_endpoint", "service_documentation", "revocation_endpoint", "introspection_endpoint"] {
        if object.get(key).is_some_and(|entry| !entry.is_null() && entry.as_str().is_none()) {
            return None;
        }
    }
    for key in [
        "scopes_supported",
        "response_modes_supported",
        "grant_types_supported",
        "token_endpoint_auth_methods_supported",
        "token_endpoint_auth_signing_alg_values_supported",
        "revocation_endpoint_auth_methods_supported",
        "revocation_endpoint_auth_signing_alg_values_supported",
        "introspection_endpoint_auth_methods_supported",
        "introspection_endpoint_auth_signing_alg_values_supported",
        "code_challenge_methods_supported",
    ] {
        if object.get(key).is_some_and(|entry| !entry.is_null() && string_array(Some(entry)).is_none()) {
            return None;
        }
    }
    if object.get("client_id_metadata_document_supported").is_some_and(|entry| entry.as_bool().is_none()) {
        return None;
    }
    let mut extra = object.clone();
    for key in
        ["issuer", "authorization_endpoint", "token_endpoint", "response_types_supported", "registration_endpoint"]
    {
        extra.remove(key);
    }
    Some(AuthorizationServerMetadata {
        issuer,
        authorization_endpoint,
        token_endpoint,
        registration_endpoint: object.get("registration_endpoint").and_then(Value::as_str).map(str::to_owned),
        response_types_supported,
        extra,
    })
}

fn string_array(value: Option<&Value>) -> Option<Vec<String>> {
    let entries = value?.as_array()?;
    entries.iter().map(|entry| entry.as_str().map(str::to_owned)).collect()
}

/// `buildAuthorizationServerDiscoveryUrls`: where an authorization server may describe itself. An issuer
/// with a path has RFC 8414's two places first, then OpenID Connect Discovery's, below its own path.
fn authorization_server_metadata_urls(authorization_server_url: &str) -> Vec<String> {
    let Ok(mut url) = url::Url::parse(authorization_server_url) else { return Vec::new() };
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_query(None);
    url.set_fragment(None);
    let mut paths = vec![
        format!("/.well-known/oauth-authorization-server{path}"),
        format!("/.well-known/openid-configuration{path}"),
    ];
    if !path.is_empty() {
        paths.push(format!("{path}/.well-known/openid-configuration"));
    }
    let at = |path: String| {
        url.set_path(&path);
        url.to_string()
    };
    paths.into_iter().map(at).collect()
}

/// `discoverAuthorizationServerMetadata`: the first document one of the server's places has. A 4xx or
/// a 502 there means "not here" (`isDiscoveryMiss`), and `None` that no place has one
/// ([`DiscoveryState::authorization_server`]). An issuer that names another server is refused; the
/// `{tenantid}` template of a multi-tenant server names each of its tenants.
///
/// # Errors
/// Returns an error for any other answer, and on a network failure: the server may have a document.
pub fn discover_authorization_server_metadata(
    http: &dyn HttpClient,
    authorization_server_url: &str,
    timeout: Duration,
) -> Result<Option<AuthorizationServerMetadata>, McpOAuthFailure> {
    for candidate in authorization_server_metadata_urls(authorization_server_url) {
        let response = http.send(&HttpRequest::get(&candidate).with_timeout(timeout))?;
        if response.truncated {
            return Err(McpOAuthFailure::plain(TRANSPORT_LIMIT_EXCEEDED));
        }
        if is_discovery_miss(response.status) {
            continue;
        }
        if !(200..300).contains(&response.status) {
            return Err(McpOAuthFailure::plain(format!("OAuth metadata request failed (HTTP {}).", response.status)));
        }
        let parsed = aiden_json::parse(&response.text()).unwrap_or(Value::Null);
        let Some(metadata) = parse_authorization_server_metadata(&parsed) else {
            return Err(McpOAuthFailure::plain("OAuth metadata document is invalid."));
        };
        if !accepts_discovered_mcp_oauth_issuer(&metadata.issuer, authorization_server_url) {
            return Err(McpOAuthFailure::issuer_mismatch());
        }
        return Ok(Some(metadata));
    }
    Ok(None)
}

/// The discovery one sign-in uses: a configured metadata document when the server names one,
/// otherwise the protected-resource `authorization_servers` (or the service origin), then that
/// authorization server's metadata.
#[derive(Default)]
pub struct DiscoveryOptions<'a> {
    /// The MCP server URL.
    pub service_url: &'a str,
    /// The server's configured headers.
    pub service_headers: std::collections::BTreeMap<String, String>,
    /// The custom server's explicit `authServerMetadataUrl`.
    pub metadata_url: Option<String>,
    /// Where a 401 said the protected-resource metadata is.
    pub resource_metadata_url: Option<String>,
    /// Request timeout.
    pub timeout: Duration,
    /// Checked before and after every request.
    pub is_current: Option<&'a dyn Fn() -> bool>,
}

/// Discover the authorization server for `options.service_url`.
pub fn discover_mcp_oauth(
    http: &dyn HttpClient,
    options: &DiscoveryOptions<'_>,
) -> Result<DiscoveryState, McpOAuthFailure> {
    if let Some(metadata_url) = &options.metadata_url {
        let override_options = MetadataOverrideOptions {
            service_url: options.service_url,
            service_headers: &options.service_headers,
            timeout: options.timeout,
            is_current: options.is_current,
        };
        return load_mcp_oauth_metadata_override(http, metadata_url, &override_options);
    }
    ensure_current(options.is_current)?;
    let resource_metadata = discover_protected_resource_metadata(
        http,
        options.service_url,
        options.resource_metadata_url.as_deref(),
        &options.service_headers,
        options.timeout,
    )?;
    let authorization_server_url = resource_metadata
        .as_ref()
        .and_then(|resource: &ProtectedResourceMetadata| resource.authorization_servers.first().cloned())
        .unwrap_or_else(|| root_issuer(options.service_url));
    // The protected resource names the authorization server; check it before any request to it,
    // so a hostile resource cannot point discovery at a private or plaintext host.
    parse_mcp_oauth_endpoint_url(&authorization_server_url, Some(options.service_url))
        .map_err(McpOAuthFailure::plain)?;
    ensure_current(options.is_current)?;
    let metadata = discover_authorization_server_metadata(http, &authorization_server_url, options.timeout)?;
    for endpoint in metadata.iter().flat_map(AuthorizationServerMetadata::addresses) {
        parse_mcp_oauth_endpoint_url(endpoint, Some(options.service_url)).map_err(McpOAuthFailure::plain)?;
    }
    ensure_current(options.is_current)?;
    Ok(DiscoveryState {
        authorization_server_url,
        authorization_server_metadata: metadata,
        resource_metadata_url: options.resource_metadata_url.clone(),
        resource_metadata,
        extra: Object::new(),
    })
}

fn ensure_current(is_current: Option<&dyn Fn() -> bool>) -> Result<(), McpOAuthFailure> {
    if is_current.is_some_and(|check| !check()) {
        return Err(McpOAuthFailure::plain("MCP connection is no longer current."));
    }
    Ok(())
}

/// `new URL("/", serviceUrl)`: the root issuer of the service's origin.
fn root_issuer(service_url: &str) -> String {
    // `new URL("/", serviceUrl).href`: the port stays.
    let Ok(mut url) = url::Url::parse(service_url) else { return service_url.to_owned() };
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);
    url.to_string()
}

/// `mcpApiKeyHeaderValue` lives in `aiden_mcp::credentials`; re-exported for the OAuth module's
/// callers.
pub use aiden_mcp::credentials::mcp_api_key_header_value;

/// Whether `host` is a loopback host a local OAuth server may use.
pub fn is_loopback_oauth_host(host: &str) -> bool {
    is_mcp_loopback_service_host(host)
}

/// `registerClient`: RFC 7591 dynamic client registration at `registration_endpoint`, for the
/// `scope` the sign-in asks for: a server may refuse any other later.
pub fn register_client(
    http: &dyn HttpClient,
    registration_endpoint: &str,
    client_metadata: &McpOAuthClientMetadata,
    scope: Option<&str>,
    timeout: Duration,
) -> Result<crate::session::ClientInformation, McpOAuthFailure> {
    let mut document = client_metadata.to_value();
    if let (Value::Object(document), Some(scope)) = (&mut document, scope) {
        document.insert("scope".to_owned(), Value::from(scope));
    }
    let body = aiden_json::to_string(&document);
    let request = HttpRequest::post(registration_endpoint, body)
        .with_header("content-type", "application/json")
        .with_timeout(timeout);
    let response = http.send(&request)?;
    if response.truncated {
        return Err(McpOAuthFailure::plain(TRANSPORT_LIMIT_EXCEEDED));
    }
    if !(200..300).contains(&response.status) {
        return Err(McpOAuthFailure::registration(response.status, response.text()));
    }
    let parsed = aiden_json::parse(&response.text()).unwrap_or(Value::Null);
    let Some(client_id) = parsed.get("client_id").and_then(Value::as_str).filter(|id| !id.is_empty()) else {
        return Err(McpOAuthFailure::plain("OAuth client registration returned no client id."));
    };
    let redirect_uris = parsed
        .get("redirect_uris")
        .and_then(Value::as_array)
        .map(|entries| entries.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_else(|| client_metadata.redirect_uris.clone());
    let client_secret =
        parsed.get("client_secret").and_then(Value::as_str).filter(|secret| !secret.is_empty()).map(str::to_owned);
    let client_secret_expires_at = parsed.get("client_secret_expires_at").and_then(Value::as_f64);
    let mut extra = parsed.as_object().cloned().unwrap_or_default();
    for key in ["client_id", "redirect_uris", "client_secret", "client_secret_expires_at"] {
        extra.remove(key);
    }
    Ok(crate::session::ClientInformation {
        client_id: client_id.to_owned(),
        redirect_uris,
        client_secret,
        client_secret_expires_at,
        token_endpoint_auth_method: parsed.get("token_endpoint_auth_method").and_then(Value::as_str).map(str::to_owned),
        extra,
    })
}

/// `pkceChallenge`: `BASE64URL(SHA256(verifier))` without padding.
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(aiden_fs::sha256::sha256(verifier.as_bytes()))
}

/// One PKCE verifier and its challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    /// The verifier, kept in the session until the code exchange.
    pub verifier: String,
    /// The S256 challenge sent to the browser.
    pub challenge: String,
}

impl Pkce {
    /// A challenge for `verifier`.
    pub fn for_verifier(verifier: impl Into<String>) -> Self {
        let verifier = verifier.into();
        let challenge = pkce_challenge(&verifier);
        Self { verifier, challenge }
    }
}

fn form_body(pairs: &[(&str, &str)]) -> Vec<u8> {
    let mut text = String::new();
    for (index, (name, value)) in pairs.iter().enumerate() {
        if index > 0 {
            text.push('&');
        }
        text.push_str(&urlencode(name));
        text.push('=');
        text.push_str(&urlencode(value));
    }
    text.into_bytes()
}

fn urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn oauth_error_of(response: &HttpResponse) -> McpOAuthFailure {
    named_oauth_error(response).unwrap_or_else(|| {
        McpOAuthFailure::oauth("server_error", format!("The authorization server answered HTTP {}.", response.status))
            .with_status(response.status)
    })
}

/// The OAuth error a server names in the body of its answer, whatever the status is.
fn named_oauth_error(response: &HttpResponse) -> Option<McpOAuthFailure> {
    let parsed = aiden_json::parse(&response.text()).ok()?;
    let error = parsed.get("error").and_then(Value::as_str)?;
    let code = if is_oauth_error_code(error) { error } else { "server_error" };
    let description = parsed
        .get("error_description")
        .and_then(Value::as_str)
        .and_then(|text| mcp_oauth_display_text(Some(text), crate::session::MAX_CALLBACK_DESCRIPTION_CHARS));
    let failure = McpOAuthFailure::oauth(code, description.unwrap_or_else(|| code.to_owned()));
    Some(McpOAuthFailure { named: true, ..failure.with_status(response.status) })
}

fn is_oauth_error_code(code: &str) -> bool {
    (1..=64).contains(&code.chars().count())
        && code.chars().all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '-'))
}

/// `oauthErrorOf`: the OAuth error document in a failed token response, or only its status.
pub fn oauth_error_from_response(response: &HttpResponse) -> McpOAuthFailure {
    oauth_error_of(response)
}

/// The token endpoint's answer.
pub fn tokens_from_response(response: &HttpResponse) -> Result<OAuthTokens, McpOAuthFailure> {
    let parsed = aiden_json::parse(&response.text()).unwrap_or(Value::Null);
    let Some(access_token) = parsed.get("access_token").and_then(Value::as_str).filter(|token| !token.is_empty())
    else {
        return Err(McpOAuthFailure::oauth(
            "server_error",
            format!("The authorization server answered HTTP {}.", response.status),
        ));
    };
    let token_type = parsed.get("token_type").and_then(Value::as_str).unwrap_or("Bearer");
    Ok(OAuthTokens {
        access_token: access_token.to_owned(),
        token_type: token_type.to_owned(),
        refresh_token: parsed.get("refresh_token").and_then(Value::as_str).map(str::to_owned),
        scope: parsed.get("scope").and_then(Value::as_str).map(str::to_owned),
        expires_in: parsed.get("expires_in").and_then(Value::as_f64),
        extra: Object::new(),
    })
}

/// A token request's client authentication (`selectClientAuthMethod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientAuthMethod {
    /// `client_secret_basic`: the id and secret in an HTTP Basic header.
    SecretBasic,
    /// `client_secret_post`: the id and secret in the form body.
    SecretPost,
    /// `none`: the id in the form body only (public client).
    None,
}

/// `selectClientAuthMethod`: the client's registered method when the server supports it,
/// otherwise the strongest one both sides support.
pub fn select_client_auth_method(client: &crate::session::ClientInformation, supported: &[String]) -> ClientAuthMethod {
    let has_secret = client.client_secret.is_some();
    let supports = |name: &str| supported.iter().any(|method| method == name);
    let hinted = match client.token_endpoint_auth_method.as_deref() {
        Some("client_secret_basic") => Some(("client_secret_basic", ClientAuthMethod::SecretBasic)),
        Some("client_secret_post") => Some(("client_secret_post", ClientAuthMethod::SecretPost)),
        Some("none") => Some(("none", ClientAuthMethod::None)),
        _ => None,
    };
    if let Some((name, method)) = hinted
        && (supported.is_empty() || supports(name))
    {
        return method;
    }
    if supported.is_empty() {
        return if has_secret { ClientAuthMethod::SecretBasic } else { ClientAuthMethod::None };
    }
    if has_secret && supports("client_secret_basic") {
        return ClientAuthMethod::SecretBasic;
    }
    if has_secret && supports("client_secret_post") {
        return ClientAuthMethod::SecretPost;
    }
    if supports("none") {
        return ClientAuthMethod::None;
    }
    if has_secret { ClientAuthMethod::SecretPost } else { ClientAuthMethod::None }
}

fn token_request<'a>(
    http: &dyn HttpClient,
    token_endpoint: &str,
    client: &'a crate::session::ClientInformation,
    supported_auth_methods: &[String],
    mut pairs: Vec<(&'a str, &'a str)>,
    timeout: Duration,
) -> Result<OAuthTokens, McpOAuthFailure> {
    let method = select_client_auth_method(client, supported_auth_methods);
    let mut authorization = None;
    match (method, client.client_secret.as_deref()) {
        (ClientAuthMethod::SecretBasic, Some(secret)) => {
            // RFC 7617 Basic: standard, padded base64 of `id:secret` (as the TS flow sends it).
            let credentials = STANDARD.encode(format!("{}:{secret}", client.client_id));
            authorization = Some(format!("Basic {credentials}"));
        }
        (ClientAuthMethod::SecretBasic, None) => {
            return Err(McpOAuthFailure::plain("client_secret_basic requires a client secret"));
        }
        (ClientAuthMethod::SecretPost, Some(secret)) => {
            pairs.push(("client_id", client.client_id.as_str()));
            pairs.push(("client_secret", secret));
        }
        (ClientAuthMethod::SecretPost | ClientAuthMethod::None, _) => {
            pairs.push(("client_id", client.client_id.as_str()));
        }
    }
    let body = form_body(&pairs);
    let mut request = HttpRequest::post(token_endpoint, body)
        .with_header("content-type", "application/x-www-form-urlencoded")
        .with_header("accept", "application/json")
        .with_timeout(timeout);
    if let Some(authorization) = &authorization {
        request = request.with_header("authorization", authorization);
    }
    let response = http.send(&request)?;
    if response.truncated {
        return Err(McpOAuthFailure::plain(TRANSPORT_LIMIT_EXCEEDED));
    }
    // Servers may report OAuth errors with any status, so the body comes before the status.
    if let Some(error) = named_oauth_error(&response) {
        return Err(error);
    }
    if !(200..300).contains(&response.status) {
        return Err(oauth_error_of(&response));
    }
    tokens_from_response(&response)
}

/// `codeExchange`: exchange an authorization code (PKCE) for tokens.
pub struct CodeExchangeRequest<'a> {
    /// The authorization code.
    pub code: &'a str,
    /// The redirect URI the code was issued for.
    pub redirect_uri: &'a str,
    /// The PKCE verifier.
    pub verifier: &'a str,
    /// The resource indicator ([`select_resource`]).
    pub resource: Option<&'a str>,
}

/// Exchange `request.code` at `token_endpoint`.
pub fn exchange_code(
    http: &dyn HttpClient,
    token_endpoint: &str,
    client: &crate::session::ClientInformation,
    supported_auth_methods: &[String],
    request: &CodeExchangeRequest<'_>,
    timeout: Duration,
) -> Result<OAuthTokens, McpOAuthFailure> {
    let mut pairs = vec![
        ("grant_type", "authorization_code"),
        ("code", request.code),
        ("redirect_uri", request.redirect_uri),
        ("code_verifier", request.verifier),
    ];
    pairs.extend(request.resource.map(|resource| ("resource", resource)));
    token_request(http, token_endpoint, client, supported_auth_methods, pairs, timeout)
}

/// `selectResource`: the resource indicator (RFC 8707) of a sign-in and its token requests, `None`
/// without protected-resource metadata.
///
/// # Errors
/// Returns an error when the metadata is for another server.
pub fn select_resource(
    service_url: &str,
    metadata: Option<&ProtectedResourceMetadata>,
) -> Result<Option<String>, McpOAuthFailure> {
    let Some(metadata) = metadata else { return Ok(None) };
    let covers = |requested: &url::Url, configured: &url::Url| {
        let folder = |url: &url::Url| format!("{}/", url.path().trim_end_matches('/'));
        requested.origin() == configured.origin() && folder(requested).starts_with(&folder(configured))
    };
    let urls = (url::Url::parse(service_url), url::Url::parse(&metadata.resource));
    if matches!(&urls, (Ok(requested), Ok(configured)) if covers(requested, configured)) {
        return Ok(Some(metadata.resource.clone()));
    }
    Err(McpOAuthFailure::plain("The protected resource metadata does not match this MCP server."))
}

/// Refresh with `refresh_token`.
pub fn refresh_tokens(
    http: &dyn HttpClient,
    token_endpoint: &str,
    client: &crate::session::ClientInformation,
    supported_auth_methods: &[String],
    refresh_token: &str,
    resource: Option<&str>,
    timeout: Duration,
) -> Result<OAuthTokens, McpOAuthFailure> {
    let mut pairs = vec![("grant_type", "refresh_token"), ("refresh_token", refresh_token)];
    pairs.extend(resource.map(|resource| ("resource", resource)));
    token_request(http, token_endpoint, client, supported_auth_methods, pairs, timeout)
}

/// The authorization URL the browser opens, with PKCE, state, resource and scope.
#[allow(clippy::too_many_arguments, reason = "each value is a distinct OAuth parameter")]
pub fn authorization_request_url(
    endpoint: &str,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
    scope: Option<&str>,
    resource: Option<&str>,
) -> Result<url::Url, McpOAuthFailure> {
    let mut url = url::Url::parse(endpoint).map_err(|error| McpOAuthFailure::plain(error.to_string()))?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", client_id);
        query.append_pair("redirect_uri", redirect_uri);
        query.append_pair("code_challenge", challenge);
        query.append_pair("code_challenge_method", "S256");
        query.append_pair("state", state);
        if let Some(resource) = resource {
            query.append_pair("resource", resource);
        }
        if let Some(scope) = scope.filter(|scope| !scope.is_empty()) {
            query.append_pair("scope", scope);
        }
    }
    Ok(url)
}

/// A sign-in's session, before it is stored.
pub fn session_binding_for(url: &str) -> Result<String, McpOAuthFailure> {
    crate::session::mcp_authorization_binding(url, None, None).map_err(McpOAuthFailure::plain)
}

/// The parsed tokens a session holds, for a caller that wants them without the session.
pub fn session_tokens(session: &McpOAuthSession) -> Option<&OAuthTokens> {
    session.tokens.as_ref()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "test assertions fail loudly")]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::session::ClientInformation;

    struct Recording {
        requests: Mutex<Vec<HttpRequest>>,
        answer: fn(&HttpRequest) -> HttpResponse,
    }

    impl HttpClient for Recording {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, McpOAuthFailure> {
            self.requests.lock().unwrap().push(request.clone());
            Ok((self.answer)(request))
        }
    }

    fn recording(answer: fn(&HttpRequest) -> HttpResponse) -> Recording {
        Recording { requests: Mutex::new(Vec::new()), answer }
    }

    fn tokens_ok(_: &HttpRequest) -> HttpResponse {
        HttpResponse::json(200, r#"{"access_token":"a","token_type":"Bearer"}"#)
    }

    fn header<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
        request.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    fn body(request: &HttpRequest) -> String {
        String::from_utf8(request.body.clone().unwrap()).unwrap()
    }

    #[test]
    fn a_confidential_client_sends_rfc_7617_basic_credentials_and_no_secret_in_the_body() {
        let http = recording(tokens_ok);
        let client =
            ClientInformation { client_secret: Some("s3cr?t>>?".to_owned()), ..ClientInformation::new("id+1") };
        refresh_tokens(
            &http,
            "https://as.example.test/token",
            &client,
            &[],
            "r",
            Some("https://mcp.example.test"),
            Duration::from_secs(1),
        )
        .unwrap();
        let request = http.requests.lock().unwrap()[0].clone();
        // `btoa("id+1:s3cr?t>>?")`: the standard alphabet (`+`, `/`) with `=` padding.
        assert_eq!(header(&request, "authorization"), Some("Basic aWQrMTpzM2NyP3Q+Pj8="));
        assert!(!body(&request).contains("client_secret"), "{}", body(&request));
        assert!(!body(&request).contains("client_id"), "{}", body(&request));
    }

    #[test]
    fn client_secret_post_puts_the_secret_in_the_body_and_a_public_client_sends_only_its_id() {
        let http = recording(tokens_ok);
        let confidential = ClientInformation { client_secret: Some("shh".to_owned()), ..ClientInformation::new("cid") };
        let post_only = vec!["client_secret_post".to_owned()];
        refresh_tokens(
            &http,
            "https://as.example.test/token",
            &confidential,
            &post_only,
            "r",
            Some("x"),
            Duration::from_secs(1),
        )
        .unwrap();
        refresh_tokens(
            &http,
            "https://as.example.test/token",
            &ClientInformation::new("pub"),
            &[],
            "r",
            Some("x"),
            Duration::from_secs(1),
        )
        .unwrap();
        let requests = http.requests.lock().unwrap().clone();
        assert_eq!(header(&requests[0], "authorization"), None);
        assert!(body(&requests[0]).contains("client_id=cid&client_secret=shh"), "{}", body(&requests[0]));
        assert_eq!(header(&requests[1], "authorization"), None);
        assert!(body(&requests[1]).ends_with("client_id=pub"), "{}", body(&requests[1]));
        assert!(!body(&requests[1]).contains("client_secret"));
    }

    #[test]
    fn a_registered_auth_method_wins_when_the_server_supports_it() {
        let client = ClientInformation {
            client_secret: Some("s".to_owned()),
            token_endpoint_auth_method: Some("client_secret_post".to_owned()),
            ..ClientInformation::new("c")
        };
        let both = vec!["client_secret_basic".to_owned(), "client_secret_post".to_owned()];
        assert_eq!(select_client_auth_method(&client, &both), ClientAuthMethod::SecretPost);
        assert_eq!(
            select_client_auth_method(&client, &["client_secret_basic".to_owned()]),
            ClientAuthMethod::SecretBasic
        );
        assert_eq!(
            select_client_auth_method(&ClientInformation::new("c"), &["none".to_owned()]),
            ClientAuthMethod::None
        );
    }

    #[test]
    fn a_protected_resource_naming_a_private_authorization_server_is_refused_before_any_request_to_it() {
        fn answer(request: &HttpRequest) -> HttpResponse {
            if request.url.contains("oauth-protected-resource") {
                return HttpResponse::json(
                    200,
                    r#"{"resource":"https://mcp.example.test/mcp","authorization_servers":["https://169.254.169.254/"]}"#,
                );
            }
            HttpResponse::json(500, "{}")
        }
        let http = recording(answer);
        let options = DiscoveryOptions {
            service_url: "https://mcp.example.test/mcp",
            service_headers: std::collections::BTreeMap::new(),
            metadata_url: None,
            resource_metadata_url: None,
            timeout: Duration::from_secs(1),
            is_current: None,
        };
        let failure = discover_mcp_oauth(&http, &options).unwrap_err();
        assert!(failure.message().contains("non-loopback HTTPS"), "{}", failure.message());
        let urls: Vec<String> = http.requests.lock().unwrap().iter().map(|request| request.url.clone()).collect();
        assert_eq!(urls, ["https://mcp.example.test/.well-known/oauth-protected-resource/mcp"]);
    }

    fn refresh_answered_with(answer: fn(&HttpRequest) -> HttpResponse) -> McpOAuthFailure {
        let client = ClientInformation::new("cid");
        let endpoint = "https://as.example.test/token";
        refresh_tokens(&recording(answer), endpoint, &client, &[], "r", None, Duration::from_secs(1)).unwrap_err()
    }

    #[test]
    fn a_refused_refresh_ends_the_sign_in_only_for_a_dead_grant_or_an_undocumented_refusal() {
        let ended: [fn(&HttpRequest) -> HttpResponse; 4] = [
            |_| HttpResponse::json(200, r#"{"error":"invalid_grant"}"#),
            |_| HttpResponse::json(503, r#"{"error":"invalid_client"}"#),
            |_| HttpResponse::json(400, r#"{"error":"unauthorized_client"}"#),
            |_| HttpResponse::json(403, "<html>"),
        ];
        let kept: [fn(&HttpRequest) -> HttpResponse; 6] = [
            |_| HttpResponse::json(400, r#"{"error":"temporarily_unavailable"}"#),
            |_| HttpResponse::json(400, r#"{"error":"server_error"}"#),
            |_| HttpResponse::json(400, r#"{"error":"Not a code!"}"#),
            |_| HttpResponse::json(429, "{}"),
            |_| HttpResponse::json(502, "<html>"),
            |_| HttpResponse::json(200, "{}"),
        ];
        for (index, answer) in ended.into_iter().enumerate() {
            assert!(refresh_answered_with(answer).ends_sign_in(), "{index}");
        }
        for (index, answer) in kept.into_iter().enumerate() {
            assert!(!refresh_answered_with(answer).ends_sign_in(), "{index}");
        }
    }

    #[test]
    fn a_resource_is_named_only_when_its_metadata_covers_the_service() {
        let covering = |resource: &str| {
            let metadata = ProtectedResourceMetadata::from_value(&aiden_json::json!({ "resource": resource })).unwrap();
            select_resource("https://mcp.example.test/v1/mcp?key=1", Some(&metadata))
        };
        assert_eq!(select_resource("https://mcp.example.test/v1/mcp", None), Ok(None));
        for resource in ["https://mcp.example.test", "https://mcp.example.test/v1", "https://mcp.example.test/v1/mcp/"]
        {
            assert_eq!(covering(resource), Ok(Some(resource.to_owned())));
        }
        for resource in ["https://mcp.example.test/v", "https://other.example.test/v1/mcp", "not an address"] {
            assert!(!covering(resource).unwrap_err().ends_sign_in(), "{resource}");
        }
    }

    #[test]
    fn protected_resource_metadata_is_found_where_a_401_says_or_at_the_origin() {
        fn answer(request: &HttpRequest) -> HttpResponse {
            match request.url.as_str() {
                "https://mcp.example.test/.well-known/oauth-protected-resource" => {
                    HttpResponse::json(200, r#"{"resource":"https://mcp.example.test/"}"#)
                }
                "https://elsewhere.example.test/described" => {
                    assert_eq!(header(request, "x-key"), None, "the service's headers stay with the service");
                    HttpResponse::json(200, r#"{"resource":"https://mcp.example.test/mcp"}"#)
                }
                _ => HttpResponse::json(404, "{}"),
            }
        }
        let http = recording(answer);
        let headers = std::collections::BTreeMap::from([("x-key".to_owned(), "secret".to_owned())]);
        let find = |named: Option<&str>| {
            let service = "https://mcp.example.test/mcp";
            discover_protected_resource_metadata(&http, service, named, &headers, Duration::from_secs(1))
        };
        assert_eq!(find(None).unwrap().unwrap().resource, "https://mcp.example.test/");
        let named = find(Some("https://elsewhere.example.test/described")).unwrap().unwrap();
        assert_eq!(named.resource, "https://mcp.example.test/mcp");
        assert!(find(Some("http://10.0.0.1/described")).unwrap_err().message().starts_with("OAuth endpoint URL"));
    }

    const REALM: &str = "https://as.example.test/realms/acme";

    fn described_as(issuer: &str) -> HttpResponse {
        let body = format!(
            r#"{{"issuer":"{issuer}","authorization_endpoint":"{issuer}/authorize","token_endpoint":"{issuer}/token","response_types_supported":["code"]}}"#
        );
        HttpResponse::json(200, &body)
    }

    /// What discovery found for `issuer`, and the addresses it asked.
    fn discovery(
        issuer: &str,
        answer: fn(&HttpRequest) -> HttpResponse,
    ) -> (Result<Option<String>, String>, Vec<String>) {
        let http = recording(answer);
        let found = discover_authorization_server_metadata(&http, issuer, Duration::from_secs(1));
        let asked = http.requests.lock().unwrap().iter().map(|request| request.url.clone()).collect();
        (
            found.map(|found| found.map(|found| found.token_endpoint)).map_err(|failure| failure.message().to_owned()),
            asked,
        )
    }

    #[test]
    fn an_issuer_with_a_path_may_describe_itself_below_that_path() {
        let everywhere = [
            "https://as.example.test/.well-known/oauth-authorization-server/realms/acme",
            "https://as.example.test/.well-known/openid-configuration/realms/acme",
            "https://as.example.test/realms/acme/.well-known/openid-configuration",
        ];
        let below = |request: &HttpRequest| match request.url.as_str() {
            "https://as.example.test/realms/acme/.well-known/openid-configuration" => described_as(REALM),
            _ => HttpResponse::json(404, "{}"),
        };
        let (found, asked) = discovery(REALM, below);
        assert_eq!(found, Ok(Some(format!("{REALM}/token"))));
        assert_eq!(asked, everywhere);
        let another = |request: &HttpRequest| match request.url.starts_with(REALM) {
            true => described_as("https://as.example.test/realms/other"),
            false => HttpResponse::json(404, "{}"),
        };
        assert!(discovery(REALM, another).0.is_err(), "the issuer is checked there too");
        let (found, asked) = discovery("https://as.example.test", |_| HttpResponse::json(410, "{}"));
        assert_eq!(found, Ok(None));
        assert_eq!(asked.len(), 2, "an issuer without a path has two places");
    }

    type Answer = fn(&HttpRequest) -> HttpResponse;

    #[test]
    fn a_refusal_or_a_502_at_one_place_goes_on_to_the_next_and_another_error_ends_the_search() {
        let first_answers: [(Answer, bool); 6] = [
            (|request| at_the_second_place(request, 400), true),
            (|request| at_the_second_place(request, 401), true),
            (|request| at_the_second_place(request, 403), true),
            (|request| at_the_second_place(request, 502), true),
            (|request| at_the_second_place(request, 500), false),
            (|request| at_the_second_place(request, 503), false),
        ];
        for (index, (answer, goes_on)) in first_answers.into_iter().enumerate() {
            let (found, asked) = discovery("https://as.example.test", answer);
            assert_eq!((found.is_ok(), asked.len()), (goes_on, if goes_on { 2 } else { 1 }), "{index}");
        }
    }

    fn at_the_second_place(request: &HttpRequest, first: u16) -> HttpResponse {
        if request.url.ends_with("/openid-configuration") {
            return described_as("https://as.example.test");
        }
        HttpResponse::json(first, "{}")
    }
}
