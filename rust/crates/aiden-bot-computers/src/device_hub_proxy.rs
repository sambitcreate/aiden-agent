//! The loopback proxy the Computer tab connects through, with a short-lived grant
//! (the Bot computer slice of `main/services/devices/device-hub-proxy.ts`).

use aiden_core::{Clock as _, SystemClock};
use regex::Regex;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use crate::bounded_process::CancelToken;
use crate::shared::DeviceStreamGrant;
use crate::viewer_hub::{HttpRequest, header, random_grant_token, read_http_request, split_target};

static DEVICE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,128}$").expect("device id regex"));

pub struct DeviceHubProxyOptions {
    pub resolve_hub: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    pub allowed_origins: Vec<String>,
    pub now_ms: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    pub grant_ttl_ms: u64,
    pub hub_headers: BTreeMap<String, String>,
}

pub struct DeviceHubProxy {
    origin: String,
    port: u16,
    allowed_origins: Vec<String>,
    hub_headers: BTreeMap<String, String>,
    resolve_hub: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    grants: Mutex<HashMap<String, u64>>,
    now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    grant_ttl_ms: u64,
    /// Fires on `close()`: ends every open response and socket.
    closing: CancelToken,
    accept_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    registration: Mutex<Option<aiden_mcp_oauth::loopback::PortRegistration>>,
}

impl DeviceHubProxy {
    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn mint_grant(&self) -> DeviceStreamGrant {
        let now = (self.now_ms)();
        let token = random_grant_token();
        let expires_at = now + self.grant_ttl_ms;
        self.grants.lock().unwrap().insert(token.clone(), expires_at);
        DeviceStreamGrant { origin: self.origin.clone(), token, expires_at }
    }

    pub async fn close(&self) {
        self.grants.lock().unwrap().clear();
        self.closing.cancel();
        let handle = self.accept_task.lock().unwrap().take();
        if let Some(handle) = handle {
            handle.abort();
            let _ = handle.await;
        }
        let _ = self.registration.lock().unwrap().take();
    }
}

enum ProxyDecision {
    Allow { host_id: String, upstream_path: String },
    Refuse(u16, &'static str),
}

fn proxy_origin_host(origin: &str) -> String {
    origin.strip_prefix("http://").unwrap_or(origin).trim_end_matches('/').to_owned()
}

impl DeviceHubProxy {
    fn live_token(&self, token: Option<&str>) -> bool {
        let now = (self.now_ms)();
        let mut grants = self.grants.lock().unwrap();
        grants.retain(|_, expires_at| *expires_at > now);
        token.is_some_and(|token| grants.contains_key(token))
    }

    fn decide(&self, req: &HttpRequest, upgrade: bool) -> ProxyDecision {
        if header(req, "host") != Some(format!("127.0.0.1:{}", self.port).as_str()) {
            return ProxyDecision::Refuse(403, "Forbidden");
        }
        if let Some(origin) = header(req, "origin")
            && !self.allowed_origins.iter().any(|allowed| allowed == origin)
        {
            return ProxyDecision::Refuse(403, "Forbidden");
        }
        if !req.target.starts_with('/') || req.target.starts_with("//") {
            return ProxyDecision::Refuse(400, "Bad Request");
        }
        let (raw_path, params) = split_target(&req.target);
        let token = params.iter().find(|(key, _)| key == "t").map(|(_, value)| value.as_str());
        if !self.live_token(token) {
            return ProxyDecision::Refuse(401, "Unauthorized");
        }
        if raw_path.contains('%')
            || raw_path.contains('\\')
            || raw_path.contains("/../")
            || raw_path.ends_with("/..")
            || raw_path.contains("/./")
            || raw_path.ends_with("/.")
        {
            return ProxyDecision::Refuse(404, "Not Found");
        }
        let host_id = params
            .iter()
            .find(|(key, _)| key == "host")
            .map(|(_, value)| value.clone())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "local".to_owned());
        // Encoded again, as `URLSearchParams` does: a decoded line break must never reach the
        // request head this proxy writes, which carries the hub's key.
        let remaining = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(params.iter().filter(|(key, _)| key != "t" && key != "host"))
            .finish();
        let upstream_path = if remaining.is_empty() { raw_path.to_owned() } else { format!("{raw_path}?{remaining}") };
        let method = req.method.as_str();
        let read_only = method == "GET" || method == "HEAD";
        if upgrade {
            if method != "GET" {
                return ProxyDecision::Refuse(405, "Method Not Allowed");
            }
            let allowed_ws = raw_path == "/vendor/serve-sim/helper/ws"
                || raw_path == "/api/devices/ws"
                || raw_path == "/vendor/serve-emu/ws";
            if !allowed_ws {
                return ProxyDecision::Refuse(404, "Not Found");
            }
            if raw_path == "/vendor/serve-sim/helper/ws" || raw_path == "/vendor/serve-emu/ws" {
                let devices: Vec<&str> =
                    params.iter().filter(|(key, _)| key == "device").map(|(_, value)| value.as_str()).collect();
                if devices.len() != 1 || !DEVICE_ID_RE.is_match(devices[0]) {
                    return ProxyDecision::Refuse(404, "Not Found");
                }
            }
        } else {
            let allowed_http = [
                r"^/api/devices$",
                r"^/vendor/serve-sim/api$",
                r"^/vendor/serve-sim/api/screenshot$",
                r"^/vendor/serve-sim/api/event-log(/events)?$",
                r"^/vendor/serve-sim/helper/[A-Za-z0-9-]+/(stream\.mjpeg|stream\.avcc|config|health|ax|foreground)$",
                r"^/vendor/serve-sim/helper/[A-Za-z0-9-]+/panel/(1|3)/stream\.avcc$",
                r"^/vendor/serve-sim/appstate$",
                r"^/vendor/serve-emu/api/(devices|screenshot|stream-mode|stream-settings|accessibility|fold|logcat)$",
                r"^/vendor/serve-emu/health$",
            ];
            let allowed = allowed_http.iter().any(|pattern| Regex::new(pattern).is_ok_and(|re| re.is_match(raw_path)));
            if !allowed {
                return ProxyDecision::Refuse(404, "Not Found");
            }
            if !read_only && method != "OPTIONS" && mutable_method(raw_path) != Some(method) {
                return ProxyDecision::Refuse(405, "Method Not Allowed");
            }
            return ProxyDecision::Allow { host_id, upstream_path };
        }
        ProxyDecision::Allow { host_id, upstream_path }
    }
}

/// The one method besides GET and HEAD a route accepts (`DEVICE_HUB_MUTABLE_ROUTES`).
fn mutable_method(path: &str) -> Option<&'static str> {
    match path {
        "/vendor/serve-sim/api/screenshot" | "/vendor/serve-emu/api/screenshot" | "/vendor/serve-emu/api/fold" => {
            Some("POST")
        }
        "/vendor/serve-emu/api/stream-mode" => Some("PUT"),
        "/vendor/serve-emu/api/stream-settings" => Some("PATCH"),
        _ => None,
    }
}

fn cors_headers(origin_allowed: Option<&str>) -> String {
    match origin_allowed {
        Some(origin) => format!("access-control-allow-origin: {origin}\r\nvary: Origin\r\n"),
        None => "vary: Origin\r\n".to_owned(),
    }
}

async fn proxy_refuse(
    mut stream: TcpStream,
    _req: Option<&HttpRequest>,
    status: u16,
    message: &str,
    origin_allowed: Option<&str>,
) {
    let body = message;
    let full = format!(
        "HTTP/1.1 {status} {message}\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n{}\r\n{body}",
        body.len(),
        cors_headers(origin_allowed)
    );
    let _ = stream.write_all(full.as_bytes()).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

fn allowed_origin(req: &HttpRequest, allowed: &[String]) -> Option<String> {
    header(req, "origin").filter(|origin| allowed.iter().any(|a| a == origin)).map(str::to_owned)
}

fn refused_upgrade_bytes(status: u16, reason: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").into_bytes()
}

/// Start the loopback device hub proxy (`startDeviceHubProxy` for the Bot computer hub).
pub async fn start_device_hub_proxy(options: DeviceHubProxyOptions) -> Result<Arc<DeviceHubProxy>, String> {
    let listener = aiden_core::spawn_lock::bind_nonblocking(("127.0.0.1", 0))
        .and_then(TcpListener::from_std)
        .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let registration = aiden_mcp_oauth::loopback::register_listening_port(port);
    let now_ms = options.now_ms.unwrap_or_else(|| {
        let clock = SystemClock::default();
        Arc::new(move || clock.now_ms().max(0) as u64)
    });
    let proxy = Arc::new(DeviceHubProxy {
        origin: format!("http://127.0.0.1:{port}"),
        port,
        allowed_origins: options.allowed_origins,
        hub_headers: options.hub_headers,
        resolve_hub: options.resolve_hub,
        grants: Mutex::new(HashMap::new()),
        now_ms,
        grant_ttl_ms: options.grant_ttl_ms,
        closing: CancelToken::new(),
        accept_task: Mutex::new(None),
        registration: Mutex::new(Some(registration)),
    });
    let accept_proxy = Arc::downgrade(&proxy);
    let accept_task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                // Out of file descriptors, or a peer that left first: the proxy itself is fine.
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                continue;
            };
            let Some(proxy) = accept_proxy.upgrade() else {
                break;
            };
            let token = proxy.closing.clone();
            tokio::spawn(async move {
                tokio::select! {
                    () = proxy_handle_connection(stream, &proxy) => {}
                    () = token.cancelled() => {}
                }
            });
        }
    });
    *proxy.accept_task.lock().unwrap() = Some(accept_task);
    Ok(proxy)
}

async fn proxy_handle_connection(mut stream: TcpStream, proxy: &Arc<DeviceHubProxy>) {
    let Ok(Some(req)) = read_http_request(&mut stream).await else {
        return;
    };
    let upgrade = header(&req, "upgrade").is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    if upgrade {
        proxy_handle_upgrade(stream, req, proxy).await;
    } else {
        proxy_handle_http(stream, req, proxy).await;
    }
}

async fn proxy_handle_http(mut stream: TcpStream, req: HttpRequest, proxy: &Arc<DeviceHubProxy>) {
    let origin_allowed = allowed_origin(&req, &proxy.allowed_origins);
    let decision = proxy.decide(&req, false);
    let (host_id, upstream_path) = match decision {
        ProxyDecision::Refuse(status, message) => {
            proxy_refuse(stream, Some(&req), status, message, origin_allowed.as_deref()).await;
            return;
        }
        ProxyDecision::Allow { host_id, upstream_path, .. } => (host_id, upstream_path),
    };
    if req.method == "OPTIONS" {
        let path = split_target(&req.target).0;
        let methods: Vec<&str> = ["GET", "HEAD"].into_iter().chain(mutable_method(path)).collect();
        let response = format!(
            "HTTP/1.1 204 No Content\r\n{}access-control-allow-methods: {}\r\naccess-control-allow-headers: content-type\r\naccess-control-max-age: 0\r\nconnection: close\r\n\r\n",
            cors_headers(origin_allowed.as_deref()),
            methods.join(", "),
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
        return;
    }
    let Some(hub_origin) = (proxy.resolve_hub)(&host_id) else {
        proxy_refuse(stream, Some(&req), 503, "Device hub is not running", origin_allowed.as_deref()).await;
        return;
    };
    let hub_host = proxy_origin_host(&hub_origin);
    let Ok(mut upstream) = TcpStream::connect(&hub_host).await else {
        proxy_refuse(stream, Some(&req), 502, "Bad Gateway", origin_allowed.as_deref()).await;
        return;
    };
    let mut request_head = format!("{} {} HTTP/1.1\r\n", req.method, upstream_path);
    let dropped = [
        "host",
        "connection",
        "upgrade",
        "keep-alive",
        "proxy-connection",
        "transfer-encoding",
        "te",
        "trailer",
        "sec-websocket-key",
        "sec-websocket-version",
        "sec-websocket-extensions",
        "sec-websocket-protocol",
        "cookie",
        "authorization",
        "dpop",
        "content-length",
        "accept-encoding",
        "aiden-protocol-version",
        "origin",
    ];
    for (name, value) in &req.headers {
        if dropped.contains(&name.as_str()) || name.starts_with("proxy-") {
            continue;
        }
        request_head.push_str(&format!("{name}: {value}\r\n"));
    }
    if header(&req, "origin").is_some() {
        request_head.push_str(&format!("origin: {hub_origin}\r\n"));
    }
    request_head.push_str(&format!("host: {hub_host}\r\nconnection: close\r\n"));
    for (name, value) in &proxy.hub_headers {
        request_head.push_str(&format!("{}: {value}\r\n", name.to_ascii_lowercase()));
    }
    request_head.push_str("\r\n");
    if upstream.write_all(request_head.as_bytes()).await.is_err() || upstream.flush().await.is_err() {
        proxy_refuse(stream, Some(&req), 502, "Bad Gateway", origin_allowed.as_deref()).await;
        return;
    }
    // Read upstream response header.
    let mut up_buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = up_buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        match upstream.read(&mut chunk).await {
            Ok(0) | Err(_) => {
                proxy_refuse(stream, Some(&req), 502, "Bad Gateway", origin_allowed.as_deref()).await;
                return;
            }
            Ok(n) => up_buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head_text = String::from_utf8_lossy(&up_buf[..header_end]).into_owned();
    let body_prefix = up_buf[header_end + 4..].to_vec();
    let mut lines = head_text.split("\r\n");
    let status_line = lines.next().unwrap_or("HTTP/1.1 502 Bad Gateway");
    let mut out = format!("{status_line}\r\n");
    let dropped_response = ["content-encoding", "transfer-encoding", "connection", "keep-alive", "location"];
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let lower = name.trim().to_ascii_lowercase();
            if dropped_response.contains(&lower.as_str())
                || lower.starts_with("access-control-")
                || lower == "set-cookie"
                || lower == "cache-control"
            {
                continue;
            }
            out.push_str(&format!("{name}: {}\r\n", value.trim()));
        }
    }
    out.push_str("cache-control: no-store, no-transform\r\n");
    out.push_str(&cors_headers(origin_allowed.as_deref()));
    out.push_str("connection: close\r\n\r\n");
    let _ = stream.write_all(out.as_bytes()).await;
    if !body_prefix.is_empty() && stream.write_all(&body_prefix).await.is_err() {
        return;
    }
    let _ = stream.flush().await;
    let (mut client_read, mut client_write) = stream.into_split();
    loop {
        let mut upstream_chunk = [0u8; 8192];
        let mut client_chunk = [0u8; 64];
        tokio::select! {
            res = upstream.read(&mut upstream_chunk) => {
                match res {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if client_write.write_all(&upstream_chunk[..n]).await.is_err() { break; }
                        let _ = client_write.flush().await;
                    }
                }
            }
            res = client_read.read(&mut client_chunk) => {
                match res {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
    }
    let _ = client_write.shutdown().await;
}

async fn proxy_handle_upgrade(mut stream: TcpStream, req: HttpRequest, proxy: &Arc<DeviceHubProxy>) {
    let origin_allowed = allowed_origin(&req, &proxy.allowed_origins);
    if !header(&req, "upgrade").is_some_and(|value| value.eq_ignore_ascii_case("websocket")) {
        let _ = stream.write_all(&refused_upgrade_bytes(400, "Bad Request")).await;
        let _ = stream.shutdown().await;
        return;
    }
    let decision = proxy.decide(&req, true);
    let (host_id, upstream_path) = match decision {
        ProxyDecision::Refuse(status, message) => {
            let _ = stream.write_all(&refused_upgrade_bytes(status, message)).await;
            let _ = stream.shutdown().await;
            return;
        }
        ProxyDecision::Allow { host_id, upstream_path, .. } => (host_id, upstream_path),
    };
    let Some(hub_origin) = (proxy.resolve_hub)(&host_id) else {
        let _ = stream.write_all(&refused_upgrade_bytes(503, "Device hub is not running")).await;
        let _ = stream.shutdown().await;
        return;
    };
    let _ = origin_allowed;
    let hub_host = proxy_origin_host(&hub_origin);
    let Ok(mut upstream) = TcpStream::connect(&hub_host).await else {
        let _ = stream.write_all(&refused_upgrade_bytes(502, "Bad Gateway")).await;
        let _ = stream.shutdown().await;
        return;
    };
    let mut head = format!("GET {upstream_path} HTTP/1.1\r\n");
    let dropped = [
        "host",
        "connection",
        "upgrade",
        "keep-alive",
        "proxy-connection",
        "transfer-encoding",
        "te",
        "trailer",
        "sec-websocket-key",
        "sec-websocket-version",
        "sec-websocket-extensions",
        "sec-websocket-protocol",
        "cookie",
        "authorization",
        "dpop",
        "content-length",
        "accept-encoding",
        "aiden-protocol-version",
        "origin",
    ];
    for (name, value) in &req.headers {
        if dropped.contains(&name.as_str()) || name.starts_with("proxy-") {
            continue;
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if header(&req, "origin").is_some() {
        head.push_str(&format!("origin: {hub_origin}\r\n"));
    }
    for name in ["sec-websocket-key", "sec-websocket-version", "sec-websocket-extensions", "sec-websocket-protocol"] {
        if let Some(value) = header(&req, name) {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    head.push_str("connection: Upgrade\r\nupgrade: websocket\r\n");
    head.push_str(&format!("host: {hub_host}\r\n"));
    for (name, value) in &proxy.hub_headers {
        head.push_str(&format!("{}: {value}\r\n", name.to_ascii_lowercase()));
    }
    head.push_str("\r\n");
    if upstream.write_all(head.as_bytes()).await.is_err() || upstream.write_all(&req.head).await.is_err() {
        let _ = stream.write_all(&refused_upgrade_bytes(502, "Bad Gateway")).await;
        let _ = stream.shutdown().await;
        return;
    }
    let _ = upstream.flush().await;
    let (mut client_read, mut client_write) = stream.into_split();
    let (mut upstream_read, mut upstream_write) = upstream.into_split();
    let to_client = async {
        let mut buf = [0u8; 8192];
        loop {
            match upstream_read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if client_write.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    let _ = client_write.flush().await;
                }
            }
        }
    };
    let to_upstream = async {
        let mut buf = [0u8; 8192];
        loop {
            match client_read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if upstream_write.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    let _ = upstream_write.flush().await;
                }
            }
        }
    };
    tokio::select! {
        () = to_client => {}
        () = to_upstream => {}
    }
    let _ = client_write.shutdown().await;
    let _ = upstream_write.shutdown().await;
}
