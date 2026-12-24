//! JSON-RPC over an MCP transport (`main/services/mcp-client.ts`, the shape of
//! `@earendil-works/pi-mcp`'s client): request ids, initialize handshake, per-request deadlines
//! and cancellation, notifications, progress, and a transport that owns framing.
//!
//! A [`McpRequester`] is all the rest of the crate needs: a raw `request(method, params)`.
//! [`McpClient`] is the real one over a [`Transport`]; [`ScriptedRequester`] and the in-memory
//! transport pair in [`crate::testing`] are test fakes with the same semantics.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use aiden_json::{Object, Value};
use tokio::sync::{Notify, oneshot, watch};

use crate::diagnostics::diagnostic_error_from_mcp_error;
use crate::transport_stderr::attach_stderr;

/// The protocol version Aiden asks for (`LATEST_PROTOCOL_VERSION`).
pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
/// The per-request bound Pi's MCP client (`@earendil-works/pi-mcp` `DEFAULT_REQUEST_TIMEOUT_MS`)
/// applies when a caller passes none. A request without its own bound never waits forever.
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;

/// A boxed future the transport and requester traits return.
pub type McpFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// What kind of MCP failure this is. The classification in [`crate::diagnostics`] never reads
/// message text for anything but the fixed phrases the TS error classes define.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpErrorKind {
    /// A JSON-RPC error response.
    Protocol {
        /// The JSON-RPC error code.
        code: i64,
    },
    /// A request deadline or a deadline race.
    Timeout,
    /// An abort signal (`AbortError`).
    Cancelled,
    /// The transport closed with requests pending.
    Closed,
    /// A non-2xx HTTP response, or a 2xx the transport could not use.
    Http,
    /// `McpSessionExpiredError`.
    SessionExpired,
    /// `McpAuthRequiredError` / sign-in required.
    AuthRequired,
    /// An unapproved stdio launch.
    ApprovalRequired,
    /// A message above the transport's buffer bound.
    Oversized,
    /// The child process could not start.
    Spawn,
    /// A generic transport or I/O failure.
    Io,
    /// Nothing more specific.
    Unknown,
}

/// An MCP failure with the fields the TS error taxonomy exposes (`name`, `code`, `status`,
/// `cause`) and the message a person sees.
#[derive(Debug, Clone)]
pub struct McpError {
    message: String,
    class: &'static str,
    kind: McpErrorKind,
    code: Option<String>,
    status: Option<u16>,
    errno: Option<String>,
    has_data: bool,
    cause: Option<Arc<McpError>>,
}

/// The most text of a server's error a message keeps. Main keeps all of it, up to the reply limit.
const MAX_ERROR_MESSAGE_BYTES: usize = 64 * 1024;

/// Every message is redacted where it is made: a server may repeat the key it refused, and the
/// text goes to Settings, the model and the saved chat (main passes it on as it is; see
/// `.orch/ELECTRON-DEFECTS.md`).
fn safe_message(message: impl Into<String>) -> String {
    aiden_shared::redaction::redact_untrusted_error(&message.into(), MAX_ERROR_MESSAGE_BYTES)
}

impl std::fmt::Display for McpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for McpError {}

impl McpError {
    fn new(message: impl Into<String>, class: &'static str, kind: McpErrorKind) -> Self {
        Self {
            message: safe_message(message),
            class,
            kind,
            code: None,
            status: None,
            errno: None,
            has_data: false,
            cause: None,
        }
    }

    /// A JSON-RPC error response (`McpError`).
    pub fn protocol(code: i64, message: impl Into<String>) -> Self {
        Self::new(message, "McpError", McpErrorKind::Protocol { code }).with_code(format!("JSON_RPC_{code}"))
    }

    /// A request that exceeded its deadline (`McpTimeoutError`).
    pub fn timeout(ms: u64) -> Self {
        Self::new(format!("The MCP request timed out after {ms} ms."), "McpTimeoutError", McpErrorKind::Timeout)
            .with_code("ETIMEDOUT")
    }

    /// `new McpDeadlineError(label, ms)`: name `TimeoutError`, the diagnostics timed-out class.
    pub fn deadline(label: &str, ms: u64) -> Self {
        let seconds = (ms as f64 / 1000.0).round();
        Self::new(format!("{label} did not respond within {seconds} s."), "TimeoutError", McpErrorKind::Timeout)
    }

    /// An abort (`McpAbortError`), carrying the caller's reason message.
    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::new(message, "McpAbortError", McpErrorKind::Cancelled).with_code("ABORT_ERR")
    }

    /// A transport that closed (`McpConnectionClosedError`).
    pub fn closed() -> Self {
        Self::new("MCP connection closed.", "McpConnectionClosedError", McpErrorKind::Closed)
    }

    /// An HTTP failure (`McpHttpError`).
    pub fn http(status: u16, message: impl Into<String>) -> Self {
        let mut error = Self::new(message, "McpHttpError", McpErrorKind::Http).with_code(if status >= 500 {
            "EHTTP5XX"
        } else {
            "EHTTP4XX"
        });
        error.status = Some(status);
        error
    }

    /// `McpSessionExpiredError`.
    pub fn session_expired() -> Self {
        Self::new("MCP session expired.", "McpSessionExpiredError", McpErrorKind::SessionExpired)
    }

    /// `McpAuthRequiredError`.
    pub fn auth_required(status: Option<u16>) -> Self {
        let mut error =
            Self::new("MCP server requires authorization.", "McpAuthRequiredError", McpErrorKind::AuthRequired);
        error.status = status;
        error
    }

    /// `McpStdioApprovalRequiredError`.
    pub fn approval_required(server_name: impl Into<String>) -> Self {
        Self::new(
            format!("Approve this server before it runs: {}", server_name.into()),
            "McpStdioApprovalRequiredError",
            McpErrorKind::ApprovalRequired,
        )
    }

    /// A stdio message above the transport's bound.
    pub fn oversized(bytes: usize) -> Self {
        // A transport bound failure, not a JSON-RPC `McpError` (TS raises a plain `Error`).
        Self::new(format!("MCP stdio message exceeds {bytes} bytes"), "Error", McpErrorKind::Oversized)
    }

    /// A child that could not be started; `errno` is the OS code (`ENOENT`, `EACCES`, …).
    pub fn spawn(errno: Option<&str>, message: impl Into<String>) -> Self {
        let mut error = Self::new(message, "Error", McpErrorKind::Spawn);
        error.errno = errno.map(str::to_owned);
        error
    }

    /// A transport read/write failure.
    pub fn io(message: impl Into<String>) -> Self {
        Self::new(message, "Error", McpErrorKind::Io)
    }

    /// An error with a cause (a refresh that failed because of `ECONNREFUSED`).
    pub fn with_cause(mut self, cause: McpError) -> Self {
        self.errno = self.errno.take().or_else(|| cause.errno.clone());
        self.cause = Some(Arc::new(cause));
        self
    }

    /// Attach a machine code (`invalid_grant`, `ENOENT`, …).
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    /// Override the class name (`OAuthError`, `AbortError`, …) for a taxonomy built elsewhere;
    /// diagnostics classifies by this name.
    pub fn with_class(mut self, class: &'static str) -> Self {
        self.class = class;
        self
    }

    /// Attach an HTTP status.
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    /// Attach an errno (`ECONNREFUSED`, `CERT_HAS_EXPIRED`, …).
    pub fn with_errno(mut self, errno: &str) -> Self {
        self.errno = Some(errno.to_owned());
        self
    }

    /// Record whether a JSON-RPC error response carried a `data` member.
    pub fn with_has_data(mut self, has_data: bool) -> Self {
        self.has_data = has_data;
        self
    }

    /// The class name (`McpHttpError`, `TypeError`, …).
    pub fn class_name(&self) -> &'static str {
        self.class
    }

    /// The display message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The failure kind.
    pub fn kind(&self) -> &McpErrorKind {
        &self.kind
    }

    /// An errno-style code (`ECONNREFUSED`, `ENOENT`, …) when one is known.
    pub fn errno(&self) -> Option<&str> {
        self.errno.as_deref()
    }

    /// An HTTP status when one is known.
    pub fn status(&self) -> Option<u16> {
        self.status
    }

    /// A machine code when one is known.
    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    /// Whether the underlying JSON-RPC error carried a `data` member (`error.data !== undefined`).
    pub fn has_data(&self) -> bool {
        self.has_data
    }

    /// The wrapped cause.
    pub fn cause(&self) -> Option<&McpError> {
        self.cause.as_deref()
    }

    /// The same error with a different display message.
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = safe_message(message);
        self
    }

    /// The journal's view of this error.
    pub fn diagnostic(&self) -> aiden_analytics::diagnostic_contract::DiagnosticError {
        diagnostic_error_from_mcp_error(self)
    }
}

/// How a request is bounded and observed (`McpCallOptions`).
#[derive(Clone, Default)]
pub struct CallOptions {
    /// A hard total bound; notifications do not extend it.
    pub timeout_ms: Option<u64>,
    /// The caller's cancellation.
    pub signal: Option<AbortSignal>,
    /// Progress updates for a request that sends a progress token.
    pub on_progress: Option<Arc<dyn Fn(f64) + Send + Sync>>,
    /// Rechecked immediately before the message is written (`tools/call` authority).
    pub before_send: Option<Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>>,
}

impl std::fmt::Debug for CallOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CallOptions")
            .field("timeout_ms", &self.timeout_ms)
            .field("signal", &self.signal.is_some())
            .finish_non_exhaustive()
    }
}

/// `AbortSignal` for code that has no DOM: set once, observed by every waiter.
#[derive(Clone)]
pub struct AbortSignal {
    state: Arc<Mutex<Option<McpError>>>,
    sender: Arc<watch::Sender<Option<McpError>>>,
    receiver: Arc<watch::Receiver<Option<McpError>>>,
}

impl std::fmt::Debug for AbortSignal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("AbortSignal").field("aborted", &self.is_aborted()).finish()
    }
}

impl Default for AbortSignal {
    fn default() -> Self {
        Self::new()
    }
}

impl AbortSignal {
    /// A signal that is not aborted.
    pub fn new() -> Self {
        let (sender, receiver) = watch::channel(None);
        Self { state: Arc::new(Mutex::new(None)), sender: Arc::new(sender), receiver: Arc::new(receiver) }
    }

    /// Abort with a reason; later calls are ignored, as `AbortController.abort` is.
    pub fn abort(&self, reason: McpError) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.is_some() {
            return;
        }
        *state = Some(reason.clone());
        drop(state);
        self.sender.send(Some(reason)).ok();
    }

    /// Whether the signal has fired.
    pub fn is_aborted(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    /// The reason supplied to [`Self::abort`].
    pub fn reason(&self) -> Option<McpError> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Resolve now with the reason, or once the signal fires.
    pub async fn cancelled(&self) -> McpError {
        let mut receiver = (*self.receiver).clone();
        if let Some(reason) = receiver.borrow().clone() {
            return reason;
        }
        loop {
            if receiver.changed().await.is_err() {
                return McpError::cancelled("MCP discovery cancelled.");
            }
            if let Some(reason) = receiver.borrow().clone() {
                return reason;
            }
        }
    }

    /// `signal.throwIfAborted()`.
    pub fn check(&self) -> Result<(), McpError> {
        match self.reason() {
            Some(reason) => Err(reason),
            None => Ok(()),
        }
    }

    /// A signal that fires when any input fires (`AbortSignal.any`).
    ///
    /// Each forwarding task holds only the input's receiver, so it ends once the input fires,
    /// the joined signal fires, or every handle to the input is dropped; an input that never
    /// fires does not keep a task alive forever.
    pub fn any(signals: impl IntoIterator<Item = AbortSignal>) -> AbortSignal {
        let joined = AbortSignal::new();
        for signal in signals {
            if let Some(reason) = signal.reason() {
                joined.abort(reason);
                return joined;
            }
            let mut input = (*signal.receiver).clone();
            drop(signal);
            let mut joined_fired = (*joined.receiver).clone();
            let joined_clone = joined.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        changed = input.changed() => {
                            if changed.is_err() {
                                return;
                            }
                            let reason = input.borrow().clone();
                            if let Some(reason) = reason {
                                joined_clone.abort(reason);
                                return;
                            }
                        }
                        changed = joined_fired.changed() => {
                            if changed.is_err() || joined_fired.borrow().is_some() {
                                return;
                            }
                        }
                    }
                }
            });
        }
        joined
    }
}

/// A raw MCP requester (`McpRequester`): `request(method, params)`.
pub trait McpRequester: Send + Sync {
    /// One JSON-RPC request. `params` is `None` when the method takes no parameters.
    fn request<'a>(
        &'a self,
        method: &'a str,
        params: Option<Value>,
        options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>>;
}

/// One raw request with Aiden's bounds: cancellation surfaces the caller's reason, not a
/// generic abort.
pub fn mcp_request<'a, R: McpRequester + ?Sized>(
    requester: &'a R,
    method: &'a str,
    params: Option<Value>,
    options: CallOptions,
) -> McpFuture<'a, Result<Value, McpError>> {
    Box::pin(async move { requester.request(method, params, options).await })
}

/// `notifications/cancelled` for request `id`.
fn cancellation_notice(id: i64, reason: String) -> Value {
    let mut params = Object::new();
    params.insert("requestId", Value::from(id));
    params.insert("reason", Value::from(reason));
    let mut message = Object::new();
    message.insert("jsonrpc", Value::from("2.0"));
    message.insert("method", Value::from("notifications/cancelled"));
    message.insert("params", Value::Object(params));
    Value::Object(message)
}

/// One notification listener.
pub type NotificationListener = Arc<dyn Fn(Value) + Send + Sync>;

/// A transport: framing, the child or socket, and lifecycle events.
pub trait Transport: Send + Sync {
    /// Start the child or connection.
    fn start(&self) -> McpFuture<'_, Result<(), McpError>>;
    /// Write one JSON-RPC message.
    fn send(&self, message: Value) -> McpFuture<'_, Result<(), McpError>>;
    /// Stop and reap.
    fn close(&self) -> McpFuture<'_, Result<(), McpError>>;
    /// Install the only listener; called before [`Self::start`].
    fn set_listener(&self, listener: Arc<dyn TransportListener>);

    /// Write one message for a request (Pi's `send(message, { signal })` with Aiden's
    /// `mcpToolSendGuard`). `options.guard` carries a `tools/call`'s authority; `options.signal`
    /// only stops dispatch. A transport that dispatches more than once (the Streamable HTTP
    /// retry after a 401) rechecks both before every dispatch; the default checks them once,
    /// right before [`Self::send`].
    fn send_with(&self, message: Value, options: SendOptions) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move {
            if let Some(signal) = &options.signal {
                signal.check()?;
            }
            if let Some(guard) = &options.guard {
                guard()?;
            }
            self.send(message).await
        })
    }

    /// The redacted stderr of a child server, for a failed connection. Remote transports have none.
    fn stderr_tail(&self) -> McpFuture<'_, Option<String>> {
        Box::pin(std::future::ready(None))
    }

    /// `onTerminalFailure`: called once when the transport proves its session gone, before it
    /// closes, so the connection cache releases it at once. Transports without sessions ignore it.
    fn set_terminal_failure_listener(&self, _listener: Arc<dyn Fn() + Send + Sync>) {}
}

/// One send's dispatch options ([`Transport::send_with`]).
#[derive(Clone, Default)]
pub struct SendOptions {
    /// The request's cancellation; it stops dispatch, never a shared authorization recovery.
    pub signal: Option<AbortSignal>,
    /// The `tools/call` authority, rechecked immediately before each dispatch.
    pub guard: Option<Arc<dyn Fn() -> Result<(), McpError> + Send + Sync>>,
}

/// Transport lifecycle callbacks.
pub trait TransportListener: Send + Sync {
    /// One parsed JSON-RPC message.
    fn message(&self, message: Value);
    /// A transport-level failure (an oversized message, a broken pipe).
    fn error(&self, error: McpError);
    /// The transport closed (the server exited, or `close` finished).
    fn closed(&self);
}

struct PendingRequest {
    sender: Option<oneshot::Sender<Result<Value, McpError>>>,
    progress: Option<Arc<dyn Fn(f64) + Send + Sync>>,
    progress_token: Option<i64>,
    /// Signalled on each progress notification: Pi re-arms the request timeout then.
    progress_tick: Arc<Notify>,
}

/// A transport-error observer registered with [`McpClient::on_error`].
type ErrorListener = Arc<dyn Fn(McpError) + Send + Sync>;

/// An initialized MCP client over one transport.
pub struct McpClient {
    name: String,
    version: String,
    advertise_mcp_apps: bool,
    next_id: AtomicI64,
    pending: Mutex<HashMap<i64, PendingRequest>>,
    transport: Mutex<Option<Arc<dyn Transport>>>,
    closed: AtomicBool,
    close_listeners: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
    error_listeners: Mutex<Vec<ErrorListener>>,
    notifications: Mutex<HashMap<String, Vec<NotificationListener>>>,
    protocol_version: Mutex<Option<String>>,
    server_info: Mutex<Option<Value>>,
    instructions: Mutex<Option<String>>,
    server_capabilities: Mutex<Option<Value>>,
    close_notify: Notify,
}

impl std::fmt::Debug for McpClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpClient").field("name", &self.name).field("closed", &self.is_closed()).finish()
    }
}

impl Default for McpClient {
    fn default() -> Self {
        Self::new("aiden", "1")
    }
}

impl McpClient {
    /// A client that has not connected yet (`new McpClient({ name, version })`).
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            advertise_mcp_apps: false,
            next_id: AtomicI64::new(0),
            pending: Mutex::new(HashMap::new()),
            transport: Mutex::new(None),
            closed: AtomicBool::new(false),
            close_listeners: Mutex::new(Vec::new()),
            error_listeners: Mutex::new(Vec::new()),
            notifications: Mutex::new(HashMap::new()),
            protocol_version: Mutex::new(None),
            server_info: Mutex::new(None),
            instructions: Mutex::new(None),
            server_capabilities: Mutex::new(None),
            close_notify: Notify::new(),
        }
    }

    /// Advertise the MCP Apps extension (`io.modelcontextprotocol/ui`) during `initialize`.
    /// Only chat connections whose results the desktop can render enable this (never subagents).
    pub fn with_mcp_apps(mut self, enabled: bool) -> Self {
        self.advertise_mcp_apps = enabled;
        self
    }

    /// The `clientInfo.name`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether `close` ran or the transport closed.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// The protocol version the server accepted.
    pub fn protocol_version(&self) -> Option<String> {
        self.protocol_version.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The server's `serverInfo`, if it sent one.
    pub fn server_info(&self) -> Option<Value> {
        self.server_info.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The server's `initialize` instructions (`client.instructions`), if it sent a string.
    pub fn instructions(&self) -> Option<String> {
        self.instructions.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The capabilities the server declared at initialization (`serverCapabilities`).
    pub fn server_capabilities(&self) -> Option<Value> {
        self.server_capabilities.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Replace the remembered capabilities (tests of a stale document; the app never does).
    pub fn set_server_capabilities(&self, capabilities: Option<Value>) {
        *self.server_capabilities.lock().unwrap_or_else(PoisonError::into_inner) = capabilities;
    }

    /// Observe `method` notifications; the listener is called for every match.
    pub fn on_notification(&self, method: &str, listener: NotificationListener) {
        self.notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(method.to_owned())
            .or_default()
            .push(listener);
    }

    /// Observe `method` notifications and return a disposer that removes this exact listener.
    pub fn on_notification_removable(
        self: &Arc<Self>,
        method: &str,
        listener: NotificationListener,
    ) -> Box<dyn FnOnce() + Send> {
        let listener_ptr = Arc::as_ptr(&listener) as *const () as usize;
        self.notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(method.to_owned())
            .or_default()
            .push(listener);
        let weak = Arc::downgrade(self);
        let method_name = method.to_owned();
        Box::new(move || {
            if let Some(client) = weak.upgrade()
                && let Some(list) =
                    client.notifications.lock().unwrap_or_else(PoisonError::into_inner).get_mut(&method_name)
                && let Some(pos) =
                    list.iter().position(|item| (Arc::as_ptr(item) as *const () as usize) == listener_ptr)
            {
                list.remove(pos);
            }
        })
    }

    /// Observe transport closure.
    pub fn on_close(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.close_listeners.lock().unwrap_or_else(PoisonError::into_inner).push(listener);
    }

    /// Observe transport closure and return a disposer that removes this exact listener.
    pub fn on_close_removable(self: &Arc<Self>, listener: Arc<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let listener_ptr = Arc::as_ptr(&listener) as *const () as usize;
        self.close_listeners.lock().unwrap_or_else(PoisonError::into_inner).push(listener);
        let weak = Arc::downgrade(self);
        Box::new(move || {
            if let Some(client) = weak.upgrade() {
                let mut list = client.close_listeners.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(pos) =
                    list.iter().position(|item| (Arc::as_ptr(item) as *const () as usize) == listener_ptr)
                {
                    list.remove(pos);
                }
            }
        })
    }

    /// Observe transport-level failures (`client.onError`): a server-to-client stream that
    /// could not be reopened, a proven session loss, an authorization recovery that failed.
    pub fn on_error(&self, listener: Arc<dyn Fn(McpError) + Send + Sync>) {
        self.error_listeners.lock().unwrap_or_else(PoisonError::into_inner).push(listener);
    }

    fn transport_error(&self, error: McpError) {
        let listeners = self.error_listeners.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for listener in listeners {
            listener(error.clone());
        }
    }

    /// Connect: start the transport, `initialize`, then `notifications/initialized`.
    pub async fn connect(self: &Arc<Self>, transport: Arc<dyn Transport>) -> Result<(), McpError> {
        if self.is_closed() {
            return Err(McpError::closed());
        }
        transport.set_listener(Arc::new(ClientListener { client: Arc::downgrade(self) }));
        *self.transport.lock().unwrap_or_else(PoisonError::into_inner) = Some(transport.clone());
        if let Err(error) = transport.start().await {
            transport.close().await.ok();
            self.fail_all(McpError::closed());
            return Err(attach_stderr(error, transport.as_ref()).await);
        }
        let mut params = Object::new();
        params.insert("protocolVersion", Value::from(LATEST_PROTOCOL_VERSION));
        let mut capabilities = Object::new();
        if self.advertise_mcp_apps {
            let mut ui_cap = Object::new();
            ui_cap.insert("mimeTypes", Value::Array(vec![Value::from(aiden_shared::mcp_apps::MCP_APP_MIME_TYPE)]));
            let mut extensions = Object::new();
            extensions.insert(aiden_shared::mcp_apps::MCP_APP_EXTENSION_ID, Value::Object(ui_cap));
            capabilities.insert("extensions", Value::Object(extensions));
        }
        params.insert("capabilities", Value::Object(capabilities));
        let mut client_info = Object::new();
        client_info.insert("name", Value::from(self.name.clone()));
        client_info.insert("version", Value::from(self.version.clone()));
        params.insert("clientInfo", Value::Object(client_info));
        let result = match self.request("initialize", Some(Value::Object(params)), CallOptions::default()).await {
            Ok(result) => result,
            Err(error) => {
                transport.close().await.ok();
                self.fail_all(McpError::closed());
                return Err(attach_stderr(error, transport.as_ref()).await);
            }
        };
        if let Some(value) = result.get("protocolVersion").and_then(Value::as_str) {
            *self.protocol_version.lock().unwrap_or_else(PoisonError::into_inner) = Some(value.to_owned());
        }
        let capabilities = result.get("capabilities").cloned();
        *self.server_capabilities.lock().unwrap_or_else(PoisonError::into_inner) = capabilities;
        *self.server_info.lock().unwrap_or_else(PoisonError::into_inner) = result.get("serverInfo").cloned();
        *self.instructions.lock().unwrap_or_else(PoisonError::into_inner) =
            result.get("instructions").and_then(Value::as_str).map(str::to_owned);
        self.notify("notifications/initialized", None).await?;
        Ok(())
    }

    /// Tell the server a pending request will not be awaited (`notifications/cancelled`).
    async fn cancel_request(&self, id: i64, reason: String) {
        let mut params = Object::new();
        params.insert("requestId", Value::from(id));
        params.insert("reason", Value::from(reason));
        self.notify("notifications/cancelled", Some(Value::Object(params))).await.ok();
    }

    /// Send one notification; no response is awaited.
    pub async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), McpError> {
        let transport = self.transport();
        let transport = transport.ok_or_else(McpError::closed)?;
        let mut message = Object::new();
        message.insert("jsonrpc", Value::from("2.0"));
        message.insert("method", Value::from(method));
        if let Some(params) = params {
            message.insert("params", params);
        }
        transport.send(Value::Object(message)).await
    }

    fn transport(&self) -> Option<Arc<dyn Transport>> {
        self.transport.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn allocate_id(&self) -> i64 {
        self.next_id.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn fail_all(&self, error: McpError) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        for (_, request) in pending.drain() {
            if let Some(sender) = request.sender {
                sender.send(Err(error.clone())).ok();
            }
        }
    }

    fn handle_message(self: &Arc<Self>, message: Value) {
        let method = message.get("method").and_then(Value::as_str).map(str::to_owned);
        let Some(method) = method else {
            self.handle_response(message);
            return;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        if let Some(id) = message.get("id").filter(|id| !id.is_null()).cloned() {
            self.answer_server_request(id, &method);
            return;
        }
        if method == "notifications/progress" {
            let token = params.get("progressToken").and_then(Value::as_i64);
            let progress = params.get("progress").and_then(Value::as_f64);
            let found = {
                let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
                token
                    .and_then(|token| pending.values().find(|request| request.progress_token == Some(token)))
                    .map(|request| (request.progress.clone(), request.progress_tick.clone()))
            };
            // Pi ignores a progress notification without a numeric `progress`.
            if let (Some((listener, tick)), Some(progress)) = (found, progress) {
                tick.notify_one();
                if let Some(listener) = listener {
                    listener(progress);
                }
            }
        }
        let listeners: Vec<Arc<dyn Fn(Value) + Send + Sync>> =
            self.notifications.lock().unwrap_or_else(PoisonError::into_inner).get(&method).cloned().unwrap_or_default();
        for listener in listeners {
            listener(params.clone());
        }
    }

    /// A server-to-client request (Pi's `handleRequest`): `ping` answers `{}`, anything else
    /// `Method not found`. Without an answer a server that pings would wait out its own timeout.
    fn answer_server_request(self: &Arc<Self>, id: Value, method: &str) {
        let Some(transport) = self.transport() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let mut reply = Object::new();
        reply.insert("jsonrpc", Value::from("2.0"));
        reply.insert("id", id);
        if method == "ping" {
            reply.insert("result", Value::Object(Object::new()));
        } else {
            let mut error = Object::new();
            error.insert("code", Value::from(-32601));
            error.insert("message", Value::from(format!("Method not found: {method}")));
            reply.insert("error", Value::Object(error));
        }
        runtime.spawn(async move {
            transport.send(Value::Object(reply)).await.ok();
        });
    }

    fn handle_response(self: &Arc<Self>, message: Value) {
        let Some(id) = message.get("id").and_then(Value::as_i64) else { return };
        let request = self.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
        let Some(request) = request else { return };
        let Some(sender) = request.sender else { return };
        let result = if let Some(error) = message.get("error") {
            let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32603);
            let text = error.get("message").and_then(Value::as_str).unwrap_or("MCP request failed.").to_owned();
            let has_data = error.get("data").is_some();
            Err(McpError::protocol(code, text).with_has_data(has_data))
        } else {
            Ok(message.get("result").cloned().unwrap_or(Value::Null))
        };
        sender.send(result).ok();
    }

    fn transport_closed(self: &Arc<Self>) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.fail_all(McpError::closed());
        // A listener may remove itself, so none is called with the list locked.
        let listeners = self.close_listeners.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for listener in listeners {
            listener();
        }
        self.close_notify.notify_waiters();
    }

    /// Resolve once the transport closes.
    pub async fn wait_closed(&self) {
        // Register before checking, so a close between the check and the wait is not missed.
        let notified = self.close_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.is_closed() {
            return;
        }
        notified.await;
    }

    /// Close the transport; pending requests fail with [`McpError::closed`].
    pub async fn close(self: &Arc<Self>) -> Result<(), McpError> {
        self.transport_closed();
        match self.transport() {
            Some(transport) => transport.close().await,
            None => Ok(()),
        }
    }
}

struct ClientListener {
    client: Weak<McpClient>,
}

impl TransportListener for ClientListener {
    fn message(&self, message: Value) {
        if let Some(client) = self.client.upgrade() {
            client.handle_message(message);
        }
    }

    fn error(&self, error: McpError) {
        if let Some(client) = self.client.upgrade() {
            client.transport_error(error);
        }
    }

    fn closed(&self) {
        if let Some(client) = self.client.upgrade() {
            client.transport_closed();
        }
    }
}

impl McpRequester for McpClient {
    fn request<'a>(
        &'a self,
        method: &'a str,
        params: Option<Value>,
        options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>> {
        Box::pin(async move {
            if self.is_closed() {
                return Err(McpError::closed());
            }
            if let Some(signal) = options.signal.as_ref() {
                signal.check()?;
            }
            let transport = self.transport().ok_or_else(McpError::closed)?;
            let id = self.allocate_id();
            let (sender, receiver) = oneshot::channel();
            let progress_token = options.on_progress.as_ref().map(|_| id);
            let progress_tick = Arc::new(Notify::new());
            self.pending.lock().unwrap_or_else(PoisonError::into_inner).insert(
                id,
                PendingRequest {
                    sender: Some(sender),
                    progress: options.on_progress.clone(),
                    progress_token,
                    progress_tick: progress_tick.clone(),
                },
            );
            // A close that ran between the check above and the insert has already failed every
            // pending request; this one must not wait for an answer that cannot come.
            if self.is_closed() {
                self.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
                return Err(McpError::closed());
            }
            let mut message = Object::new();
            message.insert("jsonrpc", Value::from("2.0"));
            message.insert("id", Value::from(id));
            message.insert("method", Value::from(method));
            if let Some(mut params) = params {
                if let Some(token) = progress_token
                    && let Value::Object(object) = &mut params
                {
                    let mut meta = object.get("_meta").and_then(Value::as_object).cloned().unwrap_or_default();
                    meta.insert("progressToken", Value::from(token));
                    object.insert("_meta", Value::Object(meta));
                }
                message.insert("params", params);
            }
            // Pi: the spec forbids cancelling `initialize`, so it never gets `notifications/cancelled`.
            let cancellable = method != "initialize";
            let signal = options.signal.clone();
            let aborted = async move {
                match signal {
                    Some(signal) => signal.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            tokio::pin!(aborted);
            // The caller's abort settles the request even while the transport is still sending it
            // (a 401 recovery may be refreshing tokens): Pi rejects at once, and the transport
            // never dispatches a request whose signal fired (`send(message, { signal })`).
            let send_options = SendOptions { signal: options.signal.clone(), guard: options.before_send.clone() };
            let canceller = transport.clone();
            let sent = transport.send_with(Value::Object(message), send_options);
            tokio::pin!(sent);
            let sent = tokio::select! {
                sent = &mut sent => sent,
                reason = &mut aborted => {
                    self.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
                    // The caller is answered now; the cancellation goes out on its own (it may wait
                    // for the transport's pending authorization recovery, then uses its token).
                    if cancellable && let Ok(runtime) = tokio::runtime::Handle::try_current() {
                        let notice = cancellation_notice(id, reason.message().to_owned());
                        runtime.spawn(async move {
                            canceller.send(notice).await.ok();
                        });
                    }
                    return Err(reason);
                }
            };
            if let Err(error) = sent {
                self.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
                return Err(error);
            }
            // Pi: `timeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS`; a non-positive bound arms no timer.
            let timeout_ms = options.timeout_ms.unwrap_or(DEFAULT_REQUEST_TIMEOUT_MS);
            let rearm_on_progress = options.on_progress.is_some();
            let mut receiver = receiver;
            let outcome = loop {
                let sleep = async {
                    if timeout_ms == 0 {
                        std::future::pending::<()>().await;
                    } else {
                        tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
                    }
                };
                tokio::select! {
                    result = &mut receiver => break Ok(result.unwrap_or_else(|_| Err(McpError::closed()))),
                    reason = &mut aborted => break Err((reason.clone(), reason.message().to_owned())),
                    () = sleep => break Err((McpError::timeout(timeout_ms), "Request timed out".to_owned())),
                    // Without `onProgress` the bound is a hard total; with it, each progress
                    // notification restarts the timeout (`armTimeout` in Pi's client).
                    () = progress_tick.notified(), if rearm_on_progress => {}
                }
            };
            match outcome {
                Ok(result) => result,
                Err((error, reason)) => {
                    self.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
                    if cancellable {
                        self.cancel_request(id, reason).await;
                    }
                    Err(error)
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use aiden_json::{Object, Value};

    use super::{CallOptions, McpError, McpRequester};
    use crate::testing::{ServerReply, connected_fixture, in_memory_transport_pair, tools_capability};

    fn text(value: &str) -> Value {
        let mut object = Object::new();
        object.insert("type", Value::from("text"));
        object.insert("text", Value::from(value));
        Value::Object(object)
    }

    #[tokio::test]
    async fn initialize_then_request_and_notification_dispatch() {
        let (client, server) = connected_fixture(tools_capability(), |method, _params| {
            Box::pin(async move {
                match method.as_str() {
                    "tools/list" => Some(ServerReply::Result(aiden_json::json!({
                        "tools": [{ "name": "echo", "inputSchema": { "type": "object" } }]
                    }))),
                    "tools/call" => {
                        let mut result = Object::new();
                        result.insert("content", Value::Array(vec![text("hello")]));
                        Some(ServerReply::Result(Value::Object(result)))
                    }
                    _ => Some(ServerReply::Error { code: -32601, message: "Method not found".to_owned() }),
                }
            })
        })
        .await;
        assert!(client.server_capabilities().unwrap().get("tools").is_some());
        let tools = client.request("tools/list", None, CallOptions::default()).await.unwrap();
        assert_eq!(tools.get("tools").unwrap().as_array().unwrap().len(), 1);
        let seen: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        client.on_notification(
            "notifications/tools/list_changed",
            Arc::new(move |params| sink.lock().unwrap().push(params)),
        );
        server.notify("notifications/tools/list_changed", None).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_hung_request_hits_its_deadline() {
        let (client, _server) = connected_fixture(tools_capability(), |_method, _params| {
            Box::pin(async { std::future::pending::<Option<ServerReply>>().await })
        })
        .await;
        let started = tokio::time::Instant::now();
        let error = client
            .request("tools/list", None, CallOptions { timeout_ms: Some(50), ..CallOptions::default() })
            .await
            .unwrap_err();
        assert_eq!(error.class_name(), "McpTimeoutError");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn closing_the_client_fails_pending_requests() {
        let (client, _server) = connected_fixture(tools_capability(), |_method, _params| {
            Box::pin(async { std::future::pending::<Option<ServerReply>>().await })
        })
        .await;
        let pending_client = client.clone();
        let pending =
            tokio::spawn(async move { pending_client.request("tools/list", None, CallOptions::default()).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        client.close().await.unwrap();
        assert_eq!(pending.await.unwrap().unwrap_err().class_name(), "McpConnectionClosedError");
    }

    #[tokio::test]
    async fn a_silent_peer_never_answers_initialize() {
        let (client_side, _server_side) = in_memory_transport_pair();
        let client = Arc::new(super::McpClient::new("silent", "1"));
        // The transport starts and `initialize` is written, but the peer never answers; without
        // an outer deadline the connect would wait forever, as the TS silent peer does.
        let result = tokio::time::timeout(Duration::from_millis(100), client.connect(client_side)).await;
        assert!(result.is_err(), "a silent peer cannot complete initialize");
        client.close().await.unwrap();
        let _: Option<McpError> = None;
    }

    /// A hand-driven peer: every message the client writes lands on `inbox`.
    struct RecordingPeer {
        inbox: tokio::sync::mpsc::UnboundedSender<Value>,
    }

    impl super::TransportListener for RecordingPeer {
        fn message(&self, message: Value) {
            self.inbox.send(message).ok();
        }
        fn error(&self, _error: McpError) {}
        fn closed(&self) {}
    }

    /// A client attached to a raw in-memory peer, without the `initialize` handshake.
    async fn manual_client()
    -> (Arc<super::McpClient>, Arc<crate::testing::InMemoryTransport>, tokio::sync::mpsc::UnboundedReceiver<Value>)
    {
        use super::Transport as _;
        let (client_side, server_side) = in_memory_transport_pair();
        let client = Arc::new(super::McpClient::new("manual", "1"));
        client_side.set_listener(Arc::new(super::ClientListener { client: Arc::downgrade(&client) }));
        *client.transport.lock().unwrap() = Some(client_side.clone());
        let (inbox, outbox) = tokio::sync::mpsc::unbounded_channel();
        server_side.set_listener(Arc::new(RecordingPeer { inbox }));
        client_side.start().await.unwrap();
        server_side.start().await.unwrap();
        (client, server_side, outbox)
    }

    fn methods(outbox: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Vec<String> {
        let mut seen = Vec::new();
        while let Ok(message) = outbox.try_recv() {
            if let Some(method) = message.get("method").and_then(Value::as_str) {
                seen.push(method.to_owned());
            }
        }
        seen
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_without_its_own_bound_times_out_at_pis_default() {
        let (client, _peer, mut outbox) = manual_client().await;
        let started = tokio::time::Instant::now();
        let error = client.request("tools/list", None, CallOptions::default()).await.unwrap_err();
        assert_eq!(error.class_name(), "McpTimeoutError");
        assert_eq!(started.elapsed(), Duration::from_millis(super::DEFAULT_REQUEST_TIMEOUT_MS));
        tokio::task::yield_now().await;
        assert_eq!(methods(&mut outbox), ["tools/list", "notifications/cancelled"]);
    }

    #[tokio::test(start_paused = true)]
    async fn progress_restarts_the_timeout_only_for_a_request_that_observes_progress() {
        use super::Transport as _;
        for observes_progress in [true, false] {
            let (client, peer, mut outbox) = manual_client().await;
            let updates = Arc::new(std::sync::Mutex::new(Vec::new()));
            let sink = updates.clone();
            let on_progress: Option<Arc<dyn Fn(f64) + Send + Sync>> =
                observes_progress.then(|| Arc::new(move |value| sink.lock().unwrap().push(value)) as _);
            let request_client = client.clone();
            let pending = tokio::spawn(async move {
                request_client
                    .request(
                        "tools/call",
                        Some(aiden_json::json!({ "name": "slow" })),
                        CallOptions { timeout_ms: Some(100), on_progress, ..CallOptions::default() },
                    )
                    .await
            });
            let request = outbox.recv().await.unwrap();
            let id = request.get("id").and_then(Value::as_i64).unwrap();
            // Pi's progress token is the request id, whether or not the caller observes progress.
            for step in 1..=3 {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let notification = aiden_json::json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": { "progressToken": id, "progress": step },
                });
                peer.send(notification).await.ok();
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
            peer.send(aiden_json::json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [] } })).await.ok();
            let outcome = pending.await.unwrap();
            if observes_progress {
                assert!(outcome.is_ok(), "each progress update re-arms the 100 ms bound");
                assert_eq!(*updates.lock().unwrap(), [1.0, 2.0, 3.0]);
            } else {
                assert_eq!(outcome.unwrap_err().class_name(), "McpTimeoutError", "a hard total bound");
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_timed_out_initialize_is_never_cancelled_but_other_requests_are() {
        let (client, _peer, mut outbox) = manual_client().await;
        let bounded = CallOptions { timeout_ms: Some(10), ..CallOptions::default() };
        client.request("initialize", None, bounded.clone()).await.unwrap_err();
        tokio::task::yield_now().await;
        assert_eq!(methods(&mut outbox), ["initialize"]);
        client.request("tools/list", None, bounded).await.unwrap_err();
        tokio::task::yield_now().await;
        assert_eq!(methods(&mut outbox), ["tools/list", "notifications/cancelled"]);
    }

    #[tokio::test]
    async fn server_requests_are_answered_ping_with_an_empty_result_others_method_not_found() {
        use super::Transport as _;
        let (_client, peer, mut outbox) = manual_client().await;
        peer.send(aiden_json::json!({ "jsonrpc": "2.0", "id": 7, "method": "ping" })).await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(5), outbox.recv()).await.unwrap().unwrap();
        assert_eq!(reply, aiden_json::json!({ "jsonrpc": "2.0", "id": 7, "result": {} }));
        peer.send(aiden_json::json!({ "jsonrpc": "2.0", "id": "s-1", "method": "sampling/createMessage" }))
            .await
            .unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(5), outbox.recv()).await.unwrap().unwrap();
        assert_eq!(reply.get("id"), Some(&Value::from("s-1")));
        assert_eq!(reply.get("error").and_then(|error| error.get("code")).and_then(Value::as_i64), Some(-32601));
    }

    #[tokio::test]
    async fn wait_closed_returns_after_a_close_and_any_drops_its_forwarders_with_their_inputs() {
        let (client, _server) = connected_fixture(tools_capability(), |_method, _params| {
            Box::pin(async { std::future::pending::<Option<ServerReply>>().await })
        })
        .await;
        let waiter_client = client.clone();
        let waiter = tokio::spawn(async move { waiter_client.wait_closed().await });
        tokio::task::yield_now().await;
        client.close().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), waiter).await.unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(5), client.wait_closed()).await.unwrap();

        let input = super::AbortSignal::new();
        let joined = super::AbortSignal::any([input.clone()]);
        tokio::task::yield_now().await;
        assert_eq!(Arc::strong_count(&joined.state), 2, "the forwarder holds the joined signal while it waits");
        drop(input);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(Arc::strong_count(&joined.state), 1, "an input that can no longer fire ends its forwarder");
        assert!(!joined.is_aborted());
    }

    #[tokio::test]
    async fn json_rpc_error_records_whether_data_was_present() {
        use super::Transport as _;
        let (client, peer, mut outbox) = manual_client().await;
        // First call: JSON-RPC error with `data` present.
        let req_with_data = tokio::spawn({
            let client = client.clone();
            async move { client.request("tools/list", None, CallOptions::default()).await }
        });
        let sent = tokio::time::timeout(Duration::from_secs(5), outbox.recv()).await.unwrap().unwrap();
        let id = sent.get("id").and_then(Value::as_i64).unwrap();
        peer.send(aiden_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32000, "message": "boom", "data": { "detail": 1 } }
        }))
        .await
        .unwrap();
        let err_with_data = req_with_data.await.unwrap().unwrap_err();
        assert!(err_with_data.has_data());

        // Second call: JSON-RPC error without `data`.
        let req_without_data = tokio::spawn({
            let client = client.clone();
            async move { client.request("tools/list", None, CallOptions::default()).await }
        });
        let sent = tokio::time::timeout(Duration::from_secs(5), outbox.recv()).await.unwrap().unwrap();
        let id = sent.get("id").and_then(Value::as_i64).unwrap();
        peer.send(aiden_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32000, "message": "boom" }
        }))
        .await
        .unwrap();
        let err_without_data = req_without_data.await.unwrap().unwrap_err();
        assert!(!err_without_data.has_data());
    }

    // rust-only: main passes the server's text on as it is.
    #[test]
    fn an_error_message_hides_a_registered_key_and_is_bounded() {
        let group = "test:rpc-error";
        aiden_shared::redaction::register_secret_values(group, ["w2Jd8nQ5fX0pU7"]);
        assert_eq!(McpError::protocol(-32000, "bad key w2Jd8nQ5fX0pU7").message(), "bad key [redacted]");
        assert_eq!(McpError::closed().with_message("bad key w2Jd8nQ5fX0pU7").message(), "bad key [redacted]");
        let long = McpError::io(format!("{}w2Jd8nQ5fX0pU7", " ".repeat(super::MAX_ERROR_MESSAGE_BYTES - 8)));
        assert!(!long.message().contains("w2Jd"));
        aiden_shared::redaction::clear_secret_group(group);
    }
}
