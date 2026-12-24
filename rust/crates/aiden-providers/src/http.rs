//! The HTTP seam every provider request goes through. Production uses [`UreqFetch`] (no
//! redirects, bounded body, the app's trust store); tests inject a fake. Nothing here runs on
//! its own: callers decide when to fetch.

use std::time::Duration;

/// One request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    /// `GET` or `POST`.
    pub method: &'static str,
    /// Absolute URL.
    pub url: String,
    /// Headers in insertion order.
    pub headers: Vec<(String, String)>,
    /// JSON body.
    pub body: Option<String>,
    /// Give up after this long.
    pub timeout_ms: u64,
    /// Refuse a body larger than this.
    pub max_bytes: usize,
    /// `redirect` (`"error"` for a credential-bearing catalog request).
    pub redirect: Option<&'static str>,
}

impl FetchRequest {
    /// A GET.
    pub fn get(url: impl Into<String>, headers: Vec<(String, String)>, timeout_ms: u64, max_bytes: usize) -> Self {
        Self { method: "GET", url: url.into(), headers, body: None, timeout_ms, max_bytes, redirect: None }
    }
}

/// A response. Redirects are never followed; a 3xx comes back as is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FetchResponse {
    /// Status.
    pub status: u16,
    /// Headers (lower-case names).
    pub headers: Vec<(String, String)>,
    /// Body bytes (at most `max_bytes`).
    pub body: Vec<u8>,
}

impl FetchResponse {
    /// A JSON response.
    pub fn json(status: u16, body: &str) -> Self {
        Self { status, headers: Vec::new(), body: body.as_bytes().to_vec() }
    }
    /// A header value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Why a fetch failed. Messages never carry request headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// The body exceeded `max_bytes`.
    TooLarge,
    /// The timeout passed.
    Timeout,
    /// The caller cancelled.
    Cancelled,
    /// Anything else (DNS, TLS, reset). The detail is for logs only.
    Transport(String),
}

/// The fetch seam.
pub trait HttpFetch: Send + Sync {
    /// Send one request.
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError>;
}

/// `ureq` with the app's trust store, no redirects, and a bounded body.
#[derive(Debug, Default, Clone, Copy)]
pub struct UreqFetch;

impl HttpFetch for UreqFetch {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        let agent: ureq::Agent = aiden_net_trust::agent_config_for(&request.url)
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_millis(request.timeout_ms)))
            .build()
            .into();
        let result = match (request.method, &request.body) {
            ("POST", body) => {
                let mut builder = agent.post(&request.url);
                for (name, value) in &request.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                builder.send(body.as_deref().unwrap_or("").as_bytes())
            }
            _ => {
                let mut builder = agent.get(&request.url);
                for (name, value) in &request.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                builder.call()
            }
        };
        let mut response = result.map_err(|e| match e {
            ureq::Error::Timeout(_) => FetchError::Timeout,
            other => FetchError::Transport(other.to_string()),
        })?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(n, v)| v.to_str().ok().map(|v| (n.as_str().to_ascii_lowercase(), v.to_owned())))
            .collect();
        let body = aiden_net_trust::read_bounded_body(response.body_mut(), request.max_bytes).map_err(|e| match e {
            aiden_net_trust::BoundedBodyError::TooLarge => FetchError::TooLarge,
            aiden_net_trust::BoundedBodyError::Stopped => FetchError::Cancelled,
            aiden_net_trust::BoundedBodyError::Read(err) if err.kind() == std::io::ErrorKind::TimedOut => {
                FetchError::Timeout
            }
            aiden_net_trust::BoundedBodyError::Read(err) => FetchError::Transport(err.to_string()),
        })?;
        Ok(FetchResponse { status, headers, body })
    }
}
