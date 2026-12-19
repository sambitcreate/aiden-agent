//! `main/services/mcp-oauth-loopback.ts`: the short-lived RFC 8252 loopback listener that receives
//! the authorization code. It binds `127.0.0.1` only, one sign-in per port, and the browser tab is
//! answered only once the sign-in has an outcome.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// The browser page renderer (`renderPage`).
pub type RenderPage = Arc<dyn Fn(&McpOAuthCallbackPage) -> String + Send + Sync>;

use url::Url;

use crate::session::{CallbackResult, McpOAuthCallbackError};
use crate::signal::{AbortReason, AbortSignal};

/// The outcome shown in the browser tab after the redirect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpOAuthCallbackPage {
    /// The sign-in worked.
    Connected,
    /// The sign-in failed with this line.
    Failed(String),
}

/// What `close` tells a tab that never got an outcome.
pub const UNFINISHED: &str = "Sign-in did not finish. Return to Aiden Agent to see what happened.";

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
    /// The name another sign-in sees while this one waits.
    pub label: String,
    /// How long the sign-in may wait.
    pub timeout: Duration,
    /// The callback validation.
    pub authorization: Arc<dyn LoopbackCallback>,
    /// Aborting rejects the pending code and frees the port at once.
    pub signal: Option<AbortSignal>,
    /// The interface to bind (`127.0.0.1`).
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

/// A live loopback listener.
#[derive(Clone)]
pub struct McpOAuthLoopback {
    inner: Arc<LoopbackInner>,
}

#[derive(Debug, Default)]
struct LoopState {
    code: Option<Result<String, String>>,
    waiting: Option<TcpStream>,
    answered: bool,
}

struct LoopbackInner {
    port: u16,
    redirect_uri: String,
    render: Arc<dyn Fn(&McpOAuthCallbackPage) -> String + Send + Sync>,
    closed: AtomicBool,
    state: Mutex<LoopState>,
    changed: Condvar,
    holder_port: u16,
    listener: Mutex<Option<TcpListener>>,
    registration: Mutex<Option<PortRegistration>>,
    accept: Mutex<Option<JoinHandle<()>>>,
}

/// How long a connection may take to send its request line and headers.
const CONNECTION_READ_TIMEOUT: Duration = Duration::from_secs(10);

fn holders() -> &'static Mutex<HashMap<u16, String>> {
    static HOLDERS: OnceLock<Mutex<HashMap<u16, String>>> = OnceLock::new();
    HOLDERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `mcpOAuthLoopbackHolder`: the sign-in waiting on `port`, when one is.
pub fn mcp_oauth_loopback_holder(port: u16) -> Option<String> {
    holders().lock().unwrap_or_else(PoisonError::into_inner).get(&port).cloned()
}

/// `aidenLoopbackPorts`: Aiden's own listening ports.
#[derive(Debug, Default)]
pub struct LoopbackPorts {
    holders: Mutex<HashMap<u16, usize>>,
}

impl LoopbackPorts {
    /// `add(port)`.
    pub fn add(&self, port: u16) {
        if port == 0 {
            return;
        }
        *self.holders.lock().unwrap_or_else(PoisonError::into_inner).entry(port).or_insert(0) += 1;
    }

    /// `delete(port)`.
    pub fn delete(&self, port: u16) {
        let mut holders = self.holders.lock().unwrap_or_else(PoisonError::into_inner);
        match holders.get(&port).copied() {
            Some(count) if count > 1 => {
                holders.insert(port, count - 1);
            }
            Some(_) => {
                holders.remove(&port);
            }
            None => {}
        }
    }

    /// Every held port (`[...aidenLoopbackPorts]`).
    pub fn ports(&self) -> Vec<u16> {
        self.holders.lock().unwrap_or_else(PoisonError::into_inner).keys().copied().collect()
    }

    /// `has(port)`.
    pub fn has(&self, port: u16) -> bool {
        self.holders.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&port)
    }
}

/// `aidenLoopbackPorts`: the process-wide registry.
pub fn aiden_loopback_ports() -> &'static LoopbackPorts {
    static PORTS: OnceLock<LoopbackPorts> = OnceLock::new();
    PORTS.get_or_init(LoopbackPorts::default)
}

/// `registerListeningPort(port)`: registers the port and removes it once.
#[must_use = "dropping the registration removes the port at once"]
pub fn register_listening_port(port: u16) -> PortRegistration {
    aiden_loopback_ports().add(port);
    PortRegistration { port }
}

/// Removes its port from [`aiden_loopback_ports`] when dropped.
#[derive(Debug)]
pub struct PortRegistration {
    port: u16,
}

impl Drop for PortRegistration {
    fn drop(&mut self) {
        aiden_loopback_ports().delete(self.port);
    }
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
        404 => "Not Found",
        _ => "Error",
    }
}

impl McpOAuthLoopback {
    /// The redirect URI it receives on (with the bound port when `port` was 0).
    pub fn redirect_uri(&self) -> &str {
        &self.inner.redirect_uri
    }

    /// `waitForCode`: block until the browser delivered a code (or its OAuth error).
    pub fn wait_for_code(&self) -> Result<String, String> {
        let mut state = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            match &state.code {
                Some(Ok(code)) => return Ok(code.clone()),
                Some(Err(error)) => return Err(error.clone()),
                None => {
                    state = self.inner.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
                }
            }
        }
    }

    fn settle_code(&self, outcome: Result<String, String>) {
        let mut state = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.code.is_none() {
            state.code = Some(outcome);
        }
        self.inner.changed.notify_all();
    }

    /// `finish`: answer the browser tab that delivered the code. Only the first answer counts.
    pub fn finish(&self, page: McpOAuthCallbackPage) {
        let mut state = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.answered {
            return;
        }
        state.answered = true;
        if let Some(mut stream) = state.waiting.take() {
            write_response(&mut stream, 200, "text/html; charset=utf-8", &(self.inner.render)(&page));
        }
        self.inner.changed.notify_all();
    }

    /// `close`: stop listening and free the port. Safe to call more than once.
    pub fn close(&self) {
        self.close_settling(UNFINISHED);
    }

    /// `close`, settling a still-pending code with `reason`. The port is free before any waiter
    /// wakes, so a caller that sees the rejection can bind the port again at once.
    fn close_settling(&self, reason: &str) {
        if self.inner.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        holders().lock().unwrap_or_else(PoisonError::into_inner).remove(&self.inner.holder_port);
        self.finish(McpOAuthCallbackPage::Failed(UNFINISHED.to_owned()));
        drop(self.inner.registration.lock().unwrap_or_else(PoisonError::into_inner).take());
        drop(self.inner.listener.lock().unwrap_or_else(PoisonError::into_inner).take());
        let accept = self.inner.accept.lock().unwrap_or_else(PoisonError::into_inner).take();
        // Joining the accept loop frees the port. Connection workers are detached: each one is
        // bounded by `CONNECTION_READ_TIMEOUT`, so an idle browser socket never holds `close`.
        if let Some(accept) = accept
            && accept.thread().id() != std::thread::current().id()
        {
            drop(accept.join());
        }
        self.settle_code(Err(reason.to_owned()));
    }
}

impl std::fmt::Debug for McpOAuthLoopback {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpOAuthLoopback")
            .field("redirect_uri", &self.inner.redirect_uri)
            .field("closed", &self.inner.closed.load(Ordering::SeqCst))
            .finish()
    }
}

impl Drop for McpOAuthLoopback {
    fn drop(&mut self) {
        self.close();
    }
}

/// `startMcpOAuthLoopback`: bind the loopback listener and wait for the browser.
pub fn start_mcp_oauth_loopback(options: McpOAuthLoopbackOptions) -> Result<McpOAuthLoopback, String> {
    if let Some(reason) = options.signal.as_ref().and_then(AbortSignal::reason) {
        return Err(reason.message().to_owned());
    }
    // Port 0 binds a fresh port per sign-in, so two of them never share one; a fixed port (the
    // app's 41390) may only have one waiting sign-in.
    if options.port != 0 {
        let held = holders().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(holder) = held.get(&options.port) {
            return Err(format!(
                "Another sign-in (“{holder}”) is waiting in your browser. Finish or cancel it, then try again."
            ));
        }
    }
    let host = if options.host.is_empty() { "127.0.0.1".to_owned() } else { options.host.clone() };
    // Bind under the process-wide spawn lock: on macOS the socket gets `FD_CLOEXEC` only after
    // `socket()`, so a concurrent child spawn could inherit the listener and hold its port.
    let listener = aiden_core::spawn_lock::with_spawn_lock(|| TcpListener::bind((host.as_str(), options.port)))
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AddrInUse {
                format!(
                    "Port {} is in use by another app, so the sign-in callback cannot be received. Close whatever is using it and try again.",
                    options.port
                )
            } else {
                format!("The sign-in callback could not listen on {host}: {error}")
            }
        })?;
    let bound = listener.local_addr().map_err(|error| error.to_string())?;
    let mut redirect_uri = options.redirect_uri.clone();
    if options.port == 0 {
        let mut url = Url::parse(&redirect_uri).map_err(|error| error.to_string())?;
        url.set_port(Some(bound.port())).map_err(|()| "The redirect URI cannot name the bound port.".to_owned())?;
        redirect_uri = url.to_string();
    }
    holders().lock().unwrap_or_else(PoisonError::into_inner).insert(bound.port(), options.label.clone());
    let render: Arc<dyn Fn(&McpOAuthCallbackPage) -> String + Send + Sync> =
        options.render_page.clone().unwrap_or_else(|| Arc::new(mcp_oauth_callback_page_html));
    let inner = Arc::new(LoopbackInner {
        port: bound.port(),
        redirect_uri,
        render,
        closed: AtomicBool::new(false),
        state: Mutex::new(LoopState::default()),
        changed: Condvar::new(),
        holder_port: bound.port(),
        listener: Mutex::new(None),
        registration: Mutex::new(None),
        accept: Mutex::new(None),
    });
    *inner.registration.lock().unwrap_or_else(PoisonError::into_inner) = Some(register_listening_port(bound.port()));
    let loopback = McpOAuthLoopback { inner: Arc::clone(&inner) };
    let accept_listener = listener.try_clone().map_err(|error| error.to_string())?;
    accept_listener.set_nonblocking(true).map_err(|error| error.to_string())?;
    *inner.listener.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener);
    let accept_inner = Arc::clone(&inner);
    {
        let authorization = Arc::clone(&options.authorization);
        let accept = std::thread::Builder::new()
            .name("aiden-mcp-oauth-loopback".to_owned())
            .spawn(move || {
                loop {
                    if accept_inner.closed.load(Ordering::SeqCst) {
                        break;
                    }
                    match accept_listener.accept() {
                        Ok((stream, _)) => {
                            // A nonblocking listener hands out nonblocking sockets on macOS.
                            drop(stream.set_nonblocking(false));
                            let worker_inner = Arc::clone(&accept_inner);
                            let authorization = Arc::clone(&authorization);
                            drop(stream.set_read_timeout(Some(CONNECTION_READ_TIMEOUT)));
                            drop(std::thread::spawn(move || serve(stream, &*authorization, &worker_inner)));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            // Idle through the state condvar: no real-clock sleep in a crate.
                            let state = accept_inner.state.lock().unwrap_or_else(PoisonError::into_inner);
                            drop(accept_inner.changed.wait_timeout(state, Duration::from_millis(2)));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        *inner.accept.lock().unwrap_or_else(PoisonError::into_inner) = Some(accept);
    }
    if let Some(signal) = options.signal.clone() {
        let inner = Arc::clone(&inner);
        drop(std::thread::spawn(move || {
            if let Err(reason) = signal.wait(Duration::from_secs(60 * 60)) {
                // `onAbort`: free the port and reject the pending code with the abort reason.
                McpOAuthLoopback { inner }.close_settling(reason.message());
            }
        }));
    }
    let timeout = options.timeout;
    if !timeout.is_zero() {
        let inner = Arc::clone(&inner);
        drop(std::thread::spawn(move || {
            let state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.closed.load(Ordering::SeqCst) || state.code.is_some() {
                return;
            }
            let (mut state, _) = inner
                .changed
                .wait_timeout_while(state, timeout, |state| {
                    state.code.is_none() && !inner.closed.load(Ordering::SeqCst)
                })
                .unwrap_or_else(PoisonError::into_inner);
            if !inner.closed.load(Ordering::SeqCst) && state.code.is_none() {
                state.code = Some(Err("Sign-in timed out.".to_owned()));
                drop(state);
                inner.changed.notify_all();
            }
        }));
    }
    Ok(loopback)
}

fn serve(mut stream: TcpStream, authorization: &dyn LoopbackCallback, inner: &LoopbackInner) {
    let Ok(read_half) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else { return };
    let mut headers_length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            return;
        }
        headers_length += header.len();
        if header.trim_end().is_empty() || headers_length > 64 * 1024 {
            break;
        }
    }
    let Ok(url) = Url::parse(&format!("http://127.0.0.1:{}{target}", inner.port)) else {
        write_response(&mut stream, 400, "text/plain; charset=utf-8", "Invalid OAuth callback.");
        return;
    };
    if method != "GET" || url.path() != "/callback" {
        write_response(&mut stream, 404, "text/plain; charset=utf-8", "");
        return;
    }
    match authorization.callback(&url) {
        Err(_) => {
            write_response(
                &mut stream,
                400,
                "text/plain; charset=utf-8",
                "Invalid OAuth callback. Return to the sign-in window and try again.",
            );
        }
        Ok(CallbackResult::Error(error)) => {
            let page = McpOAuthCallbackPage::Failed(error.message().to_owned());
            let mut state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.answered = true;
            write_response(&mut stream, 200, "text/html; charset=utf-8", &(inner.render)(&page));
            if state.code.is_none() {
                state.code = Some(Err(error.message().to_owned()));
            }
            drop(state);
            inner.changed.notify_all();
        }
        Ok(CallbackResult::Code(code)) => {
            let mut state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.waiting = Some(stream);
            if state.code.is_none() {
                state.code = Some(Ok(code));
            }
            drop(state);
            inner.changed.notify_all();
        }
    }
}

/// A callback error as the loopback's failure page.
pub fn failed_page(error: &McpOAuthCallbackError) -> McpOAuthCallbackPage {
    McpOAuthCallbackPage::Failed(error.message().to_owned())
}

/// An abort reason as the loopback's failure page.
pub fn failed_page_for_reason(reason: &AbortReason) -> McpOAuthCallbackPage {
    McpOAuthCallbackPage::Failed(reason.message().to_owned())
}
