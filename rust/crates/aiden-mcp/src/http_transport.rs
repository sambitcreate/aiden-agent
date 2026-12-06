//! `main/services/mcp-remote-transport.ts`: the Streamable HTTP transport. Each JSON-RPC message
//! is one POST through the service's fetch policy (Aiden's headers, bounds and redirect rules);
//! a JSON or single-event SSE answer carries the reply, and a server that answers 401 raises the
//! authorization requirement the sign-in flow handles. Server-initiated notification streams are
//! opened by the app wiring when it subscribes (`GET`); this transport sends and answers requests.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::Value;

use crate::fetch_policy::{FetchHeaders, FetchRequest, McpFetchPolicy};
use crate::rpc::{McpError, McpFuture, Transport, TransportListener};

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
/// dependency; `aiden-mcp-oauth` implements it over `McpOAuthProvider`.
pub trait HttpAuthProvider: Send + Sync {
    /// The bearer token for the next request; the provider may renew one that is about to expire.
    fn token(&self) -> Result<Option<String>, McpError>;

    /// Recover after a challenge (refresh the grant, or report that a browser sign-in is needed).
    /// The transport retries the request once when this returns `Ok`.
    fn on_unauthorized(&self, challenge: &AuthChallenge) -> Result<(), McpError>;
}

/// The transport's one-per-connection state.
pub struct McpHttpTransport {
    service_url: String,
    policy: Arc<McpFetchPolicy>,
    auth: Option<Arc<dyn HttpAuthProvider>>,
    listener: Mutex<Option<Arc<dyn TransportListener>>>,
    session_id: Mutex<Option<String>>,
    protocol_version: Mutex<Option<String>>,
    closed: AtomicBool,
    authorization_required: AtomicBool,
    expired: AtomicBool,
}

impl std::fmt::Debug for McpHttpTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpHttpTransport").field("service_url", &self.service_url).finish_non_exhaustive()
    }
}

impl McpHttpTransport {
    /// A transport for `service_url` over `policy`.
    pub fn new(service_url: impl Into<String>, policy: Arc<McpFetchPolicy>) -> Arc<Self> {
        Self::build(service_url.into(), policy, None)
    }

    /// A transport that sends `auth`'s bearer token and recovers once from a 401/step-up challenge.
    pub fn with_auth(
        service_url: impl Into<String>,
        policy: Arc<McpFetchPolicy>,
        auth: Arc<dyn HttpAuthProvider>,
    ) -> Arc<Self> {
        Self::build(service_url.into(), policy, Some(auth))
    }

    fn build(service_url: String, policy: Arc<McpFetchPolicy>, auth: Option<Arc<dyn HttpAuthProvider>>) -> Arc<Self> {
        Arc::new(Self {
            service_url,
            policy,
            auth,
            listener: Mutex::new(None),
            session_id: Mutex::new(None),
            protocol_version: Mutex::new(None),
            closed: AtomicBool::new(false),
            authorization_required: AtomicBool::new(false),
            expired: AtomicBool::new(false),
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

    fn headers(&self, token: Option<&str>) -> FetchHeaders {
        let mut headers = FetchHeaders::new();
        headers.set("content-type", "application/json");
        headers.set("accept", "application/json, text/event-stream");
        if let Some(version) = self.protocol_version.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            headers.set("mcp-protocol-version", version);
        }
        if let Some(session) = self.session_id.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            headers.set("mcp-session-id", session);
        }
        if let Some(token) = token {
            headers.set("authorization", format!("Bearer {token}"));
        }
        headers
    }

    /// One POST through the policy.
    async fn post(&self, message: &Value, token: Option<&str>) -> Result<crate::fetch_policy::FetchResponse, McpError> {
        let mut request = FetchRequest::post(self.service_url.clone(), aiden_json::to_string(message).into_bytes());
        request.headers = self.headers(token);
        self.policy.call(request).await
    }

    fn deliver(&self, message: Value) {
        let listener = self.listener.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(listener) = listener {
            listener.message(message);
        }
    }
}

/// An incremental SSE reader: complete events come out as their lines arrive, so a long or
/// endless stream never accumulates (the fetch policy already bounds each frame).
#[derive(Default)]
struct SseParser {
    line: Vec<u8>,
    data: Vec<String>,
    previous_cr: bool,
}

impl SseParser {
    /// Feed bytes; every event they complete, parsed as JSON (unparseable events are skipped).
    fn push(&mut self, chunk: &[u8]) -> Vec<Value> {
        let mut messages = Vec::new();
        for &byte in chunk {
            if self.previous_cr && byte == b'\n' {
                self.previous_cr = false;
                continue;
            }
            self.previous_cr = byte == b'\r';
            if byte == b'\n' || byte == b'\r' {
                let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
                if let Some(message) = self.line_done(&line) {
                    messages.push(message);
                }
            } else {
                self.line.push(byte);
            }
        }
        messages
    }

    /// The end of the stream dispatches a final unterminated event.
    fn finish(&mut self) -> Option<Value> {
        let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
        self.line_done(&line).or_else(|| self.line_done(""))
    }

    fn line_done(&mut self, line: &str) -> Option<Value> {
        if line.is_empty() {
            if self.data.is_empty() {
                return None;
            }
            let joined = std::mem::take(&mut self.data).join("\n");
            return aiden_json::parse(&joined).ok();
        }
        if let Some(payload) = line.strip_prefix("data:") {
            self.data.push(payload.strip_prefix(' ').unwrap_or(payload).to_owned());
        }
        None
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

impl Transport for McpHttpTransport {
    fn start(&self) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move { Ok(()) })
    }

    fn send(&self, message: Value) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move {
            if self.closed.load(Ordering::SeqCst) {
                return Err(McpError::closed());
            }
            let notification = message.get("method").is_some() && message.get("id").is_none();
            let method = message.get("method").and_then(Value::as_str).unwrap_or_default().to_owned();
            if method == "initialize"
                && let Some(params) = message.get("params")
                && let Some(version) = params.get("protocolVersion").and_then(Value::as_str)
            {
                *self.protocol_version.lock().unwrap_or_else(PoisonError::into_inner) = Some(version.to_owned());
            }
            let mut token = match &self.auth {
                Some(auth) => auth.token()?,
                None => None,
            };
            let mut response = self.post(&message, token.as_deref()).await?;
            // A 401 (or a step-up 403) is the provider's to recover: it refreshes the grant or
            // reports that the person must sign in. One retry, as the TS transport does.
            if let Some(auth) = &self.auth
                && is_auth_challenge(response.status, &response.headers)
            {
                let challenge = AuthChallenge {
                    status: response.status,
                    www_authenticate: response.headers.get("www-authenticate").map(str::to_owned),
                    service_url: self.service_url.clone(),
                    token: token.clone(),
                };
                if let Some(body) = &response.body {
                    body.cancel(McpError::io("authorization challenge"));
                }
                match auth.on_unauthorized(&challenge) {
                    Ok(()) => {
                        token = auth.token()?;
                        response = self.post(&message, token.as_deref()).await?;
                    }
                    Err(error) => {
                        self.authorization_required.store(true, Ordering::SeqCst);
                        return Err(error);
                    }
                }
            }
            if response.status == 401 {
                self.authorization_required.store(true, Ordering::SeqCst);
                return Err(McpError::auth_required(Some(401)));
            }
            if response.status == 403 && insufficient_scope(response.headers.get("www-authenticate")) {
                return Err(McpError::auth_required(Some(403)));
            }
            if response.status == 404 && self.session_id.lock().unwrap_or_else(PoisonError::into_inner).is_some() {
                self.expired.store(true, Ordering::SeqCst);
                return Err(McpError::session_expired());
            }
            if let Some(session) = response.headers.get("mcp-session-id") {
                *self.session_id.lock().unwrap_or_else(PoisonError::into_inner) = Some(session.to_owned());
            }
            if !response.ok() {
                return Err(McpError::http(
                    response.status,
                    format!("MCP HTTP request failed with status {}", response.status),
                ));
            }
            if notification {
                return Ok(());
            }
            let content_type = response
                .headers
                .get("content-type")
                .map(|content_type| content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase())
                .unwrap_or_default();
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
            // An SSE answer: deliver each event as it completes and stop reading once the
            // request's own response arrived (a server may keep the stream open after it).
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
        })
    }

    fn close(&self) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move {
            self.closed.store(true, Ordering::SeqCst);
            Ok(())
        })
    }

    fn set_listener(&self, listener: Arc<dyn TransportListener>) {
        *self.listener.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener);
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
}
