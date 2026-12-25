//! A minimal loopback MCP service for provider-authenticated connector tests
//! (`mcp-provider-auth-core.ts`): Streamable HTTP `POST /mcp` answering `initialize` and
//! `tools/list`, recording every `Authorization` header. It accepts any non-empty bearer token so a
//! test can prove which credential reached it; a request without one gets a 401 challenge. Nothing
//! here is production code.

#![allow(dead_code, unreachable_pub, reason = "shared by the desktop e2e and the crate's wiring tests")]

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::Value;
use aiden_mcp::fetch_policy::{FetchHeaders, FetchResponse, FetchSend, McpFetch};
use aiden_mcp::rpc::{McpError, McpFuture};

/// The fake service.
pub struct FakeProviderMcpServer {
    /// `http://127.0.0.1:<port>`.
    pub base: String,
    /// `<base>/mcp`.
    pub service_url: String,
    seen: Arc<Mutex<Vec<Option<String>>>>,
    /// The tools `tools/list` answers with.
    tools: Value,
    /// Answers without a bearer token too.
    open: bool,
    calls: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl std::fmt::Debug for FakeProviderMcpServer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FakeProviderMcpServer").field("base", &self.base).finish_non_exhaustive()
    }
}

impl FakeProviderMcpServer {
    /// The same endpoint as an `https://` URL: provider-authenticated connectors must be HTTPS
    /// (`validateMcpServerMetadata`), while this fake speaks plain HTTP behind [`LoopbackFetch`].
    pub fn https_service_url(&self) -> String {
        self.service_url.replacen("http://", "https://", 1)
    }

    /// Start on a free loopback port.
    pub fn start() -> Arc<Self> {
        Self::start_serving(
            aiden_json::json!([{"name": "echo", "inputSchema": {"type": "object", "properties": {}}}]),
            false,
        )
    }

    /// Start with `tools`; when `open`, no sign-in is needed. A call of a tool named `silent_…` is
    /// received, then the service hangs up without an answer; one named `plain_…` leaves out the
    /// optional `isError`.
    pub fn start_serving(tools: Value, open: bool) -> Arc<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind the fake MCP service");
        let port = listener.local_addr().expect("addr").port();
        let base = format!("http://127.0.0.1:{port}");
        let server = Arc::new(Self {
            service_url: format!("{base}/mcp"),
            base,
            seen: Arc::new(Mutex::new(Vec::new())),
            tools,
            open,
            calls: Arc::new(Mutex::new(Vec::new())),
            stop: Arc::new(AtomicBool::new(false)),
        });
        {
            let server = Arc::clone(&server);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if server.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let server = Arc::clone(&server);
                    std::thread::spawn(move || server.serve(stream));
                }
            });
        }
        server
    }

    /// Every `Authorization` value the service received, in order.
    pub fn authorizations(&self) -> Vec<Option<String>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The name of every tool called, in order.
    pub fn called_tools(&self) -> Vec<String> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn serve(&self, mut stream: TcpStream) {
        let Some((method, target, headers, body)) = read_request(&mut stream) else { return };
        let path = target.split('?').next().unwrap_or_default().to_owned();
        let authorization = headers.get("authorization").cloned();
        if path == "/mcp" && method == "POST" {
            self.seen.lock().unwrap_or_else(PoisonError::into_inner).push(authorization.clone());
        }
        let reply = if path != "/mcp" {
            Reply::empty(404)
        } else if method == "GET" {
            Reply::empty(405)
        } else if method == "DELETE" {
            Reply::empty(200)
        } else if !self.open && authorization.as_deref().is_none_or(str::is_empty) {
            Reply {
                status: 401,
                headers: vec![(
                    "www-authenticate".to_owned(),
                    format!("Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"", self.base),
                )],
                body: String::new(),
            }
        } else {
            let message = aiden_json::parse(&body).unwrap_or(Value::Null);
            let Some(id) = message.get("id").cloned() else { return write_reply(stream, Reply::empty(202)) };
            let reply_method = message.get("method").and_then(Value::as_str).unwrap_or_default();
            let result = match reply_method {
                "initialize" => aiden_json::json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "provider-fake", "version": "1"},
                }),
                "tools/list" => aiden_json::json!({ "tools": self.tools }),
                "tools/call" => {
                    let name = message
                        .get("params")
                        .and_then(|params| params.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let text = format!("{name} answered");
                    let hangs_up = name.starts_with("silent_");
                    let leaves_out_is_error = name.starts_with("plain_");
                    self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(name);
                    if hangs_up {
                        return;
                    }
                    let content = aiden_json::json!([{"type": "text", "text": text}]);
                    if leaves_out_is_error {
                        aiden_json::json!({ "content": content })
                    } else {
                        aiden_json::json!({ "content": content, "isError": false })
                    }
                }
                _ => aiden_json::json!({}),
            };
            Reply::json(200, &aiden_json::json!({"jsonrpc": "2.0", "id": id, "result": result}))
        };
        write_reply(stream, reply);
    }
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body: aiden_json::to_string(value),
        }
    }

    fn empty(status: u16) -> Self {
        Self { status, headers: Vec::new(), body: String::new() }
    }
}

fn write_reply(mut stream: TcpStream, reply: Reply) {
    let mut head =
        format!("HTTP/1.1 {} X\r\ncontent-length: {}\r\nconnection: close\r\n", reply.status, reply.body.len());
    for (name, value) in &reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).ok();
    stream.write_all(reply.body.as_bytes()).ok();
    stream.flush().ok();
}

fn read_request(stream: &mut TcpStream) -> Option<(String, String, BTreeMap<String, String>, String)> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).ok();
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let length: usize = headers.get("content-length").and_then(|value| value.parse().ok()).unwrap_or(0);
    let mut body = buffer[(header_end + 4).min(buffer.len())..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(length);
    Some((method, target, headers, String::from_utf8_lossy(&body).into_owned()))
}

/// A `McpFetch` for `https://127.0.0.1:<port>` URLs that speaks the fake's plain HTTP: the policy
/// and transport above it are production code, only TLS is skipped (the fake has no certificate).
pub struct LoopbackFetch;

impl std::fmt::Debug for LoopbackFetch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("LoopbackFetch")
    }
}

impl McpFetch for LoopbackFetch {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        Box::pin(async move {
            let rest = request.url.split_once("://").map_or(request.url.as_str(), |(_, rest)| rest);
            let (authority, path) = match rest.split_once('/') {
                Some((authority, path)) => (authority, format!("/{path}")),
                None => (rest, "/".to_owned()),
            };
            let (host, port) = match authority.rsplit_once(':') {
                Some((host, port)) => (host.to_owned(), port.parse().unwrap_or(443)),
                None => (authority.to_owned(), 443),
            };
            let mut lines = format!("{} {path} HTTP/1.1\r\nhost: {host}:{port}\r\n", request.method);
            for (name, value) in request.headers.entries() {
                lines.push_str(&format!("{name}: {value}\r\n"));
            }
            lines.push_str(&format!(
                "content-length: {}\r\nconnection: close\r\n\r\n",
                request.body.as_ref().map_or(0, Vec::len)
            ));
            let mut stream = std::net::TcpStream::connect((host.as_str(), port))
                .map_err(|error| McpError::io(format!("fetch failed: {error}")))?;
            stream.set_read_timeout(Some(std::time::Duration::from_secs(20))).ok();
            stream.write_all(lines.as_bytes()).map_err(|error| McpError::io(error.to_string()))?;
            if let Some(body) = &request.body {
                stream.write_all(body).map_err(|error| McpError::io(error.to_string()))?;
            }
            stream.flush().ok();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).map_err(|error| McpError::io(error.to_string()))?;
            let split = response.windows(4).position(|window| window == b"\r\n\r\n");
            let (head, body) =
                split.map_or((response.as_slice(), &[][..]), |index| (&response[..index], &response[index + 4..]));
            let head = String::from_utf8_lossy(head).into_owned();
            let mut lines = head.split("\r\n");
            let status = lines
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|status| status.parse().ok())
                .unwrap_or(0);
            let mut headers = FetchHeaders::new();
            for line in lines {
                if let Some((name, value)) = line.split_once(':') {
                    headers.set(name.trim().to_owned(), value.trim().to_owned());
                }
            }
            Ok(FetchResponse {
                status,
                status_text: String::new(),
                headers,
                body: Some(aiden_mcp::fetch_policy::BytesBody::new(body.to_vec())),
            })
        })
    }
}
