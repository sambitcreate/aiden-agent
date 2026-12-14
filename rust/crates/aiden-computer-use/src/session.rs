//! Authenticated MCP bridge transport and `cua-driver` session
//! (`main/services/computer-use/session.ts`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value, json};
use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Mutex as AsyncMutex, Notify, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::contract::{
    CUA_DRIVER_ALLOWED_TOOLS, CuaDriverError, CuaDriverToolInfo, cua_driver_tool_declares_session,
    parse_cua_driver_tools,
};
use crate::driver::{
    BoundedMcpLineDecoder, CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES, CUA_DRIVER_MAX_SERVER_MESSAGE_BYTES,
    CuaDriverCallOptions, CuaDriverSessionLike,
};

const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DIAGNOSTIC_BYTES: usize = 4096;

/// Callbacks installed on [`AuthenticatedBridgeTransport`].
pub type MessageCallback = Arc<dyn Fn(Value) + Send + Sync>;
/// Error callback installed on [`AuthenticatedBridgeTransport`].
pub type ErrorCallback = Arc<dyn Fn(CuaDriverError) + Send + Sync>;
/// Close callback installed on [`AuthenticatedBridgeTransport`].
pub type CloseCallback = Arc<dyn Fn() + Send + Sync>;

struct TransportState {
    closed: bool,
    on_message: Option<MessageCallback>,
    on_error: Option<ErrorCallback>,
    on_close: Option<CloseCallback>,
    writer: Option<Box<dyn AsyncWrite + Unpin + Send>>,
    reader: Option<Box<dyn AsyncRead + Unpin + Send>>,
    reader_task: Option<tokio::task::JoinHandle<()>>,
    close_notified: bool,
}

/// Bounded newline-delimited JSON-RPC transport over an authenticated bridge pipe
/// (`AuthenticatedBridgeTransport`).
pub struct AuthenticatedBridgeTransport {
    max_server_message_bytes: usize,
    state: Arc<Mutex<TransportState>>,
    write_lock: AsyncMutex<()>,
    close_cancel: CancellationToken,
}

impl AuthenticatedBridgeTransport {
    /// Creates a transport over `reader` (bridge stdout) and `writer` (bridge stdin).
    pub fn new<R, W>(reader: R, writer: W, max_server_message_bytes: usize) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self {
            max_server_message_bytes,
            state: Arc::new(Mutex::new(TransportState {
                closed: false,
                on_message: None,
                on_error: None,
                on_close: None,
                writer: Some(Box::new(writer)),
                reader: Some(Box::new(reader)),
                reader_task: None,
                close_notified: false,
            })),
            write_lock: AsyncMutex::new(()),
            close_cancel: CancellationToken::new(),
        }
    }

    /// Registers the inbound message handler.
    pub fn on_message(&self, cb: MessageCallback) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).on_message = Some(cb);
    }

    /// Registers the inbound framing/transport error handler.
    pub fn on_error(&self, cb: ErrorCallback) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).on_error = Some(cb);
    }

    /// Registers the close handler.
    pub fn on_close(&self, cb: CloseCallback) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).on_close = Some(cb);
    }

    /// Starts the background reader loop.
    pub fn start(&self) -> Result<(), CuaDriverError> {
        let mut decoder = BoundedMcpLineDecoder::new(self.max_server_message_bytes)?;
        let reader = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.closed {
                return Err(CuaDriverError::new("transport_closed", "Computer Use bridge is already closed."));
            }
            s.reader.take()
        };
        let Some(mut reader) = reader else {
            return Ok(());
        };
        let state = Arc::clone(&self.state);
        let cancel = self.close_cancel.clone();
        let handle = tokio::spawn(async move {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let read = tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    r = reader.read(&mut buf) => r,
                };
                match read {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut frames = Vec::new();
                        let res = decoder.consume(&buf[..n], |frame| frames.push(frame));
                        for frame in frames {
                            if frame.is_empty() {
                                continue;
                            }
                            let parsed = std::str::from_utf8(&frame).ok().and_then(|s| aiden_json::parse(s).ok());
                            match parsed {
                                Some(val) => {
                                    let cb = state
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .on_message
                                        .clone();
                                    if let Some(cb) = cb {
                                        cb(val);
                                    }
                                }
                                None => {
                                    emit_error_and_close(
                                        &state,
                                        CuaDriverError::new(
                                            "malformed_response",
                                            "Computer Use returned malformed JSON-RPC data.",
                                        ),
                                    );
                                    return;
                                }
                            }
                        }
                        if let Err(err) = res {
                            emit_error_and_close(&state, err);
                            return;
                        }
                    }
                    Err(err) => {
                        emit_error_and_close(
                            &state,
                            CuaDriverError::new("transport_closed", format!("Bridge read failed: {err}")),
                        );
                        return;
                    }
                }
            }
            notify_close_once(&state);
        });
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).reader_task = Some(handle);
        Ok(())
    }

    /// Serializes and sends one JSON-RPC message, enforcing the exact 1 MiB
    /// client frame limit (`CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES`).
    pub async fn send(&self, message: &Value) -> Result<(), CuaDriverError> {
        let serialized = aiden_json::to_string(message);
        if serialized.len() > CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES {
            return Err(CuaDriverError::new(
                "request_too_large",
                "Computer Use request exceeds the 1 MiB MCP message limit.",
            ));
        }
        let mut payload = serialized.into_bytes();
        payload.push(b'\n');

        let _guard = self.write_lock.lock().await;
        let mut writer = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.closed {
                return Err(CuaDriverError::new("transport_closed", "Computer Use bridge is closed."));
            }
            s.writer.take()
        };
        let Some(ref mut w) = writer else {
            return Err(CuaDriverError::new("transport_closed", "Computer Use bridge is closed."));
        };
        let write_res = tokio::select! {
            biased;
            () = self.close_cancel.cancelled() => {
                Err(CuaDriverError::new("transport_closed", "Computer Use bridge was closed during write."))
            }
            r = async {
                w.write_all(&payload).await?;
                w.flush().await
            } => {
                r.map_err(|err| CuaDriverError::new("transport_closed", format!("Bridge write failed: {err}")))
            }
        };
        {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !s.closed && write_res.is_ok() {
                s.writer = writer;
            } else {
                s.closed = true;
            }
        }
        if write_res.is_err() {
            notify_close_once(&self.state);
        }
        write_res
    }

    /// Closes the transport, drops the write pipe, and stops the reader task.
    pub async fn close(&self) {
        self.close_cancel.cancel();
        let handle = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.closed = true;
            s.writer = None;
            s.reader = None;
            s.reader_task.take()
        };
        if let Some(h) = handle {
            h.abort();
            drop(h.await);
        }
        notify_close_once(&self.state);
    }
}

fn emit_error_and_close(state: &Arc<Mutex<TransportState>>, err: CuaDriverError) {
    let cb = {
        let mut s = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.closed = true;
        s.writer = None;
        s.on_error.clone()
    };
    if let Some(cb) = cb {
        cb(err);
    }
    notify_close_once(state);
}

fn notify_close_once(state: &Arc<Mutex<TransportState>>) {
    let cb = {
        let mut s = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.closed = true;
        if s.close_notified {
            return;
        }
        s.close_notified = true;
        s.on_close.clone()
    };
    if let Some(cb) = cb {
        cb();
    }
}

/// Optional callback invoked when a session closes/poisons so the owning host
/// can terminate its broker/bridge processes.
pub type OnSessionClose = Arc<dyn Fn() + Send + Sync>;

struct SessionInner {
    pending: BTreeMap<u64, oneshot::Sender<Result<Value, CuaDriverError>>>,
    catalog: BTreeMap<String, CuaDriverToolInfo>,
    schema_version: String,
    capability_version: String,
    diagnostics: String,
    session_started: bool,
    closed: bool,
}

/// Authenticated MCP session bound to a single `cua-driver` bridge (`CuaDriverSession`).
pub struct CuaDriverSession {
    id: String,
    transport: Arc<AuthenticatedBridgeTransport>,
    next_id: AtomicU64,
    ready: AtomicBool,
    inner: Arc<Mutex<SessionInner>>,
    call_queue: AsyncMutex<()>,
    on_close: Option<OnSessionClose>,
    closed_notify: Arc<Notify>,
    pending_count: Arc<AtomicUsize>,
}

impl std::fmt::Debug for CuaDriverSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CuaDriverSession")
            .field("id", &self.id)
            .field("ready", &self.ready.load(Ordering::SeqCst))
            .finish()
    }
}

impl CuaDriverSession {
    /// Creates an unconnected session over `reader` and `writer` pipes.
    pub fn new<R, W>(
        reader: R,
        writer: W,
        max_server_message_bytes: Option<usize>,
        on_close: Option<OnSessionClose>,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let transport = Arc::new(AuthenticatedBridgeTransport::new(
            reader,
            writer,
            max_server_message_bytes.unwrap_or(CUA_DRIVER_MAX_SERVER_MESSAGE_BYTES),
        ));
        Self::from_transport(transport, on_close)
    }

    /// Creates an unconnected session from an existing [`AuthenticatedBridgeTransport`].
    #[must_use]
    pub fn from_transport(transport: Arc<AuthenticatedBridgeTransport>, on_close: Option<OnSessionClose>) -> Self {
        Self {
            id: format!("aiden-{}", Uuid::new_v4()),
            transport,
            next_id: AtomicU64::new(1),
            ready: AtomicBool::new(false),
            inner: Arc::new(Mutex::new(SessionInner {
                pending: BTreeMap::new(),
                catalog: BTreeMap::new(),
                schema_version: String::new(),
                capability_version: String::new(),
                diagnostics: String::new(),
                session_started: false,
                closed: false,
            })),
            call_queue: AsyncMutex::new(()),
            on_close,
            closed_notify: Arc::new(Notify::new()),
            pending_count: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Records bounded stderr diagnostic output from the bridge process.
    pub fn append_diagnostic(&self, text: &str) {
        let mut s = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let remaining = MAX_DIAGNOSTIC_BYTES.saturating_sub(s.diagnostics.len());
        if remaining > 0 {
            let take = text.len().min(remaining);
            // Respect UTF-8 char boundary.
            let mut end = take;
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            s.diagnostics.push_str(&text[..end]);
        }
    }

    /// Unique session identifier (`session.id`).
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Schema version reported by `tools/list`.
    #[must_use]
    pub fn schema_version(&self) -> String {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).schema_version.clone()
    }

    /// Capability version reported by `tools/list`.
    #[must_use]
    pub fn capability_version(&self) -> String {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).capability_version.clone()
    }

    /// Number of currently pending MCP JSON-RPC response handlers (for parity assertions).
    #[must_use]
    pub fn pending_response_handlers(&self) -> usize {
        self.pending_count.load(Ordering::SeqCst)
    }

    /// Performs MCP `initialize`, `tools/list` validation, and optional `start_session`.
    pub async fn connect(
        &self,
        start_driver_session: bool,
        cancel: Option<CancellationToken>,
        timeout: Option<Duration>,
    ) -> Result<(), CuaDriverError> {
        let inner = Arc::clone(&self.inner);
        let pending_count = Arc::clone(&self.pending_count);
        self.transport.on_message(Arc::new(move |msg| {
            let Some(obj) = msg.as_object() else { return };
            let Some(id_f) = obj.get("id").and_then(Value::as_f64) else { return };
            let id = id_f as u64;
            let tx = {
                let mut s = inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let tx = s.pending.remove(&id);
                pending_count.store(s.pending.len(), Ordering::SeqCst);
                tx
            };
            if let Some(tx) = tx {
                if let Some(err_obj) = obj.get("error").and_then(Value::as_object) {
                    let msg = err_obj.get("message").and_then(Value::as_str).unwrap_or("Computer Use JSON-RPC error.");
                    drop(tx.send(Err(CuaDriverError::new("rpc_error", msg))));
                } else {
                    let result = obj.get("result").cloned().unwrap_or(Value::Null);
                    drop(tx.send(Ok(result)));
                }
            }
        }));

        let inner_err = Arc::clone(&self.inner);
        let ready_err = Arc::new(());
        let _ = ready_err;
        // Wire transport error & close to fail all pending requests and mark not-ready.
        let inner_c = Arc::clone(&self.inner);
        let pending_c = Arc::clone(&self.pending_count);
        let closed_notify = Arc::clone(&self.closed_notify);
        let on_close_cb = self.on_close.clone();
        self.transport.on_error(Arc::new(move |err| {
            let mut s = inner_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.closed = true;
            let waiters = std::mem::take(&mut s.pending);
            pending_c.store(0, Ordering::SeqCst);
            drop(s);
            for (_, tx) in waiters {
                drop(tx.send(Err(err.clone())));
            }
        }));
        let pending_c2 = Arc::clone(&self.pending_count);
        self.transport.on_close(Arc::new(move || {
            let mut s = inner_c.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.closed = true;
            let waiters = std::mem::take(&mut s.pending);
            pending_c2.store(0, Ordering::SeqCst);
            drop(s);
            for (_, tx) in waiters {
                drop(tx.send(Err(CuaDriverError::new("transport_closed", "Computer Use bridge closed unexpectedly."))));
            }
            closed_notify.notify_waiters();
            if let Some(cb) = &on_close_cb {
                cb();
            }
        }));

        self.transport.start()?;

        let deadline = timeout.unwrap_or(DEFAULT_CALL_TIMEOUT);
        let init_params = json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "aiden-agent", "version": "1.0.0" }
        });
        self.send_rpc("initialize", init_params, deadline, cancel.clone()).await?;
        drop(self.transport.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await);

        let list_raw = self.send_rpc("tools/list", json!({}), deadline, cancel.clone()).await?;
        let catalog = parse_cua_driver_tools(&list_raw).map_err(|err| {
            let diag =
                self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).diagnostics.trim().to_owned();
            let msg = if diag.is_empty() { err.message } else { format!("{} ({diag})", err.message) };
            CuaDriverError::new("incompatible_driver", msg)
        })?;
        {
            let mut s = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.catalog = catalog.tools;
            s.schema_version = catalog.schema_version;
            s.capability_version = catalog.capability_version;
        }

        if start_driver_session {
            let mut start_args = Object::new();
            start_args.insert("session", Value::from(self.id.as_str()));
            let start_res = self
                .send_rpc(
                    "tools/call",
                    json!({ "name": "start_session", "arguments": Value::Object(start_args) }),
                    deadline,
                    cancel,
                )
                .await?;
            let is_err = start_res.as_object().and_then(|o| o.get("isError")).and_then(Value::as_bool).unwrap_or(false);
            if is_err {
                self.poison().await;
                return Err(CuaDriverError::new(
                    "session_start_failed",
                    "Computer Use failed to start a driver session.",
                ));
            }
            self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).session_started = true;
        }

        if self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).closed {
            return Err(CuaDriverError::new("transport_closed", "Computer Use bridge closed during connect."));
        }
        self.ready.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn send_rpc(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: Option<CancellationToken>,
    ) -> Result<Value, CuaDriverError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let request = json!({
            "method": method,
            "params": params,
            "jsonrpc": "2.0",
            "id": id as f64,
        });

        // Pre-validate exact client frame size BEFORE registering a pending handler
        // so locally rejected oversized frames never leak a handler or poison the session.
        let serialized = aiden_json::to_string(&request);
        if serialized.len() > CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES {
            return Err(CuaDriverError::new(
                "request_too_large",
                "Computer Use request exceeds the 1 MiB MCP message limit.",
            ));
        }

        let (tx, rx) = oneshot::channel();
        {
            let mut s = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.closed {
                return Err(CuaDriverError::new("session_unavailable", "Computer Use session is unavailable."));
            }
            s.pending.insert(id, tx);
            self.pending_count.store(s.pending.len(), Ordering::SeqCst);
        }

        if let Err(err) = self.transport.send(&request).await {
            let mut s = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.pending.remove(&id);
            self.pending_count.store(s.pending.len(), Ordering::SeqCst);
            return Err(err);
        }

        let wait = async {
            if let Some(c) = cancel {
                tokio::select! {
                    biased;
                    () = c.cancelled() => Err(CuaDriverError::new("cancelled", "Computer Use request was cancelled.")),
                    () = tokio::time::sleep(timeout) => Err(CuaDriverError::with_retryable("timeout", "Computer Use request timed out.", true)),
                    res = rx => res.unwrap_or_else(|_| Err(CuaDriverError::new("transport_closed", "Computer Use bridge closed."))),
                }
            } else {
                tokio::select! {
                    biased;
                    () = tokio::time::sleep(timeout) => Err(CuaDriverError::with_retryable("timeout", "Computer Use request timed out.", true)),
                    res = rx => res.unwrap_or_else(|_| Err(CuaDriverError::new("transport_closed", "Computer Use bridge closed."))),
                }
            }
        };

        let result = wait.await;
        if result.is_err() {
            let mut s = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.pending.remove(&id);
            self.pending_count.store(s.pending.len(), Ordering::SeqCst);
        }
        result
    }

    async fn poison(&self) {
        self.ready.store(false, Ordering::SeqCst);
        self.transport.close().await;
    }

    /// Marks the session broken and closes its transport without `end_session`
    /// (`CuaDriverSession.invalidate`), e.g. when its broker process died.
    pub async fn invalidate(&self) {
        self.poison().await;
    }

    /// Waits until the session's transport closes (useful in tests after killing a bridge).
    pub async fn wait_closed(&self) {
        loop {
            let notified = self.closed_notify.notified();
            if !self.is_ready_live() {
                return;
            }
            notified.await;
        }
    }

    fn is_ready_live(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
            && !self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).closed
    }
}

#[async_trait]
impl CuaDriverSessionLike for CuaDriverSession {
    fn ready(&self) -> bool {
        self.is_ready_live()
    }

    fn tool_catalog(&self) -> BTreeMap<String, CuaDriverToolInfo> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).catalog.clone()
    }

    async fn call_tool(
        &self,
        name: &str,
        args: Object,
        options: CuaDriverCallOptions,
    ) -> Result<Value, CuaDriverError> {
        if !self.is_ready_live() {
            return Err(CuaDriverError::new("session_unavailable", "Computer Use session is unavailable."));
        }
        if !CUA_DRIVER_ALLOWED_TOOLS.contains(&name) {
            return Err(CuaDriverError::new(
                "unsupported_tool",
                format!("Computer Use tool \"{name}\" is not allowlisted."),
            ));
        }
        if args.contains_key("_aiden_auth") {
            return Err(CuaDriverError::new("reserved_argument", "Computer Use rejected a private broker argument."));
        }

        // Wait for our turn in the serialized call queue, respecting caller abort
        // immediately without waiting for the active call to finish!
        let _queue_guard = if let Some(cancel) = &options.cancel {
            if cancel.is_cancelled() {
                self.poison().await;
                return Err(CuaDriverError::new("cancelled", "Computer Use request was cancelled."));
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.poison().await;
                    return Err(CuaDriverError::new("cancelled", "Computer Use request was cancelled."));
                }
                g = self.call_queue.lock() => g,
            }
        } else {
            self.call_queue.lock().await
        };

        if !self.is_ready_live() {
            return Err(CuaDriverError::new("session_unavailable", "Computer Use session is unavailable."));
        }

        let tool_info = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .catalog
            .get(name)
            .cloned()
            .ok_or_else(|| {
                CuaDriverError::new("unsupported_tool", format!("Computer Use tool \"{name}\" is unavailable."))
            })?;

        let mut call_args = args;
        if cua_driver_tool_declares_session(&tool_info)? {
            call_args.insert("session", Value::from(self.id.as_str()));
        }

        let timeout = options.timeout.unwrap_or(DEFAULT_CALL_TIMEOUT);
        let res = self
            .send_rpc(
                "tools/call",
                json!({ "name": name, "arguments": Value::Object(call_args) }),
                timeout,
                options.cancel,
            )
            .await;

        match res {
            Ok(v) => Ok(v),
            Err(err) if err.code == "request_too_large" => {
                // Locally rejected oversized frame must NOT poison the session.
                Err(err)
            }
            Err(err) if matches!(err.code.as_str(), "timeout" | "cancelled") => {
                self.poison().await;
                Err(err)
            }
            Err(err) => Err(err),
        }
    }

    async fn close(&self) -> Result<(), CuaDriverError> {
        let should_end = {
            let mut s = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let run_end = self.ready.swap(false, Ordering::SeqCst) && !s.closed && s.session_started;
            s.session_started = false;
            run_end
        };
        if should_end {
            let mut args = Object::new();
            args.insert("session", Value::from(self.id.as_str()));
            drop(
                self.send_rpc(
                    "tools/call",
                    json!({ "name": "end_session", "arguments": Value::Object(args) }),
                    Duration::from_secs(2),
                    None,
                )
                .await,
            );
        }
        self.transport.close().await;
        Ok(())
    }
}
