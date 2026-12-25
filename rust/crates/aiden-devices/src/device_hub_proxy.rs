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

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::mjpeg_still_frame::{MjpegStillFrameRepeater, StillFrameOptions, mjpeg_boundary};

/// Port → how many holders it has: a reused daemon's port can be held twice.
static ACTIVE_LOOPBACK_PORTS: OnceLock<Mutex<BTreeMap<u16, usize>>> = OnceLock::new();

fn loopback_ports_set() -> MutexGuard<'static, BTreeMap<u16, usize>> {
    ACTIVE_LOOPBACK_PORTS.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner)
}

/// Registers a loopback port Aiden's own helper or proxy is holding.
pub(crate) fn register_loopback_port(port: u16) {
    *loopback_ports_set().entry(port).or_insert(0) += 1;
}

/// Releases one hold on a loopback port.
pub(crate) fn unregister_loopback_port(port: u16) {
    let mut held = loopback_ports_set();
    match held.get_mut(&port) {
        Some(count) if *count > 1 => *count -= 1,
        Some(_) => {
            held.remove(&port);
        }
        None => {}
    }
}

/// Every loopback port Aiden's proxies, device hub and agent daemon hold.
pub fn proxy_loopback_ports() -> Vec<u16> {
    loopback_ports_set().keys().copied().collect()
}

/// Returns `true` while Aiden holds `port` (a proxy, the device hub or its agent daemon).
pub fn is_proxy_loopback_port(port: u16) -> bool {
    loopback_ports_set().contains_key(&port)
}

/// Pinned TLS settings for a paired Mac's relay upstream, matching TS `DeviceHubUpstream.tls`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedTls {
    /// Private CA certificate DER in standard base64, when the pairing brought one.
    pub ca_certificate_der_base64: Option<String>,
    /// Leaf SPKI pin (`sha256/<base64>`), never bypassed.
    pub server_spki_sha256: String,
}

/// Upstream target resolved by the loopback proxy for a `host_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyHubTarget {
    pub origin: String,
    pub base_path: String,
    pub headers: BTreeMap<String, String>,
    /// Pinned TLS for a paired Mac's `https://` relay. Required for any non-loopback origin.
    pub tls: Option<PinnedTls>,
}

impl ProxyHubTarget {
    pub fn from_origin(origin: String) -> Self {
        Self { origin, base_path: String::new(), headers: BTreeMap::new(), tls: None }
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

    /// Adds `stream` to a connection that is still registered. `false` when its host was closed in
    /// the meantime, so a dial that outlived the close is dropped instead of relayed.
    fn attach(&self, host_id: &str, id: u64, stream: TcpStream) -> bool {
        self.by_host.lock().is_ok_and(|mut map| {
            map.get_mut(host_id).and_then(|host| host.get_mut(&id)).map(|streams| streams.push(stream)).is_some()
        })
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
        let listener =
            aiden_core::spawn_lock::with_spawn_lock(|| TcpListener::bind("127.0.0.1:0")).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let origin = format!("http://127.0.0.1:{port}");
        let mut core = DeviceHubProxyCore::new(port, allowed_origins);
        core.hub_headers = hub_headers;
        let core = Arc::new(Mutex::new(core));
        let sockets = Arc::new(LiveProxySockets::new());
        let shutdown = Arc::new(AtomicBool::new(false));

        register_loopback_port(port);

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
        unregister_loopback_port(self.port);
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

struct PinnedServerVerifier {
    inner: Arc<dyn rustls::client::danger::ServerCertVerifier>,
    expected_spki: String,
}

impl std::fmt::Debug for PinnedServerVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PinnedServerVerifier").field("expected_spki", &self.expected_spki).finish()
    }
}

fn server_spki_fingerprint(certificate_der: &[u8]) -> Option<String> {
    let (_, cert) = x509_parser::parse_x509_certificate(certificate_der).ok()?;
    Some(aiden_remote_tls::spki_pin_of_der(cert.public_key().raw))
}

impl rustls::client::danger::ServerCertVerifier for PinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        intermediates: &[rustls::pki_types::CertificateDer<'_>],
        server_name: &rustls::pki_types::ServerName<'_>,
        ocsp_response: &[u8],
        now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        self.inner.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)?;
        let Some(actual) = server_spki_fingerprint(end_entity.as_ref()) else {
            return Err(rustls::Error::General("Invalid server identity.".to_string()));
        };
        if actual != self.expected_spki {
            return Err(rustls::Error::General("Server identity changed.".to_string()));
        }
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn valid_spki_pin(pin: &str) -> bool {
    let Some(body) = pin.strip_prefix("sha256/") else {
        return false;
    };
    body.len() == 44
        && body.ends_with('=')
        && body[..43].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

fn build_tls_config(tls: &PinnedTls) -> Result<Arc<rustls::ClientConfig>, String> {
    if !valid_spki_pin(&tls.server_spki_sha256) {
        return Err("Invalid server identity.".to_string());
    }
    let provider = Arc::new(aiden_remote_tls::ring_provider());
    let roots = if let Some(b64) = &tls.ca_certificate_der_base64 {
        let der = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|_| "Invalid server trust certificate.".to_string())?;
        use x509_parser::prelude::FromDer as _;
        let (_, cert) = x509_parser::certificate::X509Certificate::from_der(&der)
            .map_err(|_| "Invalid server trust certificate.".to_string())?;
        let is_ca = cert.basic_constraints().ok().flatten().is_some_and(|bc| bc.value.ca);
        if !is_ca {
            return Err("Server trust certificate must be a CA.".to_string());
        }
        let mut store = rustls::RootCertStore::empty();
        store
            .add(rustls::pki_types::CertificateDer::from(der))
            .map_err(|_| "Invalid server trust certificate.".to_string())?;
        Arc::new(store)
    } else {
        aiden_net_trust::root_cert_store()
    };
    let webpki = rustls::client::WebPkiServerVerifier::builder_with_provider(roots, provider)
        .build()
        .map_err(|_| "Invalid server trust certificate.".to_string())?;
    let verifier = Arc::new(PinnedServerVerifier { inner: webpki, expected_spki: tls.server_spki_sha256.clone() });
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(aiden_remote_tls::ring_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// The TLS side of a paired relay. The session lock is never held while the socket is read, so input
/// events written by one thread never wait for the next video frame read by the other.
struct TlsChannel {
    session: Mutex<rustls::ClientConnection>,
    /// Received records the session has not taken yet; only the one reading thread uses it.
    received: Mutex<Vec<u8>>,
}

struct UpstreamInner {
    tcp: TcpStream,
    tls: Option<TlsChannel>,
}

/// One upstream socket: a plain loopback hub or a pinned-TLS paired Mac relay.
#[derive(Clone)]
struct Upstream(Arc<UpstreamInner>);

fn poisoned<T>(_: T) -> io::Error {
    io::Error::other("upstream lock")
}

impl Upstream {
    fn plain(tcp: TcpStream) -> Self {
        Self(Arc::new(UpstreamInner { tcp, tls: None }))
    }

    /// Completes the pinned handshake on `tcp` before anything, the credential included, is sent.
    fn pinned(tcp: TcpStream, host: &str, tls: &PinnedTls) -> Result<Self, String> {
        let config = build_tls_config(tls)?;
        let name = rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|_| "Invalid paired relay endpoint.".to_string())?;
        let mut session = rustls::ClientConnection::new(config, name).map_err(|e| e.to_string())?;
        let _ignored = tcp.set_read_timeout(Some(UPSTREAM_CONNECT_TIMEOUT));
        while session.is_handshaking() {
            session.complete_io(&mut &tcp).map_err(|e| e.to_string())?;
        }
        let _ignored = tcp.set_read_timeout(None);
        let channel = TlsChannel { session: Mutex::new(session), received: Mutex::default() };
        Ok(Self(Arc::new(UpstreamInner { tcp, tls: Some(channel) })))
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) {
        let _ignored = self.0.tcp.set_read_timeout(timeout);
    }

    fn shutdown(&self) {
        let _ignored = self.0.tcp.shutdown(Shutdown::Both);
    }

    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(tls) = &self.0.tls else {
            return (&self.0.tcp).read(buf);
        };
        let mut received = tls.received.lock().map_err(poisoned)?;
        loop {
            {
                let mut session = tls.session.lock().map_err(poisoned)?;
                // At most one step at a time: the session refuses more records while decrypted
                // bytes wait, so they are handed out first.
                match session.reader().read(buf) {
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    ended => return ended,
                }
                if !received.is_empty() {
                    let taken = session.read_tls(&mut received.as_slice())?;
                    received.drain(..taken);
                    session.process_new_packets().map_err(io::Error::other)?;
                    while session.wants_write() {
                        session.write_tls(&mut &self.0.tcp)?;
                    }
                    continue;
                }
            }
            let mut records = [0u8; 16 * 1024];
            match (&self.0.tcp).read(&mut records)? {
                0 => {
                    let mut session = tls.session.lock().map_err(poisoned)?;
                    let _ignored = session.read_tls(&mut io::empty())?;
                    session.process_new_packets().map_err(io::Error::other)?;
                    return session.reader().read(buf);
                }
                read => received.extend_from_slice(&records[..read]),
            }
        }
    }

    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        let Some(tls) = &self.0.tls else {
            return (&self.0.tcp).write_all(bytes);
        };
        let mut session = tls.session.lock().map_err(poisoned)?;
        for piece in bytes.chunks(16 * 1024) {
            session.writer().write_all(piece)?;
            while session.wants_write() {
                session.write_tls(&mut &self.0.tcp)?;
            }
        }
        Ok(())
    }
}

fn dial(host: &str, port: u16) -> Option<TcpStream> {
    (host, port)
        .to_socket_addrs()
        .ok()?
        .find_map(|address| TcpStream::connect_timeout(&address, UPSTREAM_CONNECT_TIMEOUT).ok())
}

fn read_http_head_upstream(upstream: &Upstream) -> Result<(Vec<u8>, Vec<u8>), String> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    loop {
        if buf.len() > 64 * 1024 {
            return Err("upstream header too large".to_string());
        }
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = buf[..pos].to_vec();
            let rest = buf[pos + 4..].to_vec();
            return Ok((head, rest));
        }
        let n = upstream.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("unexpected EOF".to_string());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

struct BodyStream {
    buf: Vec<u8>,
    remaining: u64,
    need_crlf: bool,
    chunked: bool,
    done: bool,
}

impl BodyStream {
    fn new(chunked: bool, initial: Vec<u8>) -> Self {
        Self { buf: initial, remaining: 0, need_crlf: false, chunked, done: false }
    }

    fn read_more(&mut self, upstream: &Upstream, tmp: &mut [u8]) -> io::Result<()> {
        let n = upstream.read(tmp)?;
        if n == 0 {
            self.done = true;
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "upstream ended"));
        }
        self.buf.extend_from_slice(&tmp[..n]);
        Ok(())
    }

    /// Next decoded body bytes; `Ok(None)` at the end of the body, `Err(WouldBlock)` when idle.
    fn next_chunk(&mut self, upstream: &Upstream, tmp: &mut [u8]) -> io::Result<Option<Vec<u8>>> {
        if !self.chunked {
            if !self.buf.is_empty() {
                return Ok(Some(std::mem::take(&mut self.buf)));
            }
            if self.done {
                return Ok(None);
            }
            return match upstream.read(tmp) {
                Ok(0) => {
                    self.done = true;
                    Ok(None)
                }
                Ok(n) => Ok(Some(tmp[..n].to_vec())),
                Err(e) => Err(e),
            };
        }
        loop {
            if self.done {
                return Ok(None);
            }
            if self.need_crlf {
                if self.buf.len() < 2 {
                    self.read_more(upstream, tmp)?;
                    continue;
                }
                if &self.buf[..2] != b"\r\n" {
                    return Err(io::Error::other("invalid chunk terminator"));
                }
                self.buf.drain(..2);
                self.need_crlf = false;
                continue;
            }
            if self.remaining > 0 {
                if self.buf.is_empty() {
                    self.read_more(upstream, tmp)?;
                    continue;
                }
                let take = usize::try_from(self.remaining).unwrap_or(usize::MAX).min(self.buf.len());
                let out = self.buf[..take].to_vec();
                self.buf.drain(..take);
                self.remaining -= take as u64;
                if self.remaining == 0 {
                    self.need_crlf = true;
                }
                return Ok(Some(out));
            }
            if let Some(crlf) = self.buf.windows(2).position(|w| w == b"\r\n") {
                if crlf > MAX_CHUNK_LINE_BYTES {
                    return Err(io::Error::other("invalid chunk header"));
                }
                let line = String::from_utf8_lossy(&self.buf[..crlf]).to_string();
                let size_hex = line.split(';').next().unwrap_or_default().trim().to_string();
                let mut size =
                    u64::from_str_radix(&size_hex, 16).map_err(|_| io::Error::other("invalid chunk header"))?;
                self.buf.drain(..crlf + 2);
                if size == 0 {
                    self.done = true;
                    return Ok(None);
                }
                // Cap one chunk so a huge declared chunk never allocates at once.
                if size > 64 * 1024 * 1024 {
                    return Err(io::Error::other("chunk too large"));
                }
                size = size.min(64 * 1024 * 1024);
                self.remaining = size;
                continue;
            }
            if self.buf.len() > MAX_CHUNK_LINE_BYTES {
                return Err(io::Error::other("invalid chunk header"));
            }
            self.read_more(upstream, tmp)?;
        }
    }
}

/// `Instant::now` for stream idle timers, not app time.
#[expect(clippy::disallowed_methods, reason = "real elapsed time for the MJPEG idle repeat")]
fn stream_start() -> std::time::Instant {
    std::time::Instant::now()
}

fn forward_response_body(
    client: &mut TcpStream,
    upstream: &Upstream,
    initial: Vec<u8>,
    chunked: bool,
    boundary: Option<&str>,
) {
    let started = stream_start();
    // Read after each wait: a frame is idle since it arrived, not since the proxy began to wait for it.
    let now_ms = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut body = BodyStream::new(chunked, initial);
    let mut repeater = boundary.map(|b| MjpegStillFrameRepeater::new(b, StillFrameOptions::default()));
    let mut tmp = [0u8; 8192];
    loop {
        if let Some(rep) = &repeater {
            // Wake for the repeat that is due, and otherwise wait as long as the hub does.
            let wait = rep.next_deadline_ms().map(|at| Duration::from_millis(at.saturating_sub(now_ms()).max(1)));
            upstream.set_read_timeout(wait);
        }
        match body.next_chunk(upstream, &mut tmp) {
            Ok(Some(chunk)) => {
                if let Some(rep) = &mut repeater {
                    let _unchanged = rep.push_chunk(&chunk, now_ms());
                }
                if client.write_all(&chunk).is_err() {
                    return;
                }
            }
            Ok(None) => return,
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
        if let Some(rep) = &mut repeater {
            rep.advance_to(now_ms(), |rep, chunk| {
                if client.write_all(chunk).is_err() {
                    rep.destroy();
                }
            });
            if rep.is_destroyed() {
                return;
            }
        }
    }
}

/// Relays an accepted upgrade both ways until either side ends, then ends the other (`pipeUpgrade`).
fn relay_upgrade(client: &mut TcpStream, upstream: &Upstream, mut response: Vec<u8>, initial: &[u8]) {
    let _ignored = client.set_read_timeout(None);
    upstream.set_read_timeout(None);
    response.extend_from_slice(b"\r\n\r\n");
    response.extend_from_slice(initial);
    let Ok(mut from_client) = client.try_clone() else {
        return;
    };
    if client.write_all(&response).is_err() {
        return;
    }
    let to_hub = upstream.clone();
    let pump = thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = from_client.read(&mut buf) {
            if n == 0 || to_hub.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        to_hub.shutdown();
        let _ignored = from_client.shutdown(Shutdown::Both);
    });
    let mut buf = [0u8; 8192];
    while let Ok(n) = upstream.read(&mut buf) {
        if n == 0 || client.write_all(&buf[..n]).is_err() {
            break;
        }
    }
    upstream.shutdown();
    let _ignored = client.shutdown(Shutdown::Both);
    let _ignored = pump.join();
}

/// A header the hub or a paired Mac sent, when it is one: a stray CR or LF in it must never start
/// another header in front of the viewer.
fn response_header(line: &str) -> Option<(String, String)> {
    let (name, value) = line.split_once(':')?;
    let name = name.trim().to_ascii_lowercase();
    let token = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
    token.then(|| (name, value.trim().replace(['\r', '\n', '\0'], "")))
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

    // Registered under its host before the hub is resolved, so a host that stops sharing while the
    // dial is running closes this connection too.
    let tracked = TrackedConnection::new(&core, &sockets, &host_id, client.try_clone().into_iter().collect());
    drop(pending);
    if shutdown.load(Ordering::SeqCst) {
        return;
    }
    let Some(target) = resolve_hub(&host_id) else {
        write_refusal(&mut client, origin_header, 503, "Service Unavailable", "Device hub is not running");
        return;
    };
    // A loopback hub is plain HTTP and a paired Mac is pinned TLS; nothing else is dialled.
    let paired = match (&target.tls, Url::parse(&target.origin)) {
        (Some(tls), Ok(url)) if url.scheme() == "https" => url
            .host_str()
            .map(|host| (tls, host.trim_matches(['[', ']']).to_string(), url.port().unwrap_or(443), url.port())),
        _ => None,
    };
    let endpoint = match &paired {
        Some((_, host, port, _)) => Some((host.clone(), *port)),
        None if target.tls.is_none() => loopback_upstream(&target.origin),
        None => None,
    };
    let dialled = endpoint.as_ref().and_then(|(host, port)| dial(host, *port));
    let Some(tcp) = dialled else {
        write_refusal(&mut client, origin_header, 502, "Bad Gateway", "Bad Gateway");
        return;
    };
    if !tcp.try_clone().is_ok_and(|clone| sockets.attach(&host_id, tracked.id, clone)) {
        return;
    }
    let upstream = match &paired {
        Some((tls, host, _, _)) => match Upstream::pinned(tcp, host, tls) {
            Ok(upstream) => upstream,
            Err(_) => {
                write_refusal(&mut client, origin_header, 502, "Bad Gateway", "Bad Gateway");
                return;
            }
        },
        None => Upstream::plain(tcp),
    };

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
            // The caller left or stalled part way: half a request never reaches the hub.
            Ok(0) | Err(_) => return,
            Ok(n) => req_body.extend_from_slice(&buf[..n]),
        }
    }

    let mut fwd_headers = match core.lock() {
        Ok(c) => c.build_loopback_headers(&headers, &target.origin, is_upgrade || mutable),
        Err(p) => p.into_inner().build_loopback_headers(&headers, &target.origin, is_upgrade || mutable),
    };
    if paired.is_some() {
        // Aiden Remote refuses a browser's Origin.
        fwd_headers.remove("origin");
    }
    for (k, v) in &target.headers {
        fwd_headers.insert(k.to_ascii_lowercase(), v.clone());
    }

    let full_upstream_path = if target.base_path.is_empty() {
        upstream_path
    } else {
        format!("{}{}", target.base_path.trim_end_matches('/'), upstream_path)
    };

    let (up_host, up_port) = endpoint.unwrap_or_default();
    let up_host = if up_host.contains(':') { format!("[{up_host}]") } else { up_host };
    let host_header_value = match &paired {
        Some((_, _, _, None)) => up_host,
        _ => format!("{up_host}:{up_port}"),
    };
    let mut req_head = format!("{method} {full_upstream_path} HTTP/1.1\r\nHost: {host_header_value}\r\n");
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
        && (req_body.is_empty() || upstream.write_all(&req_body).is_ok());

    if !write_ok {
        write_refusal(&mut client, origin_header, 502, "Bad Gateway", "Bad Gateway");
        return;
    }

    if is_upgrade {
        match read_http_head_upstream(&upstream) {
            Ok((up_head, up_rest)) => relay_upgrade(&mut client, &upstream, up_head, &up_rest),
            Err(_) => upstream.shutdown(),
        }
        let _ignored = client.shutdown(Shutdown::Both);
        return;
    }

    // A viewer that leaves must free the hub's slot at once: not at the next frame, and not once the
    // hub has answered.
    if let Ok(mut gone) = client.try_clone() {
        let up = upstream.clone();
        let _ignored = gone.set_read_timeout(None);
        let _ignored = thread::Builder::new().name("device-hub-proxy-watch".to_string()).spawn(move || {
            let mut ignored = [0u8; 256];
            while gone.read(&mut ignored).is_ok_and(|n| n > 0) {}
            up.shutdown();
        });
    }
    let Ok((up_head_bytes, up_initial_body)) = read_http_head_upstream(&upstream) else {
        write_refusal(&mut client, origin_header, 502, "Bad Gateway", "Bad Gateway");
        // The watcher holds a clone of this socket, so dropping it would not end the response.
        let _ignored = client.shutdown(Shutdown::Both);
        return;
    };
    let up_head_str = String::from_utf8_lossy(&up_head_bytes);
    let mut up_lines = up_head_str.split("\r\n");
    let mut status = up_lines.next().unwrap_or_default().splitn(3, ' ').skip(1);
    let code = status.next().and_then(|code| code.parse::<u16>().ok()).filter(|code| (200..600).contains(code));
    let status_line = match code {
        Some(code) => {
            format!("HTTP/1.1 {code} {}", status.next().unwrap_or_default().replace(['\r', '\n', '\0'], ""))
        }
        None => "HTTP/1.1 502 Bad Gateway".to_string(),
    };
    let raw_up_headers: BTreeMap<String, String> = up_lines.filter_map(response_header).collect();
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
        let boundary = if method == "GET" && !raw_up_headers.contains_key("content-length") {
            mjpeg_boundary(raw_up_headers.get("content-type").map(String::as_str))
        } else {
            None
        };
        forward_response_body(&mut client, &upstream, up_initial_body, chunked, boundary.as_deref());
    }
    upstream.shutdown();
    // The watcher holds a clone of this socket, so dropping it would not end the response.
    let _ignored = client.shutdown(Shutdown::Both);
}
