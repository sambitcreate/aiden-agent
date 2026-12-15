//! Main-side Bot computer viewer: grants, the loopback viewer hub and the renderer device hub
//! proxy (`main/services/bot-computers/viewer-main.ts` + `main/services/devices/device-hub-proxy.ts`).

use aiden_core::{Clock as _, SystemClock};
use regex::Regex;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use crate::bounded_process::CancelToken;
use crate::host::{BotComputerHostService, spawn_detached};
use crate::rfb_screen::BotComputerLiveScreen;
use crate::sessions::{BotComputerScreenFactory, BotComputerSessionsRegistry};
use crate::shared::{
    BOT_COMPUTER_VIEWER_HOST_ID, BotComputerController, BotComputerRunState, BotComputerViewerGrant, DeviceStreamGrant,
};
use crate::types::{
    BotComputerError, BotComputerErrorCode, BotComputerScreen, BotComputerStartReason, BotComputerTakeOverSource,
};
use crate::viewer_hub::{
    BOT_COMPUTER_VIEWER_KEY_HEADER, BotComputerViewerHub, BotComputerViewerHubOptions, HttpRequest, ViewerControlPort,
    ViewerGrantHost, header, random_grant_token, random_viewer_key, read_http_request, split_target,
    start_bot_computer_viewer_hub,
};

/// Host port the viewer needs (`Pick<BotComputerHost, "computer" | "ensureRunning" | "touch" | "onChange"> & Partial<"baseView">`).
#[async_trait::async_trait]
pub trait ViewerHostPort: Send + Sync {
    async fn computer(&self, bot_id: &str) -> Option<crate::shared::BotComputerStatus>;
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<crate::types::BotComputerConnection, BotComputerError>;
    fn touch(&self, bot_id: &str);
    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) -> Box<dyn FnOnce() + Send>;
    fn base_view(&self) -> Option<crate::types::BotComputerConnection> {
        None
    }
}

#[async_trait::async_trait]
impl ViewerHostPort for BotComputerHostService {
    async fn computer(&self, bot_id: &str) -> Option<crate::shared::BotComputerStatus> {
        BotComputerHostService::computer(self, bot_id).await
    }

    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<crate::types::BotComputerConnection, BotComputerError> {
        BotComputerHostService::ensure_running(self, bot_id, reason, cancel).await
    }

    fn touch(&self, bot_id: &str) {
        BotComputerHostService::touch(self, bot_id);
    }

    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let unsub = BotComputerHostService::on_change(self, listener);
        Box::new(unsub)
    }

    fn base_view(&self) -> Option<crate::types::BotComputerConnection> {
        BotComputerHostService::base_view(self)
    }
}

/// Sessions port the viewer needs (`Pick<BotComputerSessions, "runningScreen">`).
#[async_trait::async_trait]
pub trait ViewerSessionsPort: Send + Sync {
    async fn running_screen(
        &self,
        bot_id: &str,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError>;
}

#[async_trait::async_trait]
impl ViewerSessionsPort for BotComputerSessionsRegistry {
    async fn running_screen(
        &self,
        bot_id: &str,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        BotComputerSessionsRegistry::running_screen(self, bot_id, cancel).await
    }
}

/// The hub's key for the base computer; never a Bot id, which can't hold `#`.
pub const BOT_COMPUTER_BASE_VIEW_KEY: &str = "#base-computer";
const DEVICE_STREAM_GRANT_TTL_MS: u64 = 60_000;

static DEVICE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,128}$").expect("device id regex"));

/* ── device hub proxy (bot-computer slice of device-hub-proxy.ts) ── */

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
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| e.to_string())?;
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

/* ── viewer coordinator (viewer-main.ts) ── */

pub struct BotComputerViewerDependencies {
    pub host: Arc<dyn ViewerHostPort>,
    pub sessions: Arc<dyn ViewerSessionsPort>,
    pub control: Arc<dyn ViewerControlPort>,
    pub base_screen: Option<Arc<dyn BotComputerScreenFactory>>,
    pub bot_name: Option<Arc<dyn crate::host::BotNameProvider>>,
    pub allowed_origins: Vec<String>,
    pub log: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

struct StartedViewer {
    hub: Arc<BotComputerViewerHub>,
    proxy: Arc<DeviceHubProxy>,
}

struct BaseScreenCache {
    key: String,
    screen: Arc<dyn BotComputerScreen>,
}

struct ViewerState {
    closed: bool,
    vms: HashMap<String, String>,
    started: Option<Arc<StartedViewer>>,
    base_screen: Option<BaseScreenCache>,
    /// Held while the base's screen opens, so two viewers share the one connection.
    base_opening: Arc<tokio::sync::Mutex<()>>,
    unsubscribe: Option<Box<dyn FnOnce() + Send>>,
}

pub struct BotComputerViewer {
    host: Arc<dyn ViewerHostPort>,
    sessions: Arc<dyn ViewerSessionsPort>,
    control: Arc<dyn ViewerControlPort>,
    base_screen_factory: Option<Arc<dyn BotComputerScreenFactory>>,
    bot_name: Option<Arc<dyn crate::host::BotNameProvider>>,
    allowed_origins: Vec<String>,
    log: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    inner: Arc<Mutex<ViewerState>>,
    start_lock: tokio::sync::Mutex<()>,
}

struct BaseAwareControl {
    inner: Arc<Mutex<ViewerState>>,
    control: Arc<dyn ViewerControlPort>,
}

impl ViewerControlPort for BaseAwareControl {
    fn controller(&self, bot_id: &str) -> BotComputerController {
        if bot_id == BOT_COMPUTER_BASE_VIEW_KEY {
            return BotComputerController::Person;
        }
        let _ = &self.inner;
        self.control.controller(bot_id)
    }

    fn take_over(&self, bot_id: &str, by: BotComputerTakeOverSource) {
        if bot_id != BOT_COMPUTER_BASE_VIEW_KEY {
            self.control.take_over(bot_id, by);
        }
    }

    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        self.control.on_change(listener)
    }
}

fn base_screen_key(connection: &crate::types::BotComputerConnection) -> String {
    format!("{}\u{0}{}\u{0}{}", connection.vm_name, connection.vnc.port, connection.vnc.password)
}

fn drop_base_screen(state: &mut ViewerState) {
    if let Some(cache) = state.base_screen.take() {
        let screen = cache.screen;
        spawn_detached(async move {
            let _ = screen.close().await;
        });
    }
}

impl BotComputerViewer {
    pub fn new(deps: BotComputerViewerDependencies) -> Self {
        let inner = Arc::new(Mutex::new(ViewerState {
            closed: false,
            vms: HashMap::new(),
            started: None,
            base_screen: None,
            base_opening: Arc::default(),
            unsubscribe: None,
        }));
        let viewer = Self {
            host: deps.host.clone(),
            sessions: deps.sessions,
            control: deps.control,
            base_screen_factory: deps.base_screen,
            bot_name: deps.bot_name,
            allowed_origins: deps.allowed_origins,
            log: deps.log,
            inner: Arc::clone(&inner),
            start_lock: tokio::sync::Mutex::new(()),
        };
        let weak = Arc::downgrade(&inner);
        let host_events = deps.host;
        let host_watch = Arc::clone(&host_events);
        let unsubscribe = host_events.on_change(Arc::new(move |changed| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let snapshot: Vec<(String, String)> =
                inner.lock().unwrap().vms.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            for (vm_name, bot_id) in snapshot {
                if bot_id == BOT_COMPUTER_BASE_VIEW_KEY {
                    let still = host_watch.base_view().map(|c| c.vm_name) == Some(vm_name.clone());
                    if !still {
                        let started = {
                            let mut state = inner.lock().unwrap();
                            state.vms.remove(&vm_name);
                            drop_base_screen(&mut state);
                            state.started.clone()
                        };
                        if let Some(started) = started {
                            started.hub.close_vm(&vm_name);
                        }
                    }
                    continue;
                }
                if changed.is_some_and(|c| c != bot_id) {
                    continue;
                }
                let host = Arc::clone(&host_watch);
                let inner = Arc::clone(&inner);
                let vm_name = vm_name.clone();
                let bot_id = bot_id.clone();
                // A change can be announced from the UI thread (Take over, Give back).
                spawn_detached(async move {
                    let computer = host.computer(&bot_id).await;
                    let mut state = inner.lock().unwrap();
                    if state.vms.get(&vm_name).map(String::as_str) != Some(bot_id.as_str()) {
                        return;
                    }
                    let started = state.started.clone();
                    match computer {
                        None => {
                            state.vms.remove(&vm_name);
                            if let Some(started) = started {
                                started.hub.close_vm(&vm_name);
                            }
                        }
                        Some(computer) if computer.vm_name != vm_name => {
                            state.vms.remove(&vm_name);
                            if let Some(started) = started {
                                started.hub.close_vm(&vm_name);
                            }
                        }
                        Some(computer) if computer.state != BotComputerRunState::Running => {
                            if let Some(started) = started {
                                started.hub.close_vm(&vm_name);
                            }
                        }
                        Some(_) => {}
                    }
                });
            }
        }));
        viewer.inner.lock().unwrap().unsubscribe = Some(Box::new(unsubscribe));
        viewer
    }

    async fn possessive(&self, bot_id: &str) -> String {
        let name = match &self.bot_name {
            Some(provider) => provider.bot_name(bot_id).await.unwrap_or_else(|_| "The Bot".to_owned()),
            None => "The Bot".to_owned(),
        };
        if name.ends_with('s') { format!("{name}'") } else { format!("{name}'s") }
    }

    async fn live_screen(
        &self,
        inner: &Arc<Mutex<ViewerState>>,
        bot_id: &str,
        cancel: CancelToken,
    ) -> Result<Arc<dyn BotComputerLiveScreen>, BotComputerError> {
        if bot_id == BOT_COMPUTER_BASE_VIEW_KEY {
            let connection = self.host.base_view().ok_or_else(|| {
                BotComputerError::new(BotComputerErrorCode::Cancelled, "The base computer isn't waiting for you.")
            })?;
            let factory = self.base_screen_factory.clone().ok_or_else(|| {
                BotComputerError::new(BotComputerErrorCode::Cancelled, "The base computer isn't waiting for you.")
            })?;
            let key = base_screen_key(&connection);
            let opening = Arc::clone(&inner.lock().unwrap().base_opening);
            let _opening = opening.lock().await;
            let existing = {
                let mut state = inner.lock().unwrap();
                if state.base_screen.as_ref().is_some_and(|cache| cache.key != key) {
                    drop_base_screen(&mut state);
                }
                state.base_screen.as_ref().map(|cache| Arc::clone(&cache.screen))
            };
            let screen = match existing {
                Some(screen) => screen,
                None => {
                    let opened = factory.open(&connection, cancel).await?;
                    let wanted = self.host.base_view().is_some_and(|current| base_screen_key(&current) == key);
                    let kept = {
                        let mut state = inner.lock().unwrap();
                        let keep = wanted && !state.closed;
                        if keep {
                            state.base_screen = Some(BaseScreenCache { key, screen: Arc::clone(&opened) });
                        }
                        keep
                    };
                    if !kept {
                        // The step that waited for the person ended while its screen was opening.
                        let _ = opened.close().await;
                        return Err(BotComputerError::new(
                            BotComputerErrorCode::Cancelled,
                            "The base computer isn't waiting for you.",
                        ));
                    }
                    opened
                }
            };
            return screen.live_handle().ok_or_else(|| {
                BotComputerError::new(BotComputerErrorCode::Unsupported, "The base computer's screen can't be viewed.")
            });
        }
        let screen = self.sessions.running_screen(bot_id, Some(cancel)).await?;
        screen.live_handle().ok_or_else(|| {
            BotComputerError::new(BotComputerErrorCode::Unsupported, "This computer's screen can't be viewed.")
        })
    }

    async fn ensure_started(&self) -> Result<Arc<StartedViewer>, BotComputerError> {
        let _guard = self.start_lock.lock().await;
        {
            let state = self.inner.lock().unwrap();
            if state.closed {
                return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "Aiden is quitting."));
            }
            if let Some(started) = &state.started {
                return Ok(Arc::clone(started));
            }
        }
        let key = random_viewer_key();
        let weak_for_vm = Arc::downgrade(&self.inner);
        let bot_for_vm: Arc<dyn Fn(&str) -> Option<String> + Send + Sync> = Arc::new(move |vm: &str| {
            weak_for_vm.upgrade().and_then(|inner| inner.lock().unwrap().vms.get(vm).cloned())
        });
        let control: Arc<dyn ViewerControlPort> =
            Arc::new(BaseAwareControl { inner: Arc::clone(&self.inner), control: self.control.clone() });
        let host_touch = Arc::clone(&self.host);
        let touch: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |bot_id: &str| {
            if bot_id != BOT_COMPUTER_BASE_VIEW_KEY {
                host_touch.touch(bot_id);
            }
        });
        let screen_host = self.host.clone();
        let screen_sessions = self.sessions.clone();
        let screen_control = self.control.clone();
        let screen_base = self.base_screen_factory.clone();
        let screen_bot_name = self.bot_name.clone();
        let screen_inner = Arc::clone(&self.inner);
        let screen: crate::viewer_hub::ViewerScreenProvider = Arc::new(move |bot_id: String, cancel: CancelToken| {
            let host = Arc::clone(&screen_host);
            let sessions = Arc::clone(&screen_sessions);
            let control = Arc::clone(&screen_control);
            let base = screen_base.clone();
            let bot_name = screen_bot_name.clone();
            let inner = Arc::clone(&screen_inner);
            Box::pin(async move {
                let viewer = BotComputerViewer {
                    host,
                    sessions,
                    control,
                    base_screen_factory: base,
                    bot_name,
                    allowed_origins: Vec::new(),
                    log: None,
                    inner: Arc::clone(&inner),
                    start_lock: tokio::sync::Mutex::new(()),
                };
                viewer.live_screen(&inner, &bot_id, cancel).await
            })
        });
        let hub = start_bot_computer_viewer_hub(BotComputerViewerHubOptions {
            frame_interval_ms: 100,
            jpeg_quality: 70,
            max_frame_width: 2_560,
            keep_alive_ms: 30_000,
            input_touch_ms: 5_000,
            now_ms: None,
            log: self.log.clone(),
            ..BotComputerViewerHubOptions::new(key.clone(), bot_for_vm, screen, control, touch)
        })
        .await
        .map_err(|err| BotComputerError::new(BotComputerErrorCode::LumeFailed, err))?;
        let hub = Arc::new(hub);
        let hub_origin = hub.origin().to_owned();
        let resolve_hub: Arc<dyn Fn(&str) -> Option<String> + Send + Sync> =
            Arc::new(
                move |host_id: &str| {
                    if host_id == BOT_COMPUTER_VIEWER_HOST_ID { Some(hub_origin.clone()) } else { None }
                },
            );
        let mut hub_headers = BTreeMap::new();
        hub_headers.insert(BOT_COMPUTER_VIEWER_KEY_HEADER.to_owned(), key);
        let proxy = match start_device_hub_proxy(DeviceHubProxyOptions {
            resolve_hub,
            allowed_origins: self.allowed_origins.clone(),
            now_ms: None,
            grant_ttl_ms: DEVICE_STREAM_GRANT_TTL_MS,
            hub_headers,
        })
        .await
        {
            Ok(proxy) => proxy,
            Err(error) => {
                hub.close().await;
                return Err(BotComputerError::new(BotComputerErrorCode::LumeFailed, error));
            }
        };
        let closed = {
            let mut state = self.inner.lock().unwrap();
            if state.closed {
                true
            } else {
                let started = Arc::new(StartedViewer { hub: Arc::clone(&hub), proxy: Arc::clone(&proxy) });
                state.started = Some(Arc::clone(&started));
                return Ok(started);
            }
        };
        if closed {
            proxy.close().await;
            hub.close().await;
            return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "Aiden is quitting."));
        }
        unreachable!()
    }

    pub async fn grant(
        &self,
        bot_id: &str,
        start: bool,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerViewerGrant, BotComputerError> {
        if self.inner.lock().unwrap().closed {
            return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "Aiden is quitting."));
        }
        let possessive = self.possessive(bot_id).await;
        let computer = self.host.computer(bot_id).await.ok_or_else(|| {
            BotComputerError::new(BotComputerErrorCode::NoComputer, format!("{possessive} computer has been removed."))
        })?;
        if start {
            self.host.ensure_running(bot_id, BotComputerStartReason::Viewer, cancel).await?;
        } else if computer.state != BotComputerRunState::Running {
            return Err(BotComputerError::new(
                BotComputerErrorCode::Cancelled,
                format!("{possessive} computer isn't running."),
            ));
        }
        let vm_name = self.host.computer(bot_id).await.map(|c| c.vm_name).unwrap_or(computer.vm_name);
        self.inner.lock().unwrap().vms.insert(vm_name.clone(), bot_id.to_owned());
        let started = self.ensure_started().await?;
        Ok(BotComputerViewerGrant {
            host_id: BOT_COMPUTER_VIEWER_HOST_ID.to_owned(),
            device_id: vm_name,
            grant: started.proxy.mint_grant(),
        })
    }

    pub async fn grant_base(&self) -> Result<BotComputerViewerGrant, BotComputerError> {
        if self.inner.lock().unwrap().closed {
            return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "Aiden is quitting."));
        }
        let connection = self.host.base_view().ok_or_else(|| {
            BotComputerError::new(BotComputerErrorCode::Cancelled, "The base computer isn't waiting for you.")
        })?;
        if self.base_screen_factory.is_none() {
            return Err(BotComputerError::new(
                BotComputerErrorCode::Cancelled,
                "The base computer isn't waiting for you.",
            ));
        }
        self.inner.lock().unwrap().vms.insert(connection.vm_name.clone(), BOT_COMPUTER_BASE_VIEW_KEY.to_owned());
        let started = self.ensure_started().await?;
        Ok(BotComputerViewerGrant {
            host_id: BOT_COMPUTER_VIEWER_HOST_ID.to_owned(),
            device_id: connection.vm_name,
            grant: started.proxy.mint_grant(),
        })
    }

    pub fn viewers(&self, bot_id: &str) -> usize {
        let started = self.inner.lock().unwrap().started.clone();
        started.map_or(0, |started| started.hub.viewers(bot_id))
    }

    pub fn proxy_origin(&self) -> Option<String> {
        self.inner.lock().unwrap().started.as_ref().map(|started| started.proxy.origin().to_owned())
    }

    pub fn mint_proxy_grant(&self) -> Option<DeviceStreamGrant> {
        self.inner.lock().unwrap().started.as_ref().map(|started| started.proxy.mint_grant())
    }

    pub fn hub_origin(&self) -> Option<String> {
        self.inner.lock().unwrap().started.as_ref().map(|started| started.hub.origin().to_owned())
    }

    pub async fn close(&self) {
        let unsubscribe = {
            let mut state = self.inner.lock().unwrap();
            state.closed = true;
            drop_base_screen(&mut state);
            state.unsubscribe.take()
        };
        if let Some(unsubscribe) = unsubscribe {
            unsubscribe();
        }
        // A start still under way sees `closed` and closes its own hub and proxy.
        let _starting = self.start_lock.lock().await;
        let started = self.inner.lock().unwrap().started.take();
        if let Some(started) = started {
            started.proxy.close().await;
            started.hub.close().await;
        }
    }
}

#[async_trait::async_trait]
impl ViewerGrantHost for BotComputerViewer {
    async fn grant(
        &self,
        bot_id: &str,
        start: bool,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerViewerGrant, BotComputerError> {
        BotComputerViewer::grant(self, bot_id, start, cancel).await
    }

    async fn grant_base(&self) -> Result<BotComputerViewerGrant, BotComputerError> {
        BotComputerViewer::grant_base(self).await
    }

    fn base_connection(&self) -> Option<crate::types::BotComputerConnection> {
        self.host.base_view()
    }
}
