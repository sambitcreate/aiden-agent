//! The LAN listener: one multi-thread tokio runtime started on demand, HTTPS through
//! tokio-rustls (ring provider), dual-stack `::` with an IPv4 wildcard fallback, at most 64
//! connections, 30 s for a request, 95 s for an idle connection, and a short graceful drain.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
use crate::router::{Request, Router};

mod connection;

use connection::{AnswerBody, Answering, ConnectionWatch, IncomingBody, WatchedIo};

/// `AIDEN_REMOTE_MAX_CONNECTIONS`.
pub const MAX_CONNECTIONS: usize = 64;
/// `server.requestTimeout`.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// `HTTP_KEEP_ALIVE_TIMEOUT_MS`: longer than the 90 s Tailscale Serve keeps an idle connection, so
/// that it never sends a request on one Aiden has just closed.
pub const KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(95);
/// `UPLOAD_STALL_TIMEOUT_MS`: how long a signed-in upload may go without a new byte.
pub const UPLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// `DEFAULT_SERVER_DRAIN_GRACE_MS`: how long a stop waits for open responses.
pub const DRAIN_TIMEOUT: Duration = Duration::from_millis(3_500);
/// How long a saved port may stay taken before it counts as another program's: a child process that
/// starts just as this computer's own listener closes keeps the port for a few milliseconds.
pub const SAVED_PORT_WAIT: Duration = Duration::from_secs(1);
/// The pause between two tries for such a port.
const PORT_RETRY: Duration = Duration::from_millis(10);
/// The pause after a failed `accept()` before the loop tries again.
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(100);

/// The first keepalive probe goes out after this much silence (`SOCKET_KEEPALIVE_MS`).
const SOCKET_KEEPALIVE: Duration = Duration::from_secs(30);

/// Lets the system notice a phone that went to sleep or changed networks: that one never says so, and
/// its place among the connections would stay taken.
fn keep_alive(socket: &tokio::net::TcpStream) -> rustix::io::Result<()> {
    rustix::net::sockopt::set_tcp_keepidle(socket, SOCKET_KEEPALIVE)?;
    rustix::net::sockopt::set_socket_keepalive(socket, true)
}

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
    /// How long to keep trying a port that is taken.
    pub port_wait: Duration,
    /// The TLS configuration (`aiden_remote_tls::server_config`), read at every handshake so a
    /// renewed leaf is served without restarting the listener.
    pub tls: TlsConfigCell,
    /// Connection cap.
    pub max_connections: usize,
    /// Time for a request head from its first byte, and for a whole body.
    pub request_timeout: Duration,
    /// Time without a new byte for an upload whose route let it take longer.
    pub upload_stall_timeout: Duration,
    /// Idle time allowed between requests on one connection.
    pub keep_alive_timeout: Duration,
    /// A test seam consulted before every bind: returning an error makes that bind fail
    /// with it (tests of a host without IPv6). `None` in production.
    pub bind_refusal: Option<BindRefusal>,
    /// Serve plain HTTP: the loopback companion Tailscale Serve proxies to (TS
    /// `createHttpServer` on `127.0.0.1:<lanPort + 1>`). `false` serves TLS.
    pub plaintext: bool,
    /// Whether this transport currently serves (TS checks the live connection mode on every
    /// connection and request): a refused connection is closed at once and a refused request
    /// answers an empty 404. `None` always serves.
    pub admit: Option<Admit>,
    /// Tailscale Serve strips the public API prefix before proxying, so a request whose target
    /// lacks `/api/aiden/v1` is routed as if it had it (TS `acceptStrippedBasePath`).
    pub accept_stripped_base_path: bool,
}

/// See [`ListenerOptions::admit`].
pub type Admit = Arc<dyn Fn() -> bool + Send + Sync>;

/// See [`ListenerOptions::bind_refusal`].
pub type BindRefusal = Arc<dyn Fn(SocketAddr) -> Option<std::io::Error> + Send + Sync>;

impl ListenerOptions {
    /// The production defaults on `port`.
    pub fn new(port: u16, tls: Arc<rustls::ServerConfig>) -> Self {
        Self {
            port,
            bind: BindMode::Wildcard,
            port_wait: Duration::ZERO,
            tls: TlsConfigCell::new(tls),
            max_connections: MAX_CONNECTIONS,
            request_timeout: REQUEST_TIMEOUT,
            upload_stall_timeout: UPLOAD_STALL_TIMEOUT,
            keep_alive_timeout: KEEP_ALIVE_TIMEOUT,
            bind_refusal: None,
            plaintext: false,
            admit: None,
            accept_stripped_base_path: false,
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
    let mut tries_left = options.port_wait.as_millis() / PORT_RETRY.as_millis();
    loop {
        match aiden_core::spawn_lock::bind_nonblocking(addr).and_then(TcpListener::from_std) {
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse && tries_left > 0 => {
                tries_left -= 1;
                tokio::time::sleep(PORT_RETRY).await;
            }
            bound => return bound,
        }
    }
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
    /// Cancelled when the time for open responses is over.
    force: CancellationToken,
    tracker: TaskTracker,
    accept: tokio::task::JoinHandle<()>,
    connections: ConnectionGeneration,
}

/// The live generation of accepted connections. [`ConnectionGeneration::revoke`] cancels only the
/// sockets accepted so far: new connections use the fresh token.
#[derive(Clone)]
struct ConnectionGeneration(Arc<Mutex<CancellationToken>>);

impl ConnectionGeneration {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(CancellationToken::new())))
    }

    fn current(&self) -> CancellationToken {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn revoke(&self) {
        let mut generation = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        generation.cancel();
        *generation = CancellationToken::new();
    }
}

impl RunningServer {
    /// Stops accepting, closes event streams and idle connections, waits up to `drain` for open
    /// responses and then closes what is left.
    pub async fn stop(self, drain: Duration) {
        self.stop.cancel();
        self.accept.abort();
        // The aborted task drops the listener when it unwinds; wait for that so the port is
        // free for an immediate restart on the same endpoint.
        let _aborted = self.accept.await;
        self.tracker.close();
        if tokio::time::timeout(drain, self.tracker.wait()).await.is_err() {
            self.force.cancel();
        }
    }

    /// Drops every connection accepted so far (TS `destroyConnections`): the transport itself
    /// keeps its lease and accepts again once it serves.
    pub fn disconnect_connections(&self) {
        self.connections.revoke();
    }

    /// How many connections are open.
    pub fn open_connections(&self) -> usize {
        self.tracker.len()
    }
}

fn convert_request(
    request: hyper::Request<Incoming>,
    peer: SocketAddr,
    options: &ListenerOptions,
    answering: Arc<Answering>,
) -> Request {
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
        body: Box::new(IncomingBody::new(body, options, answering)),
        peer: Some(peer.ip()),
        tailscale: false,
        aborted: None,
        abort: None,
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
        ReplyBody::HostFeed(feed) => feed.map_err(boxed_error).boxed(),
        ReplyBody::SimulatorStream(stream) => stream.map_err(boxed_error).boxed(),
        ReplyBody::SimulatorUpgrade(_) => {
            // Handled before into_response: Hyper owns the upgraded IO.
            http_body_util::Empty::<Bytes>::new().map_err(|never| match never {}).boxed()
        }
    };
    builder.body(body).unwrap_or_else(|_| {
        let mut fallback =
            hyper::Response::new(http_body_util::Empty::<Bytes>::new().map_err(|never| match never {}).boxed());
        *fallback.status_mut() = hyper::StatusCode::INTERNAL_SERVER_ERROR;
        fallback
    })
}

/// Raises its flag when dropped before [`SocketClosed::disarm`]: the request's connection went
/// away (or the listener stopped) while its handler was still running.
struct SocketClosed {
    flag: Arc<AtomicBool>,
    tx: tokio::sync::watch::Sender<bool>,
    finished: bool,
}

impl SocketClosed {
    fn new() -> (Self, tokio::sync::watch::Receiver<bool>) {
        let (tx, rx) = tokio::sync::watch::channel(false);
        (Self { flag: Arc::new(AtomicBool::new(false)), tx, finished: false }, rx)
    }

    fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.flag)
    }

    fn disarm(mut self) {
        self.finished = true;
    }
}

impl Drop for SocketClosed {
    fn drop(&mut self) {
        if !self.finished {
            self.flag.store(true, Ordering::SeqCst);
            let _ignored = self.tx.send(true);
        }
    }
}

/// Serves one accepted connection until it closes or the listener stops.
async fn serve_connection<I>(
    io: I,
    router: Arc<Router>,
    peer: SocketAddr,
    options: &ListenerOptions,
    stop: &CancellationToken,
    force: &CancellationToken,
) where
    I: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let watch = ConnectionWatch::new();
    let io = TokioIo::new(WatchedIo { io, watch: Arc::clone(&watch) });
    let (requests, limits) = (Arc::clone(&watch), options.clone());
    let admit = options.admit.clone();
    let strip = options.accept_stripped_base_path;
    let upgrade = Arc::new(Mutex::new(None));
    let upgraded = Arc::clone(&upgrade);
    let service = hyper::service::service_fn(move |request: hyper::Request<Incoming>| {
        let upgraded = Arc::clone(&upgraded);
        let router = Arc::clone(&router);
        let admit = admit.clone();
        let answering = requests.answering();
        let limits = limits.clone();
        async move {
            let (held, watch) = (Arc::clone(&answering), Arc::clone(answering.watch()));
            let answer = move |reply| into_response(reply).map(|body| AnswerBody { body, _answering: held });
            if admit.as_ref().is_some_and(|admit| !admit()) {
                return Ok::<_, Infallible>(answer(Reply { status: 404, headers: Vec::new(), body: ReplyBody::Empty }));
            }
            let mut hyper_request = request;
            let wants_upgrade = hyper_request
                .headers()
                .get(hyper::header::UPGRADE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
            let on_upgrade = wants_upgrade.then(|| hyper::upgrade::on(&mut hyper_request));
            let mut request = convert_request(hyper_request, peer, &limits, answering);
            request.tailscale = strip;
            if strip {
                request.target = with_base_path(&request.target);
            }
            // Node keeps a handler running after its client goes away and fires the request's
            // `close` event instead; hyper drops this future when the socket closes. The handler
            // therefore runs on its own task and the drop of this future is the close signal
            // (`Request.aborted`), so a clone in flight kills its `git` child and cleans up.
            let (closed, abort_rx) = SocketClosed::new();
            let flag = closed.flag();
            let request = request.with_aborted(Arc::new(move || flag.load(Ordering::SeqCst))).with_abort(abort_rx);
            let reply = tokio::spawn(async move { router.handle(request).await }).await;
            closed.disarm();
            if watch.is_stalled() {
                // The connection closes without an answer (`request.socket.destroy()`).
                return std::future::pending().await;
            }
            let reply = reply.unwrap_or(Reply { status: 500, headers: Vec::new(), body: ReplyBody::Empty });
            if let ReplyBody::SimulatorUpgrade(plan) = reply.body {
                let response = answer(Reply { status: reply.status, headers: reply.headers, body: ReplyBody::Empty });
                *upgraded.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                    on_upgrade.map(|on_upgrade| (on_upgrade, plan));
                return Ok::<_, Infallible>(response);
            }
            Ok::<_, Infallible>(answer(reply))
        }
    });
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .keep_alive(true)
        // hyper starts this limit when it begins to wait for a request, so it is the idle limit;
        // `ConnectionWatch` limits a head that has begun to arrive.
        .header_read_timeout(options.keep_alive_timeout);
    let connection = builder.serve_connection(io, service).with_upgrades();
    tokio::pin!(connection);
    tokio::select! {
        _ = connection.as_mut() => {}
        // The socket is dropped with the connection.
        () = watch.expired(options.request_timeout) => return,
        () = stop.cancelled() => {
            // Closes an idle connection at once and any other after its answer.
            connection.as_mut().graceful_shutdown();
            tokio::select! {
                _ = tokio::time::timeout(DRAIN_TIMEOUT, connection.as_mut()) => {}
                () = force.cancelled() => {}
            }
            return;
        }
    }
    // A relayed simulator socket stays part of its connection: it keeps the connection's slot and
    // closes with it when the listener stops or the transport goes inactive.
    let relay = upgrade.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    if let Some((on_upgrade, plan)) = relay {
        tokio::select! {
            () = stop.cancelled() => {}
            () = async {
                if let Ok(socket) = on_upgrade.await {
                    crate::simulators::serve_simulator_upgrade(socket, plan).await;
                }
            } => {}
        }
    }
}

/// A target Tailscale Serve forwarded without `/api/aiden/v1` regains it; one that already has
/// it (or is the bare base path) is left alone.
pub fn with_base_path(target: &str) -> String {
    let base = aiden_remote_proto::BASE_PATH;
    let (path, _) = target.split_once('?').unwrap_or((target, ""));
    if path == base || path.starts_with(&format!("{base}/")) || !target.starts_with('/') {
        target.to_owned()
    } else {
        format!("{base}{target}")
    }
}

/// Starts serving `router` on a bound `listener` on the current runtime.
pub fn serve(router: Arc<Router>, listener: TcpListener, options: &ListenerOptions) -> std::io::Result<RunningServer> {
    let local_addr = listener.local_addr()?;
    let stop = router.deps().shutdown.clone();
    let force = CancellationToken::new();
    let accept_force = force.clone();
    let tracker = TaskTracker::new();
    let connections = ConnectionGeneration::new();
    let accept_connections = connections.clone();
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
            // An inactive transport closes the connection at once.
            if options.admit.as_ref().is_some_and(|admit| !admit()) {
                drop(socket);
                continue;
            }
            // Past the cap a connection is closed at once (`server.maxConnections`).
            let Ok(slot) = Arc::clone(&slots).try_acquire_owned() else {
                drop(socket);
                continue;
            };
            // Best effort: without it a dead connection is noticed later.
            let _set = keep_alive(&socket);
            let acceptor = TlsAcceptor::from(tls.current());
            let router = Arc::clone(&router);
            let (stop, force) = (accept_stop.clone(), accept_force.clone());
            let options = options.clone();
            let generation = accept_connections.current();
            accept_tracker.spawn(async move {
                let _slot = slot;
                let connection = async move {
                    if options.plaintext {
                        serve_connection(socket, router, peer, &options, &stop, &force).await;
                        return;
                    }
                    // A stop closes a connection still in its handshake (TS destroys every socket).
                    let handshake = tokio::select! {
                        () = stop.cancelled() => return,
                        handshake = tokio::time::timeout(options.request_timeout, acceptor.accept(socket)) => handshake,
                    };
                    let Ok(Ok(tls)) = handshake else {
                        return;
                    };
                    serve_connection(tls, router, peer, &options, &stop, &force).await;
                };
                tokio::select! {
                    () = connection => {}
                    // The transport went inactive: drop the socket at once (TS `socket.destroy()`).
                    () = generation.cancelled() => {}
                }
            });
        }
    });
    Ok(RunningServer { local_addr, stop, force, tracker, accept, connections })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_accepted_connection_is_probed_after_thirty_silent_seconds() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _phone = tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (socket, _) = listener.accept().await.unwrap();
        keep_alive(&socket).unwrap();
        assert!(rustix::net::sockopt::socket_keepalive(&socket).unwrap());
        assert_eq!(rustix::net::sockopt::tcp_keepidle(&socket).unwrap(), SOCKET_KEEPALIVE);
    }
}
