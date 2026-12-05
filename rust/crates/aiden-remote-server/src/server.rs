//! The LAN listener: one multi-thread tokio runtime started on demand, HTTPS through
//! tokio-rustls (ring provider), dual-stack `::` with an IPv4 wildcard fallback, at most 64
//! connections, 30 s request and keep-alive timeouts, and a graceful drain.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_remote_host::HostResult;
use aiden_remote_host::util::BoxFut;
use http_body_util::BodyExt as _;
use http_body_util::combinators::BoxBody;
use hyper::body::{Bytes, Frame, Incoming};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::http::{HeaderPairs, Reply, ReplyBody};
use crate::router::{BodySource, Request, Router};

/// `AIDEN_REMOTE_MAX_CONNECTIONS`.
pub const MAX_CONNECTIONS: usize = 64;
/// `server.requestTimeout`.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// `server.keepAliveTimeout`.
pub const KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a stop waits for open responses.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(30);
/// The pause after a failed `accept()` before the loop tries again.
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(100);

type ResponseBody = BoxBody<Bytes, Box<dyn std::error::Error + Send + Sync>>;

/// Where the listener binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindMode {
    /// `::` (dual-stack), falling back to `0.0.0.0` on a host without IPv6.
    Wildcard,
    /// `127.0.0.1` only (tests).
    Loopback,
}

/// Listener options.
#[derive(Clone)]
pub struct ListenerOptions {
    /// Port (`0` picks one).
    pub port: u16,
    /// Bind mode.
    pub bind: BindMode,
    /// The TLS configuration (`aiden_remote_tls::server_config`), read at every handshake so a
    /// renewed leaf is served without restarting the listener.
    pub tls: TlsConfigCell,
    /// Connection cap.
    pub max_connections: usize,
    /// Time to read a whole request (headers and body).
    pub request_timeout: Duration,
    /// Idle time allowed between requests on one connection.
    pub keep_alive_timeout: Duration,
    /// A test seam consulted before every bind: returning an error makes that bind fail
    /// with it (tests of a host without IPv6). `None` in production.
    pub bind_refusal: Option<BindRefusal>,
}

/// See [`ListenerOptions::bind_refusal`].
pub type BindRefusal = Arc<dyn Fn(SocketAddr) -> Option<std::io::Error> + Send + Sync>;

impl ListenerOptions {
    /// The production defaults on `port`.
    pub fn new(port: u16, tls: Arc<rustls::ServerConfig>) -> Self {
        Self {
            port,
            bind: BindMode::Wildcard,
            tls: TlsConfigCell::new(tls),
            max_connections: MAX_CONNECTIONS,
            request_timeout: REQUEST_TIMEOUT,
            keep_alive_timeout: KEEP_ALIVE_TIMEOUT,
            bind_refusal: None,
        }
    }
}

/// The listener's current TLS configuration. Clones share it: [`TlsConfigCell::replace`] makes
/// every later handshake use the new configuration while open connections keep theirs (TS
/// `server.setSecureContext`).
#[derive(Clone)]
pub struct TlsConfigCell(Arc<std::sync::RwLock<Arc<rustls::ServerConfig>>>);

impl TlsConfigCell {
    /// A cell holding `config`.
    pub fn new(config: Arc<rustls::ServerConfig>) -> Self {
        Self(Arc::new(std::sync::RwLock::new(config)))
    }

    /// The configuration the next handshake uses.
    pub fn current(&self) -> Arc<rustls::ServerConfig> {
        Arc::clone(&self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    /// Serves `config` from the next handshake on.
    pub fn replace(&self, config: Arc<rustls::ServerConfig>) {
        *self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner) = config;
    }
}

/// Binds the listener: `[::]:port`, else `0.0.0.0:port`, refusing a port another process
/// holds on IPv4 loopback. Only a host without IPv6 falls back: a kernel without it refuses
/// the `::` socket (`EAFNOSUPPORT`) and one with IPv6 turned off refuses the bind
/// (`EADDRNOTAVAIL`). Any other `::` error (the port is taken, permission) is returned.
pub async fn bind(options: &ListenerOptions) -> std::io::Result<TcpListener> {
    match options.bind {
        BindMode::Loopback => bind_one(options, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), options.port)).await,
        BindMode::Wildcard => {
            // The dual-stack wildcard binds even when another process holds the port on IPv4
            // loopback, and that process would then answer local clients. Probe loopback first
            // so such a candidate is skipped (TS reserves the loopback address for the pair).
            if options.port != 0 {
                drop(bind_one(options, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), options.port)).await?);
            }
            match bind_one(options, SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), options.port)).await {
                Ok(listener) => Ok(listener),
                Err(error) if ipv6_unavailable(&error) => {
                    bind_one(options, SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), options.port)).await
                }
                Err(error) => Err(error),
            }
        }
    }
}

async fn bind_one(options: &ListenerOptions, addr: SocketAddr) -> std::io::Result<TcpListener> {
    if let Some(error) = options.bind_refusal.as_ref().and_then(|refuse| refuse(addr)) {
        return Err(error);
    }
    TcpListener::bind(addr).await
}

/// `EAFNOSUPPORT` (47 on macOS and the BSDs, 97 on Linux, 10047 on Windows) or `EADDRNOTAVAIL`.
fn ipv6_unavailable(error: &std::io::Error) -> bool {
    const EAFNOSUPPORT: i32 = if cfg!(target_os = "linux") {
        97
    } else if cfg!(windows) {
        10047
    } else {
        47
    };
    error.kind() == std::io::ErrorKind::AddrNotAvailable || error.raw_os_error() == Some(EAFNOSUPPORT)
}

/// A running listener.
pub struct RunningServer {
    /// The bound address.
    pub local_addr: SocketAddr,
    stop: CancellationToken,
    tracker: TaskTracker,
    accept: tokio::task::JoinHandle<()>,
}

impl RunningServer {
    /// Stops accepting, closes event streams and waits (bounded) for open responses.
    pub async fn stop(self, drain: Duration) {
        self.stop.cancel();
        self.accept.abort();
        // The aborted task drops the listener when it unwinds; wait for that so the port is
        // free for an immediate restart on the same endpoint.
        let _aborted = self.accept.await;
        self.tracker.close();
        let _waited = tokio::time::timeout(drain, self.tracker.wait()).await;
    }

    /// How many connections are open.
    pub fn open_connections(&self) -> usize {
        self.tracker.len()
    }
}

struct IncomingBody {
    body: Option<Incoming>,
    timeout: Duration,
}

impl BodySource for IncomingBody {
    fn read(&mut self, limit: usize) -> BoxFut<'_, HostResult<Vec<u8>>> {
        Box::pin(async move {
            let Some(mut body) = self.body.take() else { return Ok(Vec::new()) };
            let read = async {
                let mut out = Vec::new();
                while let Some(frame) = body.frame().await {
                    let frame = frame.map_err(|_| crate::http::invalid("The request body could not be read."))?;
                    if let Ok(data) = frame.into_data() {
                        if out.len() + data.len() > limit {
                            return Err(aiden_remote_host::HostError::service(
                                aiden_remote_proto::ErrorCode::PayloadTooLarge,
                                "The request body is too large.",
                                413,
                            ));
                        }
                        out.extend_from_slice(&data);
                    }
                }
                Ok(out)
            };
            tokio::time::timeout(self.timeout, read)
                .await
                .map_err(|_| crate::http::invalid("The request body timed out."))?
        })
    }
}

fn convert_request(request: hyper::Request<Incoming>, peer: SocketAddr, timeout: Duration) -> Request {
    let (parts, body) = request.into_parts();
    let mut headers = HeaderPairs::default();
    for (name, value) in &parts.headers {
        // A value that is not visible ASCII cannot satisfy any header the router reads.
        headers.push(name.as_str(), value.to_str().unwrap_or("\u{fffd}"));
    }
    let target = parts.uri.path_and_query().map_or_else(|| parts.uri.to_string(), |pq| pq.as_str().to_owned());
    Request {
        method: parts.method.as_str().to_owned(),
        target,
        headers,
        body: Box::new(IncomingBody { body: Some(body), timeout }),
        peer: Some(peer.ip()),
    }
}

fn boxed_error<E: std::error::Error + Send + Sync + 'static>(error: E) -> Box<dyn std::error::Error + Send + Sync> {
    Box::new(error)
}

/// Converts a [`Reply`] into a hyper response. A gzip body is sent without a length
/// (chunked), as Node does.
pub fn into_response(reply: Reply) -> hyper::Response<ResponseBody> {
    let mut builder = hyper::Response::builder().status(reply.status);
    for (name, value) in &reply.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let body: ResponseBody = match reply.body {
        ReplyBody::Empty => http_body_util::Empty::<Bytes>::new().map_err(|never| match never {}).boxed(),
        ReplyBody::Full(bytes) => http_body_util::Full::new(Bytes::from(bytes)).map_err(|never| match never {}).boxed(),
        ReplyBody::Gzip(bytes) => {
            let chunk: Result<Frame<Bytes>, Infallible> = Ok(Frame::data(Bytes::from(bytes)));
            http_body_util::StreamBody::new(futures_util::stream::iter([chunk])).map_err(|never| match never {}).boxed()
        }
        ReplyBody::Sse(sse) => sse.map_err(boxed_error).boxed(),
    };
    builder.body(body).unwrap_or_else(|_| {
        let mut fallback =
            hyper::Response::new(http_body_util::Empty::<Bytes>::new().map_err(|never| match never {}).boxed());
        *fallback.status_mut() = hyper::StatusCode::INTERNAL_SERVER_ERROR;
        fallback
    })
}

/// Starts serving `router` on a bound `listener` on the current runtime.
pub fn serve(router: Arc<Router>, listener: TcpListener, options: &ListenerOptions) -> std::io::Result<RunningServer> {
    let local_addr = listener.local_addr()?;
    let stop = router.deps().shutdown.clone();
    let tracker = TaskTracker::new();
    let tls = options.tls.clone();
    let slots = Arc::new(Semaphore::new(options.max_connections));
    let options = options.clone();
    let accept_stop = stop.clone();
    let accept_tracker = tracker.clone();
    let accept = tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                () = accept_stop.cancelled() => break,
                accepted = listener.accept() => accepted,
            };
            let Ok((socket, peer)) = accepted else {
                // A persistent accept error (EMFILE when descriptors run out) would otherwise
                // spin this task; back off briefly, still honouring shutdown.
                tokio::select! {
                    () = accept_stop.cancelled() => break,
                    () = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => {}
                }
                continue;
            };
            // Past the cap a connection is closed at once (`server.maxConnections`).
            let Ok(slot) = Arc::clone(&slots).try_acquire_owned() else {
                drop(socket);
                continue;
            };
            let acceptor = TlsAcceptor::from(tls.current());
            let router = Arc::clone(&router);
            let stop = accept_stop.clone();
            let options = options.clone();
            accept_tracker.spawn(async move {
                let _slot = slot;
                let Ok(Ok(tls)) = tokio::time::timeout(options.request_timeout, acceptor.accept(socket)).await else {
                    return;
                };
                let timeout = options.request_timeout;
                let service = hyper::service::service_fn(move |request: hyper::Request<Incoming>| {
                    let router = Arc::clone(&router);
                    async move {
                        let request = convert_request(request, peer, timeout);
                        let reply = router.handle(request).await;
                        Ok::<_, Infallible>(into_response(reply))
                    }
                });
                let mut builder = hyper::server::conn::http1::Builder::new();
                builder
                    .timer(TokioTimer::new())
                    .keep_alive(true)
                    .header_read_timeout(options.keep_alive_timeout.min(options.request_timeout));
                let connection = builder.serve_connection(TokioIo::new(tls), service);
                tokio::pin!(connection);
                tokio::select! {
                    _ = connection.as_mut() => {}
                    () = stop.cancelled() => {
                        connection.as_mut().graceful_shutdown();
                        let _closed = tokio::time::timeout(DRAIN_TIMEOUT, connection.as_mut()).await;
                    }
                }
            });
        }
    });
    Ok(RunningServer { local_addr, stop, tracker, accept })
}

/// The Remote runtime: one multi-thread tokio runtime whose workers are named
/// `aiden-remote`, created on first use.
#[derive(Default)]
pub struct RemoteRuntime {
    runtime: Mutex<Option<Arc<tokio::runtime::Runtime>>>,
}

impl RemoteRuntime {
    /// The runtime, started on demand.
    pub fn get(&self) -> std::io::Result<Arc<tokio::runtime::Runtime>> {
        let mut slot = self.runtime.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(runtime) = slot.as_ref() {
            return Ok(Arc::clone(runtime));
        }
        let runtime =
            Arc::new(tokio::runtime::Builder::new_multi_thread().thread_name("aiden-remote").enable_all().build()?);
        *slot = Some(Arc::clone(&runtime));
        Ok(runtime)
    }

    /// Whether the runtime was started.
    pub fn is_started(&self) -> bool {
        self.runtime.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some()
    }
}
