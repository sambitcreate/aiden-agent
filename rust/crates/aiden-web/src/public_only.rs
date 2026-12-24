//! The fetch a watch checks with (port of `main/services/public-only-fetch.ts`).
//!
//! It connects only to public addresses: the name is resolved once per request, the request is
//! refused before connecting when any answer is private, and the socket connects to the checked
//! address (no DNS rebinding between check and use). An IP literal is checked without a lookup.

use std::fmt;
use std::io::Read;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use url::Url;

use crate::address::is_private_ip_address;
use crate::transport::{Lookup, SystemLookup, address_text, host_literal, pinned_agent};

/// Who proposed the watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PublicOnlyFetchSurface {
    /// A watch Aiden proposed.
    #[default]
    Task,
    /// A watch a Bot proposed.
    Bot,
}

/// A failed watch fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicOnlyError {
    /// `WatchAddressRefused`: the address is private; the message is user-facing.
    Refused(String),
    /// Any other failure (network, unexpected status, bad URL).
    Failed(String),
}

impl fmt::Display for PublicOnlyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(m) | Self::Failed(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for PublicOnlyError {}

/// A watch response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicOnlyResponse {
    /// Status (200..=599).
    pub status: u16,
    /// Headers in order (lowercase names).
    pub headers: Vec<(String, String)>,
    /// The body (empty for 204/205/304).
    pub body: Vec<u8>,
}

impl PublicOnlyResponse {
    /// The body as UTF-8 text.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// `createPublicOnlyFetch`.
#[derive(Clone)]
pub struct PublicOnlyFetch {
    resolve: Arc<dyn Lookup>,
    is_private: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    surface: PublicOnlyFetchSurface,
    timeout: Duration,
    max_bytes: usize,
}

impl fmt::Debug for PublicOnlyFetch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PublicOnlyFetch").field("surface", &self.surface).finish_non_exhaustive()
    }
}

/// The refusal for a host.
pub fn refused_message(host: &str, surface: PublicOnlyFetchSurface) -> String {
    match surface {
        PublicOnlyFetchSurface::Bot => format!(
            "{host} points at this computer or a private network, which requires your approval. Edit it in the Bot's profile and approve this address to watch it."
        ),
        PublicOnlyFetchSurface::Task => format!(
            "{host} points at this computer or a private network, which a watch Aiden proposed can't check. Set it up yourself in the task editor to watch it."
        ),
    }
}

impl PublicOnlyFetch {
    /// The production fetch with system DNS.
    pub fn new(surface: PublicOnlyFetchSurface) -> Self {
        Self {
            resolve: Arc::new(SystemLookup),
            is_private: Arc::new(is_private_ip_address),
            surface,
            timeout: Duration::from_secs(30),
            max_bytes: 1024 * 1024,
        }
    }

    /// Replace name resolution.
    pub fn with_resolve(mut self, resolve: Arc<dyn Lookup>) -> Self {
        self.resolve = resolve;
        self
    }

    /// Replace the private-address test.
    pub fn with_is_private(mut self, is_private: Arc<dyn Fn(&str) -> bool + Send + Sync>) -> Self {
        self.is_private = is_private;
        self
    }

    /// Set the request time limit.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// `GET url` with `accept: */*`, no redirects followed.
    pub fn get(&self, url: &str) -> Result<PublicOnlyResponse, PublicOnlyError> {
        let target = Url::parse(url).map_err(|e| PublicOnlyError::Failed(e.to_string()))?;
        let host = match target.port() {
            Some(port) => format!("{}:{port}", target.host_str().unwrap_or_default()),
            None => target.host_str().unwrap_or_default().to_owned(),
        };
        let addrs: Vec<IpAddr> = if let Some(literal) = host_literal(&target) {
            if (self.is_private)(&address_text(&literal)) {
                return Err(PublicOnlyError::Refused(refused_message(&host, self.surface)));
            }
            vec![literal]
        } else {
            let hostname = target.host_str().unwrap_or_default();
            let list = self.resolve.lookup(hostname).map_err(|e| PublicOnlyError::Failed(e.to_string()))?;
            if list.is_empty() || list.iter().any(|ip| (self.is_private)(&address_text(ip))) {
                return Err(PublicOnlyError::Refused(refused_message(hostname, self.surface)));
            }
            list
        };
        let agent = pinned_agent(&target, &addrs, self.timeout);
        let mut response = agent
            .get(target.as_str())
            .header("accept", "*/*")
            .call()
            .map_err(|e| PublicOnlyError::Failed(e.to_string()))?;
        let status = response.status().as_u16();
        if !(200..=599).contains(&status) {
            return Err(PublicOnlyError::Failed(format!("Unexpected status {status}.")));
        }
        let headers = response
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_owned(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
            .collect();
        let mut body = Vec::new();
        if !matches!(status, 204 | 205 | 304) {
            #[allow(clippy::disallowed_methods, reason = "keeps the first `max_bytes` instead of refusing")]
            let reader = response.body_mut().as_reader();
            reader
                .take(self.max_bytes as u64)
                .read_to_end(&mut body)
                .map_err(|e| PublicOnlyError::Failed(e.to_string()))?;
        }
        Ok(PublicOnlyResponse { status, headers, body })
    }
}
