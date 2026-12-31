//! Shared helpers for `serve_parity` integration tests.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use futures_util::StreamExt as _;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

/// Create a private (0700) temporary directory owned by this test.
pub fn temp_dir() -> TempDir {
    let dir = TempDir::new().unwrap();
    #[cfg(unix)]
    {
        let _ignored = std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700));
    }
    dir
}

/// The shipped `aiden-server` binary over a private agent folder and a throwaway HOME.
pub fn real_aiden_command(agent_dir: &Path, cwd: &Path, args: &[&str]) -> std::process::Command {
    let home = agent_dir.parent().unwrap_or(agent_dir).join("home");
    drop(std::fs::create_dir_all(&home));
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_aiden-server"));
    command
        .args(args)
        .current_dir(cwd)
        .env("HOME", &home)
        .env("AIDEN_CODING_AGENT_DIR", agent_dir)
        .env("PI_OFFLINE", "1")
        .env("AIDEN_ANALYTICS", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    command
}

/// Runs [`real_aiden_command`] to its end.
pub fn run_real_aiden_binary(agent_dir: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
    real_aiden_command(agent_dir, cwd, args).output().expect("spawn real aiden-server binary")
}

/// The process has one analytics reporter: a test that listens to it holds this.
pub static ANALYTICS_REPORTER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Deterministic test clock implementing `aiden_core::Clock` (no production clock-mutation methods).
#[derive(Clone)]
pub struct ManualClock {
    now_ms: Arc<AtomicI64>,
}

impl ManualClock {
    pub fn new(start_ms: i64) -> Self {
        Self { now_ms: Arc::new(AtomicI64::new(start_ms)) }
    }

    pub fn advance_ms(&self, delta_ms: i64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }

    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.now_ms.load(Ordering::SeqCst).max(0) as u64)
    }
}

/// Write a `models.json` pointing `provider_id/test` to `base_url`.
pub fn write_models_json(agent_dir: &Path, provider_id: &str, api: &str, base_url: &str) {
    write_models_json_for(agent_dir, provider_id, api, base_url, "test");
}

/// Write a `models.json` pointing `provider_id/model_id` to `base_url`.
pub fn write_models_json_for(agent_dir: &Path, provider_id: &str, api: &str, base_url: &str, model_id: &str) {
    aiden_server::serve_parity::state::atomic_json(
        &agent_dir.join("models.json"),
        &json!({
            "providers": {
                provider_id: {
                    "api": api,
                    "baseUrl": base_url,
                    "apiKey": "test-only",
                    "models": [{
                        "id": model_id,
                        "name": "Test",
                        "reasoning": false,
                        "input": ["text", "image"],
                        "contextWindow": 32000,
                        "maxTokens": 4096,
                        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 }
                    }]
                }
            }
        }),
    )
    .unwrap();
}

/// Generates a real 1×1 RGBA PNG of the given color (used to verify Bot avatar pixel decoding).
pub fn make_solid_png_1x1(r: u8, g: u8, b: u8, a: u8) -> Vec<u8> {
    aiden_server::serve_parity::bots_and_subagents::encode_png_rgba(1, 1, &[r, g, b, a])
}

/// Start a loopback HTTP server backed by an async request handler.
pub struct LoopbackServer {
    pub port: u16,
    cancel: CancellationToken,
}

/// What a loopback server answers with.
pub enum ServedBody {
    Whole(String),
    /// The first part, and the second once told.
    Gated(String, Arc<tokio::sync::Notify>, String),
    /// The first part, and then the connection breaks.
    Broken(String),
    /// One part after the other, this long apart.
    Paced(Vec<String>, std::time::Duration),
}

impl From<String> for ServedBody {
    fn from(whole: String) -> Self {
        Self::Whole(whole)
    }
}

impl ServedBody {
    fn stream(self) -> impl futures_util::Stream<Item = std::io::Result<Frame<Bytes>>> {
        let (first, rest, breaks, paced) = match self {
            Self::Whole(whole) => (whole, None, false, None),
            Self::Gated(first, told, rest) => (first, Some((told, rest)), false, None),
            Self::Broken(first) => (first, None, true, None),
            Self::Paced(parts, apart) => (String::new(), None, false, Some((parts, apart))),
        };
        let paced = futures_util::stream::iter(paced)
            .flat_map(|(parts, apart)| futures_util::stream::iter(parts).map(move |part| (part, apart)))
            .then(|(part, apart)| async move {
                tokio::time::sleep(apart).await;
                part
            });
        let rest = futures_util::stream::iter(rest).then(|(told, rest)| async move {
            told.notified().await;
            rest
        });
        let parts = futures_util::stream::once(std::future::ready(first)).chain(rest).chain(paced);
        let end = futures_util::stream::iter(breaks.then_some(())).then(|()| async {
            // The first part leaves before the connection breaks.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            Err(std::io::ErrorKind::ConnectionReset.into())
        });
        parts.map(|part| Ok(Frame::data(Bytes::from(part)))).chain(end)
    }
}

impl LoopbackServer {
    pub async fn start<F, Fut>(handler: F) -> Self
    where
        F: Fn(String, String, Vec<(String, String)>, String) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = (u16, String, String)> + Send + 'static,
    {
        Self::start_streaming(move |method, uri, headers, body| {
            let answer = handler(method, uri, headers, body);
            async move {
                let (status, content_type, body) = answer.await;
                (status, content_type, ServedBody::Whole(body))
            }
        })
        .await
    }

    /// [`Self::start`] for answers that arrive in parts.
    pub async fn start_streaming<F, Fut>(handler: F) -> Self
    where
        F: Fn(String, String, Vec<(String, String)>, String) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = (u16, String, ServedBody)> + Send + 'static,
    {
        Self::start_with_headers(move |method, uri, headers, body| {
            let answer = handler(method, uri, headers, body);
            async move {
                let (status, content_type, body) = answer.await;
                (status, vec![("content-type".to_owned(), content_type)], body)
            }
        })
        .await
    }

    /// [`Self::start_streaming`] for answers with headers of their own.
    pub async fn start_with_headers<F, Fut>(handler: F) -> Self
    where
        F: Fn(String, String, Vec<(String, String)>, String) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = (u16, Vec<(String, String)>, ServedBody)> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cancel = CancellationToken::new();
        let c_cancel = cancel.clone();
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    () = c_cancel.cancelled() => break,
                    res = listener.accept() => res,
                };
                let Ok((stream, _)) = accepted else { continue };
                let io = TokioIo::new(stream);
                let h = Arc::clone(&handler);
                tokio::spawn(async move {
                    let svc = service_fn(move |req: hyper::Request<Incoming>| {
                        let h = Arc::clone(&h);
                        async move {
                            let method = req.method().as_str().to_owned();
                            let uri = req.uri().to_string();
                            let headers: Vec<(String, String)> = req
                                .headers()
                                .iter()
                                .filter_map(|(k, v)| {
                                    v.to_str().ok().map(|s| (k.as_str().to_ascii_lowercase(), s.to_owned()))
                                })
                                .collect();
                            let body_bytes = req.into_body().collect().await.map(|c| c.to_bytes()).unwrap_or_default();
                            let body = String::from_utf8_lossy(&body_bytes).into_owned();
                            let (status, answered, resp_body) = h(method, uri, headers, body).await;
                            let response = answered
                                .into_iter()
                                .fold(hyper::Response::builder().status(status), |response, (name, value)| {
                                    response.header(name, value)
                                });
                            Ok::<_, std::convert::Infallible>(
                                response.body(StreamBody::new(Box::pin(resp_body.stream()))).unwrap(),
                            )
                        }
                    });
                    let _ignored = hyper::server::conn::http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });
        Self { port, cancel }
    }

    pub async fn start_sync<F>(handler: F) -> Self
    where
        F: Fn(String, String, HashMap<String, String>, String) -> (u16, String, String) + Send + Sync + 'static,
    {
        let handler = Arc::new(handler);
        Self::start(move |method, uri, headers, body| {
            let h = Arc::clone(&handler);
            async move {
                let map: HashMap<String, String> = headers.into_iter().collect();
                h(method, uri, map, body)
            }
        })
        .await
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }

    pub fn close(&self) {
        self.stop();
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Format an OpenAI SSE chat completion response with optional content or tool call.
pub fn openai_sse_text(content: &str, finish_reason: &str) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({
            "id": "test",
            "object": "chat.completion.chunk",
            "choices": [{ "index": 0, "delta": { "role": "assistant", "content": content }, "finish_reason": null }]
        }),
        json!({
            "id": "test",
            "object": "chat.completion.chunk",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": finish_reason }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14 }
        })
    )
}

pub fn openai_sse_tool_call(id: &str, name: &str, args: &Value) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({
            "id": "test",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": 0,
                        "id": id,
                        "type": "function",
                        "function": { "name": name, "arguments": serde_json::to_string(args).unwrap() }
                    }]
                },
                "finish_reason": null
            }]
        }),
        json!({
            "id": "test",
            "object": "chat.completion.chunk",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
        })
    )
}

// --- Real TLS Remote Server & HTTPS Client Helpers -----------------------------------------------

/// Starts the live production `serve_startup::CliRemote` HTTPS server (`aiden-remote-tls` +
/// `aiden-remote-server`).
pub async fn start_https_remote(
    agent_dir: &Path,
    daemon: Arc<aiden_server::daemon_turns::DaemonChats>,
    bots: Option<Arc<aiden_server::serve_startup::CliBots>>,
) -> aiden_server::serve_startup::CliRemote {
    let env = aiden_core::EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    aiden_server::serve_startup::CliRemote::start_with_bots(agent_dir, daemon, bots, &env).await.unwrap()
}

fn build_tls_client_config(ca_pem_path: &Path) -> Arc<rustls::ClientConfig> {
    let mut root_store = rustls::RootCertStore::empty();
    let pem = std::fs::read(ca_pem_path).unwrap();
    let mut reader = std::io::BufReader::new(&pem[..]);
    for cert in rustls_pemfile_certs(&mut reader) {
        root_store.add(cert).unwrap();
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(aiden_remote_tls::ring_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(root_store)
        .with_no_client_auth();
    Arc::new(config)
}

/// Real TLS HTTPS request helper against `CliRemote` trusting `ca_pem_path` (via `tokio_rustls` + `hyper`).
pub async fn https_remote_request(
    port: u16,
    ca_pem_path: &Path,
    path: &str,
    method: &str,
    credential: Option<&str>,
    body: Option<&Value>,
    extra_headers: &[(&str, &str)],
) -> (u16, Value, String) {
    let payload = body.map(|v| serde_json::to_vec(v).unwrap()).unwrap_or_default();
    let mut hdrs: Vec<(&str, &str)> = extra_headers.to_vec();
    let has_ct = hdrs.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    if body.is_some() && !has_ct {
        hdrs.push(("content-type", "application/json"));
    }
    https_remote_raw_request(port, ca_pem_path, path, method, credential, payload, &hdrs).await
}

fn decode_chunked_body(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < raw.len() {
        let Some(rel) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_str = std::str::from_utf8(&raw[pos..pos + rel]).unwrap_or("").split(';').next().unwrap_or("").trim();
        let Ok(len) = usize::from_str_radix(size_str, 16) else {
            break;
        };
        pos += rel + 2;
        if len == 0 {
            break;
        }
        let end = (pos + len).min(raw.len());
        out.extend_from_slice(&raw[pos..end]);
        pos = end;
        if raw.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
    }
    out
}

/// Real TLS HTTPS request helper accepting arbitrary raw payload bytes (e.g. raw image uploads).
pub async fn https_remote_raw_request(
    port: u16,
    ca_pem_path: &Path,
    path: &str,
    method: &str,
    credential: Option<&str>,
    payload: Vec<u8>,
    extra_headers: &[(&str, &str)],
) -> (u16, Value, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let connector = tokio_rustls::TlsConnector::from(build_tls_client_config(ca_pem_path));
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let mut tls = connector.connect(server_name, tcp).await.unwrap();

    let target = if path.starts_with("/api/aiden/v1") { path.to_owned() } else { format!("/api/aiden/v1{path}") };
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nHost: localhost:{port}\r\nAiden-Protocol-Version: 1\r\nConnection: close\r\n"
    );
    if let Some(cred) = credential {
        head.push_str(&format!("Authorization: Bearer {cred}\r\n"));
    }
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if !payload.is_empty() {
        head.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    head.push_str("\r\n");
    tls.write_all(head.as_bytes()).await.unwrap();
    if !payload.is_empty() {
        tls.write_all(&payload).await.unwrap();
    }
    tls.flush().await.unwrap();

    let mut resp_bytes = Vec::new();
    let _ignored = tls.read_to_end(&mut resp_bytes).await;
    let header_end = resp_bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(resp_bytes.len());
    let header_str = String::from_utf8_lossy(&resp_bytes[..header_end]);
    let status: u16 =
        header_str.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut is_json = false;
    let mut is_chunked = false;
    for line in header_str.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-type") && v.to_ascii_lowercase().contains("json") {
                is_json = true;
            }
            if k.trim().eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            }
        }
    }
    let body_slice = if header_end + 4 <= resp_bytes.len() { &resp_bytes[header_end + 4..] } else { &[] };
    let body_bytes = if is_chunked { decode_chunked_body(body_slice) } else { body_slice.to_vec() };
    let raw_text = String::from_utf8_lossy(&body_bytes).into_owned();
    let data =
        if is_json { serde_json::from_str(&raw_text).unwrap_or(Value::Null) } else { Value::String(raw_text.clone()) };
    (status, data, raw_text)
}

/// Live TLS HTTPS SSE stream reader for testing live event delivery & per-device revocation.
pub struct HttpsSseStream {
    pub status: u16,
    tls: tokio_rustls::client::TlsStream<tokio::net::TcpStream>,
    is_chunked: bool,
    raw_buf: Vec<u8>,
    text_buf: String,
}

impl HttpsSseStream {
    /// Opens an authenticated TLS HTTPS SSE stream to `CliRemote`.
    pub async fn open(port: u16, ca_pem_path: &Path, path: &str, credential: &str) -> Result<Self, String> {
        Self::open_after(port, ca_pem_path, path, credential, None).await
    }

    /// Opens the stream again after the event `last_event_id`, as a phone does when its network came back.
    pub async fn open_after(
        port: u16,
        ca_pem_path: &Path,
        path: &str,
        credential: &str,
        last_event_id: Option<&str>,
    ) -> Result<Self, String> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let connector = tokio_rustls::TlsConnector::from(build_tls_client_config(ca_pem_path));
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.map_err(|e| e.to_string())?;
        let server_name = rustls::pki_types::ServerName::try_from("localhost").map_err(|e| e.to_string())?;
        let mut tls = connector.connect(server_name, tcp).await.map_err(|e| e.to_string())?;

        let target = if path.starts_with("/api/aiden/v1") { path.to_owned() } else { format!("/api/aiden/v1{path}") };
        let after = last_event_id.map(|id| format!("Last-Event-ID: {id}\r\n")).unwrap_or_default();
        let req = format!(
            "GET {target} HTTP/1.1\r\nHost: localhost:{port}\r\nAiden-Protocol-Version: 1\r\nAccept: text/event-stream\r\nAuthorization: Bearer {credential}\r\n{after}\r\n"
        );
        tls.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
        tls.flush().await.map_err(|e| e.to_string())?;

        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            let n = tls.read(&mut tmp).await.map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("EOF before SSE response headers".to_owned());
            }
            buf.extend_from_slice(&tmp[..n]);
        };
        let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let status: u16 = header_str
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let is_chunked = header_str.lines().skip(1).any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
            })
        });
        let rest = buf[header_end + 4..].to_vec();
        let mut stream = Self { status, tls, is_chunked, raw_buf: Vec::new(), text_buf: String::new() };
        stream.push_raw(&rest);
        Ok(stream)
    }

    fn push_raw(&mut self, bytes: &[u8]) {
        if !self.is_chunked {
            self.text_buf.push_str(&String::from_utf8_lossy(bytes));
            return;
        }
        self.raw_buf.extend_from_slice(bytes);
        while let Some(rel) = self.raw_buf.windows(2).position(|w| w == b"\r\n") {
            let size_str =
                std::str::from_utf8(&self.raw_buf[..rel]).unwrap_or("").split(';').next().unwrap_or("").trim();
            let Ok(len) = usize::from_str_radix(size_str, 16) else {
                break;
            };
            if len == 0 {
                self.raw_buf.clear();
                break;
            }
            if self.raw_buf.len() < rel + 2 + len + 2 {
                break;
            }
            let chunk = self.raw_buf[rel + 2..rel + 2 + len].to_vec();
            self.raw_buf.drain(..rel + 2 + len + 2);
            self.text_buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    }

    /// Reads the next complete SSE event block (`\n\n`-delimited) within `timeout`, returning
    /// `None` once the server closes or aborts the stream or times out.
    pub async fn next_event(&mut self, timeout: std::time::Duration) -> Option<String> {
        use tokio::io::AsyncReadExt;
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(pos) = self.text_buf.find("\n\n") {
                let event = self.text_buf[..pos].to_owned();
                self.text_buf.drain(..pos + 2);
                if event.trim().is_empty() || event.trim_start().starts_with(':') {
                    continue;
                }
                return Some(event);
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let mut tmp = [0u8; 4096];
            match tokio::time::timeout(remaining, self.tls.read(&mut tmp)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return None,
                Ok(Ok(n)) => self.push_raw(&tmp[..n]),
            }
        }
    }
}

/// Minimal PEM CERTIFICATE extractor without extra crate dependencies.
pub fn rustls_pemfile_certs(reader: &mut dyn std::io::BufRead) -> Vec<rustls::pki_types::CertificateDer<'static>> {
    use base64::Engine as _;
    let mut certs = Vec::new();
    let mut inside = false;
    let mut b64 = String::new();
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        let trimmed = line.trim();
        if trimmed == "-----BEGIN CERTIFICATE-----" {
            inside = true;
            b64.clear();
        } else if trimmed == "-----END CERTIFICATE-----" {
            inside = false;
            if let Ok(der) = base64::engine::general_purpose::STANDARD.decode(&b64) {
                certs.push(rustls::pki_types::CertificateDer::from(der));
            }
        } else if inside {
            b64.push_str(trimmed);
        }
        line.clear();
    }
    certs
}

pub fn shared_log() -> Arc<Mutex<Vec<Value>>> {
    Arc::new(Mutex::new(Vec::new()))
}

// --- Test-only FakeOAuthServer (moved OUT of production `src/serve_parity.rs`!) ------------------

/// Telemetry recorded by [`FakeOAuthServer`].
#[derive(Debug, Default, Clone)]
pub struct FakeOAuthSeen {
    pub registrations: Vec<Value>,
    pub token_requests: Vec<HashMap<String, String>>,
    pub mcp_requests: Vec<Value>,
    pub unauthorized_count: usize,
    pub refresh_count: usize,
}

pub type BeforeRefreshHook =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

/// Configuration for [`FakeOAuthServer`].
#[derive(Clone, Default)]
pub struct FakeOAuthOptions {
    pub issue_secret: bool,
    pub require_secret: bool,
    pub pre_registered_client_id: Option<String>,
    pub pre_registered_client_secret: Option<String>,
    pub initial_access_token: Option<String>,
    pub initial_refresh_token: Option<String>,
    pub use_oidc_only: bool,
    /// The path of the issuer; with one, the server describes itself only as OpenID Connect Discovery has it.
    pub issuer_path: &'static str,
    /// What its first place of the metadata answers in place of the document.
    pub first_place_answers: Option<u16>,
    /// It has no metadata document at all.
    pub undescribed: bool,
    /// The path of the resource it says the connector is, in place of the connector's own.
    pub other_resource: Option<&'static str>,
    pub omit_iss_in_authorize: bool,
    pub wrong_iss_in_authorize: Option<String>,
    pub before_refresh_response: Option<BeforeRefreshHook>,
}

/// Test-only loopback OAuth AS + protected MCP HTTP server (lives ONLY in integration tests).
pub struct FakeOAuthServer {
    pub port: u16,
    seen: Arc<Mutex<FakeOAuthSeen>>,
    active_token: Arc<Mutex<String>>,
    refresh_seq: Arc<AtomicUsize>,
    cancel: CancellationToken,
}

impl FakeOAuthServer {
    pub async fn start(opts: FakeOAuthOptions) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        let seen = Arc::new(Mutex::new(FakeOAuthSeen::default()));
        let active_token =
            Arc::new(Mutex::new(opts.initial_access_token.clone().unwrap_or_else(|| "tok-initial".to_owned())));
        let active_refresh =
            Arc::new(Mutex::new(opts.initial_refresh_token.clone().unwrap_or_else(|| "ref-initial".to_owned())));
        let issued_clients: Arc<Mutex<HashMap<String, Option<String>>>> = Arc::new(Mutex::new({
            let mut m = HashMap::new();
            if let Some(ref cid) = opts.pre_registered_client_id {
                m.insert(cid.clone(), opts.pre_registered_client_secret.clone());
            }
            m
        }));
        let refresh_seq = Arc::new(AtomicUsize::new(1));
        let cancel = CancellationToken::new();
        let c_cancel = cancel.clone();

        let seen_c = Arc::clone(&seen);
        let tok_c = Arc::clone(&active_token);
        let ref_c = Arc::clone(&active_refresh);
        let clients_c = Arc::clone(&issued_clients);
        let rseq_c = Arc::clone(&refresh_seq);
        let opts_arc = Arc::new(opts);

        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    () = c_cancel.cancelled() => break,
                    res = listener.accept() => res,
                };
                let Ok((stream, _)) = accepted else { continue };
                let io = TokioIo::new(stream);
                let seen_h = Arc::clone(&seen_c);
                let tok_h = Arc::clone(&tok_c);
                let ref_h = Arc::clone(&ref_c);
                let clients_h = Arc::clone(&clients_c);
                let rseq_h = Arc::clone(&rseq_c);
                let opts_h = Arc::clone(&opts_arc);
                let base_h = base_url.clone();

                tokio::spawn(async move {
                    let svc = service_fn(move |req: hyper::Request<Incoming>| {
                        let seen_r = Arc::clone(&seen_h);
                        let tok_r = Arc::clone(&tok_h);
                        let ref_r = Arc::clone(&ref_h);
                        let clients_r = Arc::clone(&clients_h);
                        let rseq_r = Arc::clone(&rseq_h);
                        let opts_r = Arc::clone(&opts_h);
                        let base_r = base_h.clone();
                        async move {
                            let method = req.method().as_str().to_owned();
                            let uri = req.uri().to_string();
                            let path = req.uri().path().to_owned();
                            let query = req.uri().query().unwrap_or("").to_owned();
                            let auth_hdr =
                                req.headers().get("authorization").and_then(|v| v.to_str().ok()).map(ToOwned::to_owned);
                            let body_bytes = req.into_body().collect().await.map(|c| c.to_bytes()).unwrap_or_default();
                            let body_str = String::from_utf8_lossy(&body_bytes).into_owned();

                            let json_resp = |status: u16, val: Value| {
                                hyper::Response::builder()
                                    .status(status)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from(val.to_string())))
                                    .unwrap()
                            };

                            let undescribed = opts_r.undescribed
                                && (path.contains("openid-configuration") || path.contains("oauth-authorization"));
                            if undescribed {
                                return Ok::<_, std::convert::Infallible>(json_resp(404, json!({})));
                            }
                            let issuer = format!("{base_r}{}", opts_r.issuer_path);
                            if path == "/.well-known/oauth-protected-resource" {
                                return Ok(json_resp(
                                    200,
                                    json!({
                                        "resource": format!("{base_r}{}", opts_r.other_resource.unwrap_or("/mcp")),
                                        "authorization_servers": [issuer],
                                    }),
                                ));
                            }
                            if path == "/.well-known/oauth-authorization-server" && opts_r.issuer_path.is_empty() {
                                if let Some(status) = opts_r.first_place_answers {
                                    return Ok(json_resp(status, json!({})));
                                }
                                if opts_r.use_oidc_only {
                                    return Ok(json_resp(404, json!({ "error": "not_found" })));
                                }
                                return Ok(json_resp(
                                    200,
                                    json!({
                                        "issuer": base_r,
                                        "authorization_endpoint": format!("{base_r}/authorize"),
                                        "token_endpoint": format!("{base_r}/token"),
                                        "registration_endpoint": format!("{base_r}/register"),
                                        "response_types_supported": ["code"],
                                        "token_endpoint_auth_methods_supported": ["client_secret_post", "none"],
                                        "code_challenge_methods_supported": ["S256"],
                                    }),
                                ));
                            }
                            if path == format!("{}/.well-known/openid-configuration", opts_r.issuer_path) {
                                return Ok(json_resp(
                                    200,
                                    json!({
                                        "issuer": issuer,
                                        "authorization_endpoint": format!("{base_r}/authorize"),
                                        "token_endpoint": format!("{base_r}/token"),
                                        "registration_endpoint": format!("{base_r}/register"),
                                        "response_types_supported": ["code"],
                                        "token_endpoint_auth_methods_supported": ["client_secret_post", "none"],
                                        "code_challenge_methods_supported": ["S256"],
                                    }),
                                ));
                            }
                            if path == "/register" && method == "POST" {
                                let payload: Value = serde_json::from_str(&body_str).unwrap_or_else(|_| json!({}));
                                seen_r.lock().unwrap().registrations.push(payload);
                                let cid = format!("dyn-client-{}", rseq_r.fetch_add(1, Ordering::SeqCst));
                                let secret = if opts_r.issue_secret { Some(format!("dyn-secret-{cid}")) } else { None };
                                clients_r.lock().unwrap().insert(cid.clone(), secret.clone());
                                let mut resp = json!({ "client_id": cid });
                                if let Some(sec) = secret {
                                    resp["client_secret"] = Value::String(sec);
                                }
                                return Ok(json_resp(201, resp));
                            }
                            if path == "/authorize" {
                                let params: HashMap<String, String> =
                                    url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();
                                let redir = params.get("redirect_uri").cloned().unwrap_or_default();
                                let state = params.get("state").cloned().unwrap_or_default();
                                let mut target = format!("{redir}?code=test-auth-code&state={state}");
                                if !opts_r.omit_iss_in_authorize {
                                    let iss = opts_r.wrong_iss_in_authorize.clone().unwrap_or_else(|| issuer.clone());
                                    let encoded_iss: String =
                                        url::form_urlencoded::byte_serialize(iss.as_bytes()).collect();
                                    target.push_str(&format!("&iss={encoded_iss}"));
                                }
                                return Ok(hyper::Response::builder()
                                    .status(302)
                                    .header("location", target)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap());
                            }
                            if path == "/token" && method == "POST" {
                                let params: HashMap<String, String> =
                                    url::form_urlencoded::parse(body_str.as_bytes()).into_owned().collect();
                                seen_r.lock().unwrap().token_requests.push(params.clone());
                                let grant = params.get("grant_type").map(String::as_str).unwrap_or("");
                                let cid = params.get("client_id").cloned().unwrap_or_default();
                                if opts_r.require_secret {
                                    let expected_sec = clients_r.lock().unwrap().get(&cid).cloned().flatten();
                                    let supplied = params.get("client_secret").cloned();
                                    if expected_sec.is_none() || supplied != expected_sec {
                                        return Ok(json_resp(401, json!({ "error": "invalid_client" })));
                                    }
                                }
                                if grant == "refresh_token" {
                                    if let Some(ref barrier) = opts_r.before_refresh_response {
                                        barrier().await;
                                    }
                                    let n = rseq_r.fetch_add(1, Ordering::SeqCst);
                                    let next_access = format!("tok-refreshed-{n}");
                                    let next_refresh = format!("ref-refreshed-{n}");
                                    *tok_r.lock().unwrap() = next_access.clone();
                                    *ref_r.lock().unwrap() = next_refresh.clone();
                                    seen_r.lock().unwrap().refresh_count += 1;
                                    return Ok(json_resp(
                                        200,
                                        json!({
                                            "access_token": next_access,
                                            "refresh_token": next_refresh,
                                            "token_type": "Bearer",
                                            "expires_in": 3600,
                                        }),
                                    ));
                                }
                                let next_access = format!("tok-auth-{}", rseq_r.fetch_add(1, Ordering::SeqCst));
                                let next_refresh = format!("ref-auth-{}", rseq_r.fetch_add(1, Ordering::SeqCst));
                                *tok_r.lock().unwrap() = next_access.clone();
                                *ref_r.lock().unwrap() = next_refresh.clone();
                                return Ok(json_resp(
                                    200,
                                    json!({
                                        "access_token": next_access,
                                        "refresh_token": next_refresh,
                                        "token_type": "Bearer",
                                        "expires_in": 3600,
                                    }),
                                ));
                            }
                            if path == "/mcp" && method == "POST" {
                                let expected = format!("Bearer {}", tok_r.lock().unwrap().clone());
                                if auth_hdr.as_deref() != Some(expected.as_str()) {
                                    seen_r.lock().unwrap().unauthorized_count += 1;
                                    return Ok(hyper::Response::builder()
                                        .status(401)
                                        .header("content-type", "application/json")
                                        .header(
                                            "www-authenticate",
                                            format!(
                                                "Bearer resource_metadata=\"{base_r}/.well-known/oauth-protected-resource\""
                                            ),
                                        )
                                        .body(Full::new(Bytes::from(r#"{"error":"unauthorized"}"#)))
                                        .unwrap());
                                }
                                let rpc: Value = serde_json::from_str(&body_str).unwrap_or_else(|_| json!({}));
                                seen_r.lock().unwrap().mcp_requests.push(rpc.clone());
                                let id = rpc.get("id").cloned().unwrap_or(json!(1));
                                let rpc_method = rpc.get("method").and_then(Value::as_str).unwrap_or("");
                                let result = match rpc_method {
                                    "initialize" => json!({
                                        "protocolVersion": "2025-03-26",
                                        "capabilities": { "tools": {} },
                                        "serverInfo": { "name": "fake-oauth-mcp", "version": "1.0.0" }
                                    }),
                                    "tools/list" => json!({
                                        "tools": [{
                                            "name": "ping",
                                            "description": "Ping over OAuth",
                                            "inputSchema": { "type": "object", "properties": {} }
                                        }]
                                    }),
                                    "tools/call" => json!({
                                        "content": [{ "type": "text", "text": "pong" }]
                                    }),
                                    _ => json!({}),
                                };
                                return Ok(json_resp(200, json!({ "jsonrpc": "2.0", "id": id, "result": result })));
                            }
                            Ok(json_resp(404, json!({ "error": format!("unhandled {method} {uri}") })))
                        }
                    });
                    let _ignored = hyper::server::conn::http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        Self { port, seen, active_token, refresh_seq, cancel }
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn mcp_url(&self) -> String {
        format!("{}/mcp", self.base_url())
    }

    pub fn seen(&self) -> FakeOAuthSeen {
        self.seen.lock().unwrap().clone()
    }

    pub fn current_access_token(&self) -> String {
        self.active_token.lock().unwrap().clone()
    }

    /// Expires the currently valid token on the server so the next MCP call returns HTTP 401.
    pub fn expire_access_token(&self) {
        let n = self.refresh_seq.fetch_add(1, Ordering::SeqCst);
        *self.active_token.lock().unwrap() = format!("tok-expired-server-side-{n}");
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for FakeOAuthServer {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
