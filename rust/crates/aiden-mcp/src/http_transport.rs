//! `main/services/mcp-remote-transport.ts` over `@earendil-works/pi-mcp`'s
//! `StreamableHttpTransport`: the Streamable HTTP transport. Each JSON-RPC message is one POST
//! through the service's fetch policy (Aiden's headers, bounds and redirect rules); a JSON or SSE
//! answer carries the reply. A 401 (or a step-up 403) is handed to the OAuth provider once and the
//! request is retried with whatever credentials it left behind.
//!
//! After `notifications/initialized` the transport keeps the optional server-to-client GET stream
//! open, reconnecting with backoff (the server's `retry:` wins) when it drops. A server proving an
//! established session gone (404) retires the transport: the connection cache releases it at once
//! (`onTerminalFailure`) and it closes after the failing request settles. Closing aborts every
//! in-flight request, the GET stream included, and never waits on the network.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use aiden_json::Value;
use aiden_shared::redaction::redact_cut_diagnostic_text;

use crate::fetch_policy::{FetchBody, FetchHeaders, FetchRequest, FetchResponse, McpFetchPolicy};
use crate::rpc::{AbortSignal, McpError, McpErrorKind, McpFuture, SendOptions, Transport, TransportListener};

/// Pi's `MAX_ERROR_BODY_BYTES`: the excerpt of an error body an HTTP failure keeps.
const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;
/// Pi's `ERROR_MESSAGE_BODY_CHARS`.
const ERROR_MESSAGE_BODY_CHARS: usize = 500;
/// Pi's `DEFAULT_RECONNECT_INITIAL_DELAY_MS`.
const DEFAULT_RECONNECT_INITIAL_DELAY_MS: u64 = 1_000;
/// Pi's `DEFAULT_RECONNECT_MAX_DELAY_MS`.
const DEFAULT_RECONNECT_MAX_DELAY_MS: u64 = 30_000;
/// Pi's `DEFAULT_RECONNECT_MAX_RETRIES`.
const DEFAULT_RECONNECT_MAX_RETRIES: u32 = 5;

/// What a 401 (or a step-up 403) challenge carried, for the OAuth provider.
#[derive(Debug, Clone)]
pub struct AuthChallenge {
    /// The HTTP status (401, or 403 for `insufficient_scope`).
    pub status: u16,
    /// The `WWW-Authenticate` header, when the server sent one.
    pub www_authenticate: Option<String>,
    /// The service endpoint the request went to.
    pub service_url: String,
    /// The bearer token the request used, when any.
    pub token: Option<String>,
}

/// A remote transport's OAuth provider (pi's `AuthProvider`, `adaptOAuthProvider`): it supplies the
/// bearer token and recovers after a challenge. It is a trait so `aiden-mcp` carries no OAuth
/// dependency; `aiden-mcp-oauth` implements it over `McpOAuthProvider`. Both calls may block on the
/// network or on a shared refresh: the transport runs them off the async workers.
pub trait HttpAuthProvider: Send + Sync {
    /// The bearer token for the next request; the provider may renew one that is about to expire.
    fn token(&self) -> Result<Option<String>, McpError>;

    /// Recover after a challenge (refresh the grant, or report that a browser sign-in is needed).
    /// The transport retries the request once when this returns `Ok`.
    fn on_unauthorized(&self, challenge: &AuthChallenge) -> Result<(), McpError>;
}

/// Pi's `reconnect` options for the GET stream.
#[derive(Debug, Clone, Copy)]
pub struct McpReconnectOptions {
    /// First delay; doubled per attempt.
    pub initial_delay_ms: u64,
    /// The cap of a backoff delay (and how long a stream must stay up to count as healthy).
    pub max_delay_ms: u64,
    /// Reopen attempts before the stream is given up.
    pub max_retries: u32,
}

impl Default for McpReconnectOptions {
    fn default() -> Self {
        Self {
            initial_delay_ms: DEFAULT_RECONNECT_INITIAL_DELAY_MS,
            max_delay_ms: DEFAULT_RECONNECT_MAX_DELAY_MS,
            max_retries: DEFAULT_RECONNECT_MAX_RETRIES,
        }
    }
}

type TerminalFailure = Arc<dyn Fn() + Send + Sync>;

/// The transport's one-per-connection state.
pub struct McpHttpTransport {
    me: Weak<McpHttpTransport>,
    service_url: String,
    policy: Arc<McpFetchPolicy>,
    auth: Option<Arc<dyn HttpAuthProvider>>,
    listener: Mutex<Option<Arc<dyn TransportListener>>>,
    session_id: Mutex<Option<String>>,
    protocol_version: Mutex<Option<String>>,
    closed: AtomicBool,
    authorization_required: AtomicBool,
    expired: AtomicBool,
    /// Aborted by `close`: every in-flight request, the GET stream and its reconnect waits stop.
    lifetime: AbortSignal,
    get_stream_started: AtomicBool,
    reconnect: McpReconnectOptions,
    on_terminal_failure: Mutex<Option<TerminalFailure>>,
    retiring: AtomicBool,
}

impl std::fmt::Debug for McpHttpTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpHttpTransport").field("service_url", &self.service_url).finish_non_exhaustive()
    }
}

/// The resumption cursor of one SSE stream (pi's `cursor`).
#[derive(Debug, Default)]
struct StreamCursor {
    last_event_id: Option<String>,
    retry_ms: Option<u64>,
    received: bool,
}

/// One dispatched SSE event.
#[derive(Debug, Clone, PartialEq)]
struct SseEvent {
    event: Option<String>,
    data: String,
}

/// Pi's `consumeSseStream` line parser: complete events come out as their lines arrive, so a long
/// or endless stream never accumulates (the fetch policy already bounds each frame). `id:` and
/// `retry:` fields update the cursor.
#[derive(Default)]
struct SseReader {
    line: Vec<u8>,
    data: Vec<String>,
    event: Option<String>,
    previous_cr: bool,
}

impl SseReader {
    fn push(&mut self, chunk: &[u8], cursor: &mut StreamCursor) -> Vec<SseEvent> {
        let mut events = Vec::new();
        for &byte in chunk {
            if self.previous_cr && byte == b'\n' {
                self.previous_cr = false;
                continue;
            }
            self.previous_cr = byte == b'\r';
            if byte == b'\n' || byte == b'\r' {
                let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
                if let Some(event) = self.line_done(&line, cursor) {
                    events.push(event);
                }
            } else {
                self.line.push(byte);
            }
        }
        events
    }

    /// The end of the stream processes a final unterminated line and dispatches.
    fn finish(&mut self, cursor: &mut StreamCursor) -> Vec<SseEvent> {
        let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
        let mut events = Vec::new();
        if !line.is_empty()
            && let Some(event) = self.line_done(&line, cursor)
        {
            events.push(event);
        }
        events.extend(self.line_done("", cursor));
        events
    }

    fn line_done(&mut self, line: &str, cursor: &mut StreamCursor) -> Option<SseEvent> {
        if line.is_empty() {
            let event = self.event.take();
            if self.data.is_empty() {
                return None;
            }
            let data = std::mem::take(&mut self.data).join("\n");
            return Some(SseEvent { event, data });
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = match line.find(':') {
            Some(colon) => (&line[..colon], &line[colon + 1..]),
            None => (line, ""),
        };
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => self.data.push(value.to_owned()),
            "event" => self.event = Some(value.to_owned()),
            "id" if !value.contains('\0') => cursor.last_event_id = Some(value.to_owned()),
            "retry" if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                cursor.retry_ms = value.parse().ok();
            }
            _ => {}
        }
        None
    }
}

/// The JSON-RPC message an SSE event carries: events without data prime resumption, and other
/// event types are not JSON-RPC.
fn event_message(event: &SseEvent) -> Option<Result<Value, McpError>> {
    if event.data.trim().is_empty() || event.event.as_deref().is_some_and(|name| name != "message") {
        return None;
    }
    Some(aiden_json::parse(&event.data).map_err(|error| McpError::io(error.to_string())))
}

/// An incremental SSE reader over `SseReader` that yields the JSON-RPC messages (unparseable
/// events are skipped); a request's own SSE answer uses it.
#[derive(Default)]
struct SseParser {
    reader: SseReader,
    cursor: StreamCursor,
}

impl SseParser {
    /// Feed bytes; every message they complete.
    fn push(&mut self, chunk: &[u8]) -> Vec<Value> {
        let events = self.reader.push(chunk, &mut self.cursor);
        events.iter().filter_map(event_message).filter_map(Result::ok).collect()
    }

    /// The end of the stream dispatches a final unterminated event.
    fn finish(&mut self) -> Option<Value> {
        let events = self.reader.finish(&mut self.cursor);
        events.iter().filter_map(event_message).filter_map(Result::ok).next_back()
    }
}

/// Whether `message` is the JSON-RPC response (or error) to request `id`.
fn answers(message: &Value, id: Option<&Value>) -> bool {
    id.is_some()
        && message.get("method").is_none()
        && message.get("id") == id
        && (message.get("result").is_some() || message.get("error").is_some())
}

/// `parseWwwAuthenticate`: `insufficient_scope` says the tokens are fine but lack a scope.
fn insufficient_scope(header: Option<&str>) -> bool {
    let Some(header) = header else { return false };
    let lowercase = header.to_ascii_lowercase();
    if !(lowercase.starts_with("bearer") || lowercase.starts_with("dpop")) {
        return false;
    }
    lowercase.contains("insufficient_scope")
}

/// A status the OAuth provider can recover from once: a 401, or a 403 step-up challenge.
fn is_auth_challenge(status: u16, headers: &FetchHeaders) -> bool {
    status == 401 || (status == 403 && insufficient_scope(headers.get("www-authenticate")))
}

/// Pi's `isTransientStatus`: statuses worth retrying when a stream fails to (re)open.
fn is_transient_status(status: u16) -> bool {
    status == 408 || status == 429 || status >= 500
}

/// Pi's `isRetryable`: network failures (`TypeError`, an errno) and transient statuses are retried;
/// auth, session and protocol errors are not.
fn is_retryable(error: &McpError) -> bool {
    if *error.kind() == McpErrorKind::Http {
        return error.status().is_some_and(is_transient_status);
    }
    if error.class_name() == "TypeError" {
        return true;
    }
    error.code().or(error.errno()).is_some_and(|code| code.starts_with('E') || code.starts_with("UND_ERR"))
}

/// Pi's `describeHttpFailure`. The body is redacted before it is shortened, so the cut never
/// leaves half a secret that no pattern knows. The excerpt itself may be cut, by its limit or by a
/// connection that broke.
fn describe_http_failure(status: u16, body: &str) -> String {
    let safe = redact_cut_diagnostic_text(body);
    let text = safe.trim();
    let snippet = if text.chars().count() > ERROR_MESSAGE_BODY_CHARS {
        format!("{}...", text.chars().take(ERROR_MESSAGE_BODY_CHARS - 3).collect::<String>())
    } else {
        text.to_owned()
    };
    if snippet.is_empty() {
        format!("MCP HTTP request failed with status {status}")
    } else {
        format!("MCP HTTP request failed with status {status}: {snippet}")
    }
}

/// Pi's `readBodyText` bounded to `max_bytes`; the rest is cancelled.
async fn read_excerpt(response: &FetchResponse, max_bytes: usize) -> String {
    let Some(body) = &response.body else { return String::new() };
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = body.next_chunk().await {
        let room = max_bytes - bytes.len();
        if chunk.len() > room {
            bytes.extend_from_slice(&chunk[..room]);
            body.cancel(McpError::io("MCP error body excerpt read."));
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Pi's `discard`.
fn discard(response: &FetchResponse) {
    if let Some(body) = &response.body {
        body.cancel(McpError::io("MCP response discarded."));
    }
}

fn media_type(response: &FetchResponse) -> String {
    response
        .headers
        .get("content-type")
        .map(|content_type| content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase())
        .unwrap_or_default()
}

/// A blocking provider call off the async workers (the provider may refresh over the network or
/// wait on another connection's refresh of the same grant).
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, McpError> + Send + 'static,
) -> Result<T, McpError> {
    match tokio::runtime::Handle::try_current() {
        Ok(_) => tokio::task::spawn_blocking(work)
            .await
            .unwrap_or_else(|_| Err(McpError::io("The MCP authorization provider failed."))),
        Err(_) => work(),
    }
}

impl McpHttpTransport {
    /// A transport for `service_url` over `policy`.
    pub fn new(service_url: impl Into<String>, policy: Arc<McpFetchPolicy>) -> Arc<Self> {
        Self::build(service_url.into(), policy, None, McpReconnectOptions::default())
    }

    /// A transport that sends `auth`'s bearer token and recovers once from a 401/step-up challenge.
    pub fn with_auth(
        service_url: impl Into<String>,
        policy: Arc<McpFetchPolicy>,
        auth: Arc<dyn HttpAuthProvider>,
    ) -> Arc<Self> {
        Self::build(service_url.into(), policy, Some(auth), McpReconnectOptions::default())
    }

    /// A transport with explicit GET-stream reconnect options (pi's `reconnect`).
    pub fn with_options(
        service_url: impl Into<String>,
        policy: Arc<McpFetchPolicy>,
        auth: Option<Arc<dyn HttpAuthProvider>>,
        reconnect: McpReconnectOptions,
    ) -> Arc<Self> {
        Self::build(service_url.into(), policy, auth, reconnect)
    }

    fn build(
        service_url: String,
        policy: Arc<McpFetchPolicy>,
        auth: Option<Arc<dyn HttpAuthProvider>>,
        reconnect: McpReconnectOptions,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            service_url,
            policy,
            auth,
            listener: Mutex::new(None),
            session_id: Mutex::new(None),
            protocol_version: Mutex::new(None),
            closed: AtomicBool::new(false),
            authorization_required: AtomicBool::new(false),
            expired: AtomicBool::new(false),
            lifetime: AbortSignal::new(),
            get_stream_started: AtomicBool::new(false),
            reconnect,
            on_terminal_failure: Mutex::new(None),
            retiring: AtomicBool::new(false),
        })
    }

    /// Whether the server answered 401: a browser sign-in is required.
    pub fn authorization_required(&self) -> bool {
        self.authorization_required.load(Ordering::SeqCst)
    }

    /// Whether the server proved an established session gone (404).
    pub fn session_expired(&self) -> bool {
        self.expired.load(Ordering::SeqCst)
    }

    /// The session id the server assigned, if any.
    pub fn session_id(&self) -> Option<String> {
        self.session_id.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Whether `close` ran (the transport closed itself after a session loss, or its owner did).
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn headers(&self, extra: &[(&str, String)], token: Option<&str>) -> FetchHeaders {
        let mut headers = FetchHeaders::new();
        for (name, value) in extra {
            headers.set(*name, value.clone());
        }
        if let Some(session) = self.session_id() {
            headers.set("mcp-session-id", session);
        }
        if let Some(version) = self.protocol_version.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            headers.set("mcp-protocol-version", version);
        }
        if let Some(token) = token {
            headers.set("authorization", format!("Bearer {token}"));
        }
        headers
    }

    async fn token(&self) -> Result<Option<String>, McpError> {
        let Some(auth) = self.auth.clone() else { return Ok(None) };
        blocking(move || auth.token()).await
    }

    /// Pi's `authorizedFetch`: fetch with auth headers. A 401 (or a 403 asking for more scope) is
    /// handed to the auth provider once, and the request is retried with whatever credentials it
    /// left behind. `signal` (and a `tools/call`'s `guard`) only stop dispatch: getting a token or
    /// the recovery can take a while, and a request its sender gave up on (or whose authority
    /// changed) in the meantime must not reach the server. Neither aborts the shared recovery.
    async fn authorized_fetch(
        &self,
        method: &str,
        extra: &[(&str, String)],
        body: Option<&[u8]>,
        options: &SendOptions,
    ) -> Result<FetchResponse, McpError> {
        let mut attempt = 0;
        loop {
            let token = self.token().await?;
            if let Some(signal) = &options.signal
                && signal.is_aborted()
            {
                return Err(signal.reason().unwrap_or_else(|| McpError::cancelled("This operation was aborted")));
            }
            if let Some(guard) = &options.guard {
                guard()?;
            }
            let mut request = match body {
                Some(body) => FetchRequest::post(self.service_url.clone(), body.to_vec()),
                None => FetchRequest::get(self.service_url.clone()),
            };
            request.method = method.to_owned();
            request.headers = self.headers(extra, token.as_deref());
            request.signal = Some(self.lifetime.clone());
            let response = self.policy.call(request).await?;
            let Some(auth) = self.auth.clone() else { return Ok(response) };
            if attempt > 0 || !is_auth_challenge(response.status, &response.headers) {
                return Ok(response);
            }
            let challenge = AuthChallenge {
                status: response.status,
                www_authenticate: response.headers.get("www-authenticate").map(str::to_owned),
                service_url: self.service_url.clone(),
                token,
            };
            let recovered = blocking(move || auth.on_unauthorized(&challenge)).await;
            discard(&response);
            if let Err(error) = recovered {
                self.authorization_required.store(true, Ordering::SeqCst);
                return Err(error);
            }
            attempt += 1;
        }
    }

    /// Pi's `checkResponse`.
    async fn check_response(&self, response: &FetchResponse) -> Result<(), McpError> {
        if response.ok() {
            return Ok(());
        }
        let body = read_excerpt(response, MAX_ERROR_BODY_BYTES).await;
        if response.status == 401 {
            self.authorization_required.store(true, Ordering::SeqCst);
            return Err(McpError::auth_required(Some(401)));
        }
        if response.status == 403 && insufficient_scope(response.headers.get("www-authenticate")) {
            return Err(McpError::auth_required(Some(403)));
        }
        if response.status == 404 && self.session_id().is_some() {
            self.expired.store(true, Ordering::SeqCst);
            return Err(McpError::session_expired());
        }
        Err(McpError::http(response.status, describe_http_failure(response.status, &body)))
    }

    fn capture_session(&self, response: &FetchResponse) {
        if let Some(session) = response.headers.get("mcp-session-id") {
            *self.session_id.lock().unwrap_or_else(PoisonError::into_inner) = Some(session.to_owned());
        }
    }

    fn listener(&self) -> Option<Arc<dyn TransportListener>> {
        self.listener.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn deliver(&self, message: Value) {
        if let Some(listener) = self.listener() {
            listener.message(message);
        }
    }

    /// `emitError`, with Aiden's hook: only an established session's 404 (pi's
    /// `McpSessionExpiredError`) proves session loss and retires the transport. Other failures,
    /// optional GET-stream ones included, leave the client usable.
    fn emit_error(&self, error: McpError) {
        if *error.kind() == McpErrorKind::SessionExpired {
            self.retire();
        }
        if let Some(listener) = self.listener() {
            listener.error(error);
        }
    }

    /// Release cache ownership now (`onTerminalFailure`); close after the failing request settles.
    fn retire(&self) {
        if self.lifetime.is_aborted() || self.retiring.swap(true, Ordering::SeqCst) {
            return;
        }
        let terminal = self.on_terminal_failure.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(terminal) = terminal {
            terminal();
        }
        let Some(me) = self.me.upgrade() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(async move {
            // `setImmediate`: the failing request rejects to its caller first.
            tokio::task::yield_now().await;
            me.close().await.ok();
        });
    }

    /// Pi's `startGetStream`: the server-to-client stream may only open once the session is
    /// initialized.
    fn start_get_stream(&self) {
        if self.is_closed() || self.get_stream_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(me) = self.me.upgrade() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(async move { me.run_get_stream().await });
    }

    /// Pi's `runGetStream`: keep the server-to-client stream open, reconnecting with backoff when it
    /// drops.
    async fn run_get_stream(self: Arc<Self>) {
        let mut cursor = StreamCursor::default();
        let mut attempt: u32 = 0;
        while !self.is_closed() {
            let outcome = async {
                let Some(body) = self.open_sse_stream(cursor.last_event_id.clone()).await? else {
                    return Ok(false);
                };
                let opened = tokio::time::Instant::now();
                self.consume_sse(body, &mut cursor).await?;
                // A stream that stayed up for a while counts as healthy, even if it was idle.
                if cursor.received || opened.elapsed() > Duration::from_millis(self.reconnect.max_delay_ms) {
                    attempt = 0;
                }
                Ok::<bool, McpError>(true)
            }
            .await;
            match outcome {
                // The server does not offer a GET stream.
                Ok(false) => return,
                Ok(true) => {}
                Err(error) => {
                    if self.is_closed() {
                        return;
                    }
                    if !is_retryable(&error) {
                        self.emit_error(error);
                        return;
                    }
                }
            }
            cursor.received = false;
            if attempt >= self.reconnect.max_retries {
                self.emit_error(McpError::io("MCP server-to-client stream dropped and could not be reopened"));
                return;
            }
            let delay = self.reconnect_delay(attempt, cursor.retry_ms);
            attempt += 1;
            if !self.sleep(delay).await {
                return;
            }
        }
    }

    /// Pi's `openSseStream`: `None` when the server answers 405 (no GET stream).
    async fn open_sse_stream(&self, last_event_id: Option<String>) -> Result<Option<Arc<dyn FetchBody>>, McpError> {
        let mut extra = vec![("accept", "text/event-stream".to_owned())];
        if let Some(id) = last_event_id {
            extra.push(("last-event-id", id));
        }
        let response = self.authorized_fetch("GET", &extra, None, &SendOptions::default()).await?;
        if response.status == 405 {
            discard(&response);
            return Ok(None);
        }
        self.check_response(&response).await?;
        self.capture_session(&response);
        let media = media_type(&response);
        match (&response.body, media.as_str()) {
            (Some(body), "text/event-stream") => Ok(Some(body.clone())),
            _ => {
                discard(&response);
                let shown = if media.is_empty() { "missing".to_owned() } else { media };
                Err(McpError::http(response.status, format!("Unsupported MCP GET response content type: {shown}")))
            }
        }
    }

    /// Pi's `consumeSse` over the GET stream: deliver each message as it completes.
    async fn consume_sse(&self, body: Arc<dyn FetchBody>, cursor: &mut StreamCursor) -> Result<(), McpError> {
        let mut reader = SseReader::default();
        loop {
            let chunk = tokio::select! {
                chunk = body.next_chunk() => chunk,
                reason = self.lifetime.cancelled() => {
                    body.cancel(reason.clone());
                    return Err(reason);
                }
            };
            let events = match chunk {
                Ok(Some(chunk)) => reader.push(&chunk, cursor),
                Ok(None) => {
                    let events = reader.finish(cursor);
                    self.dispatch_events(events, cursor);
                    return Ok(());
                }
                Err(error) => {
                    body.cancel(error.clone());
                    return Err(error);
                }
            };
            self.dispatch_events(events, cursor);
        }
    }

    fn dispatch_events(&self, events: Vec<SseEvent>, cursor: &mut StreamCursor) {
        for event in events {
            cursor.received = true;
            match event_message(&event) {
                Some(Ok(message)) => self.deliver(message),
                Some(Err(error)) => self.emit_error(error),
                None => {}
            }
        }
    }

    fn reconnect_delay(&self, attempt: u32, server_delay_ms: Option<u64>) -> u64 {
        if let Some(delay) = server_delay_ms {
            return delay;
        }
        let factor = 2u64.saturating_pow(attempt);
        self.reconnect.initial_delay_ms.saturating_mul(factor).min(self.reconnect.max_delay_ms)
    }

    /// Resolves false when the transport closed while waiting.
    async fn sleep(&self, ms: u64) -> bool {
        if self.lifetime.is_aborted() {
            return false;
        }
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(ms)) => true,
            _ = self.lifetime.cancelled() => false,
        }
    }

    /// One send (pi `send` + Aiden's session-loss retire).
    async fn send_message(&self, message: Value, options: SendOptions) -> Result<(), McpError> {
        if self.is_closed() {
            return Err(McpError::closed());
        }
        let outcome = self.send_inner(message, options).await;
        if let Err(error) = &outcome
            && *error.kind() == McpErrorKind::SessionExpired
        {
            self.retire();
        }
        outcome
    }

    async fn send_inner(&self, message: Value, options: SendOptions) -> Result<(), McpError> {
        let is_request = message.get("method").is_some() && message.get("id").is_some_and(|id| !id.is_null());
        let method = message.get("method").and_then(Value::as_str).unwrap_or_default().to_owned();
        if method == "initialize"
            && let Some(params) = message.get("params")
            && let Some(version) = params.get("protocolVersion").and_then(Value::as_str)
        {
            *self.protocol_version.lock().unwrap_or_else(PoisonError::into_inner) = Some(version.to_owned());
        }
        // Only a `tools/call` carries tool authority; every other message ignores the guard.
        let options = if method == "tools/call" { options } else { SendOptions { guard: None, ..options } };
        let body = aiden_json::to_string(&message).into_bytes();
        let extra = [
            ("accept", "application/json, text/event-stream".to_owned()),
            ("content-type", "application/json".to_owned()),
        ];
        let response = self.authorized_fetch("POST", &extra, Some(&body), &options).await?;
        self.check_response(&response).await?;
        self.capture_session(&response);
        if !is_request {
            // Notifications and responses are acknowledged with 202 and carry no reply.
            discard(&response);
            if method == "notifications/initialized" {
                self.start_get_stream();
            }
            return Ok(());
        }
        let content_type = media_type(&response);
        if content_type != "text/event-stream" {
            let text = response.text().await?;
            let messages = if text.trim().is_empty() {
                Vec::new()
            } else {
                aiden_json::parse(&text)
                    .map(|value| if let Value::Array(entries) = value { entries } else { vec![value] })
                    .unwrap_or_default()
            };
            for message in messages {
                self.deliver(message);
            }
            return Ok(());
        }
        // An SSE answer: deliver each event as it completes and stop reading once the request's
        // own response arrived (a server may keep the stream open after it).
        let Some(body) = response.body.clone() else { return Ok(()) };
        let request_id = message.get("id").cloned();
        let mut parser = SseParser::default();
        loop {
            let Some(chunk) = body.next_chunk().await? else {
                if let Some(last) = parser.finish() {
                    self.deliver(last);
                }
                return Ok(());
            };
            for event in parser.push(&chunk) {
                let done = answers(&event, request_id.as_ref());
                self.deliver(event);
                if done {
                    body.cancel(McpError::io("MCP response received."));
                    return Ok(());
                }
            }
        }
    }
}

impl Transport for McpHttpTransport {
    fn start(&self) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move { if self.is_closed() { Err(McpError::closed()) } else { Ok(()) } })
    }

    fn send(&self, message: Value) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(self.send_message(message, SendOptions::default()))
    }

    fn send_with(&self, message: Value, options: SendOptions) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(self.send_message(message, options))
    }

    /// Abort first: closing never waits on the network (no session DELETE).
    fn close(&self) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::SeqCst) {
                return Ok(());
            }
            self.lifetime.abort(McpError::io("MCP connection closed."));
            if let Some(listener) = self.listener() {
                listener.closed();
            }
            Ok(())
        })
    }

    fn set_listener(&self, listener: Arc<dyn TransportListener>) {
        *self.listener.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener);
    }

    fn set_terminal_failure_listener(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        *self.on_terminal_failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::time::Duration;

    use super::*;
    use crate::fetch_policy::{McpFetchPolicyOptions, SystemFetch};

    #[test]
    fn sse_events_split_on_any_line_ending_and_strip_one_leading_space() {
        let mut parser = SseParser::default();
        let mut out = parser.push(b"data: {\"a\":1}\r\rdata:  {\"b\"");
        out.extend(parser.push(b":2}\n\ndata:{\"c\":3}"));
        out.extend(parser.finish());
        assert_eq!(out, vec![aiden_json::json!({"a": 1}), aiden_json::json!({"b": 2}), aiden_json::json!({"c": 3})]);
    }

    struct Recording(Mutex<Vec<Value>>);

    /// A provider that hands out `tokens` in order and records each challenge.
    struct RotatingAuth {
        tokens: Mutex<std::collections::VecDeque<Option<String>>>,
        challenges: Mutex<Vec<AuthChallenge>>,
        fail: bool,
    }

    impl RotatingAuth {
        fn new(tokens: &[Option<&str>], fail: bool) -> Arc<Self> {
            Arc::new(Self {
                tokens: Mutex::new(tokens.iter().map(|token| token.map(str::to_owned)).collect()),
                challenges: Mutex::new(Vec::new()),
                fail,
            })
        }
    }

    impl HttpAuthProvider for RotatingAuth {
        fn token(&self) -> Result<Option<String>, McpError> {
            Ok(self.tokens.lock().unwrap_or_else(PoisonError::into_inner).pop_front().flatten())
        }

        fn on_unauthorized(&self, challenge: &AuthChallenge) -> Result<(), McpError> {
            self.challenges.lock().unwrap_or_else(PoisonError::into_inner).push(challenge.clone());
            if self.fail {
                return Err(McpError::auth_required(Some(challenge.status)));
            }
            Ok(())
        }
    }

    /// One loopback MCP endpoint; records the `Authorization` header of every POST and answers
    /// `statuses` in order, with a JSON-RPC result once authorized. Each connection can carry more
    /// than one request (a client may reuse it), and connections are served concurrently.
    fn auth_server(statuses: Vec<u16>) -> (String, Arc<Mutex<Vec<Option<String>>>>, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let statuses = Arc::new(Mutex::new(std::collections::VecDeque::from(statuses)));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let recorded = Arc::clone(&recorded);
                let statuses = Arc::clone(&statuses);
                std::thread::spawn(move || serve_requests(stream, recorded, statuses, port));
            }
        });
        (format!("http://127.0.0.1:{port}/mcp"), seen, port)
    }

    fn serve_requests(
        mut stream: std::net::TcpStream,
        recorded: Arc<Mutex<Vec<Option<String>>>>,
        statuses: Arc<Mutex<std::collections::VecDeque<u16>>>,
        port: u16,
    ) {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let header_end = loop {
                if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                    break position;
                }
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                }
            };
            let request = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
            let length: usize = request
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.trim().eq_ignore_ascii_case("content-length").then(|| value.trim().parse().ok()).flatten()
                })
                .unwrap_or(0);
            let body_start = header_end + 4;
            while buffer.len() < body_start + length {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                }
            }
            buffer.drain(..body_start + length);
            let authorization = request.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim().eq_ignore_ascii_case("authorization").then(|| value.trim().to_owned())
            });
            recorded.lock().unwrap_or_else(PoisonError::into_inner).push(authorization);
            let Some(status) = statuses.lock().unwrap_or_else(PoisonError::into_inner).pop_front() else { return };
            let body =
                if status == 401 { String::new() } else { "{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}".to_owned() };
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nwww-authenticate: Bearer resource_metadata=\"http://127.0.0.1:{port}/.well-known/oauth-protected-resource\"\r\nconnection: close\r\n\r\n",
                body.len()
            );
            if stream.write_all(head.as_bytes()).is_err() || stream.write_all(body.as_bytes()).is_err() {
                return;
            }
            stream.flush().ok();
            // `connection: close`: one request per connection after all, and the next request opens
            // a new one (a client that pipelines on the same socket still works).
            if status != 401 {
                return;
            }
        }
    }

    #[tokio::test]
    async fn a_401_asks_the_oauth_provider_then_retries_once_with_the_new_token() {
        let (url, seen, port) = auth_server(vec![401, 200]);
        let policy = crate::fetch_policy::McpFetchPolicy::new(McpFetchPolicyOptions::new(&url, SystemFetch::new()))
            .expect("policy");
        let auth = RotatingAuth::new(&[None, Some("fresh")], false);
        let transport = McpHttpTransport::with_auth(&url, policy, auth.clone());
        let listener = Arc::new(Recording(Mutex::new(Vec::new())));
        transport.set_listener(listener.clone());
        let request = aiden_json::json!({"jsonrpc": "2.0", "id": 7, "method": "initialize"});
        tokio::time::timeout(Duration::from_secs(10), transport.send(request))
            .await
            .expect("send returns")
            .expect("the retry succeeds");
        assert!(!transport.authorization_required());
        assert_eq!(
            seen.lock().unwrap_or_else(PoisonError::into_inner).clone(),
            vec![None, Some("Bearer fresh".to_owned())]
        );
        let challenges = auth.challenges.lock().unwrap_or_else(PoisonError::into_inner).clone();
        assert_eq!(challenges.len(), 1);
        assert_eq!(challenges[0].status, 401);
        assert_eq!(
            challenges[0].www_authenticate.as_deref(),
            Some(
                format!("Bearer resource_metadata=\"http://127.0.0.1:{port}/.well-known/oauth-protected-resource\"")
                    .as_str()
            )
        );
        assert_eq!(listener.0.lock().unwrap_or_else(PoisonError::into_inner).len(), 1);
    }

    #[tokio::test]
    async fn a_second_401_after_recovery_is_reported_as_authorization_required() {
        let (url, seen, _port) = auth_server(vec![401, 401]);
        let policy = crate::fetch_policy::McpFetchPolicy::new(McpFetchPolicyOptions::new(&url, SystemFetch::new()))
            .expect("policy");
        let auth = RotatingAuth::new(&[None, Some("still-stale")], false);
        let transport = McpHttpTransport::with_auth(&url, policy, auth.clone());
        let request = aiden_json::json!({"jsonrpc": "2.0", "id": 7, "method": "initialize"});
        let error = tokio::time::timeout(Duration::from_secs(10), transport.send(request))
            .await
            .expect("send returns")
            .expect_err("the second 401 is not retried");
        assert_eq!(error.class_name(), "McpAuthRequiredError");
        assert_eq!(error.status(), Some(401));
        assert!(transport.authorization_required());
        assert_eq!(seen.lock().unwrap_or_else(PoisonError::into_inner).len(), 2, "one retry, never a loop");
    }

    #[tokio::test]
    async fn a_provider_that_needs_sign_in_stops_the_request_with_its_own_error() {
        let (url, seen, _port) = auth_server(vec![401]);
        let policy = crate::fetch_policy::McpFetchPolicy::new(McpFetchPolicyOptions::new(&url, SystemFetch::new()))
            .expect("policy");
        let auth = RotatingAuth::new(&[None], true);
        let transport = McpHttpTransport::with_auth(&url, policy, auth);
        let request = aiden_json::json!({"jsonrpc": "2.0", "id": 7, "method": "initialize"});
        let error = tokio::time::timeout(Duration::from_secs(10), transport.send(request))
            .await
            .expect("send returns")
            .expect_err("no token was issued");
        assert_eq!(error.class_name(), "McpAuthRequiredError");
        assert_eq!(seen.lock().unwrap_or_else(PoisonError::into_inner).len(), 1, "no retry without a token");
    }

    impl TransportListener for Recording {
        fn message(&self, message: Value) {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push(message);
        }

        fn error(&self, _error: McpError) {}

        fn closed(&self) {}
    }

    #[tokio::test]
    async fn an_sse_reply_completes_the_send_while_the_server_keeps_the_stream_open() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let mut buffer = [0u8; 8192];
            if stream.read(&mut buffer).is_err() {
                return;
            }
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n\
                      data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n\
                      data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\n",
                )
                .ok();
            stream.flush().ok();
            // Hold the stream open until the client hangs up (it must not wait for this).
            let mut rest = [0u8; 64];
            while matches!(stream.read(&mut rest), Ok(read) if read > 0) {}
        });
        let url = format!("http://127.0.0.1:{port}/mcp");
        let policy = crate::fetch_policy::McpFetchPolicy::new(McpFetchPolicyOptions::new(&url, SystemFetch::new()))
            .expect("policy");
        let transport = McpHttpTransport::new(&url, policy);
        let listener = Arc::new(Recording(Mutex::new(Vec::new())));
        transport.set_listener(listener.clone());
        let request = aiden_json::json!({"jsonrpc": "2.0", "id": 7, "method": "tools/list"});
        tokio::time::timeout(Duration::from_secs(10), transport.send(request))
            .await
            .expect("send returns once the reply arrived")
            .expect("send");
        let messages = listener.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].get("id"), Some(&Value::from(7)));
    }

    // rust-only: main copies the body into the error as it is.
    #[test]
    fn an_http_failure_hides_a_registered_key_the_server_repeats() {
        let group = "test:http-failure";
        aiden_shared::redaction::register_secret_values(group, ["q7Zp0xW3vN8mT2zz"]);
        assert_eq!(
            describe_http_failure(403, "invalid key q7Zp0xW3vN8mT2zz"),
            "MCP HTTP request failed with status 403: invalid key [redacted]"
        );
        // Neither the 500-character cut nor the end of the excerpt leaves half of it.
        for body in [format!("{} q7Zp0xW3vN8mT2zz tail", "x".repeat(485)), "invalid key q7Zp0xW3".to_owned()] {
            assert!(!describe_http_failure(403, &body).contains("q7Zp"), "{body}");
        }
        aiden_shared::redaction::clear_secret_group(group);
        // Nor does it leave half of a value that only its name gives away.
        for body in ["{\"password\": \"korrekt pferd9", "postgres://app:q7Zp0xW3", "invalid ghp_q7Zp0"] {
            let shown = describe_http_failure(403, body);
            assert!(!["korrekt", "pferd9", "q7Zp"].iter().any(|part| shown.contains(part)), "{shown}");
        }
        assert!(describe_http_failure(404, "no such page: /mcp").ends_with(": no such page: /mcp"));
    }
}
