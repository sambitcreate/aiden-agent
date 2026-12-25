//! `main/services/mcp-fetch-policy.ts`: Aiden's fetch policy for one remote MCP service. Service
//! headers stay on the service origin, request headers win, only same-origin OAuth metadata
//! redirects are followed (without credentials), responses are bounded, OAuth requests have a
//! deadline while MCP requests keep theirs, and DNS answers are checked before a socket is
//! opened.
//!
//! The policy wraps a [`McpFetch`]; production uses [`SystemFetch`] (ureq through
//! `aiden-net-trust`), tests use scripted fakes and loopback listeners.

use std::net::{IpAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::Value;
use url::Url;

use crate::rpc::{AbortSignal, McpError, McpFuture};
use crate::server::{is_disallowed_remote_oauth_host, is_mcp_loopback_service_url, parse_mcp_oauth_metadata_url};

/// `MAX_MCP_RESPONSE_BYTES`.
pub const MAX_MCP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// `MCP_OAUTH_REQUEST_TIMEOUT_MS`.
pub const MCP_OAUTH_REQUEST_TIMEOUT_MS: u64 = 30_000;

/// `MCP response exceeded the transport limit.`
pub const OVERSIZED: &str = "MCP response exceeded the transport limit.";
/// `MCP authorization request timed out. Try connecting again.`
pub const TIMED_OUT: &str = "MCP authorization request timed out. Try connecting again.";
/// `MCP connection is no longer current.`
pub const STALE: &str = "MCP connection is no longer current.";

const REDIRECT_STATUSES: [u16; 5] = [301, 302, 303, 307, 308];
/// Most same-origin redirects an OAuth metadata GET follows.
const MAX_METADATA_REDIRECTS: usize = 3;

/// A case-insensitive header set (the policy's `Headers`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchHeaders {
    entries: Vec<(String, String)>,
}

impl FetchHeaders {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// From `(name, value)` pairs; later pairs replace earlier ones.
    pub fn from_pairs(pairs: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>) -> Self {
        let mut headers = Self::new();
        for (name, value) in pairs {
            headers.set(name, value);
        }
        headers
    }

    /// `headers.set`.
    pub fn set(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        let value = value.into();
        if let Some(entry) = self.entries.iter_mut().find(|(existing, _)| existing.eq_ignore_ascii_case(&name)) {
            entry.1 = value;
            return;
        }
        self.entries.push((name, value));
    }

    /// `headers.get`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.entries.iter().find(|(existing, _)| existing.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    /// `headers.has`.
    pub fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// `headers.delete`.
    pub fn remove(&mut self, name: &str) {
        self.entries.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
    }

    /// Every pair, in order.
    pub fn entries(&self) -> &[(String, String)] {
        &self.entries
    }

    fn extend_from(&mut self, other: &FetchHeaders) {
        for (name, value) in &other.entries {
            self.set(name.clone(), value.clone());
        }
    }
}

/// `redirect` on a fetch request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectMode {
    /// Never followed: the caller inspects the 3xx (`manual`).
    Manual,
    /// A 3xx is a failure (`error`).
    Error,
}

/// One fetch call as the caller wrote it (before the policy's merge).
#[derive(Clone)]
pub struct FetchRequest {
    /// Absolute URL.
    pub url: String,
    /// Uppercase method.
    pub method: String,
    /// The caller's own headers.
    pub headers: FetchHeaders,
    /// The body, when any.
    pub body: Option<Vec<u8>>,
    /// The caller's cancellation (`init.signal`).
    pub signal: Option<AbortSignal>,
    /// The caller's redirect policy (`init.redirect`); MCP and OAuth requests always use
    /// [`RedirectMode::Error`] and [`RedirectMode::Manual`] per the policy.
    pub redirect: Option<RedirectMode>,
}

impl FetchRequest {
    /// A GET.
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            method: "GET".to_owned(),
            headers: FetchHeaders::new(),
            body: None,
            signal: None,
            redirect: None,
        }
    }

    /// A POST with a body.
    pub fn post(url: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self { method: "POST".to_owned(), body: Some(body.into()), ..Self::get(url) }
    }

    /// With a header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.set(name, value);
        self
    }
}

/// The request as the policy sends it (it owns the redirect mode and the signal).
#[derive(Clone)]
pub struct FetchSend {
    /// Absolute URL.
    pub url: String,
    /// Uppercase method.
    pub method: String,
    /// The headers to send.
    pub headers: FetchHeaders,
    /// The body, when any.
    pub body: Option<Vec<u8>>,
    /// The redirect mode the transport must honor.
    pub redirect: RedirectMode,
    /// The composed cancellation.
    pub signal: AbortSignal,
    /// The addresses the policy checked for this URL's host. A transport that opens its own
    /// socket ([`McpFetch::pins_sockets`]) connects only to these, so a second DNS answer cannot
    /// differ from the checked one; empty when the policy did not check (a loopback service).
    pub addresses: Vec<IpAddr>,
    /// What is left of the request's deadline when it has one (OAuth requests).
    pub timeout: Option<Duration>,
}

impl std::fmt::Debug for FetchSend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FetchSend")
            .field("url", &self.url)
            .field("method", &self.method)
            .field("redirect", &self.redirect)
            .field("addresses", &self.addresses)
            .finish_non_exhaustive()
    }
}

/// A response body as a pull stream.
pub trait FetchBody: Send + Sync {
    /// The next chunk, or `None` at the end.
    fn next_chunk<'a>(&'a self) -> McpFuture<'a, Result<Option<Vec<u8>>, McpError>>;
    /// Stop reading; the transport releases its socket.
    fn cancel(&self, reason: McpError);
}

/// A response body already in memory.
pub struct BytesBody {
    bytes: Mutex<Option<Vec<u8>>>,
}

impl BytesBody {
    /// A body of `bytes`, delivered as one chunk.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Arc<Self> {
        Arc::new(Self { bytes: Mutex::new(Some(bytes.into())) })
    }
}

impl FetchBody for BytesBody {
    fn next_chunk<'a>(&'a self) -> McpFuture<'a, Result<Option<Vec<u8>>, McpError>> {
        Box::pin(async move { Ok(self.bytes.lock().unwrap_or_else(PoisonError::into_inner).take()) })
    }

    fn cancel(&self, _reason: McpError) {
        self.bytes.lock().unwrap_or_else(PoisonError::into_inner).take();
    }
}

/// One fetch response (the policy's `Response`).
#[derive(Clone)]
pub struct FetchResponse {
    /// HTTP status.
    pub status: u16,
    /// HTTP status text.
    pub status_text: String,
    /// Headers.
    pub headers: FetchHeaders,
    /// The body; `None` for a null-body response.
    pub body: Option<Arc<dyn FetchBody>>,
}

impl std::fmt::Debug for FetchResponse {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FetchResponse")
            .field("status", &self.status)
            .field("headers", &self.headers)
            .finish_non_exhaustive()
    }
}

impl FetchResponse {
    /// A response with an in-memory body.
    pub fn bytes(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self { status, status_text: String::new(), headers: FetchHeaders::new(), body: Some(BytesBody::new(body)) }
    }

    /// A response with no body.
    pub fn empty(status: u16) -> Self {
        Self { status, status_text: String::new(), headers: FetchHeaders::new(), body: None }
    }

    /// With a header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.set(name, value);
        self
    }

    /// Read the whole body.
    pub async fn read_all(&self) -> Result<Vec<u8>, McpError> {
        let Some(body) = &self.body else { return Ok(Vec::new()) };
        let mut bytes = Vec::new();
        while let Some(chunk) = body.next_chunk().await? {
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    /// Read the whole body as UTF-8 text.
    pub async fn text(&self) -> Result<String, McpError> {
        Ok(String::from_utf8_lossy(&self.read_all().await?).into_owned())
    }

    /// `response.ok`.
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// A transport the policy wraps (`options.fetch`).
pub trait McpFetch: Send + Sync {
    /// Send one request exactly as given.
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>>;

    /// Whether this transport opens the socket itself (so the policy pins checked addresses).
    fn pins_sockets(&self) -> bool {
        false
    }
}

/// Name resolution seam (`dns.lookup` with `all: true`).
pub trait DnsLookup: Send + Sync {
    /// Every address the name has.
    fn lookup(&self, host: &str) -> std::io::Result<Vec<IpAddr>>;
}

/// The system resolver.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemLookup;

impl DnsLookup for SystemLookup {
    fn lookup(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
        Ok((host, 0).to_socket_addrs()?.map(|address| address.ip()).collect())
    }
}

impl<F> DnsLookup for F
where
    F: Fn(&str) -> std::io::Result<Vec<IpAddr>> + Send + Sync,
{
    fn lookup(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
        self(host)
    }
}

/// `recordMcpStepUpScope`: where a 403 `insufficient_scope` challenge's scope is recorded.
pub type StepUpScopeRecorder = Arc<dyn Fn(&str) + Send + Sync>;

/// The policy's options (`McpFetchPolicyOptions`).
#[derive(Clone)]
pub struct McpFetchPolicyOptions {
    /// The service's endpoint.
    pub service_url: String,
    /// Headers sent only to the service origin.
    pub service_headers: FetchHeaders,
    /// The connection's lifetime cancellation.
    pub signal: Option<AbortSignal>,
    /// Whether the connection is still current.
    pub is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// The wrapped transport.
    pub fetch: Arc<dyn McpFetch>,
    /// Tests only: name resolution for the socket-address policy.
    pub lookup: Option<Arc<dyn DnsLookup>>,
    /// Response bound.
    pub maximum_bytes: Option<usize>,
    /// OAuth request deadline.
    pub oauth_timeout_ms: Option<u64>,
    /// `recordMcpStepUpScope`: a 403 `insufficient_scope` challenge's scope.
    pub step_up_scope: Option<StepUpScopeRecorder>,
}

impl McpFetchPolicyOptions {
    /// Options over `service_url` and `fetch`.
    pub fn new(service_url: impl Into<String>, fetch: Arc<dyn McpFetch>) -> Self {
        Self {
            service_url: service_url.into(),
            service_headers: FetchHeaders::new(),
            signal: None,
            is_current: None,
            fetch,
            lookup: None,
            maximum_bytes: None,
            oauth_timeout_ms: None,
            step_up_scope: None,
        }
    }
}

fn errno_text(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::ConnectionRefused => "ECONNREFUSED",
        std::io::ErrorKind::ConnectionReset => "ECONNRESET",
        std::io::ErrorKind::ConnectionAborted => "ECONNABORTED",
        std::io::ErrorKind::HostUnreachable => "EHOSTUNREACH",
        std::io::ErrorKind::NetworkUnreachable => "ENETUNREACH",
        std::io::ErrorKind::TimedOut => "ETIMEDOUT",
        std::io::ErrorKind::NotFound => "ENOTFOUND",
        std::io::ErrorKind::AddrNotAvailable => "EADDRNOTAVAIL",
        _ => "EIO",
    }
}

fn blocked_address_error(target: &Url) -> McpError {
    McpError::io("fetch failed").with_class("TypeError").with_cause(McpError::io(format!(
        "refused non-public or loopback address for {}",
        target.host_str().unwrap_or_default()
    )))
}

/// `isAllowedNonLoopbackAddress`: reuse the OAuth authority host policy (loopback, unspecified,
/// link-local, multicast/reserved and scoped IPv6 are refused).
fn is_allowed_non_loopback_address(address: &IpAddr) -> bool {
    // The host policy reads IPv6 only in URL-host (bracketed) form; a bare `::1` would be taken
    // for a name and allowed.
    match address {
        IpAddr::V4(v4) => !is_disallowed_remote_oauth_host(&v4.to_string()),
        IpAddr::V6(v6) => !is_disallowed_remote_oauth_host(&format!("[{v6}]")),
    }
}

/// `isPublicMcpAddress`.
fn is_public_mcp_address(address: &IpAddr) -> bool {
    // TS: an IPv6 answer that embeds IPv4 (mapped, compatible or well-known NAT64 64:ff9b::/96)
    // is classified by that IPv4, so a public service reached over NAT64 stays public.
    if let IpAddr::V6(v6) = address
        && let Some(embedded) = crate::server::embedded_mcp_ipv4_address(&v6.to_string())
    {
        return aiden_web::is_public_address(&std::net::Ipv4Addr::from(embedded).to_string());
    }
    aiden_web::is_public_address(&address.to_string())
}

/// `createMcpFetchPolicy`.
pub struct McpFetchPolicy {
    service: Url,
    configured_headers: FetchHeaders,
    maximum_bytes: usize,
    timeout_ms: u64,
    inner: Arc<dyn McpFetch>,
    owner_signal: Option<AbortSignal>,
    is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    resolver: Arc<dyn DnsLookup>,
    lookup: Option<Arc<dyn DnsLookup>>,
    remote_service: bool,
    step_up_scope: Option<StepUpScopeRecorder>,
    service_public: AtomicBool,
}

impl std::fmt::Debug for McpFetchPolicy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpFetchPolicy")
            .field("service", &self.service.as_str())
            .field("maximum_bytes", &self.maximum_bytes)
            .field("timeout_ms", &self.timeout_ms)
            .finish_non_exhaustive()
    }
}

impl McpFetchPolicy {
    /// The policy, or an error for invalid bounds.
    pub fn new(options: McpFetchPolicyOptions) -> Result<Arc<Self>, McpError> {
        let maximum_bytes = options.maximum_bytes.unwrap_or(MAX_MCP_RESPONSE_BYTES);
        let timeout_ms = options.oauth_timeout_ms.unwrap_or(MCP_OAUTH_REQUEST_TIMEOUT_MS);
        if maximum_bytes == 0 || timeout_ms == 0 {
            return Err(McpError::io("Invalid MCP transport policy."));
        }
        let service = Url::parse(&options.service_url).map_err(|_| McpError::io("Invalid MCP transport policy."))?;
        let remote_service = !is_mcp_loopback_service_url(Some(service.as_str()));
        Ok(Arc::new(Self {
            service,
            configured_headers: options.service_headers,
            maximum_bytes,
            timeout_ms,
            inner: options.fetch,
            owner_signal: options.signal,
            is_current: options.is_current,
            resolver: options.lookup.clone().unwrap_or_else(|| Arc::new(SystemLookup)),
            lookup: options.lookup,
            remote_service,
            step_up_scope: options.step_up_scope,
            service_public: AtomicBool::new(false),
        }))
    }

    /// The service's origin, as the policy compares it.
    pub fn service_origin(&self) -> String {
        self.service.origin().ascii_serialization()
    }

    async fn resolve(&self, name: &str) -> Result<Vec<IpAddr>, McpError> {
        let bare = name.trim_start_matches('[').trim_end_matches(']').to_owned();
        if bare.contains('%') {
            return Err(McpError::io("fetch failed")
                .with_class("TypeError")
                .with_cause(McpError::io("refused link-local zone address")));
        }
        if let Ok(address) = bare.parse::<IpAddr>() {
            return Ok(vec![address]);
        }
        let lookup = self.resolver.clone();
        let resolved = tokio::task::spawn_blocking(move || lookup.lookup(&bare))
            .await
            .map_err(|_| McpError::io("fetch failed").with_class("TypeError"))?;
        resolved.map_err(|error| {
            McpError::io("fetch failed")
                .with_class("TypeError")
                .with_cause(McpError::io(error.to_string()).with_errno(errno_text(&error)))
        })
    }

    async fn is_service_public(&self) -> Result<bool, McpError> {
        if self.service_public.load(Ordering::SeqCst) {
            return Ok(true);
        }
        let list = self.resolve(self.service.host_str().unwrap_or_default()).await?;
        if list.is_empty() || !list.iter().all(is_allowed_non_loopback_address) {
            return Err(blocked_address_error(&self.service));
        }
        let any_public = list.iter().any(is_public_mcp_address);
        if any_public && !list.iter().all(is_public_mcp_address) {
            return Err(blocked_address_error(&self.service));
        }
        if any_public {
            self.service_public.store(true, Ordering::SeqCst);
        }
        Ok(any_public)
    }

    async fn check_addresses(&self, target: &Url) -> Result<Vec<IpAddr>, McpError> {
        let list = self.resolve(target.host_str().unwrap_or_default()).await?;
        if list.is_empty() || !list.iter().all(is_allowed_non_loopback_address) {
            return Err(blocked_address_error(target));
        }
        if target.host_str() == self.service.host_str() {
            let any_public = list.iter().any(is_public_mcp_address);
            if any_public {
                self.service_public.store(true, Ordering::SeqCst);
                if !list.iter().all(is_public_mcp_address) {
                    return Err(blocked_address_error(target));
                }
            } else if self.service_public.load(Ordering::SeqCst) {
                return Err(blocked_address_error(target));
            }
            return Ok(list);
        }
        if !list.iter().all(is_public_mcp_address) && self.is_service_public().await? {
            return Err(blocked_address_error(target));
        }
        Ok(list)
    }

    fn assert_safe_remote_oauth_url(&self, target: &Url) -> Result<(), McpError> {
        parse_mcp_oauth_metadata_url(target.as_str(), Some(self.service.as_str())).map(|_| ()).map_err(|cause| {
            let mut sanitized = target.clone();
            sanitized.set_username("").ok();
            sanitized.set_password(None).ok();
            sanitized.set_fragment(None);
            McpError::io(sanitized.as_str()).with_class("OAuthInsecureEndpointError").with_cause(McpError::io(cause))
        })
    }

    fn compose_signal(&self, caller: Option<AbortSignal>) -> AbortSignal {
        let signals: Vec<AbortSignal> = [self.owner_signal.clone(), caller].into_iter().flatten().collect();
        if signals.is_empty() { AbortSignal::new() } else { AbortSignal::any(signals) }
    }

    fn assert_current(
        signal: &AbortSignal,
        current: Option<&Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), McpError> {
        signal.check()?;
        if current.is_some_and(|current| !current()) {
            return Err(McpError::io(STALE));
        }
        Ok(())
    }

    async fn send(
        &self,
        send: &FetchSend,
        follow_redirects: bool,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<FetchResponse, McpError> {
        let addresses = if self.remote_service && (self.inner.pins_sockets() || self.lookup.is_some()) {
            let target = Url::parse(&send.url).map_err(|_| McpError::io("Invalid MCP request URL."))?;
            // The block happens inside fetch in TS, so it is named like any network failure.
            self.check_addresses(&target).await.map_err(|error| {
                if error.class_name() == "TypeError" { network_failure(&target, &error) } else { error }
            })?
        } else {
            Vec::new()
        };
        let inner = self.inner.clone();
        let request = FetchSend {
            redirect: if follow_redirects { RedirectMode::Manual } else { RedirectMode::Error },
            signal: send.signal.clone(),
            addresses,
            timeout: deadline.map(|deadline| deadline.saturating_duration_since(tokio::time::Instant::now())),
            ..send.clone()
        };
        let call = async move { inner.fetch(request).await };
        let outcome = match deadline {
            Some(deadline) => tokio::time::timeout_at(deadline, call).await,
            None => Ok(call.await),
        };
        match outcome {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(error)) if error.class_name() == "TypeError" => {
                let target = Url::parse(&send.url).map_err(|_| McpError::io("Invalid MCP request URL."))?;
                Err(network_failure(&target, &error))
            }
            Ok(Err(error)) => Err(error),
            Err(_) => {
                send.signal.abort(McpError::io(TIMED_OUT));
                Err(McpError::io(TIMED_OUT))
            }
        }
    }

    /// The policy's fetch (`policyFetch`).
    pub async fn call(&self, request: FetchRequest) -> Result<FetchResponse, McpError> {
        let url = Url::parse(&request.url).map_err(|_| McpError::io("Invalid MCP request URL."))?;
        let signal = self.compose_signal(request.signal.clone());
        Self::assert_current(&signal, self.is_current.as_ref())?;
        let request_headers = request.headers.clone();
        let mut headers = FetchHeaders::new();
        if url.origin() == self.service.origin() {
            headers.extend_from(&self.configured_headers);
        }
        headers.extend_from(&request_headers);
        let accepts_sse = request_headers.get("accept").is_some_and(|accept| accept.contains("text/event-stream"));
        let method = request.method.to_ascii_uppercase();
        let content_type = request_headers
            .get("content-type")
            .map(|content_type| content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase())
            .unwrap_or_default();
        // Metadata GETs also carry MCP-Protocol-Version. Initialize sends a JSON-RPC body before
        // that header is available, while OAuth registration is JSON without a JSON-RPC envelope
        // and token requests are form POSTs.
        let mcp_request = accepts_sse
            || (method == "POST"
                && content_type == "application/json"
                && (request_headers.has("mcp-protocol-version")
                    || request.body.as_deref().is_some_and(is_json_rpc_body)));
        let follows_redirects = !mcp_request && method == "GET";
        let deadline = (!mcp_request).then(|| tokio::time::Instant::now() + Duration::from_millis(self.timeout_ms));
        let mut send = FetchSend {
            url: url.as_str().to_owned(),
            method: method.clone(),
            headers,
            body: request.body.clone(),
            redirect: if follows_redirects { RedirectMode::Manual } else { RedirectMode::Error },
            signal: signal.clone(),
            addresses: Vec::new(),
            timeout: None,
        };
        if self.remote_service && !mcp_request {
            self.assert_safe_remote_oauth_url(&url)?;
        }
        let mut response = self.send(&send, follows_redirects, deadline).await?;
        let mut location = url.clone();
        let mut hops = 0usize;
        while follows_redirects && REDIRECT_STATUSES.contains(&response.status) {
            let target = response.headers.get("location").map(str::to_owned);
            if let Some(body) = &response.body {
                body.cancel(McpError::io("redirect"));
            }
            Self::assert_current(&signal, self.is_current.as_ref())?;
            let Some(target) = target else {
                return Err(McpError::io("fetch failed").with_class("TypeError").with_message(format!(
                    "OAuth metadata at {} answered with a redirect without a destination.",
                    location.host_str().unwrap_or_default()
                )));
            };
            let next = location.join(&target).map_err(|_| McpError::io("Invalid OAuth metadata redirect."))?;
            if next.origin() != location.origin() {
                // Not followed. To discovery this is a miss at that URL ("not here"), so it tries
                // the next candidate instead of failing.
                response = FetchResponse {
                    status: 404,
                    status_text: format!(
                        "Redirect to another origin ({}) not followed",
                        next.origin().ascii_serialization()
                    ),
                    headers: FetchHeaders::new(),
                    body: None,
                };
                break;
            }
            if self.remote_service {
                self.assert_safe_remote_oauth_url(&next)?;
            }
            if hops >= MAX_METADATA_REDIRECTS {
                return Err(McpError::io(format!(
                    "OAuth metadata at {} redirected more than {MAX_METADATA_REDIRECTS} times.",
                    url.host_str().unwrap_or_default()
                ))
                .with_class("TypeError"));
            }
            // Redirect hops carry the request's own headers, never configured service headers or
            // an Authorization header.
            let mut hop_headers = request_headers.clone();
            hop_headers.remove("authorization");
            hop_headers.remove("cookie");
            location = next.clone();
            send = FetchSend { url: next.as_str().to_owned(), headers: hop_headers, ..send };
            response = self.send(&send, follows_redirects, deadline).await?;
            hops += 1;
        }
        Self::assert_current(&signal, self.is_current.as_ref())?;
        // OAuth consumes JSON regardless of a server's advertised MIME type. Only successful MCP
        // SSE responses get a per-frame (not total) budget.
        let sse = accepts_sse
            && response.ok()
            && response
                .headers
                .get("content-type")
                .map(|content_type| content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase())
                .is_some_and(|media| media == "text/event-stream");
        let declared = response.headers.get("content-length").map(str::to_owned);
        if !sse
            && let Some(declared) = &declared
            && declared.parse::<usize>().map_or(true, |declared| declared > self.maximum_bytes)
        {
            if let Some(body) = &response.body {
                body.cancel(McpError::io(OVERSIZED));
            }
            return Err(McpError::io(OVERSIZED));
        }
        let challenge = response.headers.get("www-authenticate").map(str::to_owned);
        // A server may take JSON-RPC at another path of its origin, so any MCP request to the
        // server's origin counts.
        if response.status == 403
            && let Some(challenge) = &challenge
            && mcp_request
            && url.origin() == self.service.origin()
            && challenge_parameter(challenge, "error").as_deref() == Some("insufficient_scope")
            && let Some(scope) = challenge_parameter(challenge, "scope")
            && let Some(record) = &self.step_up_scope
        {
            record(&scope);
        }
        let Some(body) = response.body else {
            return Ok(response);
        };
        let bounded = Arc::new(BoundedBody {
            inner: body,
            maximum_bytes: self.maximum_bytes,
            sse,
            deadline,
            observed: AtomicUsize::new(0),
            frame: Mutex::new(FrameCounter::default()),
            finished: AtomicBool::new(false),
            signal: signal.clone(),
            is_current: self.is_current.clone(),
        });
        response.body = Some(bounded);
        Ok(response)
    }
}

/// `isJsonRpcBody`.
fn is_json_rpc_body(body: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(body) else { return false };
    let Ok(value) = aiden_json::parse(text) else { return false };
    let is_message = |entry: &Value| entry.get("jsonrpc").and_then(Value::as_str) == Some("2.0");
    match &value {
        Value::Array(entries) => !entries.is_empty() && entries.iter().all(is_message),
        Value::Object(_) => is_message(&value),
        _ => false,
    }
}

/// `challengeParameter`.
fn challenge_parameter(header: &str, name: &str) -> Option<String> {
    let lowercase = header.to_ascii_lowercase();
    let needle = name.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(index) = lowercase[search_from..].find(&needle) {
        let start = search_from + index;
        let before_ok = start == 0 || {
            let previous = lowercase.as_bytes()[start - 1];
            previous.is_ascii_whitespace() || previous == b','
        };
        let after = start + needle.len();
        if before_ok && lowercase.as_bytes().get(after) == Some(&b'=') {
            let rest = &header[after + 1..];
            if let Some(quoted) = rest.strip_prefix('"')
                && let Some(end) = quoted.find('"')
            {
                return Some(quoted[..end].to_owned());
            }
            let value: String = rest.chars().take_while(|ch| !ch.is_ascii_whitespace() && *ch != ',').collect();
            return (!value.is_empty()).then_some(value);
        }
        search_from = after;
    }
    None
}

/// `networkFailure`: name the host and the real cause instead of a bare "fetch failed".
fn network_failure(url: &Url, error: &McpError) -> McpError {
    // TS: `Could not reach ${url.host}`, which keeps an explicit port (`127.0.0.1:41234`).
    let host = match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_owned(),
        (None, _) => String::new(),
    };
    let cause = error.cause();
    let errno = cause
        .and_then(|cause| cause.errno().map(str::to_owned))
        .or_else(|| error.errno().map(str::to_owned))
        .or_else(|| error.code().filter(|code| errno_grammar(code)).map(str::to_owned));
    let detail = cause
        .map(McpError::message)
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| error.message())
        .to_owned();
    let reason = if detail.to_ascii_lowercase().contains("redirect") {
        "it answered with a redirect, which Aiden does not follow for sign-in requests".to_owned()
    } else if let Some(errno) = errno {
        if detail.contains(&errno) { errno } else { format!("{errno} ({detail})") }
    } else if detail.is_empty() {
        "network error".to_owned()
    } else {
        detail
    };
    McpError::io(format!("Could not reach {host}: {reason}.")).with_class("TypeError").with_cause(error.clone())
}

fn errno_grammar(code: &str) -> bool {
    let bytes = code.as_bytes();
    (2..=48).contains(&bytes.len())
        && bytes[0].is_ascii_uppercase()
        && bytes.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

/// `frameCounter`: count SSE frames, not the lifetime of an intentionally long-lived stream.
#[derive(Default)]
struct FrameCounter {
    frame_bytes: usize,
    line_bytes: usize,
    previous_cr: bool,
}

impl FrameCounter {
    fn check(&mut self, chunk: &[u8], maximum_bytes: usize) -> Result<(), McpError> {
        for byte in chunk {
            self.frame_bytes += 1;
            if self.frame_bytes > maximum_bytes {
                return Err(McpError::io(OVERSIZED));
            }
            if self.previous_cr && *byte == b'\n' {
                self.previous_cr = false;
                continue;
            }
            self.previous_cr = *byte == b'\r';
            if *byte == b'\n' || *byte == b'\r' {
                if self.line_bytes == 0 {
                    self.frame_bytes = 0;
                }
                self.line_bytes = 0;
            } else {
                self.line_bytes += 1;
            }
        }
        Ok(())
    }
}

/// A bounded, deadline-aware response body.
struct BoundedBody {
    inner: Arc<dyn FetchBody>,
    maximum_bytes: usize,
    sse: bool,
    deadline: Option<tokio::time::Instant>,
    observed: AtomicUsize,
    frame: Mutex<FrameCounter>,
    finished: AtomicBool,
    signal: AbortSignal,
    is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl FetchBody for BoundedBody {
    fn next_chunk<'a>(&'a self) -> McpFuture<'a, Result<Option<Vec<u8>>, McpError>> {
        Box::pin(async move {
            if self.finished.load(Ordering::SeqCst) {
                return Ok(None);
            }
            McpFetchPolicy::assert_current(&self.signal, self.is_current.as_ref())?;
            let read = self.inner.next_chunk();
            let outcome = match self.deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, read).await,
                None => Ok(read.await),
            };
            let next = match outcome {
                Ok(next) => next,
                Err(_) => {
                    self.finished.store(true, Ordering::SeqCst);
                    self.inner.cancel(McpError::io(TIMED_OUT));
                    return Err(McpError::io(TIMED_OUT));
                }
            };
            if self.finished.load(Ordering::SeqCst) {
                return Ok(None);
            }
            let next = next?;
            McpFetchPolicy::assert_current(&self.signal, self.is_current.as_ref())?;
            let Some(chunk) = next else {
                self.finished.store(true, Ordering::SeqCst);
                return Ok(None);
            };
            if self.sse {
                self.frame.lock().unwrap_or_else(PoisonError::into_inner).check(&chunk, self.maximum_bytes)?;
            } else {
                let observed = self.observed.fetch_add(chunk.len(), Ordering::SeqCst) + chunk.len();
                if observed > self.maximum_bytes {
                    self.finished.store(true, Ordering::SeqCst);
                    self.inner.cancel(McpError::io(OVERSIZED));
                    return Err(McpError::io(OVERSIZED));
                }
            }
            Ok(Some(chunk))
        })
    }

    fn cancel(&self, reason: McpError) {
        self.finished.store(true, Ordering::SeqCst);
        self.inner.cancel(reason);
    }
}

/// A connect seam: tests refuse the socket before dispatch, as a connect failure does.
pub trait McpConnectGuard: Send + Sync {
    /// `Ok` when the request may go out.
    fn check(&self, url: &str) -> Result<(), McpError>;
}

/// The production transport: one pinned request per call through ureq and `aiden-net-trust`.
pub struct SystemFetch {
    guard: Option<Arc<dyn McpConnectGuard>>,
}

impl std::fmt::Debug for SystemFetch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SystemFetch").finish_non_exhaustive()
    }
}

impl SystemFetch {
    /// The real transport.
    pub fn new() -> Arc<Self> {
        Arc::new(Self { guard: None })
    }

    /// The real transport with a test-only connect guard.
    pub fn guarded(guard: Arc<dyn McpConnectGuard>) -> Arc<Self> {
        Arc::new(Self { guard: Some(guard) })
    }
}

impl McpFetch for SystemFetch {
    fn pins_sockets(&self) -> bool {
        true
    }

    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        Box::pin(async move {
            if let Some(guard) = &self.guard {
                guard.check(&request.url)?;
            }
            let signal = request.signal.clone();
            let hangup = Hangup::default();
            // Dropped before the answer is here (a deadline), or stopped by its signal: the request
            // ends now, and its thread with it.
            let unanswered = HangupOnDrop(Some(hangup.clone()));
            let sending = tokio::task::spawn_blocking(move || send_blocking(request, hangup));
            let outcome = tokio::select! {
                outcome = sending => outcome,
                reason = signal.cancelled() => return Err(reason),
            };
            unanswered.keep();
            outcome.unwrap_or_else(|_| Err(McpError::io("fetch failed").with_class("TypeError")))
        })
    }
}

/// Ends one request from outside the thread that is blocked on it. An MCP request has no deadline
/// of its own, and a server keeps its event stream open for as long as it likes.
#[derive(Clone, Default)]
struct Hangup(Arc<Mutex<Line>>);

#[derive(Default)]
enum Line {
    /// No connection yet.
    #[default]
    Idle,
    /// The agent of this one request, which owns its connection.
    Open(ureq::Agent),
    Cut,
}

impl Hangup {
    /// `false` when the request was ended before it had a connection.
    fn open(&self, agent: &ureq::Agent) -> bool {
        let mut line = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*line, Line::Cut) {
            return false;
        }
        *line = Line::Open(agent.clone());
        true
    }

    /// Closes the connection; a read blocked on it returns at once.
    fn cut(&self) {
        let line = std::mem::replace(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner), Line::Cut);
        if let Line::Open(agent) = line {
            agent.shutdown();
        }
    }
}

struct HangupOnDrop(Option<Hangup>);

impl HangupOnDrop {
    fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for HangupOnDrop {
    fn drop(&mut self) {
        if let Some(hangup) = &self.0 {
            hangup.cut();
        }
    }
}

/// Bound on a pinned transport's connect step (MCP requests otherwise keep their own deadline).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest chunk one blocking body read hands back.
const READ_CHUNK_BYTES: usize = 64 * 1024;

fn fetch_failed(cause: McpError) -> McpError {
    McpError::io("fetch failed").with_class("TypeError").with_cause(cause)
}

fn send_blocking(request: FetchSend, hangup: Hangup) -> Result<FetchResponse, McpError> {
    let target = Url::parse(&request.url).map_err(|_| fetch_failed(McpError::io("invalid URL")))?;
    if target.scheme() != "https" && target.scheme() != "http" {
        return Err(fetch_failed(McpError::io(format!("unsupported protocol {}:", target.scheme()))));
    }
    let mut builder = ureq::http::Request::builder().method(request.method.as_str()).uri(request.url.as_str());
    for (name, value) in request.headers.entries() {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let body = request.body.clone().unwrap_or_default();
    let built = builder.body(body.as_slice()).map_err(|error| fetch_failed(McpError::io(error.to_string())))?;
    let config = aiden_net_trust::agent_config_for(&request.url)
        .max_redirects(0)
        .http_status_as_error(false)
        .save_redirect_history(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_global(request.timeout)
        .build();
    // Connect only to the addresses the policy checked: resolving the name again here would let a
    // rebinding answer reach a private or loopback address after the check passed.
    let agent = if request.addresses.is_empty() {
        ureq::Agent::new_with_config(config)
    } else {
        let port = target.port_or_known_default().unwrap_or(80);
        let sockets = request.addresses.iter().map(|ip| std::net::SocketAddr::new(*ip, port)).collect();
        ureq::Agent::with_parts(
            config,
            ureq::unversioned::transport::DefaultConnector::new(),
            aiden_web::transport::PinnedResolver(sockets),
        )
    };
    if !hangup.open(&agent) {
        return Err(fetch_failed(McpError::io("This operation was aborted")));
    }
    let response = agent.run(built).map_err(|error| match error {
        ureq::Error::Timeout(_) => {
            fetch_failed(McpError::io("Connect Timeout Error").with_errno("UND_ERR_CONNECT_TIMEOUT"))
        }
        ureq::Error::Io(error) => fetch_failed(McpError::io(error.to_string()).with_errno(errno_text(&error))),
        other => fetch_failed(McpError::io(other.to_string())),
    })?;
    let status = response.status().as_u16();
    let status_text = response.status().canonical_reason().unwrap_or_default().to_owned();
    if request.redirect == RedirectMode::Error && REDIRECT_STATUSES.contains(&status) {
        return Err(fetch_failed(McpError::io("unexpected redirect")));
    }
    let mut headers = FetchHeaders::new();
    for (name, value) in response.headers() {
        if let Ok(value) = value.to_str() {
            headers.set(name.as_str(), value);
        }
    }
    let null_body = request.method == "HEAD"
        || matches!(status, 101 | 204 | 205 | 304)
        || (request.redirect == RedirectMode::Manual && REDIRECT_STATUSES.contains(&status));
    if null_body {
        return Ok(FetchResponse { status, status_text, headers, body: None });
    }
    // The body streams: the policy's bound (aggregate, or per SSE frame) and deadline apply while
    // it is read, never after the whole response sits in memory.
    #[allow(clippy::disallowed_methods, reason = "streams to the policy's own bound")]
    let reader: Box<dyn std::io::Read + Send + Sync> = Box::new(response.into_body().into_reader());
    Ok(FetchResponse { status, status_text, headers, body: Some(ReaderBody::new(reader, hangup)) })
}

/// A response body read from the socket in bounded chunks on the blocking pool.
struct ReaderBody {
    reader: Arc<Mutex<Option<Box<dyn std::io::Read + Send + Sync>>>>,
    cancelled: Arc<AtomicBool>,
    hangup: Hangup,
}

impl ReaderBody {
    fn new(reader: Box<dyn std::io::Read + Send + Sync>, hangup: Hangup) -> Arc<Self> {
        Arc::new(Self {
            reader: Arc::new(Mutex::new(Some(reader))),
            cancelled: Arc::new(AtomicBool::new(false)),
            hangup,
        })
    }
}

impl Drop for ReaderBody {
    fn drop(&mut self) {
        self.hangup.cut();
    }
}

impl FetchBody for ReaderBody {
    fn next_chunk<'a>(&'a self) -> McpFuture<'a, Result<Option<Vec<u8>>, McpError>> {
        let reader = self.reader.clone();
        let cancelled = self.cancelled.clone();
        Box::pin(async move {
            let read = tokio::task::spawn_blocking(move || {
                use std::io::Read as _;
                let mut slot = reader.lock().unwrap_or_else(PoisonError::into_inner);
                if cancelled.load(Ordering::SeqCst) {
                    *slot = None;
                }
                let Some(open) = slot.as_mut() else { return Ok(None) };
                let mut buffer = vec![0u8; READ_CHUNK_BYTES];
                let outcome = loop {
                    match open.read(&mut buffer) {
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        other => break other,
                    }
                };
                // A cancel that arrived during the read ended it.
                if cancelled.load(Ordering::SeqCst) {
                    *slot = None;
                    return Ok(None);
                }
                match outcome {
                    Ok(0) => {
                        *slot = None;
                        Ok(None)
                    }
                    Ok(read) => {
                        buffer.truncate(read);
                        Ok(Some(buffer))
                    }
                    Err(error) => {
                        *slot = None;
                        Err(fetch_failed(McpError::io(error.to_string()).with_errno(errno_text(&error))))
                    }
                }
            })
            .await;
            read.unwrap_or_else(|_| Err(fetch_failed(McpError::io("body read failed"))))
        })
    }

    fn cancel(&self, _reason: McpError) {
        self.cancelled.store(true, Ordering::SeqCst);
        // Ends a read that is waiting for the server.
        self.hangup.cut();
        if let Ok(mut slot) = self.reader.try_lock() {
            *slot = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    use super::*;

    const REMOTE: &str = "https://remote-mcp.example/mcp";

    /// Records what the policy hands a socket-opening transport.
    #[derive(Default)]
    struct Recording {
        sends: Mutex<Vec<FetchSend>>,
    }

    impl McpFetch for Recording {
        fn pins_sockets(&self) -> bool {
            true
        }

        fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
            self.sends.lock().unwrap_or_else(PoisonError::into_inner).push(request);
            Box::pin(async move { Ok(FetchResponse::bytes(200, b"{}".to_vec())) })
        }
    }

    fn remote_policy(answers: Vec<IpAddr>, inner: Arc<Recording>) -> Arc<McpFetchPolicy> {
        let mut options = McpFetchPolicyOptions::new(REMOTE, inner);
        let lookup: Arc<dyn DnsLookup> = Arc::new(move |_: &str| Ok(answers.clone()));
        options.lookup = Some(lookup);
        McpFetchPolicy::new(options).expect("policy")
    }

    #[tokio::test]
    async fn a_remote_name_answering_with_ipv6_loopback_or_link_local_is_refused_before_dispatch() {
        for answer in ["::1", "::", "fe80::1", "::ffff:127.0.0.1", "ff02::1"] {
            let inner = Arc::new(Recording::default());
            let policy = remote_policy(vec![answer.parse().expect("ip")], inner.clone());
            let error = policy.call(FetchRequest::get(REMOTE)).await.expect_err(answer);
            assert!(
                error.to_string().starts_with(
                    "Could not reach remote-mcp.example: refused non-public or loopback address for remote-mcp.example"
                ),
                "{answer}: {error}"
            );
            assert!(inner.sends.lock().unwrap_or_else(PoisonError::into_inner).is_empty(), "{answer} was dispatched");
        }
    }

    #[tokio::test]
    async fn the_transport_receives_exactly_the_addresses_the_policy_checked() {
        let inner = Arc::new(Recording::default());
        let checked: Vec<IpAddr> = vec!["75.2.60.5".parse().expect("ip"), "2606:4700:4700::1111".parse().expect("ip")];
        let policy = remote_policy(checked.clone(), inner.clone());
        policy.call(FetchRequest::get(REMOTE)).await.expect("fetch");
        let sends = inner.sends.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(sends.len(), 1);
        assert_eq!(sends[0].addresses, checked);
        // A metadata GET carries the remaining OAuth deadline to the socket.
        assert!(sends[0].timeout.is_some_and(|left| left <= Duration::from_millis(MCP_OAUTH_REQUEST_TIMEOUT_MS)));
    }

    /// A loopback listener that answers one connection with `head` and then `body` forever.
    fn serve_once(head: &'static str, body: Option<&'static [u8]>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let mut buffer = [0u8; 4096];
            let mut seen = Vec::new();
            while !seen.windows(4).any(|window| window == b"\r\n\r\n") {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => seen.extend_from_slice(&buffer[..read]),
                }
            }
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            match body {
                Some(body) => {
                    stream.write_all(body).ok();
                }
                // An endless body: stop only when the client hangs up.
                None => {
                    let filler = [b'x'; 16 * 1024];
                    while stream.write_all(&filler).is_ok() {}
                }
            }
        });
        port
    }

    #[tokio::test]
    async fn system_fetch_connects_to_the_pinned_address_without_resolving_the_name_again() {
        let port = serve_once("HTTP/1.1 200 OK\r\ncontent-length: 6\r\nconnection: close\r\n\r\n", Some(b"pinned"));
        // `.invalid` never resolves: the request can only reach the listener through the pin.
        let send = FetchSend {
            url: format!("http://rebind.invalid:{port}/mcp"),
            method: "GET".to_owned(),
            headers: FetchHeaders::new(),
            body: None,
            redirect: RedirectMode::Error,
            signal: AbortSignal::new(),
            addresses: vec!["127.0.0.1".parse().expect("ip")],
            timeout: Some(Duration::from_secs(10)),
        };
        let response = tokio::time::timeout(Duration::from_secs(10), SystemFetch::new().fetch(send))
            .await
            .expect("no hang")
            .expect("fetch");
        assert_eq!(response.status, 200);
        assert_eq!(response.text().await.expect("body"), "pinned");
    }

    /// Answers with `head`, then neither sends nor closes. The receiver hears when the client hangs up.
    fn serve_silence(head: &'static str) -> (String, std::sync::mpsc::Receiver<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://127.0.0.1:{}/mcp", listener.local_addr().expect("addr").port());
        let (gone, hung_up) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let mut buffer = [0u8; 4096];
            let Ok(_request) = stream.read(&mut buffer) else { return };
            stream.write_all(head.as_bytes()).ok();
            while stream.read(&mut buffer).is_ok_and(|read| read > 0) {}
            gone.send(()).ok();
        });
        (url, hung_up)
    }

    const SOON: Duration = Duration::from_secs(5);

    /// rust-only: an aborted request ends although its server never answers, as `fetch` does with its
    /// signal, and leaves no thread behind
    #[test]
    fn an_abort_ends_a_request_its_server_never_answers() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("rt");
        let (url, hung_up) = serve_silence("");
        let signal = AbortSignal::new();
        let mut request = FetchRequest::get(&url);
        request.signal = Some(signal.clone());
        let policy = McpFetchPolicy::new(McpFetchPolicyOptions::new(&url, SystemFetch::new())).expect("policy");
        let reason = runtime.block_on(async {
            let stop = async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                signal.abort(McpError::io("stopped"));
            };
            let (outcome, ()) = tokio::time::timeout(SOON, async { tokio::join!(policy.call(request), stop) })
                .await
                .expect("the request ends");
            outcome.expect_err("aborted")
        });
        assert_eq!(reason.to_string(), "stopped");
        hung_up.recv_timeout(SOON).expect("the server sees the client leave");
        // Dropping a runtime waits for its blocked threads.
        let (ended, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(runtime);
            ended.send(()).ok();
        });
        wait.recv_timeout(SOON).expect("no thread is left behind");
    }

    /// rust-only: cancelling an open event stream ends the read that waits for its next event
    #[tokio::test]
    async fn a_cancel_ends_a_read_of_an_open_event_stream() {
        let (url, hung_up) = serve_silence("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n");
        let policy = McpFetchPolicy::new(McpFetchPolicyOptions::new(&url, SystemFetch::new())).expect("policy");
        let body = policy.call(FetchRequest::get(&url)).await.expect("response").body.expect("body");
        let cancel = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            body.cancel(McpError::io("stopped"));
        };
        tokio::time::timeout(SOON, async { tokio::join!(body.next_chunk(), cancel) })
            .await
            .expect("the read ends")
            .0
            .ok();
        tokio::task::spawn_blocking(move || hung_up.recv_timeout(SOON).expect("the client left")).await.expect("wait");
    }

    #[tokio::test]
    async fn system_fetch_streams_so_an_endless_body_stops_at_the_bound() {
        let port = serve_once("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n", None);
        let url = format!("http://127.0.0.1:{port}/mcp");
        let mut options = McpFetchPolicyOptions::new(&url, SystemFetch::new());
        options.maximum_bytes = Some(64 * 1024);
        let policy = McpFetchPolicy::new(options).expect("policy");
        let read = async {
            let response = policy.call(FetchRequest::get(&url)).await?;
            response.read_all().await
        };
        let outcome = tokio::time::timeout(Duration::from_secs(10), read).await.expect("bounded read, no hang");
        assert_eq!(outcome.expect_err("oversized").to_string(), OVERSIZED);
    }
}
