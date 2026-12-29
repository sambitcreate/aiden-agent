//! A minimal HTTPS/1.1 client for the integration tests: it trusts only the identity's private
//! CA (as a paired phone does) and returns the raw status, headers and de-chunked body bytes.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// One response.
#[derive(Debug, Clone)]
pub struct Response {
    /// Status.
    pub status: u16,
    /// Headers in wire order, names lower-cased.
    pub headers: Vec<(String, String)>,
    /// Body bytes after de-chunking (still gzip-encoded when the server encoded it).
    pub body: Vec<u8>,
}

impl Response {
    /// Header `name`.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// The body decoded from gzip when `content-encoding: gzip`.
    pub fn decoded(&self) -> Vec<u8> {
        if self.header("content-encoding") == Some("gzip") {
            aiden_remote_server::http::gunzip(&self.body).unwrap()
        } else {
            self.body.clone()
        }
    }

    /// The decoded body as JSON.
    pub fn json(&self) -> aiden_json::Value {
        aiden_json::parse(std::str::from_utf8(&self.decoded()).unwrap()).unwrap()
    }
}

/// An HTTPS client pinned to one CA.
#[derive(Clone)]
pub struct Client {
    connector: TlsConnector,
    addr: SocketAddr,
    host: String,
}

impl Client {
    /// Trusts `ca_pem` and connects to `addr` as `localhost`.
    pub fn new(ca_pem: &str, addr: SocketAddr) -> Self {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from_pem_slice(ca_pem.as_bytes()).unwrap()).unwrap();
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(aiden_remote_tls::ring_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        Self { connector: TlsConnector::from(Arc::new(config)), addr, host: "localhost".to_owned() }
    }

    /// A TLS stream to the server.
    pub async fn connect(&self) -> TlsStream<TcpStream> {
        let tcp = TcpStream::connect(self.addr).await.unwrap();
        let name = ServerName::try_from(self.host.clone()).unwrap();
        self.connector.connect(name, tcp).await.unwrap()
    }

    /// Attempts a bounded TCP + pinned-CA TLS handshake to `self.addr`.
    ///
    /// Proves whether THIS server's listener is still answering, without flaking if another
    /// parallel test immediately binds the freed ephemeral port after `stop()`.
    pub async fn try_connect(&self, timeout: Duration) -> Result<TlsStream<TcpStream>, String> {
        let name = ServerName::try_from(self.host.clone()).map_err(|e| e.to_string())?;
        tokio::time::timeout(timeout, async {
            let tcp = TcpStream::connect(self.addr).await.map_err(|e| e.to_string())?;
            self.connector.connect(name, tcp).await.map_err(|e| e.to_string())
        })
        .await
        .map_err(|_| "connect timed out".to_owned())?
    }

    /// Sends one request on a fresh connection and reads the whole response.
    pub async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&[u8]>) -> Response {
        let mut stream = self.connect().await;
        write_request(&mut stream, &self.host, method, path, headers, body).await;
        let mut reader = BufReader::new(stream);
        tokio::time::timeout(Duration::from_secs(20), read_response(&mut reader, method == "HEAD"))
            .await
            .expect("a response within 20 s")
    }

    /// An authenticated GET.
    pub async fn get(&self, path: &str, credential: &str, extra: &[(&str, &str)]) -> Response {
        let auth = format!("Bearer {credential}");
        let mut headers = vec![("authorization", auth.as_str()), ("aiden-protocol-version", "1")];
        headers.extend_from_slice(extra);
        self.send("GET", path, &headers, None).await
    }

    /// An authenticated JSON POST.
    pub async fn post(&self, path: &str, credential: &str, key: &str, body: &aiden_json::Value) -> Response {
        let auth = format!("Bearer {credential}");
        let text = aiden_json::to_string(body);
        let headers = [
            ("authorization", auth.as_str()),
            ("aiden-protocol-version", "1"),
            ("content-type", "application/json"),
            ("idempotency-key", key),
        ];
        self.send("POST", path, &headers, Some(text.as_bytes())).await
    }

    /// Opens an event stream and reads frames until `done` returns true for the text so far.
    pub async fn sse_until(&self, path: &str, credential: &str, done: impl Fn(&str) -> bool) -> (u16, String) {
        self.sse_until_with(path, credential, &[], done).await
    }

    /// [`sse_until`](Self::sse_until) with extra request headers (a resume cursor, accepts).
    pub async fn sse_until_with(
        &self,
        path: &str,
        credential: &str,
        extra: &[(&str, &str)],
        done: impl Fn(&str) -> bool,
    ) -> (u16, String) {
        let mut stream = self.connect().await;
        let auth = format!("Bearer {credential}");
        let mut headers =
            vec![("authorization", auth.as_str()), ("aiden-protocol-version", "1"), ("accept", "text/event-stream")];
        headers.extend_from_slice(extra);
        write_request(&mut stream, &self.host, "GET", path, &headers, None).await;
        let mut reader = BufReader::new(stream);
        let (status, response_headers) = read_head(&mut reader).await;
        let chunked = response_headers.iter().any(|(k, v)| k == "transfer-encoding" && v.contains("chunked"));
        let mut text = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while !done(&text) {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let piece = tokio::time::timeout(remaining, async {
                if chunked { read_chunk(&mut reader).await } else { read_some(&mut reader).await }
            })
            .await
            .expect("the stream reached its end condition within 30 s");
            match piece {
                Some(bytes) => text.push_str(std::str::from_utf8(&bytes).unwrap()),
                None => break,
            }
        }
        (status, text)
    }
}

/// An event stream read in the background (TS `https.get` with `data` / `close` listeners).
pub struct LiveSse {
    /// The response status.
    pub status: u16,
    /// Everything read so far.
    pub text: Arc<std::sync::Mutex<String>>,
    /// The connection ended (closed or destroyed by the host).
    pub closed: Arc<std::sync::atomic::AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl LiveSse {
    /// What the stream carried so far.
    pub fn text(&self) -> String {
        self.text.lock().unwrap().clone()
    }

    /// Whether the host ended the stream.
    pub fn is_closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for LiveSse {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Client {
    /// Opens an event stream and keeps reading it in the background.
    pub async fn open_sse(&self, path: &str, credential: &str) -> LiveSse {
        let mut stream = self.connect().await;
        let auth = format!("Bearer {credential}");
        let headers =
            [("authorization", auth.as_str()), ("aiden-protocol-version", "1"), ("accept", "text/event-stream")];
        write_request(&mut stream, &self.host, "GET", path, &headers, None).await;
        let mut reader = BufReader::new(stream);
        let (status, response_headers) = read_head(&mut reader).await;
        let chunked = response_headers.iter().any(|(k, v)| k == "transfer-encoding" && v.contains("chunked"));
        let text = Arc::new(std::sync::Mutex::new(String::new()));
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task = {
            let text = Arc::clone(&text);
            let closed = Arc::clone(&closed);
            tokio::spawn(async move {
                loop {
                    let piece = if chunked { read_chunk(&mut reader).await } else { read_some(&mut reader).await };
                    match piece {
                        Some(bytes) => text.lock().unwrap().push_str(&String::from_utf8_lossy(&bytes)),
                        None => break,
                    }
                }
                closed.store(true, std::sync::atomic::Ordering::SeqCst);
            })
        };
        LiveSse { status, text, closed, task }
    }
}

async fn write_request(
    stream: &mut TlsStream<TcpStream>,
    host: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) {
    let mut head = format!("{method} {path} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        head.push_str(&format!("content-length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    if let Some(body) = body {
        stream.write_all(body).await.unwrap();
    }
    stream.flush().await.unwrap();
}

type Reader = BufReader<TlsStream<TcpStream>>;

async fn read_head(reader: &mut Reader) -> (u16, Vec<(String, String)>) {
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    let status = line.split(' ').nth(1).and_then(|s| s.parse().ok()).expect("a status line");
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }
    (status, headers)
}

async fn read_chunk(reader: &mut Reader) -> Option<Vec<u8>> {
    let mut size = String::new();
    if reader.read_line(&mut size).await.ok()? == 0 {
        return None;
    }
    let size = usize::from_str_radix(size.trim().split(';').next()?, 16).ok()?;
    if size == 0 {
        let mut trailer = String::new();
        reader.read_line(&mut trailer).await.ok();
        return None;
    }
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes).await.ok()?;
    let mut crlf = [0; 2];
    reader.read_exact(&mut crlf).await.ok()?;
    Some(bytes)
}

async fn read_some(reader: &mut Reader) -> Option<Vec<u8>> {
    let mut buffer = vec![0; 8192];
    let read = reader.read(&mut buffer).await.ok()?;
    (read > 0).then(|| {
        buffer.truncate(read);
        buffer
    })
}

async fn read_response(reader: &mut Reader, head_only: bool) -> Response {
    let (status, headers) = read_head(reader).await;
    let mut body = Vec::new();
    if !head_only && status != 304 && status != 204 {
        let chunked = headers.iter().any(|(k, v)| k == "transfer-encoding" && v.contains("chunked"));
        if chunked {
            while let Some(chunk) = read_chunk(reader).await {
                body.extend(chunk);
            }
        } else if let Some(length) =
            headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse().ok())
        {
            body = vec![0; length];
            reader.read_exact(&mut body).await.unwrap();
        } else {
            reader.read_to_end(&mut body).await.ok();
        }
    }
    Response { status, headers, body }
}

/// Serves `router` over real TLS on `127.0.0.1:0` from a fresh identity, with a client that
/// trusts it.
pub async fn serve_router(
    router: Arc<aiden_remote_server::router::Router>,
) -> (aiden_remote_server::server::RunningServer, Client, tempfile::TempDir) {
    serve_router_with(router, |_| {}).await
}

/// [`serve_router`] with changed listener options (shorter limits).
pub async fn serve_router_with(
    router: Arc<aiden_remote_server::router::Router>,
    change: impl FnOnce(&mut aiden_remote_server::server::ListenerOptions),
) -> (aiden_remote_server::server::RunningServer, Client, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let hostnames = vec!["aiden-test".to_owned()];
    let now = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    let identity = aiden_remote_tls::load_or_create_tls_identity(&aiden_remote_tls::TlsIdentityOptions::new(
        &dir.path().join("aiden-remote-identity"),
        &hostnames,
        now,
    ))
    .unwrap();
    let mut options =
        aiden_remote_server::server::ListenerOptions::new(0, aiden_remote_tls::server_config(&identity).unwrap());
    options.bind = aiden_remote_server::server::BindMode::Loopback;
    change(&mut options);
    let listener = aiden_remote_server::server::bind(&options).await.unwrap();
    let running = aiden_remote_server::server::serve(router, listener, &options).unwrap();
    let client = Client::new(&identity.ca_certificate, running.local_addr);
    (running, client, dir)
}
