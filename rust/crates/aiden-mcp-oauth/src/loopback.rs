//! `main/services/mcp-oauth-loopback.ts`: the short-lived RFC 8252 loopback listener that receives
//! authorization codes.
//!
//! Concurrent sign-ins on one fixed port share a listener, which routes each `GET /callback` by its
//! exact `state` and closes with the last of them. It binds `127.0.0.1` and `::1`, so a `localhost`
//! redirect arrives whichever family the resolver picks. The browser tab is answered only once its
//! sign-in has an outcome, so it never says "Connected" before the code exchange worked.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use url::Url;

pub use aiden_core::loopback_ports::{LoopbackPorts, PortRegistration, aiden_loopback_ports, register_listening_port};

use crate::session::CallbackResult;
use crate::signal::AbortSignal;

/// The browser page renderer (`renderPage`).
pub type RenderPage = Arc<dyn Fn(&McpOAuthCallbackPage) -> String + Send + Sync>;

/// The outcome shown in the browser tab after the redirect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpOAuthCallbackPage {
    /// The sign-in worked.
    Connected,
    /// Another sign-in for the same server finished first.
    CompletedElsewhere,
    /// The sign-in failed with this line.
    Failed(String),
}

/// What `close` tells a tab that never got an outcome.
pub const UNFINISHED: &str = "Sign-in did not finish. Return to Aiden Agent to see what happened.";
/// What a request that matches no waiting sign-in is told.
const INVALID_CALLBACK: &str = "Invalid OAuth callback. Return to the sign-in window and try again.";
/// How many finished sign-ins a listener remembers, so a late callback still gets their outcome.
const MAX_RETIRED_ATTEMPTS: usize = 32;
/// The largest request line plus headers a connection may send.
const MAX_REQUEST_HEAD_BYTES: u64 = 64 * 1024;
/// How long a connection may take to send its request, or to take its answer.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the accept loop looks for a connection.
const ACCEPT_INTERVAL: Duration = Duration::from_millis(5);

/// The callback a loopback listener forwards to (`authorization.callback(url)`).
pub trait LoopbackCallback: Send + Sync {
    /// A code, an OAuth error, or an error for a refused callback.
    fn callback(&self, url: &Url) -> Result<CallbackResult, String>;
}

impl<F> LoopbackCallback for F
where
    F: Fn(&Url) -> Result<CallbackResult, String> + Send + Sync,
{
    fn callback(&self, url: &Url) -> Result<CallbackResult, String> {
        self(url)
    }
}

/// The listener's parts (`McpOAuthLoopbackOptions`).
#[derive(Clone)]
pub struct McpOAuthLoopbackOptions {
    /// `0` binds any free port (tests); the redirect URI then names the bound one.
    pub port: u16,
    /// The redirect URI to receive on.
    pub redirect_uri: String,
    /// Names the sign-in for diagnostics.
    pub label: String,
    /// How long the sign-in may wait (zero: no limit).
    pub timeout: Duration,
    /// The `state` value whose callback belongs to this sign-in.
    pub state: String,
    /// The callback validation.
    pub authorization: Arc<dyn LoopbackCallback>,
    /// Aborting rejects the pending code and releases this sign-in at once.
    pub signal: Option<AbortSignal>,
    /// The interface to bind (`127.0.0.1`, which also binds `::1`).
    pub host: String,
    /// A custom browser page (tests).
    pub render_page: Option<RenderPage>,
}

impl std::fmt::Debug for McpOAuthLoopbackOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpOAuthLoopbackOptions")
            .field("port", &self.port)
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Default)]
struct AttemptState {
    code: Option<Result<String, String>>,
    /// The browser request that delivered the code, answered by `finish`.
    waiting: Option<TcpStream>,
    /// The browser tab has its page (or none is coming).
    answered: bool,
    /// A callback delivered a code or an OAuth error.
    delivered: bool,
    closed: bool,
    /// The outcome a late callback is shown.
    final_page: Option<McpOAuthCallbackPage>,
}

/// One sign-in on a shared listener.
struct Attempt {
    label: String,
    state_value: String,
    authorization: Arc<dyn LoopbackCallback>,
    render: RenderPage,
    state: Mutex<AttemptState>,
    changed: Condvar,
}

impl Attempt {
    fn answer(&self, stream: &mut TcpStream, page: &McpOAuthCallbackPage) {
        write_response(stream, 200, "text/html; charset=utf-8", &(self.render)(page));
    }

    fn settle(&self, outcome: Result<String, String>) {
        lock(&self.state).code.get_or_insert(outcome);
        self.changed.notify_all();
    }

    /// Hand the callback to this sign-in. `Err` returns the stream of a refused one.
    fn deliver(&self, url: &Url, mut stream: TcpStream) -> Result<(), TcpStream> {
        let mut state = lock(&self.state);
        if state.closed || state.answered || state.delivered {
            return Err(stream);
        }
        match self.authorization.callback(url) {
            Err(_) => return Err(stream),
            Ok(CallbackResult::Code(code)) => {
                state.delivered = true;
                state.waiting = Some(stream);
                drop(state);
                self.settle(Ok(code));
            }
            Ok(CallbackResult::Error(error)) => {
                state.delivered = true;
                state.answered = true;
                drop(state);
                self.answer(&mut stream, &McpOAuthCallbackPage::Failed(error.message().to_owned()));
                self.settle(Err(error.message().to_owned()));
            }
        }
        Ok(())
    }

    fn finish(&self, page: McpOAuthCallbackPage) {
        let mut state = lock(&self.state);
        if state.answered && state.delivered {
            return;
        }
        // With no tab answered yet, the newest outcome is the one a late callback is shown.
        state.answered = true;
        state.final_page = Some(page.clone());
        let waiting = state.waiting.take();
        drop(state);
        if let Some(mut stream) = waiting {
            self.answer(&mut stream, &page);
        }
    }
}

#[derive(Default)]
struct ListenerState {
    /// Waiting sign-ins, oldest first.
    attempts: Vec<Arc<Attempt>>,
    /// Sign-ins that ended before their callback arrived, oldest first.
    retired: VecDeque<Arc<Attempt>>,
    /// No sign-in may join: it is shutting down, or its socket failed.
    closed: bool,
    registration: Option<PortRegistration>,
    accept: Option<JoinHandle<()>>,
}

type ListenerKey = (String, u16);

/// One bound port and the sign-ins waiting on it.
struct SharedListener {
    key: Option<ListenerKey>,
    port: u16,
    state: Mutex<ListenerState>,
    changed: Condvar,
}

/// The listeners on fixed ports. A start joins or binds under this lock and the last release frees
/// the port under it, so neither ever sees a port that is half released.
fn listeners() -> &'static Mutex<HashMap<ListenerKey, Arc<SharedListener>>> {
    static LISTENERS: OnceLock<Mutex<HashMap<ListenerKey, Arc<SharedListener>>>> = OnceLock::new();
    LISTENERS.get_or_init(Mutex::default)
}

fn canonical_bind_host(host: &str) -> String {
    match host.trim().to_lowercase().as_str() {
        "" | "localhost" => "127.0.0.1".to_owned(),
        host => host.to_owned(),
    }
}

/// `mcpOAuthLoopbackHolder`: the oldest sign-in waiting on the fixed `port`, when one is.
pub fn mcp_oauth_loopback_holder(port: u16) -> Option<String> {
    let listener = lock(listeners()).get(&("127.0.0.1".to_owned(), port)).cloned()?;
    let state = lock(&listener.state);
    state.attempts.first().map(|attempt| attempt.label.clone())
}

fn bind(host: &str, port: u16) -> std::io::Result<TcpListener> {
    // Bind under the process-wide spawn lock: on macOS the socket gets `FD_CLOEXEC` only after
    // `socket()`, so a concurrent child spawn could inherit the listener and hold its port.
    let listener = aiden_core::spawn_lock::with_spawn_lock(|| TcpListener::bind((host, port)))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// `EAFNOSUPPORT`, which has no [`ErrorKind`].
const ADDRESS_FAMILY_UNSUPPORTED: i32 = if cfg!(target_os = "linux") { 97 } else { 47 };

/// The sockets of one listener and their shared port.
fn bind_loopback(host: &str, port: u16) -> Result<(Vec<TcpListener>, u16), String> {
    let refused = |error: std::io::Error, port: u16| {
        if error.kind() == ErrorKind::AddrInUse {
            format!(
                "Port {port} is in use by another app, so the sign-in callback cannot be received. Close whatever is using it and try again."
            )
        } else {
            format!("The sign-in callback could not listen on {host}: {error}")
        }
    };
    let first = bind(host, port).map_err(|error| refused(error, port))?;
    let bound = first.local_addr().map_err(|error| error.to_string())?.port();
    let mut sockets = vec![first];
    if host == "127.0.0.1" {
        match bind("::1", bound) {
            Ok(socket) => sockets.push(socket),
            // A machine without IPv6 still serves `localhost` over 127.0.0.1.
            Err(error)
                if error.kind() == ErrorKind::AddrNotAvailable
                    || error.raw_os_error() == Some(ADDRESS_FAMILY_UNSUPPORTED) => {}
            Err(error) => return Err(refused(error, bound)),
        }
    }
    Ok((sockets, bound))
}

impl SharedListener {
    /// The listener `attempt` waits on: the one already on this fixed port, or a new one.
    fn join(host: &str, port: u16, attempt: &Arc<Attempt>) -> Result<Arc<Self>, String> {
        let host = canonical_bind_host(host);
        let key = (port != 0).then(|| (host.clone(), port));
        let mut listeners = lock(listeners());
        if let Some(listener) = key.as_ref().and_then(|key| listeners.get(key)) {
            let mut state = lock(&listener.state);
            if !state.closed {
                state.attempts.push(Arc::clone(attempt));
                return Ok(Arc::clone(listener));
            }
        }
        let (sockets, port) = bind_loopback(&host, port)?;
        let listener = Arc::new(Self {
            key: key.clone(),
            port,
            state: Mutex::new(ListenerState { attempts: vec![Arc::clone(attempt)], ..ListenerState::default() }),
            changed: Condvar::new(),
        });
        let accept = {
            let listener = Arc::clone(&listener);
            std::thread::Builder::new()
                .name("aiden-mcp-oauth-loopback".to_owned())
                .spawn(move || listener.accept(&sockets))
                .map_err(|error| error.to_string())?
        };
        {
            let mut state = lock(&listener.state);
            state.registration = Some(register_listening_port(port));
            state.accept = Some(accept);
        }
        if let Some(key) = key {
            listeners.insert(key, Arc::clone(&listener));
        }
        Ok(listener)
    }

    /// Accept until the last sign-in is released. The sockets close with this thread.
    fn accept(self: &Arc<Self>, sockets: &[TcpListener]) {
        loop {
            for socket in sockets {
                match socket.accept() {
                    Ok((stream, _)) => {
                        let listener = Arc::clone(self);
                        // Detached and bounded by `CONNECTION_TIMEOUT`, so an idle browser socket
                        // never holds a release.
                        drop(std::thread::spawn(move || listener.serve(stream)));
                    }
                    Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::ConnectionAborted) => {}
                    Err(error) => {
                        // The socket is gone: no callback can arrive for anyone waiting here.
                        let mut state = lock(&self.state);
                        state.closed = true;
                        let waiting = state.attempts.clone();
                        drop(state);
                        for attempt in waiting {
                            attempt.settle(Err(format!("The sign-in callback stopped listening: {error}")));
                        }
                        return;
                    }
                }
            }
            // Idle through the state condvar: no real-clock sleep in a crate, and a release wakes it.
            let state = lock(&self.state);
            if state.closed {
                return;
            }
            let (state, _) = self.changed.wait_timeout(state, ACCEPT_INTERVAL).unwrap_or_else(PoisonError::into_inner);
            if state.closed {
                return;
            }
        }
    }

    /// Forget a finished sign-in; the last one frees the port before this returns.
    fn release(&self, attempt: &Arc<Attempt>) {
        let undelivered = !lock(&attempt.state).delivered;
        let mut listeners = lock(listeners());
        let mut state = lock(&self.state);
        state.attempts.retain(|other| !Arc::ptr_eq(other, attempt));
        if !state.attempts.is_empty() {
            if undelivered {
                if state.retired.len() == MAX_RETIRED_ATTEMPTS {
                    state.retired.pop_front();
                }
                state.retired.push_back(Arc::clone(attempt));
            }
            return;
        }
        state.closed = true;
        drop(state.registration.take());
        let accept = state.accept.take();
        drop(state);
        self.changed.notify_all();
        if let Some(accept) = accept {
            drop(accept.join());
        }
        if let Some(key) = &self.key
            && listeners.get(key).is_some_and(|current| std::ptr::eq(Arc::as_ptr(current), self))
        {
            listeners.remove(key);
        }
    }

    fn serve(&self, mut stream: TcpStream) {
        // A nonblocking listener hands out nonblocking sockets on macOS.
        drop(stream.set_nonblocking(false));
        drop(stream.set_read_timeout(Some(CONNECTION_TIMEOUT)));
        drop(stream.set_write_timeout(Some(CONNECTION_TIMEOUT)));
        let Some(request) = stream.try_clone().ok().and_then(|stream| read_request_head(&stream)) else { return };
        let Some(host) = request.host.filter(|host| self.is_own_host(host)) else {
            write_response(&mut stream, 403, "text/plain; charset=utf-8", "Forbidden");
            return;
        };
        // Origin form only: an absolute or protocol-relative target names another server.
        let url = (request.target.starts_with('/') && !request.target.starts_with("//"))
            .then(|| Url::parse(&format!("http://{host}{}", request.target)).ok())
            .flatten();
        let Some(url) = url else {
            write_response(&mut stream, 400, "text/plain; charset=utf-8", "Bad Request");
            return;
        };
        if request.method != "GET" || url.path() != "/callback" {
            write_response(&mut stream, 404, "text/plain; charset=utf-8", "");
            return;
        }
        let mut states = url.query_pairs().filter(|(name, _)| name == "state").map(|(_, value)| value);
        let (waiting, retired) = match (states.next(), states.next()) {
            (Some(value), None) if !value.is_empty() => {
                let state = lock(&self.state);
                let own = |attempt: &&Arc<Attempt>| attempt.state_value == value;
                (state.attempts.iter().find(own).cloned(), state.retired.iter().rev().find(own).cloned())
            }
            _ => (None, None),
        };
        if let Some(attempt) = waiting {
            match attempt.deliver(&url, stream) {
                Ok(()) => return,
                Err(refused) => stream = refused,
            }
        } else if let Some(attempt) = retired {
            let page = lock(&attempt.state).final_page.clone();
            attempt.answer(&mut stream, &page.unwrap_or_else(unfinished));
            return;
        }
        write_response(&mut stream, 400, "text/plain; charset=utf-8", INVALID_CALLBACK);
    }

    /// Only this listener's own loopback names: a page on another host whose DNS points here is
    /// refused.
    fn is_own_host(&self, host: &str) -> bool {
        host.strip_suffix(&format!(":{}", self.port))
            .is_some_and(|name| matches!(name, "127.0.0.1" | "localhost" | "[::1]"))
    }
}

fn unfinished() -> McpOAuthCallbackPage {
    McpOAuthCallbackPage::Failed(UNFINISHED.to_owned())
}

struct RequestHead {
    method: String,
    target: String,
    /// The lowercased `Host`, when the request named exactly one.
    host: Option<String>,
}

/// The request line and `Host` of one HTTP/1 request, or `None` when it is not one.
fn read_request_head(stream: &TcpStream) -> Option<RequestHead> {
    let mut reader = BufReader::new(stream.take(MAX_REQUEST_HEAD_BYTES));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_ascii_whitespace();
    let (method, target, version) = (parts.next()?.to_owned(), parts.next()?.to_owned(), parts.next()?);
    if !version.starts_with("HTTP/1.") || parts.next().is_some() {
        return None;
    }
    let mut hosts = Vec::new();
    loop {
        line.clear();
        reader.read_line(&mut line).ok()?;
        // The blank line ends the head; without one the request was cut off or is too large.
        if !line.ends_with('\n') {
            return None;
        }
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("host")
        {
            hosts.push(value.trim().to_lowercase());
        }
    }
    let host = if hosts.len() == 1 { hosts.pop() } else { None };
    Some(RequestHead { method, target, host })
}

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => out.push_str("&#38;"),
            '<' => out.push_str("&#60;"),
            '>' => out.push_str("&#62;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// `mcpOAuthCallbackPageHtml`: Aiden's browser page after the OAuth redirect.
pub fn mcp_oauth_callback_page_html(page: &McpOAuthCallbackPage) -> String {
    let (title, detail) = match page {
        McpOAuthCallbackPage::Connected => {
            ("Connected", "You can return to Aiden Agent and close this tab.".to_owned())
        }
        McpOAuthCallbackPage::CompletedElsewhere => {
            ("Signed in", "Sign-in completed in another window. You can close this tab.".to_owned())
        }
        McpOAuthCallbackPage::Failed(message) => {
            ("Sign-in failed", format!("{message} You can close this tab and try again from Aiden Agent."))
        }
    };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"light dark\"><title>Aiden Agent</title>\n\
<style>:root{{color-scheme:light dark;--surface-background:#f6f7f9;--text-primary:#3d3f41;--text-secondary:#535862}}\n\
@media (prefers-color-scheme:dark){{:root{{--surface-background:#181b21;--text-primary:#d1d4da;--text-secondary:#9aa3ae}}}}\n\
body{{font-family:-apple-system,BlinkMacSystemFont,\"SF Pro Text\",\"Helvetica Neue\",system-ui,sans-serif;background:var(--surface-background);color:var(--text-primary);display:flex;\n\
align-items:center;justify-content:center;height:100vh;margin:0}}div{{text-align:center;max-width:32rem;padding:0 1.5rem}}\n\
h1{{font-size:17px;font-weight:600;margin:0 0 6px}}p{{font-size:13px;color:var(--text-secondary);margin:0}}</style></head>\n\
<body><div><h1>{title}</h1><p>{detail}</p></div></body></html>",
        detail = escape_html(&detail)
    )
}

fn write_response(stream: &mut TcpStream, status: u16, content_type: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\ncache-control: no-store\r\nconnection: close\r\n\r\n{body}",
        reason(status),
        body.len()
    );
    drop(stream.write_all(response.as_bytes()));
    drop(stream.flush());
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    }
}

struct LoopbackInner {
    redirect_uri: String,
    attempt: Arc<Attempt>,
    listener: Arc<SharedListener>,
}

/// One sign-in's hold on a loopback listener. Clones share it; dropping the last one closes it.
#[derive(Clone)]
pub struct McpOAuthLoopback {
    inner: Arc<LoopbackInner>,
}

impl McpOAuthLoopback {
    /// The redirect URI it receives on (with the bound port when `port` was 0).
    pub fn redirect_uri(&self) -> &str {
        &self.inner.redirect_uri
    }

    /// `waitForCode`: block until the browser delivered a code (or its OAuth error).
    pub fn wait_for_code(&self) -> Result<String, String> {
        let mut state = lock(&self.inner.attempt.state);
        loop {
            if let Some(outcome) = &state.code {
                return outcome.clone();
            }
            state = self.inner.attempt.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Whether the browser reached this sign-in's callback, with a code or an OAuth error.
    pub fn callback_received(&self) -> bool {
        lock(&self.inner.attempt.state).delivered
    }

    /// `finish`: answer the browser tab that delivered the code. Only the first answer counts; with
    /// no tab waiting, a late callback is shown the last one.
    pub fn finish(&self, page: McpOAuthCallbackPage) {
        self.inner.attempt.finish(page);
    }

    /// `close`: release this sign-in. A waiting tab gets a failure page, and the port is free once
    /// the last sign-in on it is released. Safe to call more than once.
    pub fn close(&self) {
        self.inner.close_settling(UNFINISHED);
    }
}

impl LoopbackInner {
    /// `close`, settling a still-pending code with `reason`. The port is released before any waiter
    /// wakes, so a caller that sees the rejection can bind the port again at once.
    fn close_settling(&self, reason: &str) {
        let answered = {
            let mut state = lock(&self.attempt.state);
            if std::mem::replace(&mut state.closed, true) {
                return;
            }
            state.answered
        };
        if !answered {
            self.attempt.finish(unfinished());
        }
        self.listener.release(&self.attempt);
        self.attempt.settle(Err(reason.to_owned()));
    }
}

impl std::fmt::Debug for McpOAuthLoopback {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpOAuthLoopback")
            .field("redirect_uri", &self.inner.redirect_uri)
            .field("closed", &lock(&self.inner.attempt.state).closed)
            .finish()
    }
}

impl Drop for LoopbackInner {
    fn drop(&mut self) {
        self.close_settling(UNFINISHED);
    }
}

/// `startMcpOAuthLoopback`: wait for a sign-in's browser callback, on the listener other sign-ins
/// already share or on a new one.
pub fn start_mcp_oauth_loopback(options: McpOAuthLoopbackOptions) -> Result<McpOAuthLoopback, String> {
    if let Some(reason) = options.signal.as_ref().and_then(AbortSignal::reason) {
        return Err(reason.message().to_owned());
    }
    let mut redirect_url = Url::parse(&options.redirect_uri).map_err(|error| error.to_string())?;
    let attempt = Arc::new(Attempt {
        label: options.label,
        state_value: options.state,
        authorization: options.authorization,
        render: options.render_page.unwrap_or_else(|| Arc::new(mcp_oauth_callback_page_html)),
        state: Mutex::default(),
        changed: Condvar::new(),
    });
    let listener = SharedListener::join(&options.host, options.port, &attempt)?;
    let redirect_uri = if options.port == 0 && redirect_url.set_port(Some(listener.port)).is_ok() {
        redirect_url.to_string()
    } else {
        options.redirect_uri
    };
    let loopback = McpOAuthLoopback { inner: Arc::new(LoopbackInner { redirect_uri, attempt, listener }) };
    if let Some(signal) = &options.signal {
        let inner = Arc::downgrade(&loopback.inner);
        signal.on_abort(move |reason| {
            if let Some(inner) = Weak::upgrade(&inner) {
                inner.close_settling(reason.message());
            }
        });
    }
    if !options.timeout.is_zero() {
        let attempt = Arc::clone(&loopback.inner.attempt);
        let inner = Arc::downgrade(&loopback.inner);
        let timeout = options.timeout;
        drop(std::thread::spawn(move || {
            let (state, waited) = attempt
                .changed
                .wait_timeout_while(lock(&attempt.state), timeout, |state| state.code.is_none() && !state.closed)
                .unwrap_or_else(PoisonError::into_inner);
            drop(state);
            if waited.timed_out()
                && let Some(inner) = inner.upgrade()
            {
                inner.close_settling("Sign-in timed out.");
            }
        }));
    }
    Ok(loopback)
}
