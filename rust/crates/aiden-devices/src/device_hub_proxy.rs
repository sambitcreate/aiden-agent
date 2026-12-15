//! Loopback device hub proxy routing, allowlist, token grants, and header filtering.
//! Port of `main/services/devices/device-hub-proxy.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use regex::Regex;
use url::Url;

use crate::shared::{DEVICE_ID_PATTERN, DeviceStreamGrant};

pub const DEVICE_STREAM_GRANT_TTL_MS: i64 = 60_000;

static HTTP_PATHS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        Regex::new(r"^/api/devices$").unwrap_or_else(|_| unreachable!("static regex")),
        Regex::new(r"^/vendor/serve-sim/api$").unwrap_or_else(|_| unreachable!("static regex")),
        Regex::new(r"^/vendor/serve-sim/api/screenshot$").unwrap_or_else(|_| unreachable!("static regex")),
        Regex::new(r"^/vendor/serve-sim/api/event-log(/events)?$").unwrap_or_else(|_| unreachable!("static regex")),
        Regex::new(
            r"^/vendor/serve-sim/helper/[A-Za-z0-9-]+/(stream\.mjpeg|stream\.avcc|config|health|ax|foreground)$",
        )
        .unwrap_or_else(|_| unreachable!("static regex")),
        Regex::new(r"^/vendor/serve-sim/helper/[A-Za-z0-9-]+/panel/(1|3)/stream\.avcc$")
            .unwrap_or_else(|_| unreachable!("static regex")),
        Regex::new(r"^/vendor/serve-sim/appstate$").unwrap_or_else(|_| unreachable!("static regex")),
        Regex::new(
            r"^/vendor/serve-emu/api/(devices|screenshot|stream-mode|stream-settings|accessibility|fold|logcat)$",
        )
        .unwrap_or_else(|_| unreachable!("static regex")),
        Regex::new(r"^/vendor/serve-emu/health$").unwrap_or_else(|_| unreachable!("static regex")),
    ]
});

static WS_PATHS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        Regex::new(r"^/api/devices/ws$").unwrap_or_else(|_| unreachable!("static regex")),
        Regex::new(r"^/vendor/serve-sim/helper/ws$").unwrap_or_else(|_| unreachable!("static regex")),
        Regex::new(r"^/vendor/serve-emu/ws$").unwrap_or_else(|_| unreachable!("static regex")),
    ]
});

static MUTABLE_ROUTES: LazyLock<Vec<(Regex, &'static [&'static str])>> = LazyLock::new(|| {
    vec![
        (Regex::new(r"^/vendor/serve-sim/api/screenshot$").unwrap_or_else(|_| unreachable!("static regex")), &["POST"]),
        (Regex::new(r"^/vendor/serve-emu/api/screenshot$").unwrap_or_else(|_| unreachable!("static regex")), &["POST"]),
        (Regex::new(r"^/vendor/serve-emu/api/stream-mode$").unwrap_or_else(|_| unreachable!("static regex")), &["PUT"]),
        (
            Regex::new(r"^/vendor/serve-emu/api/stream-settings$").unwrap_or_else(|_| unreachable!("static regex")),
            &["PATCH"],
        ),
        (Regex::new(r"^/vendor/serve-emu/api/fold$").unwrap_or_else(|_| unreachable!("static regex")), &["POST"]),
    ]
});

static DEVICE_CONTROL_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"/api/(stream-(mode|settings)|fold)$").unwrap_or_else(|_| unreachable!("static regex"))
});

static EMU_DEVICE_SCOPED_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/vendor/serve-emu/(api/[a-z-]+|ws)$").unwrap_or_else(|_| unreachable!("static regex"))
});

static HELPER_DEVICE_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/vendor/serve-sim/helper/([A-Za-z0-9-]+)/").unwrap_or_else(|_| unreachable!("static regex"))
});

static UNSAFE_RAW_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[%\\?#]|/\.\.?(/|$)").unwrap_or_else(|_| unreachable!("static regex")));

const DROPPED_REQUEST_HEADERS: &[&str] = &[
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
];

const DROPPED_RESPONSE_HEADERS: &[&str] =
    &["content-encoding", "transfer-encoding", "connection", "keep-alive", "location"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceHubScope {
    Read,
    Operate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceHubRoute {
    Allowed { upstream_path: String, mutable: bool, scope: DeviceHubScope, device_ids: Vec<String> },
    Denied { status: u16, message: &'static str },
}

/// The hub allowlist, shared by the desktop proxy and the Aiden Remote `/simulators/hub` relay.
pub fn decide_device_hub_route(
    method: &str,
    raw_path: &str,
    search_params: &[(String, String)],
    upgrade: bool,
) -> DeviceHubRoute {
    if !raw_path.starts_with('/') || raw_path.starts_with("//") || UNSAFE_RAW_PATH.is_match(raw_path) {
        return DeviceHubRoute::Denied { status: 404, message: "Not Found" };
    }
    let patterns = if upgrade { &*WS_PATHS } else { &*HTTP_PATHS };
    if !patterns.iter().any(|p| p.is_match(raw_path)) {
        return DeviceHubRoute::Denied { status: 404, message: "Not Found" };
    }

    let device_params: Vec<&str> =
        search_params.iter().filter(|(k, _)| k == "device").map(|(_, v)| v.as_str()).collect();
    let is_device_scoped_socket = raw_path == "/vendor/serve-sim/helper/ws" || raw_path == "/vendor/serve-emu/ws";
    let is_emu_scoped = EMU_DEVICE_SCOPED_PATH.is_match(raw_path) && raw_path != "/vendor/serve-emu/api/devices";
    if (is_device_scoped_socket || is_emu_scoped)
        && (device_params.len() != 1 || !DEVICE_ID_PATTERN.is_match(device_params[0]))
    {
        return DeviceHubRoute::Denied { status: 404, message: "Not Found" };
    }

    let mutable_route = MUTABLE_ROUTES.iter().find(|(p, _)| p.is_match(raw_path));
    let mutable = mutable_route.is_some();
    let read_only = method == "GET" || method == "HEAD";
    if !upgrade
        && !read_only
        && method != "OPTIONS"
        && !mutable_route.is_some_and(|(_, methods)| methods.contains(&method))
    {
        return DeviceHubRoute::Denied { status: 405, message: "Method Not Allowed" };
    }
    if upgrade && method != "GET" {
        return DeviceHubRoute::Denied { status: 405, message: "Method Not Allowed" };
    }

    let mut device_ids = Vec::new();
    if let Some(caps) = HELPER_DEVICE_PATTERN.captures(raw_path)
        && let Some(m) = caps.get(1)
    {
        let seg = m.as_str();
        if seg != "ws" {
            device_ids.push(seg.to_string());
        }
    }
    for (k, v) in search_params {
        if k == "device" || k == "udid" {
            device_ids.push(v.clone());
        }
    }

    let query = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(search_params).finish();
    let upstream_path = if query.is_empty() { raw_path.to_string() } else { format!("{raw_path}?{query}") };

    let scope = if (upgrade && raw_path != "/api/devices/ws")
        || (!read_only && method != "OPTIONS" && DEVICE_CONTROL_PATH.is_match(raw_path))
    {
        DeviceHubScope::Operate
    } else {
        DeviceHubScope::Read
    };

    DeviceHubRoute::Allowed { upstream_path, mutable, scope, device_ids }
}

/// Request headers forwarded to the hub: strips credentials, cookies, hop-by-hop, and protocol headers.
pub fn hub_request_headers(
    headers: &BTreeMap<String, String>,
    hub_origin: &str,
    force_origin: bool,
) -> BTreeMap<String, String> {
    let mut forwarded = BTreeMap::new();
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if DROPPED_REQUEST_HEADERS.contains(&lower.as_str()) || lower.starts_with("proxy-") {
            continue;
        }
        forwarded.insert(lower, value.clone());
    }
    if force_origin || forwarded.contains_key("origin") {
        forwarded.insert("origin".to_string(), hub_origin.to_string());
    }
    forwarded
}

/// Response headers forwarded to the renderer: strips redirects and hop-by-hop headers.
pub fn filter_hub_response_headers(headers: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if DROPPED_RESPONSE_HEADERS.contains(&lower.as_str())
            || lower.starts_with("access-control-")
            || lower == "set-cookie"
        {
            continue;
        }
        out.insert(lower, value.clone());
    }
    // Long-lived MJPEG and AVCC responses must never be buffered or cached.
    out.insert("cache-control".to_string(), "no-store, no-transform".to_string());
    out
}

/// The renderer origins main's device proxies accept: `file://` plus a well-formed dev server origin.
pub fn renderer_proxy_origins(env: &HashMap<String, String>) -> Vec<String> {
    let mut origins = vec!["file://".to_string()];
    if let Some(dev_server) = env.get("AIDEN_RENDERER_URL")
        && let Ok(parsed) = Url::parse(dev_server)
    {
        let origin = parsed.origin().ascii_serialization();
        if origin != "null" && !origin.is_empty() {
            origins.push(origin);
        }
    }
    origins
}

/// Checks that a request's `Host` header matches `127.0.0.1:<port>` (prevents DNS rebinding)
/// and that any `Origin` header is in `allowed_origins`.
pub fn check_proxy_origin_and_host(
    host_header: Option<&str>,
    expected_port: u16,
    origin_header: Option<&str>,
    allowed_origins: &[String],
) -> bool {
    let expected_host = format!("127.0.0.1:{expected_port}");
    if host_header != Some(expected_host.as_str()) {
        return false;
    }
    if let Some(origin) = origin_header
        && !allowed_origins.iter().any(|a| a == origin)
    {
        return false;
    }
    true
}

/// Mints a 256-bit (43-char base64url) grant token for `origin` with TTL.
pub fn mint_device_stream_grant(origin: &str, now_ms: i64, ttl_ms: i64) -> DeviceStreamGrant {
    let mut bytes = [0u8; 32];
    // Combine two UUID v4s (256 random bits) without needing an extra RNG dep.
    let u1 = uuid::Uuid::new_v4();
    let u2 = uuid::Uuid::new_v4();
    bytes[..16].copy_from_slice(u1.as_bytes());
    bytes[16..].copy_from_slice(u2.as_bytes());
    let token = URL_SAFE_NO_PAD.encode(bytes);
    DeviceStreamGrant { origin: origin.to_string(), token, expires_at: now_ms + ttl_ms }
}

/// Compares two tokens without stopping at the first difference.
fn tokens_equal(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && std::hint::black_box(left.iter().zip(right).fold(0u8, |diff, (a, b)| diff | (a ^ b))) == 0
}

/// Active grant table & per-host socket tracking for the main-owned loopback proxy.
pub struct DeviceHubProxyCore {
    pub origin: String,
    pub port: u16,
    pub allowed_origins: Vec<String>,
    pub grant_ttl_ms: i64,
    pub hub_headers: BTreeMap<String, String>,
    grants: HashMap<String, i64>,
    open_sockets_by_host: HashMap<String, HashSet<u64>>,
}

impl DeviceHubProxyCore {
    pub fn new(port: u16, allowed_origins: Vec<String>) -> Self {
        Self {
            origin: format!("http://127.0.0.1:{port}"),
            port,
            allowed_origins,
            grant_ttl_ms: DEVICE_STREAM_GRANT_TTL_MS,
            hub_headers: BTreeMap::new(),
            grants: HashMap::new(),
            open_sockets_by_host: HashMap::new(),
        }
    }

    pub fn mint_grant(&mut self, now_ms: i64) -> DeviceStreamGrant {
        self.grants.retain(|_, exp| *exp > now_ms);
        let grant = mint_device_stream_grant(&self.origin, now_ms, self.grant_ttl_ms);
        self.grants.insert(grant.token.clone(), grant.expires_at);
        grant
    }

    pub fn validate_token(&self, token: Option<&str>, now_ms: i64) -> bool {
        let Some(token) = token else {
            return false;
        };
        // Every live grant is compared in full, so timing says nothing about how much of a guess matched.
        self.grants.iter().fold(false, |found, (grant, &expires_at)| {
            found | (tokens_equal(grant.as_bytes(), token.as_bytes()) && expires_at > now_ms)
        })
    }

    /// Strips `?t=` and `?host=` from query params, returning `(token, host_id, remaining_params)`.
    pub fn strip_proxy_params(params: &[(String, String)]) -> (Option<String>, String, Vec<(String, String)>) {
        // `URLSearchParams.get`: the first value wins, and every copy is removed before the hub.
        let mut token: Option<String> = None;
        let mut host: Option<String> = None;
        let mut rest = Vec::with_capacity(params.len());
        for (k, v) in params {
            if k == "t" {
                token.get_or_insert_with(|| v.clone());
            } else if k == "host" {
                host.get_or_insert_with(|| v.clone());
            } else {
                rest.push((k.clone(), v.clone()));
            }
        }
        let host = host.filter(|h| !h.is_empty()).unwrap_or_else(|| crate::shared::LOCAL_DEVICE_HOST_ID.to_string());
        (token, host, rest)
    }

    /// Builds final upstream headers for a loopback hub, applying `hub_headers` last so callers cannot override them.
    pub fn build_loopback_headers(
        &self,
        incoming: &BTreeMap<String, String>,
        hub_origin: &str,
        force_origin: bool,
    ) -> BTreeMap<String, String> {
        let mut h = hub_request_headers(incoming, hub_origin, force_origin);
        for (k, v) in &self.hub_headers {
            h.insert(k.to_ascii_lowercase(), v.clone());
        }
        h
    }

    pub fn track_socket(&mut self, host_id: &str, socket_id: u64) {
        self.open_sockets_by_host.entry(host_id.to_string()).or_default().insert(socket_id);
    }

    pub fn untrack_socket(&mut self, host_id: &str, socket_id: u64) {
        if let Some(sockets) = self.open_sockets_by_host.get_mut(host_id) {
            sockets.remove(&socket_id);
            if sockets.is_empty() {
                self.open_sockets_by_host.remove(host_id);
            }
        }
    }

    /// Ends every grant, so no token outlives the proxy that minted it.
    pub fn clear_grants(&mut self) {
        self.grants.clear();
    }

    pub fn close_host(&mut self, host_id: &str) -> Vec<u64> {
        self.open_sockets_by_host.remove(host_id).map(|s| s.into_iter().collect()).unwrap_or_default()
    }

    pub fn open_sockets(&self, host_id: &str) -> usize {
        self.open_sockets_by_host.get(host_id).map(HashSet::len).unwrap_or(0)
    }
}

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

static ACTIVE_LOOPBACK_PORTS: OnceLock<Mutex<HashSet<u16>>> = OnceLock::new();

fn loopback_ports_set() -> &'static Mutex<HashSet<u16>> {
    ACTIVE_LOOPBACK_PORTS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Returns `true` while a [`DeviceHubProxyServer`] is actively listening on `port`.
pub fn is_proxy_loopback_port(port: u16) -> bool {
    loopback_ports_set().lock().ok().is_some_and(|s| s.contains(&port))
}

/// Upstream target resolved by the loopback proxy for a `host_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyHubTarget {
    pub origin: String,
    pub base_path: String,
    pub headers: BTreeMap<String, String>,
}

impl ProxyHubTarget {
    pub fn from_origin(origin: String) -> Self {
        Self { origin, base_path: String::new(), headers: BTreeMap::new() }
    }
}

/// Resolves a device host id to its upstream hub target while the hub is running.
pub type ProxyHubResolver = Arc<dyn Fn(&str) -> Option<ProxyHubTarget> + Send + Sync>;

struct LiveProxySockets {
    next_id: AtomicU64,
    by_host: Mutex<HashMap<String, HashMap<u64, Vec<TcpStream>>>>,
}

impl LiveProxySockets {
    fn new() -> Self {
        Self { next_id: AtomicU64::new(1), by_host: Mutex::new(HashMap::new()) }
    }

    fn register(&self, host_id: &str, streams: Vec<TcpStream>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut map) = self.by_host.lock() {
            map.entry(host_id.to_string()).or_default().insert(id, streams);
        }
        id
    }

    fn unregister(&self, host_id: &str, id: u64) {
        if let Ok(mut map) = self.by_host.lock()
            && let Some(host_map) = map.get_mut(host_id)
        {
            host_map.remove(&id);
            if host_map.is_empty() {
                map.remove(host_id);
            }
        }
    }

    fn close_host(&self, host_id: &str) {
        let removed = self.by_host.lock().ok().and_then(|mut map| map.remove(host_id));
        if let Some(host_map) = removed {
            for streams in host_map.into_values() {
                for s in streams {
                    let _ignored = s.shutdown(Shutdown::Both);
                }
            }
        }
    }

    fn close_all(&self) {
        let all: Vec<HashMap<u64, Vec<TcpStream>>> =
            self.by_host.lock().ok().map(|mut map| map.drain().map(|(_, v)| v).collect()).unwrap_or_default();
        for host_map in all {
            for streams in host_map.into_values() {
                for s in streams {
                    let _ignored = s.shutdown(Shutdown::Both);
                }
            }
        }
    }
}

/// Real loopback HTTP and WebSocket proxy server wrapping [`DeviceHubProxyCore`].
pub struct DeviceHubProxyServer {
    port: u16,
    origin: String,
    core: Arc<Mutex<DeviceHubProxyCore>>,
    sockets: Arc<LiveProxySockets>,
    shutdown: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl DeviceHubProxyServer {
    pub fn start(
        resolve_hub: ProxyHubResolver,
        allowed_origins: Vec<String>,
        hub_headers: BTreeMap<String, String>,
        now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let origin = format!("http://127.0.0.1:{port}");
        let mut core = DeviceHubProxyCore::new(port, allowed_origins);
        core.hub_headers = hub_headers;
        let core = Arc::new(Mutex::new(core));
        let sockets = Arc::new(LiveProxySockets::new());
        let shutdown = Arc::new(AtomicBool::new(false));

        if let Ok(mut set) = loopback_ports_set().lock() {
            set.insert(port);
        }

        let core_bg = Arc::clone(&core);
        let sockets_bg = Arc::clone(&sockets);
        let shutdown_bg = Arc::clone(&shutdown);
        let accept_thread = thread::Builder::new()
            .name(format!("device-hub-proxy-{port}"))
            .spawn(move || {
                for incoming in listener.incoming() {
                    if shutdown_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = incoming else {
                        continue;
                    };
                    let core_c = Arc::clone(&core_bg);
                    let sockets_c = Arc::clone(&sockets_bg);
                    let resolve_c = Arc::clone(&resolve_hub);
                    let now_c = Arc::clone(&now_ms);
                    let shutdown_c = Arc::clone(&shutdown_bg);
                    let _ignored = thread::Builder::new().name("device-hub-proxy-conn".to_string()).spawn(move || {
                        handle_proxy_connection(stream, core_c, sockets_c, resolve_c, now_c, shutdown_c);
                    });
                }
            })
            .map_err(|e| e.to_string())?;

        Ok(Self { port, origin, core, sockets, shutdown, accept_thread: Some(accept_thread) })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn mint_grant(&self, now_ms: i64) -> DeviceStreamGrant {
        match self.core.lock() {
            Ok(mut core) => core.mint_grant(now_ms),
            Err(poisoned) => poisoned.into_inner().mint_grant(now_ms),
        }
    }

    pub fn close_host(&self, host_id: &str) {
        if let Ok(mut core) = self.core.lock() {
            let _ignored = core.close_host(host_id);
        }
        self.sockets.close_host(host_id);
    }

    pub fn close(&mut self) {
        if self.shutdown.swap(true, Ordering::SeqCst) {
            return;
        }
        // Wake the blocking `accept()` loop cleanly on loopback.
        let _ignored = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.accept_thread.take() {
            let _ignored = handle.join();
        }
        match self.core.lock() {
            Ok(mut core) => core.clear_grants(),
            Err(poisoned) => poisoned.into_inner().clear_grants(),
        }
        // After the accept loop ended, so a connection it just took is closed too.
        self.sockets.close_all();
        if let Ok(mut set) = loopback_ports_set().lock() {
            set.remove(&self.port);
        }
    }
}

impl Drop for DeviceHubProxyServer {
    fn drop(&mut self) {
        self.close();
    }
}

/// Larger than any request the allowlisted hub routes take (stream settings, fold, screenshot).
const MAX_REQUEST_BODY_BYTES: usize = 1024 * 1024;
const MAX_CHUNK_LINE_BYTES: usize = 8 * 1024;
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Connections that have not been admitted yet, so `close()` reaches them as well.
const PENDING_HOST: &str = "\0pending";

/// Removes a connection from both socket tables however its handler ends.
struct TrackedConnection {
    core: Arc<Mutex<DeviceHubProxyCore>>,
    sockets: Arc<LiveProxySockets>,
    host_id: String,
    id: u64,
}

impl TrackedConnection {
    fn new(
        core: &Arc<Mutex<DeviceHubProxyCore>>,
        sockets: &Arc<LiveProxySockets>,
        host_id: &str,
        streams: Vec<TcpStream>,
    ) -> Self {
        let id = sockets.register(host_id, streams);
        if let Ok(mut core) = core.lock() {
            core.track_socket(host_id, id);
        }
        Self { core: Arc::clone(core), sockets: Arc::clone(sockets), host_id: host_id.to_string(), id }
    }
}

impl Drop for TrackedConnection {
    fn drop(&mut self) {
        self.sockets.unregister(&self.host_id, self.id);
        if let Ok(mut core) = self.core.lock() {
            core.untrack_socket(&self.host_id, self.id);
        }
    }
}

/// An upstream the plain-HTTP proxy may dial: a loopback hub. A paired Mac's relay needs pinned
/// TLS and must never be reached without it.
fn loopback_upstream(origin: &str) -> Option<(String, u16)> {
    let url = Url::parse(origin).ok()?;
    let host = url.host_str()?;
    (url.scheme() == "http" && matches!(host, "127.0.0.1" | "localhost"))
        .then(|| (host.to_string(), url.port_or_known_default().unwrap_or(80)))
}

fn write_simple_response(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    write_refusal(stream, None, status, reason, body);
}

/// A refusal an allowed renderer origin can read.
fn write_refusal(stream: &mut TcpStream, origin: Option<&str>, status: u16, reason: &str, body: &str) {
    let cors = origin.map(|origin| format!("Access-Control-Allow-Origin: {origin}\r\n")).unwrap_or_default();
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nVary: Origin\r\n{cors}Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ignored = stream.write_all(resp.as_bytes());
    let _ignored = stream.flush();
}

fn read_http_head(stream: &mut TcpStream) -> Result<(Vec<u8>, Vec<u8>), String> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    loop {
        if buf.len() > 64 * 1024 {
            return Err("request header too large".to_string());
        }
        let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("unexpected EOF".to_string());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = buf[..pos].to_vec();
            let rest = buf[pos + 4..].to_vec();
            return Ok((head, rest));
        }
    }
}

fn parse_raw_target(target: &str) -> (&str, Vec<(String, String)>) {
    match target.split_once('?') {
        Some((path, query)) => {
            let params: Vec<(String, String)> =
                url::form_urlencoded::parse(query.as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
            (path, params)
        }
        None => (target, Vec::new()),
    }
}

fn handle_proxy_connection(
    mut client: TcpStream,
    core: Arc<Mutex<DeviceHubProxyCore>>,
    sockets: Arc<LiveProxySockets>,
    resolve_hub: ProxyHubResolver,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    shutdown: Arc<AtomicBool>,
) {
    let pending = TrackedConnection::new(&core, &sockets, PENDING_HOST, client.try_clone().into_iter().collect());
    let _ignored = client.set_read_timeout(Some(Duration::from_secs(30)));
    let Ok((head_bytes, initial_body)) = read_http_head(&mut client) else {
        return;
    };
    let head_str = String::from_utf8_lossy(&head_bytes);
    let mut lines = head_str.split("\r\n");
    let Some(request_line) = lines.next() else {
        write_simple_response(&mut client, 400, "Bad Request", "Bad Request");
        return;
    };
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(raw_target)) = (parts.next(), parts.next()) else {
        write_simple_response(&mut client, 400, "Bad Request", "Bad Request");
        return;
    };

    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            // A stray CR or LF inside a value must never start another header at the hub.
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().replace(['\r', '\n'], ""));
        }
    }

    let is_upgrade = headers.get("upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        && headers.get("connection").is_some_and(|v| v.to_ascii_lowercase().contains("upgrade"));

    let (expected_port, allowed_origins) = match core.lock() {
        Ok(c) => (c.port, c.allowed_origins.clone()),
        Err(p) => {
            let c = p.into_inner();
            (c.port, c.allowed_origins.clone())
        }
    };

    let host_header = headers.get("host").map(String::as_str);
    let origin_header = headers.get("origin").map(String::as_str);
    if !check_proxy_origin_and_host(host_header, expected_port, origin_header, &allowed_origins) {
        write_simple_response(&mut client, 403, "Forbidden", "Forbidden");
        return;
    }

    if !raw_target.starts_with('/') || raw_target.starts_with("//") {
        write_refusal(&mut client, origin_header, 400, "Bad Request", "Bad Request");
        return;
    }
    let (raw_path, params) = parse_raw_target(raw_target);
    let (token, host_id, rest_params) = DeviceHubProxyCore::strip_proxy_params(&params);

    let now = now_ms();
    let token_ok = match core.lock() {
        Ok(c) => c.validate_token(token.as_deref(), now),
        Err(p) => p.into_inner().validate_token(token.as_deref(), now),
    };
    if !token_ok {
        write_refusal(&mut client, origin_header, 401, "Unauthorized", "Unauthorized");
        return;
    }

    let (upstream_path, mutable) = match decide_device_hub_route(method, raw_path, &rest_params, is_upgrade) {
        DeviceHubRoute::Allowed { upstream_path, mutable, .. } => (upstream_path, mutable),
        DeviceHubRoute::Denied { status, message } => {
            write_refusal(&mut client, origin_header, status, message, message);
            return;
        }
    };

    if method == "OPTIONS" && !is_upgrade {
        let mut methods = "GET, HEAD".to_string();
        if let Some((_, extra)) = MUTABLE_ROUTES.iter().find(|(p, _)| p.is_match(raw_path)) {
            for m in *extra {
                methods.push_str(", ");
                methods.push_str(m);
            }
        }
        let mut resp = format!(
            "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Methods: {methods}\r\nAccess-Control-Allow-Headers: Content-Type\r\nCache-Control: no-store, no-transform\r\nVary: Origin\r\n"
        );
        if let Some(origin) = origin_header {
            resp.push_str(&format!("Access-Control-Allow-Origin: {origin}\r\n"));
        }
        resp.push_str("Connection: close\r\n\r\n");
        let _ignored = client.write_all(resp.as_bytes());
        let _ignored = client.flush();
        return;
    }

    let Some(target) = resolve_hub(&host_id) else {
        write_refusal(&mut client, origin_header, 503, "Service Unavailable", "Device hub is not running");
        return;
    };
    let Some((up_host, up_port)) = loopback_upstream(&target.origin) else {
        write_refusal(&mut client, origin_header, 502, "Bad Gateway", "Bad Gateway");
        return;
    };
    let upstream = (up_host.as_str(), up_port).to_socket_addrs().ok().and_then(|mut addresses| {
        addresses.find_map(|a| TcpStream::connect_timeout(&a, UPSTREAM_CONNECT_TIMEOUT).ok())
    });
    let Some(mut upstream) = upstream else {
        write_refusal(&mut client, origin_header, 502, "Bad Gateway", "Bad Gateway");
        return;
    };

    let streams = client.try_clone().into_iter().chain(upstream.try_clone()).collect();
    let _tracked = TrackedConnection::new(&core, &sockets, &host_id, streams);
    drop(pending);
    if shutdown.load(Ordering::SeqCst) {
        return;
    }

    // Read any remaining request body according to Content-Length.
    let content_len = headers.get("content-length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
    if content_len > MAX_REQUEST_BODY_BYTES || headers.contains_key("transfer-encoding") {
        write_refusal(&mut client, origin_header, 413, "Payload Too Large", "Payload Too Large");
        return;
    }
    let mut req_body = initial_body;
    if req_body.len() > content_len && !is_upgrade {
        req_body.truncate(content_len);
    }
    while req_body.len() < content_len {
        let mut buf = [0u8; 4096];
        let need = (content_len - req_body.len()).min(buf.len());
        match client.read(&mut buf[..need]) {
            Ok(0) | Err(_) => break,
            Ok(n) => req_body.extend_from_slice(&buf[..n]),
        }
    }

    let mut fwd_headers = match core.lock() {
        Ok(c) => c.build_loopback_headers(&headers, &target.origin, is_upgrade || mutable),
        Err(p) => p.into_inner().build_loopback_headers(&headers, &target.origin, is_upgrade || mutable),
    };
    for (k, v) in &target.headers {
        fwd_headers.insert(k.to_ascii_lowercase(), v.clone());
    }

    let full_upstream_path = if target.base_path.is_empty() {
        upstream_path
    } else {
        format!("{}{}", target.base_path.trim_end_matches('/'), upstream_path)
    };

    let mut req_head = format!("{method} {full_upstream_path} HTTP/1.1\r\nHost: {up_host}:{up_port}\r\n");
    if is_upgrade {
        req_head.push_str("Connection: Upgrade\r\nUpgrade: websocket\r\n");
        for ws_key in ["sec-websocket-key", "sec-websocket-version", "sec-websocket-protocol"] {
            if let Some(v) = headers.get(ws_key) {
                req_head.push_str(&format!("{ws_key}: {v}\r\n"));
            }
        }
    } else {
        req_head.push_str("Connection: close\r\n");
        if !req_body.is_empty() || method == "POST" || method == "PUT" || method == "PATCH" {
            req_head.push_str(&format!("Content-Length: {}\r\n", req_body.len()));
        }
    }
    for (k, v) in &fwd_headers {
        req_head.push_str(&format!("{k}: {v}\r\n"));
    }
    req_head.push_str("\r\n");

    let write_ok = upstream.write_all(req_head.as_bytes()).is_ok()
        && (req_body.is_empty() || upstream.write_all(&req_body).is_ok())
        && upstream.flush().is_ok();

    if !write_ok {
        write_refusal(&mut client, origin_header, 502, "Bad Gateway", "Bad Gateway");
        return;
    }

    if is_upgrade {
        let _ignored = client.set_read_timeout(None);
        let _ignored = upstream.set_read_timeout(None);
        if let Ok((up_head, up_rest)) = read_http_head(&mut upstream) {
            let mut out = up_head;
            out.extend_from_slice(b"\r\n\r\n");
            out.extend_from_slice(&up_rest);
            if client.write_all(&out).is_ok()
                && client.flush().is_ok()
                && let (Ok(mut c_read), Ok(mut u_write)) = (client.try_clone(), upstream.try_clone())
            {
                let pump = thread::spawn(move || {
                    let _ignored = std::io::copy(&mut c_read, &mut u_write);
                    let _ignored = u_write.shutdown(Shutdown::Write);
                });
                let _ignored = std::io::copy(&mut upstream, &mut client);
                let _ignored = client.shutdown(Shutdown::Both);
                let _ignored = upstream.shutdown(Shutdown::Both);
                let _ignored = pump.join();
            }
        }
        return;
    }

    let _ignored = upstream.set_read_timeout(None);
    let Ok((up_head_bytes, up_initial_body)) = read_http_head(&mut upstream) else {
        write_refusal(&mut client, origin_header, 502, "Bad Gateway", "Bad Gateway");
        return;
    };
    let up_head_str = String::from_utf8_lossy(&up_head_bytes);
    let mut up_lines = up_head_str.split("\r\n");
    let status_line = up_lines.next().unwrap_or("HTTP/1.1 502 Bad Gateway");
    let mut raw_up_headers = BTreeMap::new();
    for line in up_lines {
        if let Some((k, v)) = line.split_once(':') {
            raw_up_headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let filtered = filter_hub_response_headers(&raw_up_headers);
    let mut resp_head = format!("{status_line}\r\n");
    for (k, v) in &filtered {
        if k.starts_with("access-control-")
            || matches!(k.as_str(), "set-cookie" | "cache-control" | "x-content-type-options" | "vary")
        {
            continue;
        }
        resp_head.push_str(&format!("{k}: {v}\r\n"));
    }
    resp_head.push_str("cache-control: no-store, no-transform\r\n");
    resp_head.push_str("x-content-type-options: nosniff\r\n");
    resp_head.push_str("vary: Origin\r\n");
    if let Some(origin) = origin_header {
        resp_head.push_str(&format!("access-control-allow-origin: {origin}\r\n"));
    }
    resp_head.push_str("connection: close\r\n\r\n");

    let chunked = raw_up_headers.get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));

    if client.write_all(resp_head.as_bytes()).is_ok() {
        // A viewer that leaves an idle stream must free the hub's slot at once, not at the next frame.
        if let (Ok(mut gone), Ok(up)) = (client.try_clone(), upstream.try_clone()) {
            let _ignored = gone.set_read_timeout(None);
            drop(thread::Builder::new().name("device-hub-proxy-watch".to_string()).spawn(move || {
                let mut ignored = [0u8; 256];
                while gone.read(&mut ignored).is_ok_and(|n| n > 0) {}
                let _ignored = up.shutdown(Shutdown::Both);
            }));
        }
        if chunked {
            let _ignored = decode_and_forward_chunked(&up_initial_body, &mut upstream, &mut client);
        } else {
            if !up_initial_body.is_empty() {
                let _ignored = client.write_all(&up_initial_body);
                let _ignored = client.flush();
            }
            let mut buf = [0u8; 8192];
            while let Ok(n) = upstream.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if client.write_all(&buf[..n]).is_err() {
                    break;
                }
                let _ignored = client.flush();
            }
        }
    }
    // The watcher holds a clone of this socket, so dropping it would not end the response.
    let _ignored = client.shutdown(Shutdown::Both);
}

fn decode_and_forward_chunked(initial: &[u8], upstream: &mut TcpStream, client: &mut TcpStream) -> std::io::Result<()> {
    let mut buf = initial.to_vec();
    let mut tmp = [0u8; 4096];
    loop {
        let crlf = loop {
            if let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
                break pos;
            }
            if buf.len() > MAX_CHUNK_LINE_BYTES {
                return Err(std::io::Error::other("invalid chunk header"));
            }
            let n = upstream.read(&mut tmp)?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
        };
        let size_text = String::from_utf8_lossy(&buf[..crlf]).to_string();
        let size_hex = size_text.split(';').next().unwrap_or_default().trim();
        let mut remaining =
            u64::from_str_radix(size_hex, 16).map_err(|_| std::io::Error::other("invalid chunk header"))?;
        buf.drain(..crlf + 2);
        if remaining == 0 {
            return Ok(());
        }
        // Forwarded as it arrives: a chunk's declared size never becomes a buffer here.
        while remaining > 0 {
            if buf.is_empty() {
                let n = upstream.read(&mut tmp)?;
                if n == 0 {
                    return Ok(());
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            let take = usize::try_from(remaining).unwrap_or(usize::MAX).min(buf.len());
            client.write_all(&buf[..take])?;
            client.flush()?;
            buf.drain(..take);
            remaining -= take as u64;
        }
        while buf.len() < 2 {
            let n = upstream.read(&mut tmp)?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        buf.drain(..2);
    }
}
