//! The one HTTP seam of image generation: a `fetch` that never follows a redirect, stops with its
//! signal and hands the body over in pieces, so every read can be bounded before it is parsed.

use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;

use aiden_core::EnvSnapshot;
use async_trait::async_trait;
use futures_util::StreamExt as _;
use futures_util::stream::BoxStream;
use tokio::sync::{mpsc, oneshot};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport};

use crate::abort::AbortSignal;

const READ_CHUNK: usize = 64 * 1024;
/// Above every adapter's own limit: only a guard against a worker thread stuck on a dead peer.
const WORKER_LIMIT: Duration = Duration::from_secs(11 * 60);

/// What a request sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchBody {
    /// No body.
    Empty,
    /// JSON text; the caller sets `content-type`.
    Text(String),
    /// One file as `multipart/form-data`.
    File {
        /// The form field.
        field: &'static str,
        /// The file name.
        file_name: String,
        /// The file's media type.
        content_type: String,
        /// The file.
        bytes: Vec<u8>,
    },
}

/// One request. Redirects are always errors.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    /// The method, upper case.
    pub method: &'static str,
    /// The absolute address.
    pub url: String,
    /// Header names in lower case, with their values.
    pub headers: Vec<(&'static str, String)>,
    /// The body.
    pub body: FetchBody,
    /// Stops the request and its body.
    pub signal: AbortSignal,
}

impl FetchRequest {
    /// A GET.
    pub fn get(url: impl Into<String>, signal: &AbortSignal) -> Self {
        Self { method: "GET", url: url.into(), headers: Vec::new(), body: FetchBody::Empty, signal: signal.clone() }
    }

    /// Any other method.
    pub fn new(method: &'static str, url: impl Into<String>, body: FetchBody, signal: &AbortSignal) -> Self {
        Self { method, url: url.into(), headers: Vec::new(), body, signal: signal.clone() }
    }

    /// Add a header.
    #[must_use]
    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

/// Why no usable response came back.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    /// The request's signal was raised.
    #[error("This operation was aborted")]
    Aborted,
    /// The peer could not be reached, broke off, or redirected.
    #[error("{0}")]
    Network(String),
}

/// Why a body could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyError {
    /// Declared or streamed size is over the budget.
    TooLarge,
    /// There is no body.
    Missing,
    /// The read stopped early.
    Fetch(FetchError),
}

/// A response whose body has not been read.
pub struct FetchResponse {
    /// The status code.
    pub status: u16,
    /// Header names in lower case, with their values.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Option<BoxStream<'static, Result<Vec<u8>, FetchError>>>,
}

impl std::fmt::Debug for FetchResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchResponse").field("status", &self.status).finish_non_exhaustive()
    }
}

impl FetchResponse {
    /// A response over bytes already in memory.
    pub fn from_bytes(status: u16, headers: Vec<(String, String)>, bytes: Vec<u8>) -> Self {
        Self { status, headers, body: Some(futures_util::stream::iter([Ok(bytes)]).boxed()) }
    }

    /// `response.ok`.
    pub const fn ok(&self) -> bool {
        self.status >= 200 && self.status < 300
    }

    /// The value of the header named `name` (lower case).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(header, _)| header == name).map(|(_, value)| value.as_str())
    }

    /// `readBoundedBody`: the whole body, or an error as soon as it is known to be over
    /// `max_bytes`. The source is dropped on every path.
    pub async fn read_bounded(self, max_bytes: usize, signal: &AbortSignal) -> Result<Vec<u8>, BodyError> {
        let declared = self.header("content-length").and_then(|value| value.trim().parse::<u64>().ok());
        if declared.is_some_and(|size| size > max_bytes as u64) {
            return Err(BodyError::TooLarge);
        }
        let mut body = self.body.ok_or(BodyError::Missing)?;
        let mut bytes = Vec::new();
        loop {
            let chunk = signal.race(body.next()).await.map_err(|_| BodyError::Fetch(FetchError::Aborted))?;
            let Some(chunk) = chunk else { return Ok(bytes) };
            let chunk = chunk.map_err(BodyError::Fetch)?;
            if bytes.len().saturating_add(chunk.len()) > max_bytes {
                return Err(BodyError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
    }
}

/// `fetch(url, { redirect: "error", signal })`.
#[async_trait]
pub trait ImageFetch: Send + Sync {
    /// Send `request`.
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError>;
}

/// `fetch`, answered by the signal even when the implementation does not watch it.
pub(crate) async fn send(fetch: &dyn ImageFetch, request: FetchRequest) -> Result<FetchResponse, FetchError> {
    let signal = request.signal.clone();
    signal.race(fetch.fetch(request)).await.map_err(|_| FetchError::Aborted)?
}

/// The app's fetch: `ureq` on a worker thread, with the system trust roots.
#[derive(Debug, Clone, Copy, Default)]
pub struct NetImageFetch;

impl NetImageFetch {
    /// The fetch as a shared seam.
    pub fn shared() -> Arc<dyn ImageFetch> {
        Arc::new(Self)
    }
}

const BOUNDARY: &str = "----aiden-image-form-7f1c0b6e2d5a4c93";

/// `FormData` with one file, encoded.
fn multipart(field: &str, file_name: &str, content_type: &str, bytes: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "--{BOUNDARY}\r\ncontent-disposition: form-data; name=\"{field}\"; filename=\"{file_name}\"\r\ncontent-type: {content_type}\r\n\r\n"
    )
    .into_bytes();
    out.extend_from_slice(bytes);
    out.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    out
}

/// How soon an aborted request's connection closes.
const ABORT_CHECK: Duration = Duration::from_millis(50);

/// The default connections, closed once the request's signal is raised: a provider must see that
/// nobody waits for a paid answer any more.
#[derive(Debug)]
struct AbortableConnector {
    inner: DefaultConnector,
    signal: AbortSignal,
}

impl Connector for AbortableConnector {
    type Out = AbortableTransport;

    fn connect(&self, details: &ConnectionDetails<'_>, chained: Option<()>) -> Result<Option<Self::Out>, ureq::Error> {
        let inner = self.inner.connect(details, chained)?;
        Ok(inner.map(|inner| AbortableTransport { inner, signal: self.signal.clone() }))
    }
}

#[derive(Debug)]
struct AbortableTransport {
    inner: Box<dyn Transport>,
    signal: AbortSignal,
}

impl AbortableTransport {
    fn check(&self) -> Result<(), ureq::Error> {
        let aborted = || std::io::Error::new(std::io::ErrorKind::ConnectionAborted, "The request was aborted.");
        self.signal.check().map_err(|_| ureq::Error::Io(aborted()))
    }
}

impl Transport for AbortableTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.check()?;
        self.inner.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let mut left = *timeout.after;
        loop {
            self.check()?;
            let slice = left.min(ABORT_CHECK);
            match self.inner.await_input(NextTimeout { after: slice.into(), ..timeout }) {
                Err(ureq::Error::Timeout(_)) if left > slice => left -= slice,
                answer => return answer,
            }
        }
    }

    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

fn call(request: &FetchRequest) -> Result<ureq::http::Response<ureq::Body>, FetchError> {
    let network = |error: String| FetchError::Network(error);
    let config = aiden_net_trust::agent_config_for(&request.url)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_global(Some(WORKER_LIMIT))
        .build();
    let connector = AbortableConnector { inner: DefaultConnector::new(), signal: request.signal.clone() };
    let agent = ureq::Agent::with_parts(config, connector, DefaultResolver::default());
    let mut builder = ureq::http::Request::builder().method(request.method).uri(&request.url);
    for (name, value) in &request.headers {
        builder = builder.header(*name, value.as_str());
    }
    let body = match &request.body {
        FetchBody::Empty => None,
        FetchBody::Text(text) => Some(text.clone().into_bytes()),
        FetchBody::File { field, file_name, content_type, bytes } => {
            builder = builder.header("content-type", format!("multipart/form-data; boundary={BOUNDARY}"));
            Some(multipart(field, file_name, content_type, bytes))
        }
    };
    let response = match body {
        None => agent.run(builder.body(()).map_err(|error| network(error.to_string()))?),
        Some(body) => agent.run(builder.body(body).map_err(|error| network(error.to_string()))?),
    }
    .map_err(|error| network(error.to_string()))?;
    if response.status().is_redirection() {
        return Err(FetchError::Network("unexpected redirect".to_owned()));
    }
    Ok(response)
}

fn work(
    request: &FetchRequest,
    head: oneshot::Sender<Result<FetchResponse, FetchError>>,
    chunks: &mpsc::Sender<Result<Vec<u8>, FetchError>>,
    body: BoxStream<'static, Result<Vec<u8>, FetchError>>,
) {
    let response = match call(request) {
        Ok(response) => response,
        Err(error) => {
            // The caller may have stopped waiting; nothing is left to tell.
            head.send(Err(error)).ok();
            return;
        }
    };
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| Some((name.as_str().to_ascii_lowercase(), value.to_str().ok()?.to_owned())))
        .collect();
    let status = response.status().as_u16();
    if head.send(Ok(FetchResponse { status, headers, body: Some(body) })).is_err() {
        return;
    }
    #[allow(clippy::disallowed_methods, reason = "streams chunks to the bounded consumer")]
    let mut reader = response.into_body().into_reader();
    let mut buffer = vec![0_u8; READ_CHUNK];
    loop {
        let item = match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(read) => Ok(buffer.get(..read).unwrap_or_default().to_vec()),
            Err(error) => Err(FetchError::Network(error.to_string())),
        };
        let last = item.is_err();
        if chunks.blocking_send(item).is_err() || last {
            return;
        }
    }
}

#[async_trait]
impl ImageFetch for NetImageFetch {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
        request.signal.check().map_err(|_| FetchError::Aborted)?;
        let signal = request.signal.clone();
        let (head, answer) = oneshot::channel();
        let (chunks, received) = mpsc::channel(8);
        let body = futures_util::stream::unfold(received, |mut received| async move {
            received.recv().await.map(|item| (item, received))
        })
        .boxed();
        std::thread::Builder::new()
            .name("aiden-image-fetch".to_owned())
            .spawn(move || work(&request, head, &chunks, body))
            .map_err(|error| FetchError::Network(error.to_string()))?;
        let answer = signal.race(answer).await.map_err(|_| FetchError::Aborted)?;
        answer.map_err(|_| FetchError::Network("The request ended without a response.".to_owned()))?
    }
}

/// The E2E fixture's variable: a loopback origin that stands in for [`OPENROUTER_ORIGIN`].
pub const OPENROUTER_REDIRECT_VAR: &str = "AIDEN_E2E_OPENROUTER_REDIRECT_ORIGIN";
/// The only origin a test may redirect.
pub const OPENROUTER_ORIGIN: &str = "https://openrouter.ai";

/// `loopbackOrigin` of the E2E bootstrap: `value` as `http://127.0.0.1:<port>` or
/// `http://[::1]:<port>`, or `None` for anything else, so a redirect can never leave the computer.
pub fn loopback_origin(value: &str) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    let bare = url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    (url.scheme() == "http" && loopback && bare && url.port().is_some()).then(|| url.origin().ascii_serialization())
}

/// Tests only: sends [`OPENROUTER_ORIGIN`] requests to a loopback fake; every other request is left
/// alone.
pub struct OpenRouterRedirect {
    inner: Arc<dyn ImageFetch>,
    origin: String,
}

impl OpenRouterRedirect {
    /// `inner`, redirected when `env` names a loopback origin in [`OPENROUTER_REDIRECT_VAR`]. Release
    /// builds ignore the variable.
    pub fn from_env(env: &EnvSnapshot, inner: Arc<dyn ImageFetch>) -> Arc<dyn ImageFetch> {
        match env.get(OPENROUTER_REDIRECT_VAR).filter(|_| cfg!(debug_assertions)).and_then(loopback_origin) {
            Some(origin) => Arc::new(Self { inner, origin }),
            None => inner,
        }
    }
}

#[async_trait]
impl ImageFetch for OpenRouterRedirect {
    async fn fetch(&self, mut request: FetchRequest) -> Result<FetchResponse, FetchError> {
        if let Some(rest) = request.url.strip_prefix(OPENROUTER_ORIGIN)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            request.url = format!("{}{rest}", self.origin);
        }
        self.inner.fetch(request).await
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;
    use crate::abort::AbortController;

    #[tokio::test]
    async fn an_aborted_request_closes_its_connection_while_the_provider_is_still_silent() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a loopback port");
        let address = listener.local_addr().expect("its address");
        let (arrived, arrival) = oneshot::channel();
        let provider = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("the request");
            stream.set_read_timeout(Some(Duration::from_secs(20))).expect("a bound for a failing test");
            let mut head = Vec::new();
            let mut byte = [0_u8];
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).expect("the request head");
                head.extend_from_slice(&byte);
            }
            arrived.send(()).expect("the test waits");
            // Never answered: the end of the stream is the client's own close.
            stream.read(&mut byte).map_err(|error| error.kind())
        });
        let controller = AbortController::new();
        let request = FetchRequest::get(format!("http://{address}/slow"), &controller.signal());
        let sent = tokio::spawn(async move { NetImageFetch.fetch(request).await });
        arrival.await.expect("the request arrived");
        controller.abort();
        assert!(matches!(sent.await.expect("the task ends"), Err(FetchError::Aborted)));
        let closed = tokio::task::spawn_blocking(move || provider.join()).await.expect("joined").expect("no panic");
        assert_eq!(closed, Ok(0), "the provider sees the connection end");
    }
}
