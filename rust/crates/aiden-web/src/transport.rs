//! Public-page transport for `web_fetch` (port of `main/services/web-fetch-transport.ts`).
//!
//! Reads one public http(s) page. Every hop resolves its name once, refuses the request when any
//! answer is not public, and connects only to the checked addresses (no rebinding between check
//! and use). Redirects are followed by hand and checked again. No cookies or credentials are
//! sent; body, time and redirect count are bounded. Blocking (ureq through `aiden-net-trust`);
//! the call runs on a worker thread so a cancel probe or the overall timeout settles it at once.

use std::fmt;
use std::io::Read;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use url::Url;

use crate::address::is_public_address;

/// Body limit.
pub const WEB_FETCH_MAX_BYTES: usize = 5 * 1024 * 1024;
/// Overall time limit.
pub const WEB_FETCH_TIMEOUT: Duration = Duration::from_millis(20_000);
/// Redirect limit.
pub const WEB_FETCH_MAX_REDIRECTS: usize = 5;
/// URL length limit (UTF-16 units, as `String.length`).
pub const WEB_FETCH_MAX_URL_CHARS: usize = 2_048;

const USER_AGENT: &str = "Mozilla/5.0 (compatible; Aiden/1.0; +https://github.com/sambitcreate/aiden-agent)";
/// Deviation: brotli is not advertised (no decoder in the one HTTP stack); gzip and deflate are.
const ACCEPT_ENCODING: &str = "gzip, deflate";
const PAGE_ACCEPT: &str = "text/html,application/xhtml+xml,text/plain;q=0.9,application/json;q=0.8,*/*;q=0.5";

/// `WebFetchErrorKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebFetchErrorKind {
    /// Not a public http(s) URL without credentials.
    InvalidUrl,
    /// Resolves to this computer or a private network.
    BlockedAddress,
    /// Not a page or text.
    UnsupportedContent,
    /// Non-2xx answer.
    HttpStatus,
    /// More than [`WEB_FETCH_MAX_REDIRECTS`].
    TooManyRedirects,
    /// Over the time limit.
    Timeout,
    /// Anything else.
    Network,
}

impl WebFetchErrorKind {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidUrl => "invalid-url",
            Self::BlockedAddress => "blocked-address",
            Self::UnsupportedContent => "unsupported-content",
            Self::HttpStatus => "http-status",
            Self::TooManyRedirects => "too-many-redirects",
            Self::Timeout => "timeout",
            Self::Network => "network",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::InvalidUrl => "Only public http and https URLs without credentials can be read.",
            Self::BlockedAddress => {
                "That address is on this computer or a private network; web_fetch reads public pages only."
            }
            Self::UnsupportedContent => "That URL is not a web page or text (for example a PDF or an image).",
            Self::HttpStatus => "The site answered with an error.",
            Self::TooManyRedirects => "The site redirected too many times.",
            Self::Timeout => "The site did not answer in time.",
            Self::Network => "The site could not be reached.",
        }
    }
}

/// `WebFetchError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebFetchError {
    /// The kind.
    pub kind: WebFetchErrorKind,
    /// The HTTP status for `http-status`.
    pub status: Option<u16>,
}

impl WebFetchError {
    /// A new error.
    pub fn new(kind: WebFetchErrorKind) -> Self {
        Self { kind, status: None }
    }

    /// The user-facing message.
    pub fn message(&self) -> String {
        match (self.kind, self.status) {
            (WebFetchErrorKind::HttpStatus, Some(status)) if status != 0 => {
                format!("The site answered with HTTP {status}.")
            }
            _ => self.kind.message().to_owned(),
        }
    }
}

impl fmt::Display for WebFetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for WebFetchError {}

/// A fetch outcome that is not a result: a transport error, or the caller's own abort reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// A [`WebFetchError`].
    Web(WebFetchError),
    /// The caller stopped the call; carries the caller's reason, not a fetch error.
    Aborted(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Web(e) => e.fmt(f),
            Self::Aborted(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for FetchError {}

impl From<WebFetchError> for FetchError {
    fn from(value: WebFetchError) -> Self {
        Self::Web(value)
    }
}

/// Name resolution seam (`dns.lookup` with `all: true`).
pub trait Lookup: Send + Sync {
    /// Every address the name has.
    fn lookup(&self, host: &str) -> std::io::Result<Vec<IpAddr>>;
}

/// The system resolver.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemLookup;

impl Lookup for SystemLookup {
    fn lookup(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
        Ok((host, 0).to_socket_addrs()?.map(|a| a.ip()).collect())
    }
}

impl<F> Lookup for F
where
    F: Fn(&str) -> std::io::Result<Vec<IpAddr>> + Send + Sync,
{
    fn lookup(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
        self(host)
    }
}

/// A cancel probe: `Some(reason)` once the caller stopped (an `AbortSignal`).
pub type CancelProbe = Arc<dyn Fn() -> Option<String> + Send + Sync>;
/// Which resolved addresses may be reached.
pub type AllowAddress = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// `WebFetchOptions`.
#[derive(Clone, Default)]
pub struct WebFetchOptions {
    /// Stop probe.
    pub cancel: Option<CancelProbe>,
    /// Overall time limit (default [`WEB_FETCH_TIMEOUT`]).
    pub timeout: Option<Duration>,
    /// Body limit (default [`WEB_FETCH_MAX_BYTES`]).
    pub max_bytes: Option<usize>,
    /// Tests only: which resolved addresses may be reached (default [`is_public_address`]).
    pub allow_address: Option<AllowAddress>,
    /// Tests only: name resolution (default [`SystemLookup`]).
    pub lookup: Option<Arc<dyn Lookup>>,
}

impl fmt::Debug for WebFetchOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebFetchOptions")
            .field("timeout", &self.timeout)
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

/// A page read as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebFetchResult {
    /// The final URL after redirects.
    pub url: String,
    /// HTTP status.
    pub status: u16,
    /// Lowercase media type without parameters.
    pub media_type: String,
    /// The decoded body.
    pub body: String,
    /// The body was cut at the byte limit.
    pub truncated: bool,
}

/// Bytes read under a media policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedBytes {
    /// The final URL.
    pub url: String,
    /// HTTP status.
    pub status: u16,
    /// Lowercase media type.
    pub media_type: String,
    /// The raw `content-type`.
    pub content_type: String,
    /// The (decompressed) body.
    pub bytes: Vec<u8>,
    /// Cut at the byte limit.
    pub truncated: bool,
}

/// A closed media policy.
#[derive(Clone)]
pub struct MediaPolicy {
    /// The `Accept` header.
    pub accept: String,
    /// Which media types may be read.
    pub readable: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl fmt::Debug for MediaPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaPolicy").field("accept", &self.accept).finish_non_exhaustive()
    }
}

const TEXT_TYPES: [&str; 12] = [
    "text/html",
    "application/xhtml+xml",
    "text/plain",
    "text/markdown",
    "text/x-markdown",
    "text/csv",
    "application/json",
    "application/ld+json",
    "application/xml",
    "text/xml",
    "application/rss+xml",
    "application/atom+xml",
];

/// `isReadableMediaType`.
pub fn is_readable_media_type(media_type: &str) -> bool {
    if TEXT_TYPES.contains(&media_type) {
        return true;
    }
    let Some(sub) = media_type.strip_prefix("application/") else { return false };
    let Some((name, suffix)) = sub.rsplit_once('+') else { return false };
    (suffix == "json" || suffix == "xml")
        && !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn has_scheme(input: &str) -> bool {
    let mut chars = input.char_indices();
    match chars.next() {
        Some((_, c)) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    for (i, c) in chars {
        if c == ':' {
            return input[i..].starts_with("://");
        }
        if !(c.is_ascii_alphanumeric() || c == '+' || c == '.' || c == '-') {
            return false;
        }
    }
    false
}

/// `normalizeWebFetchUrl`: parse and check a model-supplied URL. Bare hosts get https.
pub fn normalize_web_fetch_url(value: &str) -> Result<Url, WebFetchError> {
    let input = crate::js_trim(value);
    if input.is_empty() || utf16_len(input) > WEB_FETCH_MAX_URL_CHARS {
        return Err(WebFetchError::new(WebFetchErrorKind::InvalidUrl));
    }
    let candidate = if has_scheme(input) { input.to_owned() } else { format!("https://{input}") };
    let mut url = Url::parse(&candidate).map_err(|_| WebFetchError::new(WebFetchErrorKind::InvalidUrl))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none_or(str::is_empty)
    {
        return Err(WebFetchError::new(WebFetchErrorKind::InvalidUrl));
    }
    url.set_fragment(None);
    Ok(url)
}

/// [`normalize_web_fetch_url`] for a non-string JSON value: always `invalid-url`.
pub fn normalize_web_fetch_value(value: &aiden_json::Value) -> Result<Url, WebFetchError> {
    match value.as_str() {
        Some(s) => normalize_web_fetch_url(s),
        None => Err(WebFetchError::new(WebFetchErrorKind::InvalidUrl)),
    }
}

/// The IP literal a URL names, without brackets.
pub(crate) fn host_literal(url: &Url) -> Option<IpAddr> {
    match url.host()? {
        url::Host::Ipv4(v4) => Some(IpAddr::V4(v4)),
        url::Host::Ipv6(v6) => Some(IpAddr::V6(v6)),
        url::Host::Domain(_) => None,
    }
}

/// Literal text of an address as Node prints it (IPv4-mapped kept dotted).
pub(crate) fn address_text(ip: &IpAddr) -> String {
    ip.to_string()
}

/// A ureq resolver that hands out only the addresses already checked (also the MCP fetch
/// policy's pinned transport, so a DNS answer cannot change between the check and the connect).
#[derive(Debug)]
pub struct PinnedResolver(pub Vec<SocketAddr>);

impl ureq::unversioned::resolver::Resolver for PinnedResolver {
    fn resolve(
        &self,
        _uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let mut out =
            ureq::unversioned::resolver::ResolvedSocketAddrs::from_fn(|_| SocketAddr::from(([0, 0, 0, 0], 0)));
        for addr in self.0.iter().take(16) {
            out.push(*addr);
        }
        if out.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(out)
    }
}

/// A one-shot agent bound to the checked addresses, with redirects and status errors off.
pub(crate) fn pinned_agent(url: &Url, addrs: &[IpAddr], timeout: Duration) -> ureq::Agent {
    let port = url.port_or_known_default().unwrap_or(80);
    let sockets = addrs.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
    let config = aiden_net_trust::agent_config_for(url.as_str())
        .max_redirects(0)
        .http_status_as_error(false)
        .save_redirect_history(false)
        .timeout_global(Some(timeout))
        .build();
    ureq::Agent::with_parts(config, ureq::unversioned::transport::DefaultConnector::new(), PinnedResolver(sockets))
}

fn map_ureq(error: &ureq::Error) -> WebFetchErrorKind {
    match error {
        ureq::Error::Timeout(_) => WebFetchErrorKind::Timeout,
        ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::TimedOut => WebFetchErrorKind::Timeout,
        _ => WebFetchErrorKind::Network,
    }
}

/// Resolve a hop's host and check every answer.
pub(crate) fn checked_addresses(
    url: &Url,
    allow: &(dyn Fn(&str) -> bool + Send + Sync),
    lookup: &dyn Lookup,
) -> Result<Vec<IpAddr>, WebFetchError> {
    if let Some(literal) = host_literal(url) {
        if !allow(&address_text(&literal)) {
            return Err(WebFetchError::new(WebFetchErrorKind::BlockedAddress));
        }
        return Ok(vec![literal]);
    }
    let host = url.host_str().unwrap_or_default();
    let list = lookup.lookup(host).map_err(|_| WebFetchError::new(WebFetchErrorKind::Network))?;
    // Every answer must be public: a mixed answer could still connect privately.
    if list.is_empty() || !list.iter().all(|ip| allow(&address_text(ip))) {
        return Err(WebFetchError::new(WebFetchErrorKind::BlockedAddress));
    }
    Ok(list)
}

fn read_bounded(reader: &mut dyn Read, max_bytes: usize) -> Result<(Vec<u8>, bool), std::io::Error> {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok((bytes, false));
        }
        if bytes.len() + n > max_bytes {
            let take = max_bytes - bytes.len();
            bytes.extend_from_slice(&buf[..take]);
            return Ok((bytes, true));
        }
        bytes.extend_from_slice(&buf[..n]);
    }
}

fn run_fetch(
    target: Url,
    policy: MediaPolicy,
    allow: AllowAddress,
    lookup: Arc<dyn Lookup>,
    timeout: Duration,
    max_bytes: usize,
) -> Result<FetchedBytes, WebFetchError> {
    let mut url = normalize_web_fetch_url(target.as_str())?;
    let mut redirects = 0usize;
    loop {
        let addrs = checked_addresses(&url, allow.as_ref(), lookup.as_ref())?;
        let agent = pinned_agent(&url, &addrs, timeout);
        let response = agent
            .get(url.as_str())
            .header("User-Agent", USER_AGENT)
            .header("Accept", &policy.accept)
            .header("Accept-Encoding", ACCEPT_ENCODING)
            .header("Accept-Language", "en-US,en;q=0.9")
            .call()
            .map_err(|e| WebFetchError::new(map_ureq(&e)))?;
        let status = response.status().as_u16();
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        if (300..400).contains(&status)
            && let Some(location) = header("location").filter(|l| !l.is_empty())
        {
            if redirects >= WEB_FETCH_MAX_REDIRECTS {
                return Err(WebFetchError::new(WebFetchErrorKind::TooManyRedirects));
            }
            redirects += 1;
            let next = url.join(&location).map_err(|_| WebFetchError::new(WebFetchErrorKind::InvalidUrl))?;
            url = normalize_web_fetch_url(next.as_str())
                .map_err(|_| WebFetchError::new(WebFetchErrorKind::InvalidUrl))?;
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(WebFetchError { kind: WebFetchErrorKind::HttpStatus, status: Some(status) });
        }
        let content_type = header("content-type").unwrap_or_else(|| "text/html".to_owned());
        let media_type = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        if !(policy.readable)(&media_type) {
            return Err(WebFetchError::new(WebFetchErrorKind::UnsupportedContent));
        }
        let encoding = header("content-encoding").unwrap_or_default().trim().to_ascii_lowercase();
        let mut body = response.into_body();
        #[allow(clippy::disallowed_methods, reason = "decodes, then truncates at the page limit")]
        let raw = body.as_reader();
        let read = match encoding.as_str() {
            // ureq decodes `gzip` itself.
            "x-gzip" => read_bounded(&mut flate2::read::GzDecoder::new(raw), max_bytes),
            "deflate" => read_bounded(&mut flate2::read::ZlibDecoder::new(raw), max_bytes),
            _ => {
                let mut raw = raw;
                read_bounded(&mut raw, max_bytes)
            }
        };
        let (bytes, truncated) = read.map_err(|e| {
            let timed_out = e.kind() == std::io::ErrorKind::TimedOut
                || e.get_ref()
                    .and_then(|inner| inner.downcast_ref::<ureq::Error>())
                    .is_some_and(|u| matches!(map_ureq(u), WebFetchErrorKind::Timeout));
            WebFetchError::new(if timed_out { WebFetchErrorKind::Timeout } else { WebFetchErrorKind::Network })
        })?;
        return Ok(FetchedBytes { url: url.to_string(), status, media_type, content_type, bytes, truncated });
    }
}

/// `fetchPublicBytes`: the shared address policy and bounded reader under a closed media policy.
pub fn fetch_public_bytes(
    target: &Url,
    policy: &MediaPolicy,
    options: &WebFetchOptions,
) -> Result<FetchedBytes, FetchError> {
    let probe = options.cancel.clone();
    let timeout = options.timeout.unwrap_or(WEB_FETCH_TIMEOUT);
    let max_bytes = options.max_bytes.unwrap_or(WEB_FETCH_MAX_BYTES);
    let allow: AllowAddress = options.allow_address.clone().unwrap_or_else(|| Arc::new(is_public_address));
    let lookup: Arc<dyn Lookup> = options.lookup.clone().unwrap_or_else(|| Arc::new(SystemLookup));
    let target = target.clone();
    let policy = policy.clone();
    let outcome = crate::bounded::run_bounded("aiden-web-fetch", timeout, probe.as_ref(), move || {
        run_fetch(target, policy, allow, lookup, timeout, max_bytes)
    });
    match outcome {
        crate::bounded::Bounded::Done(Ok(value)) => Ok(value),
        crate::bounded::Bounded::Done(Err(error)) => match probe.as_ref().and_then(|p| p()) {
            // A stop wins over the failure it caused.
            Some(reason) => Err(FetchError::Aborted(reason)),
            None => Err(FetchError::Web(error)),
        },
        crate::bounded::Bounded::Aborted(reason) => Err(FetchError::Aborted(reason)),
        crate::bounded::Bounded::TimedOut => Err(FetchError::Web(WebFetchError::new(WebFetchErrorKind::Timeout))),
        crate::bounded::Bounded::Lost => Err(FetchError::Web(WebFetchError::new(WebFetchErrorKind::Network))),
    }
}

/// `fetchPublicPage`: one public page as text.
pub fn fetch_public_page(target: &Url, options: &WebFetchOptions) -> Result<WebFetchResult, FetchError> {
    let policy = MediaPolicy { accept: PAGE_ACCEPT.to_owned(), readable: Arc::new(is_readable_media_type) };
    let fetched = fetch_public_bytes(target, &policy, options)?;
    let body = crate::charset::decode(&fetched.bytes, &fetched.content_type);
    Ok(WebFetchResult {
        url: fetched.url,
        status: fetched.status,
        media_type: fetched.media_type,
        body,
        truncated: fetched.truncated,
    })
}
