//! The HTTP seam every OAuth request goes through: discovery, registration, the code exchange,
//! token refresh, and the configured metadata document. Production uses `ureq` from
//! `aiden-net-trust`; tests inject a fake and a loopback server. Redirects are never followed by
//! the client: the OAuth code decides which hops are same-origin and which headers travel.

use std::time::Duration;

use crate::client::McpOAuthFailure;

/// `MCP response exceeded the transport limit.`
pub const TRANSPORT_LIMIT_EXCEEDED: &str = "MCP response exceeded the transport limit.";
/// The default response cap (`MAX_MCP_RESPONSE_BYTES` is 8 MiB; OAuth documents are far smaller).
pub const DEFAULT_MAX_BYTES: usize = 8 * 1024 * 1024;

/// `GET` or `POST`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    /// GET.
    Get,
    /// POST.
    Post,
}

/// One request.
#[derive(Debug, Clone)]
pub struct HttpRequest {
    /// Method.
    pub method: HttpMethod,
    /// Absolute URL.
    pub url: String,
    /// Request headers, in order.
    pub headers: Vec<(String, String)>,
    /// Request body.
    pub body: Option<Vec<u8>>,
    /// How long the request may take.
    pub timeout: Duration,
    /// Response cap; a longer body is truncated and flagged.
    pub max_bytes: usize,
}

impl HttpRequest {
    /// A `GET`.
    pub fn get(url: &str) -> Self {
        Self {
            method: HttpMethod::Get,
            url: url.to_owned(),
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_secs(30),
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }

    /// A `POST` with `body`.
    pub fn post(url: &str, body: impl Into<Vec<u8>>) -> Self {
        Self { method: HttpMethod::Post, body: Some(body.into()), ..Self::get(url) }
    }

    /// Add a header.
    #[must_use]
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Replace the timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Replace the response cap.
    #[must_use]
    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }
}

/// One response.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    /// Status code.
    pub status: u16,
    /// Response headers, names lowercased.
    pub headers: Vec<(String, String)>,
    /// The body, at most `max_bytes`.
    pub body: Vec<u8>,
    /// The body was longer than `max_bytes` and was cut.
    pub truncated: bool,
}

impl HttpResponse {
    /// A JSON response for fakes.
    pub fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body: body.as_bytes().to_vec(),
            truncated: false,
        }
    }

    /// The first header named `name` (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers.iter().find(|(key, _)| *key == name).map(|(_, value)| value.as_str())
    }

    /// The body as UTF-8 (lossy).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// The injected HTTP client.
pub trait HttpClient: Send + Sync {
    /// Send one request; a network failure is an OAuth failure naming the host.
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, McpOAuthFailure>;
}

/// Whether a failure is a network failure (the server could not be reached) rather than an HTTP
/// answer. The sign-in reports those by host and cause.
pub fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|url| match (url.host_str(), url.port_or_known_default()) {
            (Some(host), Some(port)) if url.port().is_some() => Some(format!("{host}:{port}")),
            (Some(host), _) => Some(host.to_owned()),
            _ => None,
        })
        .unwrap_or_else(|| url.to_owned())
}

/// The production client: the service's own fetch policy (`aiden_mcp::fetch_policy`), so every
/// OAuth request gets the DNS/socket address checks, pinned addresses, bounded bodies and the
/// sign-in deadline the remote MCP transport uses. There is no second policy here.
pub struct UreqHttp {
    policy: std::sync::Arc<aiden_mcp::fetch_policy::McpFetchPolicy>,
    service_header_names: Vec<String>,
}

impl std::fmt::Debug for UreqHttp {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("UreqHttp").finish_non_exhaustive()
    }
}

impl UreqHttp {
    /// A client for `service_url` (the MCP endpoint whose origin headers and authority it shares).
    pub fn new(service_url: impl Into<String>) -> Result<Self, McpOAuthFailure> {
        Self::with_service_headers(service_url, std::collections::BTreeMap::new())
    }

    /// A client whose policy sends `service_headers` to the service origin only: a metadata or
    /// token request that redirects or leaves the origin never carries them, exactly as the
    /// transport's policy treats them.
    pub fn with_service_headers(
        service_url: impl Into<String>,
        service_headers: std::collections::BTreeMap<String, String>,
    ) -> Result<Self, McpOAuthFailure> {
        let mut options = aiden_mcp::fetch_policy::McpFetchPolicyOptions::new(
            service_url,
            aiden_mcp::fetch_policy::SystemFetch::new(),
        );
        options.service_headers = aiden_mcp::fetch_policy::FetchHeaders::from_pairs(
            service_headers.iter().map(|(name, value)| (name.clone(), value.clone())),
        );
        let policy = aiden_mcp::fetch_policy::McpFetchPolicy::new(options)
            .map_err(|error| McpOAuthFailure::plain(error.message()))?;
        Ok(Self { policy, service_header_names: service_headers.keys().cloned().collect() })
    }
}

impl HttpClient for UreqHttp {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, McpOAuthFailure> {
        let mut fetch = match request.method {
            HttpMethod::Get => aiden_mcp::fetch_policy::FetchRequest::get(&request.url),
            HttpMethod::Post => {
                aiden_mcp::fetch_policy::FetchRequest::post(&request.url, request.body.clone().unwrap_or_default())
            }
        };
        for (name, value) in &request.headers {
            // Service headers are the policy's: it sends them on the service origin and never on a
            // redirect hop, so they are not request headers here.
            if self.service_header_names.iter().any(|service| service.eq_ignore_ascii_case(name)) {
                continue;
            }
            fetch.headers.set(name.as_str(), value.as_str());
        }
        let answered = crate::rt::block_on_alone(async {
            let response = self.policy.call(fetch).await?;
            let status = response.status;
            let headers = response.headers.entries().iter();
            let headers = headers.map(|(name, value)| (name.to_ascii_lowercase(), value.clone())).collect();
            Ok::<_, aiden_mcp::rpc::McpError>((status, headers, response.read_all().await?))
        });
        let (status, headers, mut body) = answered.map_err(|error| McpOAuthFailure::network(error.message()))?;
        // The document's own cap is smaller than the policy's (64 KiB metadata documents): a
        // longer body is cut and flagged, as the transport's own reader did.
        let truncated = body.len() > request.max_bytes;
        if truncated {
            body.truncate(request.max_bytes);
        }
        Ok(HttpResponse { status, headers, body, truncated })
    }
}
