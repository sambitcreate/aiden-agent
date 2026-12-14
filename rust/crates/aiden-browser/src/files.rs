//! Private loopback HTTP origin service for exact-grant workspace HTML/PDF previews
//! (`main/services/browser/files.ts`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::OpenOptions;
use std::future::Future;
use std::io::{Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use regex::Regex;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::bot_workspaces::bot_id_for_browser_workspace;
use crate::tools::{BrowserAbortRegistration, BrowserAbortSignal};

use crate::asset_discovery::{
    BROWSER_DISCOVERY_LIMITS_DEPTH, BROWSER_DISCOVERY_LIMITS_FILES, BROWSER_DISCOVERY_LIMITS_SOURCE_BYTES,
    BROWSER_DISCOVERY_LIMITS_TOTAL_SOURCE_BYTES, BROWSER_DISCOVERY_LIMITS_WARNINGS, BrowserAssetSourceKind,
    browser_asset_references,
};
/// `signal.throwIfAborted()`: the abort reason's message, or the DOM default.
fn throw_if_aborted(signal: Option<&BrowserAbortSignal>) -> Result<(), String> {
    match signal {
        Some(signal) if signal.is_aborted() => {
            Err(signal.reason().unwrap_or_else(|| "This operation was aborted".to_owned()))
        }
        _ => Ok(()),
    }
}

/// `encodeURIComponent` for one path segment.
fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A `/`-separated route with each segment percent-encoded, as `files.ts` builds URLs.
fn encode_route(route: &str) -> String {
    route.split('/').map(encode_uri_component).collect::<Vec<_>>().join("/")
}

/// `path.relative(from, to)` for two absolute, lexically normalized paths.
fn relative_path(from: &Path, to: &Path) -> String {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = Vec::new();
    for _ in common..from.len() {
        parts.push("..".to_owned());
    }
    for part in &to[common..] {
        parts.push(part.as_os_str().to_string_lossy().into_owned());
    }
    parts.join("/")
}

const CAPABILITY_QUERY: &str = "__aiden_preview";
/// Internal bearer header injected by the browser request interceptor (`BROWSER_PREVIEW_AUTH_HEADER`).
pub const BROWSER_PREVIEW_AUTH_HEADER: &str = "X-Aiden-Preview-Authorization";
const MAX_ASSET_BYTES: u64 = 32 * 1024 * 1024;
const MAX_WORKSPACES: usize = 24;
const MAX_CONCURRENT_READS: usize = 8;

/// Workspace permission metadata for local browser file previews (`BrowserFileWorkspace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserFileWorkspace {
    /// Workspace id.
    pub id: String,
    /// Workspace folder path, if configured.
    pub folder_path: Option<PathBuf>,
    /// Workspace permission (`"none" | "ask" | "full"`).
    pub permission: String,
}

/// Lifecycle diagnostic event emitted by [`BrowserFileService`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserFileLifecycleEvent {
    /// Lease identifier.
    pub lease_id: String,
    /// `"created" | "attached" | "released" | "closed"`.
    pub event: String,
    /// Diagnostic reason.
    pub reason: String,
}

/// One live exact grant, as the engine's request hook needs it to attach the preview bearer header
/// (`authorizationForRequest` evaluated inside the page process's network stack).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewGrant {
    /// Owning workspace id.
    pub workspace_id: String,
    /// `http://127.0.0.1:<port>` origin of the listener.
    pub origin: String,
    /// The bearer token.
    pub token: String,
    /// The exact `/`-joined relative routes the grant serves.
    pub routes: Vec<String>,
}

/// Runs before a discovery read of the given path.
pub type DiscoveryReadHook = Arc<dyn Fn(&Path) + Send + Sync>;

/// Deterministic filesystem-race seam awaited before a served read (`beforeRead`).
pub type BeforeReadHook = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Observes preview lifecycle events.
pub type LifecycleObserver = Arc<dyn Fn(BrowserFileLifecycleEvent) + Send + Sync>;

/// Sees every request that reaches a preview listener: its full URL and whether it carried the
/// preview header the engine's request hook attaches.
pub type RequestObserver = Arc<dyn Fn(&str, bool) + Send + Sync>;

/// Looks up a workspace's root and identity by id.
pub type WorkspaceLookup = Arc<dyn Fn(&str) -> Option<BrowserFileWorkspace> + Send + Sync>;

/// Options configuring [`BrowserFileService`] (`BrowserFileServiceOptions`).
pub struct BrowserFileServiceOptions {
    /// Workspace lookup callback.
    pub get_workspace: WorkspaceLookup,
    /// Optional deterministic filesystem-race hook (tests only).
    pub before_read: Option<BeforeReadHook>,
    /// Optional deterministic discovery-race hook (tests only).
    pub before_discovery_read: Option<DiscoveryReadHook>,
    /// Optional lifecycle observer.
    pub on_lifecycle: Option<LifecycleObserver>,
}

/// Authentic prepared local file grant (`PreparedBrowserFile`).
///
/// Only the instance [`BrowserFileService`] returned carries file authority, as TS keys its
/// preparations by object identity: a clone is a lookalike with the same fields and no authority.
#[derive(Debug)]
pub struct PreparedBrowserFile {
    pub(crate) prep_id: u64,
    /// Owning workspace id.
    pub workspace_id: String,
    /// Supplied document path.
    pub path: String,
    /// Declared or discovered relative asset paths.
    pub asset_paths: Vec<String>,
    /// Canonical or configured display paths for approval UI.
    pub display_paths: Vec<String>,
    /// True if document or any asset lies outside the workspace folder.
    pub requires_approval: bool,
}

impl Clone for PreparedBrowserFile {
    /// `{ ...prepared }`: a serialized lookalike never creates file authority.
    fn clone(&self) -> Self {
        Self {
            prep_id: 0,
            workspace_id: self.workspace_id.clone(),
            path: self.path.clone(),
            asset_paths: self.asset_paths.clone(),
            display_paths: self.display_paths.clone(),
            requires_approval: self.requires_approval,
        }
    }
}

type ReleaseSlot = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// Reservation keeping a loopback preview origin alive (`BrowserFileReservation`).
pub struct BrowserFileReservation {
    /// Ephemeral preview URL with `__aiden_preview` capability token.
    pub url: String,
    release_fn: ReleaseSlot,
    abort_listener: Mutex<Option<BrowserAbortRegistration>>,
    abort_waiter: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl std::fmt::Debug for BrowserFileReservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserFileReservation").field("url", &self.url).finish_non_exhaustive()
    }
}

impl BrowserFileReservation {
    /// Release this reservation (idempotent).
    pub fn release(&self) {
        let release = self.release_fn.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(self.abort_listener.lock().unwrap_or_else(|e| e.into_inner()).take());
        if let Some(waiter) = self.abort_waiter.lock().unwrap_or_else(|e| e.into_inner()).take() {
            waiter.abort();
        }
        if let Some(f) = release {
            f();
        }
    }
}

/// Live connections of one preview listener (`server.close` waits for them).
#[derive(Default)]
struct Connections {
    count: AtomicUsize,
    idle: Notify,
}

#[derive(Debug, Clone)]
struct SourceFingerprint {
    size: u64,
    mtime_ns: i128,
    digest: String,
}

#[derive(Debug, Clone)]
struct ExactFileIdentity {
    canonical: PathBuf,
    configured: PathBuf,
    device: u64,
    inode: u64,
    source: Option<SourceFingerprint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RootIdentity {
    configured_path: PathBuf,
    canonical_path: PathBuf,
    device: u64,
    inode: u64,
}

#[derive(Debug, Clone)]
struct PreparedDetails {
    epoch: u64,
    workspace_root: RootIdentity,
    root: RootIdentity,
    relative: String,
    key: String,
    files: BTreeMap<String, ExactFileIdentity>,
    approved: bool,
}

struct Lease {
    id: String,
    key: String,
    workspace_id: String,
    workspace_root: RootIdentity,
    root: RootIdentity,
    files: BTreeMap<String, ExactFileIdentity>,
    origin: String,
    host: String,
    token: String,
    revoked: bool,
    retiring: bool,
    reservations: HashSet<u64>,
    consumers: HashSet<String>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    /// Set once `closeLease` started (`lease.closing`).
    closing: bool,
    /// `server.closeAllConnections()`.
    kill: CancellationToken,
    connections: Arc<Connections>,
    /// `unregisterPort`.
    port: Option<aiden_mcp_oauth::loopback::PortRegistration>,
    runtime: tokio::runtime::Handle,
}

#[derive(Debug, Clone)]
struct FilePreviewError {
    status: StatusCode,
    message: String,
}

impl FilePreviewError {
    fn new(status: StatusCode, msg: impl Into<String>) -> Self {
        Self { status, message: msg.into() }
    }
}

fn mime_type_for_ext(ext: &str) -> Option<&'static str> {
    match ext {
        "htm" | "html" => Some("text/html; charset=utf-8"),
        "pdf" => Some("application/pdf"),
        "avif" => Some("image/avif"),
        "gif" => Some("image/gif"),
        "ico" => Some("image/x-icon"),
        "jpeg" | "jpg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "svg" => Some("image/svg+xml"),
        "webp" => Some("image/webp"),
        "css" => Some("text/css; charset=utf-8"),
        "js" | "mjs" => Some("text/javascript; charset=utf-8"),
        "otf" => Some("font/otf"),
        "ttf" => Some("font/ttf"),
        "woff" => Some("font/woff"),
        "woff2" => Some("font/woff2"),
        _ => None,
    }
}

fn is_entry_ext(ext: &str) -> bool {
    matches!(ext, "htm" | "html" | "pdf")
}

fn discovery_kind_for_ext(ext: &str) -> Option<BrowserAssetSourceKind> {
    match ext {
        "html" | "htm" => Some(BrowserAssetSourceKind::Html),
        "css" => Some(BrowserAssetSourceKind::Css),
        "js" | "mjs" => Some(BrowserAssetSourceKind::Module),
        _ => None,
    }
}

fn ext_lower(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default()
}

fn mtime_ns(meta: &std::fs::Metadata) -> i128 {
    i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec())
}

fn equal_secret(left: Option<&str>, right: &str) -> bool {
    let Some(left) = left else { return false };
    left.len() == right.len() && bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

fn is_secret_segment(seg: &str) -> bool {
    Regex::new(r"(?i)(?:^|[._-])(?:secrets?|credentials|private[-_]?key|id_rsa|id_ed25519)(?:[._-]|$)")
        .ok()
        .is_some_and(|r| r.is_match(seg))
}

fn safe_segments(segments: &[String]) -> Result<(), FilePreviewError> {
    if segments.is_empty() {
        return Err(FilePreviewError::new(StatusCode::NOT_FOUND, "This file is not available for browser preview."));
    }
    for seg in segments {
        if seg.is_empty()
            || seg.starts_with('.')
            || seg.contains('\\')
            || seg.contains('/')
            || seg.chars().any(|c| (c as u32) < 32 || (c as u32) == 127)
            || is_secret_segment(seg)
        {
            return Err(FilePreviewError::new(
                StatusCode::NOT_FOUND,
                "This file is not available for browser preview.",
            ));
        }
    }
    Ok(())
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

fn confined_relative(root: &Path, candidate: &Path) -> Result<String, FilePreviewError> {
    let rel = candidate
        .strip_prefix(root)
        .map_err(|_| FilePreviewError::new(StatusCode::NOT_FOUND, "Choose a file inside the current workspace."))?;
    if rel.as_os_str().is_empty() {
        return Err(FilePreviewError::new(StatusCode::NOT_FOUND, "Choose a file inside the current workspace."));
    }
    let segments: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    safe_segments(&segments)?;
    Ok(segments.join("/"))
}

fn exact_grant_key(workspace_id: &str, root: &RootIdentity, files: &BTreeMap<String, ExactFileIdentity>) -> String {
    let entries: Vec<serde_json::Value> = files
        .iter()
        .map(|(route, f)| {
            serde_json::json!([
                route,
                f.canonical.to_string_lossy(),
                f.device,
                f.inode,
                f.source.as_ref().map(|s| serde_json::json!([s.digest, s.size, s.mtime_ns.to_string()]))
            ])
        })
        .collect();
    format!("exact:{workspace_id}:{}", serde_json::json!([root.canonical_path.to_string_lossy(), entries]))
}

fn external_asset_reference(value: &str) -> bool {
    let cleaned: String = value.chars().filter(|&c| !matches!(c as u32, 9 | 10 | 13)).collect();
    let trimmed = cleaned.trim_matches(|c: char| (c as u32) <= 32);
    let has_scheme = Regex::new(r"(?i)^[a-z][a-z0-9+.-]*:").ok().is_some_and(|r| r.is_match(trimmed));
    has_scheme
        || trimmed.starts_with("//")
        || trimmed.starts_with("\\\\")
        || trimmed.starts_with("/\\")
        || trimmed.starts_with("\\/")
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    if let Err(err) = getrandom::fill(&mut buf) {
        // An all-zero token would be guessable; never hand one out.
        panic!("the system random source failed: {err}");
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_token() -> String {
    let mut buf = [0u8; 32];
    if let Err(err) = getrandom::fill(&mut buf) {
        // An all-zero token would be guessable; never hand one out.
        panic!("the system random source failed: {err}");
    }
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

fn percent_decode(s: &str) -> Result<String, FilePreviewError> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(FilePreviewError::new(StatusCode::NOT_FOUND, "Invalid preview path."));
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| FilePreviewError::new(StatusCode::NOT_FOUND, "Invalid preview path."))?;
            let val = u8::from_str_radix(hex, 16)
                .map_err(|_| FilePreviewError::new(StatusCode::NOT_FOUND, "Invalid preview path."))?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| FilePreviewError::new(StatusCode::NOT_FOUND, "Invalid preview path."))
}

fn request_segments(raw_url: &str) -> Result<Vec<String>, FilePreviewError> {
    let raw_path = raw_url.split('?').next().unwrap_or("");
    if !raw_path.starts_with('/') || raw_path.starts_with("//") || raw_path.len() > 8192 {
        return Err(FilePreviewError::new(StatusCode::NOT_FOUND, "Invalid preview path."));
    }
    let mut segs = Vec::new();
    for part in raw_path[1..].split('/') {
        segs.push(percent_decode(part)?);
    }
    safe_segments(&segs)?;
    Ok(segs)
}

fn parse_byte_range(header_val: Option<&str>, size: u64) -> Result<(u64, u64, bool), FilePreviewError> {
    let Some(header_val) = header_val else {
        return Ok((0, size.saturating_sub(1), false));
    };
    let re = Regex::new(r"^bytes=(\d*)-(\d*)$")
        .map_err(|_| FilePreviewError::new(StatusCode::RANGE_NOT_SATISFIABLE, "Invalid byte range."))?;
    let Some(caps) = re.captures(header_val) else {
        return Err(FilePreviewError::new(StatusCode::RANGE_NOT_SATISFIABLE, "Invalid byte range."));
    };
    let left = caps.get(1).map(|m| m.as_str()).unwrap_or("");
    let right = caps.get(2).map(|m| m.as_str()).unwrap_or("");
    if (left.is_empty() && right.is_empty()) || size == 0 {
        return Err(FilePreviewError::new(StatusCode::RANGE_NOT_SATISFIABLE, "Invalid byte range."));
    }
    let (start, end) = if left.is_empty() {
        let suffix: u64 = right
            .parse()
            .map_err(|_| FilePreviewError::new(StatusCode::RANGE_NOT_SATISFIABLE, "Invalid byte range."))?;
        (size.saturating_sub(suffix), size - 1)
    } else {
        let s: u64 = left
            .parse()
            .map_err(|_| FilePreviewError::new(StatusCode::RANGE_NOT_SATISFIABLE, "Invalid byte range."))?;
        let e = if right.is_empty() {
            size - 1
        } else {
            let parsed: u64 = right
                .parse()
                .map_err(|_| FilePreviewError::new(StatusCode::RANGE_NOT_SATISFIABLE, "Invalid byte range."))?;
            parsed.min(size - 1)
        };
        (s, e)
    };
    if start >= size || end < start {
        return Err(FilePreviewError::new(StatusCode::RANGE_NOT_SATISFIABLE, "Invalid byte range."));
    }
    Ok((start, end, true))
}

/// Strip internal preview bearer header and legacy `aiden_preview_` cookies, optionally attaching
/// `authorization` for an exact matching origin (`browserPreviewRequestHeaders`).
pub fn browser_preview_request_headers(
    headers: &BTreeMap<String, String>,
    authorization: Option<&str>,
) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    for (k, v) in headers {
        if k.eq_ignore_ascii_case(BROWSER_PREVIEW_AUTH_HEADER) {
            continue;
        }
        if k.eq_ignore_ascii_case("cookie") {
            let retained: Vec<&str> =
                v.split(';').map(str::trim).filter(|p| !p.starts_with("aiden_preview_")).collect();
            if !retained.is_empty() {
                result.insert(k.clone(), retained.join("; "));
            }
        } else {
            result.insert(k.clone(), v.clone());
        }
    }
    if let Some(auth) = authorization {
        result.insert(BROWSER_PREVIEW_AUTH_HEADER.to_owned(), auth.to_owned());
    }
    result
}

struct ServiceInner {
    leases: HashMap<String, Arc<Mutex<Lease>>>,
    retired_origins: Vec<String>,
    /// Retired tokens with their expiry on [`BrowserFileService::clock`]'s monotonic time.
    retired_tokens: Vec<(String, Duration)>,
    epochs: HashMap<String, u64>,
    preparations: HashMap<u64, PreparedDetails>,
    consumers: HashMap<String, Arc<Mutex<Lease>>>,
    next_prep_id: u64,
    next_res_id: u64,
    stopped: bool,
    active_reads: usize,
    /// `opening`: one open at a time per workspace.
    opening: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    starting: usize,
    /// Bumped whenever the set of live grants changes.
    grants_generation: u64,
    /// [`BrowserFileService::observe_requests`].
    request_observer: Option<RequestObserver>,
}

/// Private loopback HTTP origin service for exact-grant HTML/PDF previews (`BrowserFileService`).
pub struct BrowserFileService {
    options: BrowserFileServiceOptions,
    inner: Arc<Mutex<ServiceInner>>,
    clock: aiden_core::SystemClock,
    /// NOTE O-browser13: deterministic acquisition-race seam (tests only), awaited inside `open`
    /// after the workspace's opening turn begins and before the lease is acquired: where the TS
    /// e2e holds its patched `fs.realpath` identity lookup.
    before_acquire: Mutex<Option<BeforeReadHook>>,
}

impl BrowserFileService {
    /// Construct a new file preview service.
    pub fn new(options: BrowserFileServiceOptions) -> Arc<Self> {
        Arc::new(Self {
            before_acquire: Mutex::new(None),
            options,
            inner: Arc::new(Mutex::new(ServiceInner {
                leases: HashMap::new(),
                retired_origins: Vec::new(),
                retired_tokens: Vec::new(),
                epochs: HashMap::new(),
                preparations: HashMap::new(),
                consumers: HashMap::new(),
                next_prep_id: 1,
                next_res_id: 1,
                stopped: false,
                active_reads: 0,
                opening: HashMap::new(),
                starting: 0,
                grants_generation: 0,
                request_observer: None,
            })),
            clock: aiden_core::SystemClock::new(),
        })
    }

    /// Observe every request that reaches a preview listener (`url`, whether it carried
    /// [`BROWSER_PREVIEW_AUTH_HEADER`]). Replaces an earlier observer.
    pub fn observe_requests(&self, observer: RequestObserver) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).request_observer = Some(observer);
    }

    fn emit(&self, lease_id: &str, event: &str, reason: &str) {
        if let Some(cb) = &self.options.on_lifecycle {
            cb(BrowserFileLifecycleEvent {
                lease_id: lease_id.to_owned(),
                event: event.to_owned(),
                reason: reason.to_owned(),
            });
        }
    }

    /// The live exact grants (not revoked, not retiring), for the engine's request hook.
    pub fn preview_grants(&self) -> Vec<PreviewGrant> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.stopped {
            return Vec::new();
        }
        guard
            .leases
            .values()
            .filter_map(|lease| {
                let l = lease.lock().unwrap_or_else(|e| e.into_inner());
                (!l.revoked && !l.retiring).then(|| PreviewGrant {
                    workspace_id: l.workspace_id.clone(),
                    origin: l.origin.clone(),
                    token: l.token.clone(),
                    routes: l.files.keys().cloned().collect(),
                })
            })
            .collect()
    }

    /// Changes whenever [`Self::preview_grants`] may have changed.
    pub fn grants_generation(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).grants_generation
    }

    /// Whether `value` belongs to an active or retired preview origin (`isPreviewUrl`).
    pub fn is_preview_url(&self, value: &str) -> bool {
        let Ok(parsed) = Url::parse(value) else { return false };
        let origin = parsed.origin().ascii_serialization();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired_origins.iter().any(|o| o == &origin) {
            return true;
        }
        guard.leases.values().any(|l| l.lock().unwrap_or_else(|e| e.into_inner()).origin == origin)
    }

    /// Return the bearer token only for exact same-origin authorized asset requests (`authorizationForRequest`).
    pub fn authorization_for_request(
        &self,
        workspace_id: &str,
        value: &str,
        requesting_origin: &str,
    ) -> Option<String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.stopped {
            return None;
        }
        let parsed = Url::parse(value).ok()?;
        let origin = parsed.origin().ascii_serialization();
        if origin != requesting_origin || !parsed.username().is_empty() || parsed.password().is_some() {
            return None;
        }
        let rel = request_segments(parsed.path()).ok()?.join("/");
        for lease in guard.leases.values() {
            let l = lease.lock().unwrap_or_else(|e| e.into_inner());
            if l.workspace_id == workspace_id
                && l.origin == origin
                && !l.revoked
                && !l.retiring
                && l.files.contains_key(&rel)
            {
                return Some(l.token.clone());
            }
        }
        None
    }

    /// Redact any active or recently retired preview tokens from text (`redactText`).
    pub fn redact_text(&self, value: &str) -> String {
        if value.len() < 32 {
            return value.to_owned();
        }
        let now = aiden_core::Clock::monotonic(&self.clock);
        let tokens: Vec<String> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.retired_tokens.retain(|(_, exp)| *exp > now);
            let mut set = HashSet::new();
            for (t, _) in &guard.retired_tokens {
                set.insert(t.clone());
            }
            for lease in guard.leases.values() {
                set.insert(lease.lock().unwrap_or_else(|e| e.into_inner()).token.clone());
            }
            set.into_iter().collect()
        };
        let mut out = value.to_owned();
        for tok in tokens {
            if !tok.is_empty() {
                out = out.replace(&tok, "[private-preview]");
            }
        }
        out
    }

    fn assert_opening(&self, workspace_id: &str, epoch: u64) -> Result<(), String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let cur = guard.epochs.get(workspace_id).copied().unwrap_or(0);
        if guard.stopped || epoch != cur {
            return Err("The workspace browser preview was closed.".to_owned());
        }
        Ok(())
    }

    fn resolve_root(&self, workspace_id: &str) -> Result<RootIdentity, FilePreviewError> {
        if bot_id_for_browser_workspace(workspace_id).is_some() {
            return Err(FilePreviewError::new(StatusCode::FORBIDDEN, "A Bot's browser can't open local files."));
        }
        let ws = (self.options.get_workspace)(workspace_id).ok_or_else(|| {
            FilePreviewError::new(StatusCode::FORBIDDEN, "Workspace file access is no longer available.")
        })?;
        let Some(folder) = ws.folder_path else {
            return Err(FilePreviewError::new(StatusCode::FORBIDDEN, "Workspace file access is no longer available."));
        };
        if ws.id != workspace_id || ws.permission == "none" {
            return Err(FilePreviewError::new(StatusCode::FORBIDDEN, "Workspace file access is no longer available."));
        }
        let configured_path = normalize_lexical(&folder);
        let canonical_path = std::fs::canonicalize(&configured_path)
            .map_err(|_| FilePreviewError::new(StatusCode::FORBIDDEN, "The workspace folder is unavailable."))?;
        let meta = std::fs::metadata(&canonical_path)
            .map_err(|_| FilePreviewError::new(StatusCode::FORBIDDEN, "The workspace folder is unavailable."))?;
        if !meta.is_dir() {
            return Err(FilePreviewError::new(StatusCode::FORBIDDEN, "The workspace folder is unavailable."));
        }
        Ok(RootIdentity { configured_path, canonical_path, device: meta.dev(), inode: meta.ino() })
    }

    fn inspect_file(
        root: &RootIdentity,
        relative: &str,
    ) -> Result<(PathBuf, std::fs::Metadata, &'static str), FilePreviewError> {
        let segs: Vec<String> = relative.split('/').map(str::to_owned).collect();
        safe_segments(&segs)?;
        let mime = mime_type_for_ext(&ext_lower(Path::new(relative))).ok_or_else(|| {
            FilePreviewError::new(StatusCode::NOT_FOUND, "This asset type is not available for browser preview.")
        })?;
        let joined = root.canonical_path.join(relative);
        let canonical = std::fs::canonicalize(&joined).map_err(|_| {
            FilePreviewError::new(StatusCode::NOT_FOUND, "This file is not available for browser preview.")
        })?;
        confined_relative(&root.canonical_path, &canonical)?;
        if mime_type_for_ext(&ext_lower(&canonical)).is_none() {
            return Err(FilePreviewError::new(
                StatusCode::NOT_FOUND,
                "This asset type is not available for browser preview.",
            ));
        }
        let meta = std::fs::metadata(&canonical)
            .map_err(|_| FilePreviewError::new(StatusCode::NOT_FOUND, "Choose a regular file for browser preview."))?;
        if !meta.is_file() {
            return Err(FilePreviewError::new(StatusCode::NOT_FOUND, "Choose a regular file for browser preview."));
        }
        if meta.len() > MAX_ASSET_BYTES {
            return Err(FilePreviewError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "This browser preview asset exceeds 32 MB.",
            ));
        }
        Ok((canonical, meta, mime))
    }

    /// Prepare an exact file + asset grant (`prepare`).
    pub fn prepare(
        &self,
        workspace_id: &str,
        supplied_path: &str,
        asset_paths: Option<&[String]>,
        signal: Option<&BrowserAbortSignal>,
    ) -> Result<PreparedBrowserFile, String> {
        if workspace_id.is_empty() || workspace_id.len() > 200 || supplied_path.is_empty() || supplied_path.len() > 8192
        {
            return Err("Choose an HTML or PDF document for browser preview.".to_owned());
        }
        if let Some(assets) = asset_paths
            && (assets.len() > 64 || assets.iter().any(|a| a.is_empty() || a.len() > 8192))
        {
            return Err("Declare at most 64 exact browser asset paths.".to_owned());
        }
        let epoch = self.inner.lock().unwrap_or_else(|e| e.into_inner()).epochs.get(workspace_id).copied().unwrap_or(0);
        let check = || -> Result<(), String> {
            self.assert_opening(workspace_id, epoch)?;
            throw_if_aborted(signal)
        };
        check()?;
        let workspace_root = self.resolve_root(workspace_id).map_err(|e| e.message)?;
        check()?;
        let supplied = Path::new(supplied_path);
        let candidate = if supplied.is_absolute() {
            normalize_lexical(supplied)
        } else {
            normalize_lexical(&workspace_root.configured_path.join(supplied))
        };
        if !is_entry_ext(&ext_lower(&candidate)) {
            return Err("Browser file preview supports HTML and PDF documents.".to_owned());
        }
        let base_dir = candidate.parent().unwrap_or(&workspace_root.configured_path);
        let mut unique_assets = Vec::new();
        let mut seen_assets = HashSet::new();
        for a in asset_paths.unwrap_or(&[]) {
            if seen_assets.insert(a.clone()) {
                let ap = Path::new(a);
                let resolved =
                    if ap.is_absolute() { normalize_lexical(ap) } else { normalize_lexical(&base_dir.join(ap)) };
                unique_assets.push(resolved);
            }
        }
        let mut display_paths = vec![candidate.clone()];
        display_paths.extend(unique_assets.iter().cloned());

        let mut workspace_only = confined_relative(&workspace_root.configured_path, &candidate).is_ok();
        if workspace_only {
            for asset in &unique_assets {
                if confined_relative(&workspace_root.configured_path, asset).is_err() {
                    workspace_only = false;
                    break;
                }
            }
        }

        let (root, files, relative, display_strings) = if workspace_only {
            let mut files = BTreeMap::new();
            for configured in &display_paths {
                check()?;
                let route = confined_relative(&workspace_root.configured_path, configured).map_err(|e| e.message)?;
                let (canonical, meta, _) = Self::inspect_file(&workspace_root, &route).map_err(|e| e.message)?;
                files.insert(
                    route,
                    ExactFileIdentity {
                        configured: configured.clone(),
                        canonical,
                        device: meta.dev(),
                        inode: meta.ino(),
                        source: None,
                    },
                );
            }
            let rel = confined_relative(&workspace_root.configured_path, &candidate).map_err(|e| e.message)?;
            let disp = display_paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            (workspace_root.clone(), files, rel, disp)
        } else {
            let mut identities = Vec::new();
            for configured in &display_paths {
                check()?;
                let canonical = std::fs::canonicalize(configured)
                    .map_err(|_| "This file is not available for browser preview.".to_owned())?;
                let bn1 = configured.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let bn2 = canonical.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                safe_segments(&[bn1, bn2]).map_err(|e| e.message)?;
                if mime_type_for_ext(&ext_lower(&canonical)).is_none() {
                    return Err("This file type cannot be previewed in the browser.".to_owned());
                }
                let meta = std::fs::metadata(&canonical)
                    .map_err(|_| "Browser preview grants require regular files no larger than 32 MB.".to_owned())?;
                if !meta.is_file() || meta.len() > MAX_ASSET_BYTES {
                    return Err("Browser preview grants require regular files no larger than 32 MB.".to_owned());
                }
                identities.push(ExactFileIdentity {
                    configured: configured.clone(),
                    canonical,
                    device: meta.dev(),
                    inode: meta.ino(),
                    source: None,
                });
            }
            let mut common = identities[0].canonical.parent().unwrap_or(Path::new("/")).to_path_buf();
            for id in &identities {
                while id.canonical.strip_prefix(&common).is_err() {
                    if let Some(p) = common.parent() {
                        common = p.to_path_buf();
                    } else {
                        break;
                    }
                }
            }
            let meta = std::fs::metadata(&common).map_err(|e| e.to_string())?;
            let ext_root = RootIdentity {
                configured_path: common.clone(),
                canonical_path: common.clone(),
                device: meta.dev(),
                inode: meta.ino(),
            };
            let mut files = BTreeMap::new();
            let entry_rel = confined_relative(&common, &identities[0].canonical).map_err(|e| e.message)?;
            let disp: Vec<String> = identities.iter().map(|f| f.canonical.to_string_lossy().into_owned()).collect();
            for id in identities {
                let rel = confined_relative(&common, &id.canonical).map_err(|e| e.message)?;
                files.insert(rel, id);
            }
            (ext_root, files, entry_rel, disp)
        };

        check()?;
        let key = exact_grant_key(workspace_id, &root, &files);
        let prep_id = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let pid = guard.next_prep_id;
            guard.next_prep_id += 1;
            guard.preparations.insert(
                pid,
                PreparedDetails { epoch, workspace_root, root, relative, key, files, approved: workspace_only },
            );
            pid
        };
        Ok(PreparedBrowserFile {
            prep_id,
            workspace_id: workspace_id.to_owned(),
            path: supplied_path.to_owned(),
            asset_paths: asset_paths.map(|s| s.to_vec()).unwrap_or_default(),
            display_paths: display_strings,
            requires_approval: !workspace_only,
        })
    }

    /// Discover static workspace assets referenced by an HTML entry file (`prepareUserPreview`).
    pub fn prepare_user_preview(
        &self,
        workspace_id: &str,
        supplied_path: &str,
        signal: Option<&BrowserAbortSignal>,
    ) -> Result<(PreparedBrowserFile, Vec<String>), String> {
        let original = self.prepare(workspace_id, supplied_path, None, signal)?;
        let details = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .preparations
            .get(&original.prep_id)
            .cloned()
            .ok_or_else(|| "This browser file preparation is not authentic.".to_owned())?;
        if original.requires_approval || !matches!(ext_lower(Path::new(supplied_path)).as_str(), "html" | "htm") {
            return Ok((original, Vec::new()));
        }
        let mut files = details.files.clone();
        let entry = files.get(&details.relative).cloned().ok_or_else(|| "Missing entry file".to_owned())?;
        let configured_dir = entry.configured.parent().unwrap_or(&details.root.configured_path).to_path_buf();
        let canonical_dir = entry.canonical.parent().unwrap_or(&details.root.canonical_path).to_path_buf();
        let dir_meta = std::fs::metadata(&canonical_dir).map_err(|e| e.to_string())?;
        let mut warnings: Vec<String> = Vec::new();
        let mut warn = |msg: String| {
            if warnings.len() < BROWSER_DISCOVERY_LIMITS_WARNINGS && !warnings.contains(&msg) {
                warnings.push(msg);
            }
        };

        let check = || -> Result<(), String> {
            throw_if_aborted(signal)?;
            self.assert_opening(workspace_id, details.epoch)?;
            let cur_root = self.resolve_root(workspace_id).map_err(|e| e.message)?;
            let cur_dir_canon = std::fs::canonicalize(&configured_dir)
                .map_err(|_| "The workspace preview directory changed. Open the file again.".to_owned())?;
            let cur_dir_meta = std::fs::metadata(&canonical_dir)
                .map_err(|_| "The workspace preview directory changed. Open the file again.".to_owned())?;
            if cur_root != details.workspace_root
                || cur_dir_canon != canonical_dir
                || cur_dir_meta.dev() != dir_meta.dev()
                || cur_dir_meta.ino() != dir_meta.ino()
            {
                return Err("The workspace preview directory changed. Open the file again.".to_owned());
            }
            throw_if_aborted(signal)?;
            self.assert_opening(workspace_id, details.epoch)
        };

        let verify_identity = |route: &str, expected: &ExactFileIdentity| -> Result<std::fs::Metadata, String> {
            let (canon, meta, _) = Self::inspect_file(&details.root, route).map_err(|e| e.message)?;
            let conf_canon = std::fs::canonicalize(&expected.configured)
                .map_err(|_| "The preview file changed during asset discovery. Open it again.".to_owned())?;
            if canon != expected.canonical
                || meta.dev() != expected.device
                || meta.ino() != expected.inode
                || conf_canon != expected.canonical
            {
                return Err("The preview file changed during asset discovery. Open it again.".to_owned());
            }
            Ok(meta)
        };

        let mut source_bytes = 0usize;
        let mut queue = vec![(details.relative.clone(), 0usize)];
        let mut visited: HashSet<String> = [details.relative.clone()].into_iter().collect();
        let mut idx = 0usize;
        while idx < queue.len() {
            check()?;
            let (route, depth) = queue[idx].clone();
            idx += 1;
            let Some(kind) = discovery_kind_for_ext(&ext_lower(Path::new(&route))) else {
                continue;
            };
            let file = files.get(&route).cloned().ok_or_else(|| "Missing discovered file".to_owned())?;
            let current_meta = verify_identity(&route, &file)?;
            let sz = current_meta.len() as usize;
            if sz > BROWSER_DISCOVERY_LIMITS_SOURCE_BYTES
                || source_bytes + sz > BROWSER_DISCOVERY_LIMITS_TOTAL_SOURCE_BYTES
            {
                warn(
                    "Some asset references were skipped because the preview source size limit was reached.".to_owned(),
                );
                continue;
            }
            if let Some(hook) = &self.options.before_discovery_read {
                hook(&file.configured);
            }
            check()?;
            let mut handle = OpenOptions::new()
                .read(true)
                .custom_flags(libc_o_nofollow())
                .open(&file.canonical)
                .map_err(|_| "The preview source changed during asset discovery. Open it again.".to_owned())?;
            let before = handle.metadata().map_err(|e| e.to_string())?;
            if before.dev() != file.device
                || before.ino() != file.inode
                || before.len() != current_meta.len()
                || mtime_ns(&before) != mtime_ns(&current_meta)
            {
                return Err("The preview source changed during asset discovery. Open it again.".to_owned());
            }
            let mut content = vec![0u8; before.len() as usize];
            handle.read_exact(&mut content).map_err(|_| "The preview source changed. Open it again.".to_owned())?;
            let after = handle.metadata().map_err(|e| e.to_string())?;
            if after.len() != before.len() || mtime_ns(&after) != mtime_ns(&before) {
                return Err("The preview source changed during asset discovery. Open it again.".to_owned());
            }
            let digest: String = Sha256::digest(&content).iter().map(|b| format!("{b:02x}")).collect();
            if let Some(entry_mut) = files.get_mut(&route) {
                entry_mut.source = Some(SourceFingerprint { size: before.len(), mtime_ns: mtime_ns(&before), digest });
            }
            check()?;
            verify_identity(&route, &file)?;
            source_bytes += content.len();
            let text = String::from_utf8_lossy(&content);
            let refs = browser_asset_references(&text, kind);
            if refs.incomplete {
                warn("Some asset references could not be parsed or exceeded the preview limits.".to_owned());
            }
            let source_url = Url::parse(&format!("http://aiden-preview.invalid/{}", encode_route(&route)))
                .map_err(|e| e.to_string())?;
            let mut base_url = source_url.clone();
            if let Some(bh) = &refs.base_href {
                if external_asset_reference(bh) {
                    continue;
                }
                match source_url.join(bh) {
                    Ok(u) => base_url = u,
                    Err(_) => warn("An invalid document base URL was ignored.".to_owned()),
                }
            }
            for reference in refs.urls {
                let tr = reference.trim();
                if tr.is_empty() || tr.starts_with('#') || external_asset_reference(&reference) {
                    continue;
                }
                let (candidate, asset_route) = match (|| -> Result<(PathBuf, String), FilePreviewError> {
                    let url =
                        base_url.join(&reference).map_err(|_| FilePreviewError::new(StatusCode::NOT_FOUND, "bad"))?;
                    if url.origin() != source_url.origin() || !url.username().is_empty() || url.password().is_some() {
                        return Err(FilePreviewError::new(StatusCode::NOT_FOUND, "external"));
                    }
                    let segs = request_segments(url.path())?;
                    let mut cand = details.root.configured_path.clone();
                    for s in &segs {
                        cand.push(s);
                    }
                    let rel = confined_relative(&details.root.configured_path, &cand)?;
                    Ok((cand, rel))
                })() {
                    Ok(pair) => pair,
                    Err(e) if e.message == "external" => continue,
                    Err(_) => {
                        warn("An asset outside the workspace or with an unsupported path was skipped.".to_owned());
                        continue;
                    }
                };
                if !visited.insert(asset_route.clone()) {
                    continue;
                }
                let ext = ext_lower(Path::new(&asset_route));
                if mime_type_for_ext(&ext).is_none() || is_entry_ext(&ext) {
                    warn("A reference to another document or unsupported asset type was skipped.".to_owned());
                    continue;
                }
                if depth >= BROWSER_DISCOVERY_LIMITS_DEPTH || files.len() >= BROWSER_DISCOVERY_LIMITS_FILES {
                    warn("Some assets were skipped because the preview file or depth limit was reached.".to_owned());
                    continue;
                }
                match Self::inspect_file(&details.root, &asset_route) {
                    Ok((canon, meta, _)) => {
                        if is_entry_ext(&ext_lower(&canon)) {
                            warn("A reference to another document was skipped.".to_owned());
                            continue;
                        }
                        files.insert(
                            asset_route.clone(),
                            ExactFileIdentity {
                                configured: candidate,
                                canonical: canon,
                                device: meta.dev(),
                                inode: meta.ino(),
                                source: None,
                            },
                        );
                        queue.push((asset_route, depth + 1));
                    }
                    Err(_) => {
                        check()?;
                        let bn: String = candidate
                            .file_name()
                            .map(|n| n.to_string_lossy().chars().take(120).collect())
                            .unwrap_or_default();
                        warn(format!("An unavailable asset was skipped: {bn}."));
                    }
                }
            }
        }

        // Re-verify all files and source fingerprints before publishing.
        for (route, file) in &files {
            check()?;
            verify_identity(route, file)?;
            if let Some(fp) = &file.source {
                verify_source_fingerprint(file, fp).map_err(|e| e.message)?;
            }
        }
        check()?;

        let asset_paths: Vec<String> = files
            .iter()
            .filter(|(r, _)| *r != &details.relative)
            .map(|(_, f)| relative_path(&configured_dir, &f.configured))
            .collect();
        let display_paths: Vec<String> = files.values().map(|f| f.configured.to_string_lossy().into_owned()).collect();
        let key = exact_grant_key(workspace_id, &details.root, &files);
        let prep_id = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let pid = guard.next_prep_id;
            guard.next_prep_id += 1;
            guard.preparations.insert(pid, PreparedDetails { files, key, ..details });
            pid
        };
        Ok((
            PreparedBrowserFile {
                prep_id,
                workspace_id: original.workspace_id,
                path: original.path,
                asset_paths,
                display_paths,
                requires_approval: false,
            },
            warnings,
        ))
    }

    /// Approve an authentic prepared external file descriptor (`approve`).
    pub fn approve(&self, prepared: &PreparedBrowserFile) -> Result<(), String> {
        let epoch = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .preparations
                .get(&prepared.prep_id)
                .ok_or_else(|| "This browser file preparation is not authentic.".to_owned())?
                .epoch
        };
        self.assert_opening(&prepared.workspace_id, epoch)?;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(det) = guard.preparations.get_mut(&prepared.prep_id) {
            det.approved = true;
            Ok(())
        } else {
            Err("This browser file preparation is not authentic.".to_owned())
        }
    }

    /// Open a loopback HTTP preview origin for an approved file grant (`open`).
    pub async fn open(
        self: &Arc<Self>,
        workspace_id: &str,
        supplied_path: &str,
        prepared_file: Option<&PreparedBrowserFile>,
        asset_paths: Option<&[String]>,
        signal: Option<&BrowserAbortSignal>,
    ) -> Result<BrowserFileReservation, String> {
        let owned_prepared;
        let prepared = match prepared_file {
            Some(p) => p,
            None => {
                owned_prepared = self.prepare(workspace_id, supplied_path, asset_paths, signal)?;
                &owned_prepared
            }
        };
        let details = self.inner.lock().unwrap_or_else(|e| e.into_inner()).preparations.get(&prepared.prep_id).cloned();
        let expected_assets: Vec<String> = asset_paths.map(<[String]>::to_vec).unwrap_or_default();
        let Some(details) = details.filter(|_| prepared.prep_id != 0) else {
            return Err("The browser file grant does not match this exact request.".to_owned());
        };
        if prepared.workspace_id != workspace_id
            || prepared.path != supplied_path
            || prepared.asset_paths != expected_assets
        {
            return Err("The browser file grant does not match this exact request.".to_owned());
        }
        if !details.approved {
            return Err("A file outside the workspace needs approval for that exact document and its declared assets."
                .to_owned());
        }
        let check = || -> Result<(), String> {
            self.assert_opening(workspace_id, details.epoch)?;
            throw_if_aborted(signal)
        };
        // `opening`: acquisitions for one workspace run one after another.
        let queue = Arc::clone(
            self.inner.lock().unwrap_or_else(|e| e.into_inner()).opening.entry(workspace_id.to_owned()).or_default(),
        );
        let _turn = queue.lock().await;
        check()?;
        let hold = self.before_acquire.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(hold) = hold {
            hold().await;
        }
        check()?;
        let mut lease = self.inner.lock().unwrap_or_else(|e| e.into_inner()).leases.get(&details.key).cloned();
        let mut acquisition: Option<BrowserFileReservation> = None;
        if let Some(existing) = lease.clone() {
            // Reserve the shared listener before revalidating, so a consumer leaving meanwhile
            // cannot close the origin this acquisition is about to reuse.
            let origin = existing.lock().unwrap_or_else(|e| e.into_inner()).origin.clone();
            let reserved = self.reserve_lease(&existing, &origin, signal);
            let valid = reserved.and_then(|r| {
                acquisition = Some(r);
                self.validate_lease(&existing).map_err(|e| e.message)
            });
            if valid.is_err() {
                if let Some(a) = acquisition.take() {
                    a.release();
                }
                self.close_lease(&existing, "authority_revoked", false);
                lease = None;
            }
        }
        if let Err(error) = check() {
            if let Some(a) = acquisition.take() {
                a.release();
            }
            return Err(error);
        }
        let lease = match lease {
            Some(lease) => lease,
            None => {
                {
                    let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.leases.len() + guard.starting >= MAX_WORKSPACES {
                        return Err("Close a browser preview before opening another local document.".to_owned());
                    }
                    guard.starting += 1;
                }
                let created = self.create_lease(workspace_id, &details).await;
                self.inner.lock().unwrap_or_else(|e| e.into_inner()).starting -= 1;
                let created = created?;
                {
                    let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    guard.leases.insert(details.key.clone(), Arc::clone(&created));
                    guard.grants_generation += 1;
                }
                let origin = created.lock().unwrap_or_else(|e| e.into_inner()).origin.clone();
                match check().and_then(|()| self.reserve_lease(&created, &origin, signal)) {
                    Ok(reservation) => acquisition = Some(reservation),
                    Err(error) => {
                        self.close_lease(&created, "open_cancelled", false);
                        return Err(error);
                    }
                }
                created
            }
        };
        let result = (|| -> Result<BrowserFileReservation, String> {
            check()?;
            self.validate_lease(&lease).map_err(|e| e.message)?;
            Self::inspect_lease_file(&lease, &details.relative).map_err(|e| e.message)?;
            check()?;
            let origin = lease.lock().unwrap_or_else(|e| e.into_inner()).origin.clone();
            self.reserve_lease(&lease, &format!("{origin}/{}", encode_route(&details.relative)), signal)
        })();
        if result.is_err() {
            self.maybe_close(&lease, "open_failed");
        }
        if let Some(a) = acquisition {
            a.release();
        }
        result
    }

    /// Keep an existing authorized origin alive during navigation (`reserveUrl`).
    pub fn reserve_url(
        self: &Arc<Self>,
        workspace_id: &str,
        value: &str,
        signal: Option<&BrowserAbortSignal>,
    ) -> Result<Option<BrowserFileReservation>, String> {
        let Ok(parsed) = Url::parse(value) else { return Ok(None) };
        let origin = parsed.origin().ascii_serialization();
        let found = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .leases
                .values()
                .find(|l| {
                    let g = l.lock().unwrap_or_else(|e| e.into_inner());
                    g.origin == origin && g.workspace_id == workspace_id && !g.revoked && !g.retiring
                })
                .cloned()
        };
        match found {
            Some(lease) => Ok(Some(self.reserve_lease(&lease, value, signal)?)),
            None => {
                if self.is_preview_url(value) {
                    Err("This local browser preview expired. Open its file again.".to_owned())
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn reserve_lease(
        self: &Arc<Self>,
        lease: &Arc<Mutex<Lease>>,
        value: &str,
        signal: Option<&BrowserAbortSignal>,
    ) -> Result<BrowserFileReservation, String> {
        throw_if_aborted(signal)?;
        let mut url = Url::parse(value).map_err(|e| e.to_string())?;
        let res_id = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let id = g.next_res_id;
            g.next_res_id += 1;
            id
        };
        let token = {
            let mut l = lease.lock().unwrap_or_else(|e| e.into_inner());
            if l.revoked || l.retiring {
                return Err("This browser preview was closed.".to_owned());
            }
            l.reservations.insert(res_id);
            l.token.clone()
        };
        // `url.searchParams.set`: one capability, replacing any the value carried.
        let kept: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(k, _)| k != CAPABILITY_QUERY)
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        {
            let mut pairs = url.query_pairs_mut();
            pairs.clear();
            for (k, v) in &kept {
                pairs.append_pair(k, v);
            }
            pairs.append_pair(CAPABILITY_QUERY, &token);
        }
        let svc = Arc::clone(self);
        let lease_arc = Arc::clone(lease);
        let release_fn: Box<dyn FnOnce() + Send> = Box::new(move || {
            let lease_id = {
                let mut l = lease_arc.lock().unwrap_or_else(|e| e.into_inner());
                l.reservations.remove(&res_id);
                l.id.clone()
            };
            svc.emit(&lease_id, "released", "reservation_released");
            svc.maybe_close(&lease_arc, "last_consumer");
        });
        let slot: ReleaseSlot = Arc::new(Mutex::new(Some(release_fn)));
        let fire = {
            let slot = Arc::clone(&slot);
            move || {
                let release = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(release) = release {
                    release();
                }
            }
        };
        // `signal.addEventListener("abort", release, { once: true })`.
        let abort_listener = signal.map(|s| s.on_abort(fire.clone()));
        let abort_waiter = signal.and_then(|s| {
            let s = s.clone();
            let fire = fire.clone();
            tokio::runtime::Handle::try_current().ok().map(|handle| {
                handle.spawn(async move {
                    s.aborted().await;
                    fire();
                })
            })
        });
        Ok(BrowserFileReservation {
            url: url.as_str().to_owned(),
            release_fn: slot,
            abort_listener: Mutex::new(abort_listener),
            abort_waiter: Mutex::new(abort_waiter),
        })
    }

    /// Attach or detach a tab consumer on navigation commit (`commitConsumer`).
    pub fn commit_consumer(self: &Arc<Self>, workspace_id: &str, consumer_id: &str, value: &str) {
        let origin = Url::parse(value).ok().map(|u| u.origin().ascii_serialization());
        let (prev, next) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let next = origin.as_deref().and_then(|orig| {
                guard
                    .leases
                    .values()
                    .find(|l| {
                        let g = l.lock().unwrap_or_else(|e| e.into_inner());
                        g.workspace_id == workspace_id && g.origin == orig && !g.revoked && !g.retiring
                    })
                    .cloned()
            });
            let prev = guard.consumers.get(consumer_id).cloned();
            if match (&prev, &next) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            } {
                return;
            }
            if let Some(n) = &next {
                guard.consumers.insert(consumer_id.to_owned(), Arc::clone(n));
            } else {
                guard.consumers.remove(consumer_id);
            }
            (prev, next)
        };
        if let Some(n) = next {
            let lid = {
                let mut g = n.lock().unwrap_or_else(|e| e.into_inner());
                g.consumers.insert(consumer_id.to_owned());
                g.id.clone()
            };
            self.emit(&lid, "attached", "navigation_committed");
        }
        if let Some(p) = prev {
            let lid = {
                let mut g = p.lock().unwrap_or_else(|e| e.into_inner());
                g.consumers.remove(consumer_id);
                g.id.clone()
            };
            self.emit(&lid, "released", "navigation_away");
            self.maybe_close(&p, "last_consumer");
        }
    }

    /// Release a tab consumer on tab close (`releaseConsumer`).
    pub fn release_consumer(self: &Arc<Self>, consumer_id: &str) {
        let prev = self.inner.lock().unwrap_or_else(|e| e.into_inner()).consumers.remove(consumer_id);
        if let Some(p) = prev {
            let lid = {
                let mut g = p.lock().unwrap_or_else(|e| e.into_inner());
                g.consumers.remove(consumer_id);
                g.id.clone()
            };
            self.emit(&lid, "released", "consumer_closed");
            self.maybe_close(&p, "last_consumer");
        }
    }

    /// NOTE O-browser13: installs (or clears) the acquisition-race seam awaited inside [`Self::open`]
    /// (tests only).
    pub fn set_before_acquire_for_tests(&self, hook: Option<BeforeReadHook>) {
        *self.before_acquire.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    /// Close all active leases for `workspace_id` (`closeForWorkspace`).
    pub fn close_for_workspace(self: &Arc<Self>, workspace_id: &str) {
        let leases: Vec<Arc<Mutex<Lease>>> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            *guard.epochs.entry(workspace_id.to_owned()).or_insert(0) += 1;
            guard
                .leases
                .values()
                .filter(|l| l.lock().unwrap_or_else(|e| e.into_inner()).workspace_id == workspace_id)
                .cloned()
                .collect()
        };
        for lease in leases {
            self.close_lease(&lease, "workspace_closed", false);
        }
    }

    /// Shut down every active preview server (`shutdown`).
    pub fn shutdown(self: &Arc<Self>) {
        let leases: Vec<Arc<Mutex<Lease>>> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.stopped = true;
            guard.leases.values().cloned().collect()
        };
        for lease in leases {
            self.close_lease(&lease, "shutdown", false);
        }
    }

    fn maybe_close(self: &Arc<Self>, lease: &Arc<Mutex<Lease>>, reason: &str) {
        let empty = {
            let g = lease.lock().unwrap_or_else(|e| e.into_inner());
            g.reservations.is_empty() && g.consumers.is_empty()
        };
        if empty {
            self.close_lease(lease, reason, true);
        }
    }

    /// `closeLease(lease, reason, drain)`: stop listening at once; a draining close lets admitted
    /// readers finish (up to 5 s), a revoking close drops every connection now.
    fn close_lease(self: &Arc<Self>, lease: &Arc<Mutex<Lease>>, reason: &str, drain: bool) {
        let (id, key, origin, token, shutdown_tx, port, kill, connections, runtime) = {
            let mut l = lease.lock().unwrap_or_else(|e| e.into_inner());
            if !drain {
                l.revoked = true;
            }
            if l.closing {
                if !drain {
                    l.kill.cancel();
                }
                return;
            }
            l.closing = true;
            l.retiring = true;
            l.consumers.clear();
            (
                l.id.clone(),
                l.key.clone(),
                l.origin.clone(),
                l.token.clone(),
                l.shutdown_tx.take(),
                l.port.take(),
                l.kill.clone(),
                Arc::clone(&l.connections),
                l.runtime.clone(),
            )
        };
        drop(port);
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.leases.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, lease)) {
                guard.leases.remove(&key);
            }
            guard.grants_generation += 1;
            guard.consumers.retain(|_, v| !Arc::ptr_eq(v, lease));
            if !guard.retired_origins.contains(&origin) {
                guard.retired_origins.push(origin);
            }
            if guard.retired_origins.len() > 256 {
                guard.retired_origins.remove(0);
            }
            let expires = aiden_core::Clock::monotonic(&self.clock) + Duration::from_secs(600);
            guard.retired_tokens.retain(|(t, _)| t != &token);
            guard.retired_tokens.push((token, expires));
            if guard.retired_tokens.len() > 64 {
                guard.retired_tokens.remove(0);
            }
        }
        if let Some(tx) = shutdown_tx {
            let _ignored = tx.send(());
        }
        if !drain {
            kill.cancel();
        }
        let svc = Arc::clone(self);
        let lease = Arc::clone(lease);
        let reason = reason.to_owned();
        let grace = if drain { Duration::from_secs(5) } else { Duration::from_millis(100) };
        runtime.spawn(async move {
            let drained = async {
                loop {
                    let idle = connections.idle.notified();
                    if connections.count.load(Ordering::SeqCst) == 0 {
                        break;
                    }
                    idle.await;
                }
            };
            if tokio::time::timeout(grace, drained).await.is_err() {
                kill.cancel();
            }
            lease.lock().unwrap_or_else(|e| e.into_inner()).revoked = true;
            svc.emit(&id, "closed", &reason);
        });
    }

    fn validate_lease(&self, lease: &Arc<Mutex<Lease>>) -> Result<(), FilePreviewError> {
        let stopped = self.inner.lock().unwrap_or_else(|e| e.into_inner()).stopped;
        let (ws_id, expected_ws_root, revoked) = {
            let l = lease.lock().unwrap_or_else(|e| e.into_inner());
            (l.workspace_id.clone(), l.workspace_root.clone(), l.revoked)
        };
        if revoked || stopped {
            return Err(FilePreviewError::new(StatusCode::FORBIDDEN, "This browser preview was closed."));
        }
        let current = match self.resolve_root(&ws_id) {
            Ok(r) => r,
            Err(e) => {
                lease.lock().unwrap_or_else(|e| e.into_inner()).revoked = true;
                return Err(e);
            }
        };
        if current != expected_ws_root {
            lease.lock().unwrap_or_else(|e| e.into_inner()).revoked = true;
            return Err(FilePreviewError::new(
                StatusCode::FORBIDDEN,
                "The workspace folder changed. Open the file again.",
            ));
        }
        let stopped = self.inner.lock().unwrap_or_else(|e| e.into_inner()).stopped;
        if stopped || lease.lock().unwrap_or_else(|e| e.into_inner()).revoked {
            return Err(FilePreviewError::new(StatusCode::FORBIDDEN, "This browser preview was closed."));
        }
        Ok(())
    }

    fn inspect_lease_file(
        lease: &Arc<Mutex<Lease>>,
        relative: &str,
    ) -> Result<(PathBuf, std::fs::Metadata, &'static str, Option<SourceFingerprint>), FilePreviewError> {
        let (root, grant) = {
            let l = lease.lock().unwrap_or_else(|e| e.into_inner());
            let g = l.files.get(relative).cloned().ok_or_else(|| {
                FilePreviewError::new(StatusCode::NOT_FOUND, "This asset was not included in the approved file grant.")
            })?;
            (l.root.clone(), g)
        };
        let (canon, meta, mime) = Self::inspect_file(&root, relative)?;
        let conf_canon = std::fs::canonicalize(&grant.configured).map_err(|_| {
            FilePreviewError::new(StatusCode::CONFLICT, "The approved file identity changed. Open the file again.")
        })?;
        let source_mismatch =
            grant.source.as_ref().is_some_and(|s| meta.len() != s.size || mtime_ns(&meta) != s.mtime_ns);
        if canon != grant.canonical
            || meta.dev() != grant.device
            || meta.ino() != grant.inode
            || source_mismatch
            || conf_canon != grant.canonical
        {
            return Err(FilePreviewError::new(
                StatusCode::CONFLICT,
                "The approved file identity changed. Open the file again.",
            ));
        }
        Ok((canon, meta, mime, grant.source))
    }

    async fn create_lease(
        self: &Arc<Self>,
        workspace_id: &str,
        details: &PreparedDetails,
    ) -> Result<Arc<Mutex<Lease>>, String> {
        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let port = aiden_mcp_oauth::loopback::register_listening_port(addr.port());
        let host = format!("127.0.0.1:{}", addr.port());
        let origin = format!("http://{host}");
        let id = random_hex(12);
        let token = random_token();
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let kill = CancellationToken::new();
        let connections = Arc::new(Connections::default());

        let lease = Arc::new(Mutex::new(Lease {
            id: id.clone(),
            key: details.key.clone(),
            workspace_id: workspace_id.to_owned(),
            workspace_root: details.workspace_root.clone(),
            root: details.root.clone(),
            files: details.files.clone(),
            origin,
            host,
            token,
            revoked: false,
            retiring: false,
            reservations: HashSet::new(),
            consumers: HashSet::new(),
            shutdown_tx: Some(shutdown_tx),
            closing: false,
            kill: kill.clone(),
            connections: Arc::clone(&connections),
            port: Some(port),
            runtime: tokio::runtime::Handle::current(),
        }));
        self.emit(&id, "created", "exact_grant");

        let svc = Arc::clone(self);
        let lease_for_task = Arc::clone(&lease);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => {
                        let Ok((stream, peer)) = accepted else { break };
                        let svc_c = Arc::clone(&svc);
                        let lease_c = Arc::clone(&lease_for_task);
                        let kill_c = kill.clone();
                        let conns = Arc::clone(&connections);
                        conns.count.fetch_add(1, Ordering::SeqCst);
                        tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let service = service_fn(move |req: Request<Incoming>| {
                                let svc_r = Arc::clone(&svc_c);
                                let lease_r = Arc::clone(&lease_c);
                                async move { Ok::<_, std::convert::Infallible>(svc_r.handle_request(lease_r, req, peer).await) }
                            });
                            let connection = http1::Builder::new()
                                .keep_alive(false)
                                .timer(hyper_util::rt::TokioTimer::new())
                                .header_read_timeout(Duration::from_secs(10))
                                .serve_connection(io, service);
                            tokio::select! {
                                _ = connection => {}
                                () = kill_c.cancelled() => {}
                            }
                            if conns.count.fetch_sub(1, Ordering::SeqCst) == 1 {
                                conns.idle.notify_waiters();
                            }
                        });
                    }
                }
            }
        });

        Ok(lease)
    }

    async fn handle_request(
        self: &Arc<Self>,
        lease: Arc<Mutex<Lease>>,
        req: Request<Incoming>,
        peer: SocketAddr,
    ) -> Response<Full<Bytes>> {
        let is_head = req.method() == Method::HEAD;
        let response = match self.serve_inner(&lease, &req, peer).await {
            Ok(resp) => resp,
            Err((err, content_range)) => {
                let mut builder = Response::builder()
                    .status(err.status)
                    .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                    .header(header::CACHE_CONTROL, "no-store")
                    .header("X-Content-Type-Options", "nosniff");
                if err.status == StatusCode::METHOD_NOT_ALLOWED {
                    builder = builder.header(header::ALLOW, "GET, HEAD");
                }
                if let Some(cr) = content_range {
                    builder = builder.header(header::CONTENT_RANGE, cr);
                }
                let body = if is_head { Bytes::new() } else { Bytes::from(err.message) };
                builder.body(Full::new(body)).unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
            }
        };
        let (revoked, closing) = {
            let l = lease.lock().unwrap_or_else(|e| e.into_inner());
            (l.revoked, l.closing)
        };
        if revoked && !closing {
            self.close_lease(&lease, "authority_revoked", true);
        }
        response
    }

    async fn serve_inner(
        self: &Arc<Self>,
        lease: &Arc<Mutex<Lease>>,
        req: &Request<Incoming>,
        peer: SocketAddr,
    ) -> Result<Response<Full<Bytes>>, (FilePreviewError, Option<String>)> {
        let (retiring, host, origin, token) = {
            let l = lease.lock().unwrap_or_else(|e| e.into_inner());
            (l.retiring, l.host.clone(), l.origin.clone(), l.token.clone())
        };
        if retiring {
            return Err((FilePreviewError::new(StatusCode::FORBIDDEN, "This browser preview was closed."), None));
        }
        if req.method() != Method::GET && req.method() != Method::HEAD {
            return Err((
                FilePreviewError::new(StatusCode::METHOD_NOT_ALLOWED, "Only read requests are available."),
                None,
            ));
        }
        let host_headers: Vec<&str> =
            req.headers().get_all(header::HOST).iter().filter_map(|v| v.to_str().ok()).collect();
        if host_headers.len() != 1 || host_headers[0] != host || !peer.ip().is_loopback() {
            return Err((FilePreviewError::new(StatusCode::FORBIDDEN, "Invalid preview host."), None));
        }
        let raw_uri = req.uri().to_string();
        let parsed = Url::parse(&format!("{origin}{raw_uri}"))
            .map_err(|_| (FilePreviewError::new(StatusCode::NOT_FOUND, "Invalid preview path."), None))?;
        let tokens: Vec<String> =
            parsed.query_pairs().filter(|(k, _)| k == CAPABILITY_QUERY).map(|(_, v)| v.into_owned()).collect();
        let token_access = tokens.len() == 1 && equal_secret(Some(&tokens[0]), &token);
        let auth_hdr = req.headers().get(BROWSER_PREVIEW_AUTH_HEADER).and_then(|v| v.to_str().ok());
        let observer = self.inner.lock().unwrap_or_else(|e| e.into_inner()).request_observer.clone();
        if let Some(observer) = observer {
            observer(parsed.as_str(), auth_hdr.is_some());
        }
        let header_access = equal_secret(auth_hdr, &token);
        if (!tokens.is_empty() && !token_access) || (!token_access && !header_access) {
            return Err((
                FilePreviewError::new(StatusCode::FORBIDDEN, "This browser preview requires its private access URL."),
                None,
            ));
        }
        if let Some(req_origin) = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok())
            && !req_origin.is_empty()
            && req_origin != origin
        {
            return Err((
                FilePreviewError::new(StatusCode::FORBIDDEN, "Cross-origin preview requests are unavailable."),
                None,
            ));
        }
        if !token_access
            && let Some(site) = req.headers().get("sec-fetch-site").and_then(|v| v.to_str().ok())
            && !site.is_empty()
            && site != "same-origin"
            && site != "none"
        {
            return Err((
                FilePreviewError::new(StatusCode::FORBIDDEN, "Cross-origin preview requests are unavailable."),
                None,
            ));
        }
        let relative = request_segments(&raw_uri).map_err(|e| (e, None))?.join("/");
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.active_reads >= MAX_CONCURRENT_READS {
                return Err((
                    FilePreviewError::new(StatusCode::SERVICE_UNAVAILABLE, "This browser preview is busy. Try again."),
                    None,
                ));
            }
            g.active_reads += 1;
        }
        struct ReadGuard(Arc<Mutex<ServiceInner>>);
        impl Drop for ReadGuard {
            fn drop(&mut self) {
                let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
                g.active_reads = g.active_reads.saturating_sub(1);
            }
        }
        let _rg = ReadGuard(Arc::clone(&self.inner));
        let changed = || (FilePreviewError::new(StatusCode::CONFLICT, "The preview file changed. Reload it."), None);

        self.validate_lease(lease).map_err(|e| (e, None))?;
        let (canon, expected_meta, mime, source_fp) =
            Self::inspect_lease_file(lease, &relative).map_err(|e| (e, None))?;
        let mut file =
            OpenOptions::new().read(true).custom_flags(libc_o_nofollow()).open(&canon).map_err(|_| changed())?;
        let before = file.metadata().map_err(|_| changed())?;
        if !before.is_file()
            || before.dev() != expected_meta.dev()
            || before.ino() != expected_meta.ino()
            || before.len() != expected_meta.len()
            || mtime_ns(&before) != mtime_ns(&expected_meta)
        {
            return Err(changed());
        }
        if let Some(hook) = &self.options.before_read {
            hook().await;
        }
        self.validate_lease(lease).map_err(|e| (e, None))?;
        let (cur_canon, cur_meta, _, _) = Self::inspect_lease_file(lease, &relative).map_err(|e| (e, None))?;
        if cur_canon != canon || cur_meta.dev() != before.dev() || cur_meta.ino() != before.ino() {
            return Err(changed());
        }
        let range_hdr = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok());
        let (start, end, partial) =
            parse_byte_range(range_hdr, before.len()).map_err(|e| (e, Some(format!("bytes */{}", before.len()))))?;
        let length = if before.len() == 0 { 0 } else { end - start + 1 };

        let body = if req.method() == Method::HEAD {
            Bytes::new()
        } else if let Some(fp) = &source_fp {
            let mut full = vec![0u8; before.len() as usize];
            file.read_exact(&mut full).map_err(|_| {
                (FilePreviewError::new(StatusCode::CONFLICT, "The preview source changed. Open it again."), None)
            })?;
            let digest: String = Sha256::digest(&full).iter().map(|b| format!("{b:02x}")).collect();
            if digest != fp.digest {
                return Err((
                    FilePreviewError::new(
                        StatusCode::CONFLICT,
                        "The discovered preview source changed. Open it again.",
                    ),
                    None,
                ));
            }
            if before.len() == 0 { Bytes::new() } else { Bytes::copy_from_slice(&full[start as usize..=end as usize]) }
        } else {
            let stopped = self.inner.lock().unwrap_or_else(|e| e.into_inner()).stopped;
            if stopped || lease.lock().unwrap_or_else(|e| e.into_inner()).revoked {
                return Err((FilePreviewError::new(StatusCode::FORBIDDEN, "This browser preview was closed."), None));
            }
            let mut buf = vec![0u8; length as usize];
            if length > 0 {
                file.seek(SeekFrom::Start(start)).map_err(|_| changed())?;
                file.read_exact(&mut buf).map_err(|_| changed())?;
            }
            Bytes::from(buf)
        };

        let after = file.metadata().map_err(|_| changed())?;
        self.validate_lease(lease).map_err(|e| (e, None))?;
        let (final_canon, final_meta, _, _) = Self::inspect_lease_file(lease, &relative).map_err(|e| (e, None))?;
        if after.len() != before.len()
            || mtime_ns(&after) != mtime_ns(&before)
            || final_canon != canon
            || final_meta.dev() != before.dev()
            || final_meta.ino() != before.ino()
        {
            return Err(changed());
        }

        let mut builder = Response::builder()
            .status(if partial { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
            .header(header::CONTENT_TYPE, mime)
            .header(header::CONTENT_LENGTH, length.to_string())
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CACHE_CONTROL, "no-store")
            .header("X-Content-Type-Options", "nosniff")
            .header("Referrer-Policy", "no-referrer")
            .header("Cross-Origin-Resource-Policy", "same-origin")
            .header("Content-Security-Policy", "frame-ancestors 'self'");
        if partial {
            builder = builder.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{}", before.len()));
        }
        builder
            .body(Full::new(body))
            .map_err(|e| (FilePreviewError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()), None))
    }
}

fn verify_source_fingerprint(file: &ExactFileIdentity, fp: &SourceFingerprint) -> Result<(), FilePreviewError> {
    let mut handle =
        OpenOptions::new().read(true).custom_flags(libc_o_nofollow()).open(&file.canonical).map_err(|_| {
            FilePreviewError::new(StatusCode::CONFLICT, "The discovered preview source changed. Open it again.")
        })?;
    let before = handle.metadata().map_err(|_| {
        FilePreviewError::new(StatusCode::CONFLICT, "The discovered preview source changed. Open it again.")
    })?;
    if before.dev() != file.device
        || before.ino() != file.inode
        || before.len() != fp.size
        || mtime_ns(&before) != fp.mtime_ns
    {
        return Err(FilePreviewError::new(
            StatusCode::CONFLICT,
            "The discovered preview source changed. Open it again.",
        ));
    }
    let mut content = vec![0u8; before.len() as usize];
    handle
        .read_exact(&mut content)
        .map_err(|_| FilePreviewError::new(StatusCode::CONFLICT, "The preview source changed. Open it again."))?;
    let after = handle.metadata().map_err(|_| {
        FilePreviewError::new(StatusCode::CONFLICT, "The discovered preview source changed. Open it again.")
    })?;
    let digest: String = Sha256::digest(&content).iter().map(|b| format!("{b:02x}")).collect();
    if after.len() != before.len() || mtime_ns(&after) != mtime_ns(&before) || digest != fp.digest {
        return Err(FilePreviewError::new(
            StatusCode::CONFLICT,
            "The discovered preview source changed. Open it again.",
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn libc_o_nofollow() -> i32 {
    0x0100
}

#[cfg(target_os = "linux")]
fn libc_o_nofollow() -> i32 {
    0x20000
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn libc_o_nofollow() -> i32 {
    0
}
