//! Pure live-frame network policy and response header rewriting
//! (`main/services/design-canvas/app-frames/app-network-policy.ts`).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, SystemClock};
use indexmap::IndexMap;
use url::Url;

/// The parts of a frame the policy reads. Any read may fail (a destroyed frame).
pub trait AppFrameRef: Send + Sync {
    /// Chromium frame tree node id.
    fn frame_tree_node_id(&self) -> Result<i64, String>;
    /// Parent frame, if any.
    fn parent(&self) -> Result<Option<Arc<dyn AppFrameRef>>, String>;
    /// Current URL.
    fn url(&self) -> Result<String, String>;
    /// Current committed origin string.
    fn origin(&self) -> Result<String, String>;
    /// Whether this is the main window's main frame.
    fn is_main_frame(&self) -> Result<bool, String>;
}

/// Incoming network request evaluated by [`decide_app_request`].
#[derive(Clone)]
pub struct AppRequest {
    /// Target URL.
    pub url: String,
    /// Originating frame, if any.
    pub frame: Option<Arc<dyn AppFrameRef>>,
    /// Initiator origin string, if any.
    pub initiator_origin: Option<String>,
    /// WebContents id, if any.
    pub web_contents_id: Option<i64>,
    /// Whether the request belongs to the current main window.
    pub in_main_window: bool,
}

/// Kind of app context assigned to a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppContextKind {
    /// Admitted registered app frame (or descendant).
    Registered,
    /// Main-window backstop (non-renderer loopback, broken chain, or destroyed frame).
    Backstop,
}

/// Audited allowlist rule for initiator-less frameless requests (D4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FramelessAllowRule {
    /// Normalized URL prefix match against `parsed.as_str()`.
    Prefix(String),
    /// Dot-prefixed HTTPS host suffix + normalized path prefix, default port, no credentials.
    HttpsHostSuffix {
        /// Dot-prefixed hostname suffix (e.g. `".gvt1.com"`).
        https_host_suffix: String,
        /// Leading path prefix (e.g. `"/edgedl/chrome/dict/"`).
        path_prefix: String,
    },
}

/// Policy verdict for a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppVerdict {
    /// Request permitted under the app rule.
    Allow,
    /// Request cancelled.
    Cancel,
    /// Request outside app context; left untouched.
    Untouched,
}

impl AppVerdict {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Cancel => "cancel",
            Self::Untouched => "untouched",
        }
    }
}

/// Why a request was decided under the app rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppDecisionContext {
    /// Registered app frame (or descendant).
    Registered,
    /// Main-window backstop.
    Backstop,
    /// Export / inspect hidden window.
    Export,
    /// Frameless request from an app/loopback/opaque initiator.
    FramelessApp,
    /// Frameless request with no initiator to an unlisted external host.
    FramelessUnknown,
}

impl AppDecisionContext {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Registered => "registered",
            Self::Backstop => "backstop",
            Self::Export => "export",
            Self::FramelessApp => "frameless-app",
            Self::FramelessUnknown => "frameless-unknown",
        }
    }
}

/// Detailed decision returned by [`decide_app_request`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDecision {
    /// Policy verdict.
    pub verdict: AppVerdict,
    /// App context classification, if any.
    pub context: Option<AppDecisionContext>,
    /// `host` for http(s)/ws(s), else the scheme; never a path or query.
    pub target: String,
    /// Whether the cancel came from the 1 s cancel cache.
    pub cached: bool,
}

/// Context trait queried by [`decide_app_request`].
pub trait AppPolicyContext: Send + Sync {
    /// Classify `frame` as app context. May return `Err` if frame lookup throws (fails closed).
    fn app_context(
        &self,
        frame: Option<&dyn AppFrameRef>,
        in_main_window: bool,
    ) -> Result<Option<AppContextKind>, String>;
    /// Whether `origin` is a running or session-restricted app origin.
    fn is_app_origin(&self, origin: &str) -> bool;
    /// Whether `web_contents_id` belongs to an active hidden export/inspect window.
    fn is_export_contents(&self, web_contents_id: i64) -> bool;
    /// `"file://"` in packaged builds, or the dev origin `http://127.0.0.1:4143`.
    fn renderer_origin(&self) -> &str;
    /// Aiden's own loopback ports (debug floor, inspector, renderer, registered services).
    fn own_ports(&self) -> HashSet<u16>;
    /// Audited allowlist rules for initiator-less frameless requests.
    fn frameless(&self) -> &[FramelessAllowRule];
    /// Optional 1 s cancel-only cache.
    fn cache(&self) -> Option<&AppCancelCache> {
        None
    }
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

fn is_network_scheme(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "ws" | "wss")
}

fn port_of(url: &Url) -> u16 {
    if let Some(p) = url.port() {
        return p;
    }
    match url.scheme() {
        "https" | "wss" => 443,
        _ => 80,
    }
}

fn loopback_parsed(url: &Url, own_ports: &HashSet<u16>) -> bool {
    if url.scheme() != "http" && url.scheme() != "ws" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if !is_loopback_host(host) {
        return false;
    }
    !own_ports.contains(&port_of(url))
}

/// Loopback for an app frame: WHATWG-parsed `http:` or `ws:` URL whose host is
/// `localhost`, `127.0.0.1`, or `[::1]` on a port not in `own_ports`.
pub fn is_app_loopback(raw_url: &str, own_ports: &HashSet<u16>) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    loopback_parsed(&parsed, own_ports)
}

/// A loopback `http:` origin (any port), as a frame's committed origin or initiator reads.
pub fn is_loopback_http_origin(origin: &str) -> bool {
    let Ok(parsed) = Url::parse(origin) else {
        return false;
    };
    parsed.scheme() == "http" && parsed.host_str().is_some_and(is_loopback_host)
}

/// Helper: serialize a URL's origin matching WHATWG `new URL(url).origin`, returning `None` for opaque origins.
pub fn url_origin_non_opaque(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url).ok()?;
    let origin = parsed.origin().ascii_serialization();
    if origin == "null" { None } else { Some(origin) }
}

fn target_of(parsed: Option<&Url>, raw: &str) -> String {
    let Some(parsed) = parsed else {
        if let Some(colon) = raw.find(':')
            && colon > 0
            && colon < 32
        {
            return raw[..colon].to_ascii_lowercase();
        }
        return "unknown".to_owned();
    };
    if is_network_scheme(parsed.scheme()) {
        return parsed.host_str().filter(|h| !h.is_empty()).unwrap_or(parsed.scheme()).to_owned();
    }
    parsed.scheme().to_owned()
}

fn app_rule(parsed: Option<&Url>, own_ports: &HashSet<u16>) -> AppVerdict {
    let Some(parsed) = parsed else {
        return AppVerdict::Cancel;
    };
    match parsed.scheme() {
        "data" => AppVerdict::Allow,
        "about" => {
            if parsed.as_str() == "about:blank" || parsed.as_str() == "about:srcdoc" {
                AppVerdict::Allow
            } else {
                AppVerdict::Cancel
            }
        }
        "blob" => {
            let Ok(inner) = Url::parse(parsed.path()) else {
                return AppVerdict::Cancel;
            };
            if inner.scheme() == "http" && loopback_parsed(&inner, own_ports) {
                AppVerdict::Allow
            } else {
                AppVerdict::Cancel
            }
        }
        _ => {
            if loopback_parsed(parsed, own_ports) {
                AppVerdict::Allow
            } else {
                AppVerdict::Cancel
            }
        }
    }
}

fn cache_key(scope: &str, parsed: Option<&Url>) -> Option<String> {
    let parsed = parsed?;
    if parsed.scheme() == "blob" || parsed.scheme() == "about" {
        return None;
    }
    let host = parsed.host_str().unwrap_or("");
    let port = parsed.port().map_or_else(String::new, |p| p.to_string());
    Some(format!("{scope}|{}:|{host}|{port}", parsed.scheme()))
}

fn matches_frameless_rule(parsed: &Url, rule: &FramelessAllowRule) -> bool {
    match rule {
        FramelessAllowRule::Prefix(prefix) => parsed.as_str().starts_with(prefix),
        FramelessAllowRule::HttpsHostSuffix { https_host_suffix, path_prefix } => {
            let Some(host) = parsed.host_str() else {
                return false;
            };
            parsed.scheme() == "https"
                && parsed.port().is_none()
                && parsed.username().is_empty()
                && parsed.password().is_none()
                && host.ends_with(https_host_suffix.as_str())
                && host.len() > https_host_suffix.len()
                && parsed.path().starts_with(path_prefix.as_str())
        }
    }
}

/// Evaluate a network request under the live app frame policy (D3, D4).
pub fn decide_app_request(request: &AppRequest, context: &dyn AppPolicyContext) -> AppDecision {
    let parsed = Url::parse(&request.url).ok();
    let target = target_of(parsed.as_ref(), &request.url);

    // Export windows: everything in them is app context (D18).
    if let Some(wc_id) = request.web_contents_id
        && context.is_export_contents(wc_id)
    {
        let key = cache_key(&format!("c{wc_id}"), parsed.as_ref());
        if let Some(ref k) = key
            && context.cache().is_some_and(|c| c.has(k))
        {
            return AppDecision {
                verdict: AppVerdict::Cancel,
                context: Some(AppDecisionContext::Export),
                target,
                cached: true,
            };
        }
        let own_ports = context.own_ports();
        let verdict = app_rule(parsed.as_ref(), &own_ports);
        if verdict == AppVerdict::Cancel
            && let Some(ref k) = key
            && let Some(cache) = context.cache()
        {
            cache.add(k.clone());
        }
        return AppDecision { verdict, context: Some(AppDecisionContext::Export), target, cached: false };
    }

    if let Some(ref frame) = request.frame {
        let id = frame.frame_tree_node_id().ok();
        let key = id.and_then(|fid| cache_key(&format!("f{fid}"), parsed.as_ref()));
        if let Some(ref k) = key
            && context.cache().is_some_and(|c| c.has(k))
        {
            return AppDecision {
                verdict: AppVerdict::Cancel,
                context: Some(AppDecisionContext::Registered),
                target,
                cached: true,
            };
        }
        let kind = match context.app_context(Some(frame.as_ref()), request.in_main_window) {
            Ok(k) => k,
            Err(_) => {
                return AppDecision {
                    verdict: AppVerdict::Cancel,
                    context: Some(AppDecisionContext::Backstop),
                    target,
                    cached: false,
                };
            }
        };
        let Some(kind) = kind else {
            return AppDecision { verdict: AppVerdict::Untouched, context: None, target, cached: false };
        };
        let own_ports = context.own_ports();
        let verdict = app_rule(parsed.as_ref(), &own_ports);
        if verdict == AppVerdict::Cancel
            && let Some(ref k) = key
            && let Some(cache) = context.cache()
        {
            cache.add(k.clone());
        }
        let ctx = match kind {
            AppContextKind::Registered => AppDecisionContext::Registered,
            AppContextKind::Backstop => AppDecisionContext::Backstop,
        };
        return AppDecision { verdict, context: Some(ctx), target, cached: false };
    }

    // Frameless (D4).
    let initiator = request.initiator_origin.as_deref();
    let renderer_origin = context.renderer_origin();
    let from_aiden = initiator.is_none() || initiator == Some("") || initiator == Some(renderer_origin);
    if !from_aiden
        && let Some(init) = initiator
        && (init == "null" || context.is_app_origin(init) || is_loopback_http_origin(init))
    {
        let own_ports = context.own_ports();
        return AppDecision {
            verdict: app_rule(parsed.as_ref(), &own_ports),
            context: Some(AppDecisionContext::FramelessApp),
            target,
            cached: false,
        };
    }

    let Some(parsed_url) = parsed.as_ref() else {
        if !from_aiden {
            return AppDecision {
                verdict: AppVerdict::Cancel,
                context: Some(AppDecisionContext::FramelessApp),
                target,
                cached: false,
            };
        }
        return AppDecision { verdict: AppVerdict::Untouched, context: None, target, cached: false };
    };
    if !is_network_scheme(parsed_url.scheme()) {
        return AppDecision { verdict: AppVerdict::Untouched, context: None, target, cached: false };
    }
    if initiator.is_some_and(|i| !i.is_empty()) {
        return AppDecision { verdict: AppVerdict::Untouched, context: None, target, cached: false };
    }
    if parsed_url.host_str().is_some_and(is_loopback_host) {
        return AppDecision { verdict: AppVerdict::Untouched, context: None, target, cached: false };
    }
    if context.frameless().iter().any(|rule| matches_frameless_rule(parsed_url, rule)) {
        return AppDecision { verdict: AppVerdict::Untouched, context: None, target, cached: false };
    }
    AppDecision {
        verdict: AppVerdict::Cancel,
        context: Some(AppDecisionContext::FramelessUnknown),
        target,
        cached: false,
    }
}

/// Convenience wrapper returning only the [`AppVerdict`].
pub fn app_request_verdict(request: &AppRequest, context: &dyn AppPolicyContext) -> AppVerdict {
    decide_app_request(request, context).verdict
}

/// Cancel-only 1-second cache keyed by frame (or export contents), scheme, host, and port (D3).
pub struct AppCancelCache {
    entries: Mutex<IndexMap<String, i64>>,
    ttl_ms: i64,
    max: usize,
    clock: Arc<dyn Clock>,
}

impl Default for AppCancelCache {
    fn default() -> Self {
        Self::new(Arc::new(SystemClock::new()), 1000, 4096)
    }
}

impl AppCancelCache {
    /// Construct a cancel cache with custom clock, TTL, and capacity.
    pub fn new(clock: Arc<dyn Clock>, ttl_ms: i64, max: usize) -> Self {
        Self { entries: Mutex::new(IndexMap::new()), ttl_ms, max, clock }
    }

    /// Check whether `key` is cached and unexpired.
    pub fn has(&self, key: &str) -> bool {
        let now = self.clock.now_ms();
        let mut entries = match self.entries.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let Some(&at) = entries.get(key) else {
            return false;
        };
        if now - at >= self.ttl_ms {
            entries.shift_remove(key);
            return false;
        }
        true
    }

    /// Record a cancelled key at the current time.
    pub fn add(&self, key: String) {
        let now = self.clock.now_ms();
        let mut entries = match self.entries.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if entries.len() >= self.max {
            entries.shift_remove_index(0);
        }
        entries.shift_remove(&key);
        entries.insert(key, now);
    }
}

// ---- Response headers (D7) ----

/// Added `connect-src` for app-context documents and workers (S71).
pub const APP_CONNECT_SRC: &str =
    "connect-src 'self' http://localhost:* http://127.0.0.1:* ws://localhost:* ws://127.0.0.1:* data: blob:";

/// The export window's top-level sandbox CSP (D18).
pub const APP_EXPORT_SANDBOX_CSP: &str = "sandbox allow-scripts allow-same-origin allow-forms";

fn is_reporting_header(lower: &str) -> bool {
    matches!(lower, "report-to" | "nel" | "reporting-endpoints")
}

fn is_document_type(resource_type: &str) -> bool {
    matches!(resource_type, "mainFrame" | "subFrame" | "script" | "other")
}

fn is_samesite_attr(attr: &str) -> bool {
    let lower = attr.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("samesite") else {
        return false;
    };
    let trimmed = rest.trim_start();
    trimmed.is_empty() || trimmed.starts_with('=')
}

/// Rewrite a `Set-Cookie` header value with `SameSite=None` and `Secure`, keeping all other attributes (S4).
pub fn app_set_cookie(value: &str) -> String {
    let mut parts = value.split(';').map(str::trim);
    let pair = parts.next().unwrap_or("");
    let kept: Vec<&str> = parts.filter(|attr| !attr.is_empty() && !is_samesite_attr(attr)).collect();
    let has_secure = kept.iter().any(|attr| attr.eq_ignore_ascii_case("secure"));
    let mut out = Vec::with_capacity(kept.len() + 3);
    out.push(pair);
    out.extend(kept);
    out.push("SameSite=None");
    if !has_secure {
        out.push("Secure");
    }
    out.join("; ")
}

fn without_frame_ancestors(value: &str) -> String {
    value
        .split(',')
        .map(|policy| {
            policy
                .split(';')
                .map(str::trim)
                .filter(|directive| {
                    if directive.is_empty() {
                        return false;
                    }
                    let first = directive.split_whitespace().next().unwrap_or("");
                    !first.eq_ignore_ascii_case("frame-ancestors")
                })
                .collect::<Vec<_>>()
                .join("; ")
        })
        .filter(|policy| !policy.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Classification of an app-context response for [`app_response_headers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppResponseKind<'a> {
    /// Whether the response came from an app origin.
    pub app_origin: bool,
    /// Electron resource type (e.g. `"subFrame"`, `"mainFrame"`, `"xhr"`, `"image"`).
    pub resource_type: &'a str,
    /// Whether this is an export window's main frame.
    pub export_main_frame: bool,
}

/// Rewrite response headers for an app-context response (D7).
pub fn app_response_headers(
    headers: &IndexMap<String, Vec<String>>,
    kind: AppResponseKind<'_>,
) -> IndexMap<String, Vec<String>> {
    let mut out: IndexMap<String, Vec<String>> = IndexMap::new();
    let document = is_document_type(kind.resource_type) || kind.export_main_frame;
    let mut csp_key: Option<String> = None;

    for (name, values) in headers {
        let lower = name.to_ascii_lowercase();
        if is_reporting_header(&lower) {
            continue;
        }
        if document && lower == "x-dns-prefetch-control" {
            continue;
        }
        if kind.app_origin && lower == "x-frame-options" {
            continue;
        }
        if lower == "content-security-policy" {
            csp_key = Some(name.clone());
            let kept: Vec<String> = if kind.app_origin {
                values.iter().map(|v| without_frame_ancestors(v)).filter(|v| !v.is_empty()).collect()
            } else {
                values.clone()
            };
            if !kept.is_empty() {
                out.insert(name.clone(), kept);
            }
            continue;
        }
        if kind.app_origin && lower == "set-cookie" {
            out.insert(name.clone(), values.iter().map(|v| app_set_cookie(v)).collect());
            continue;
        }
        out.insert(name.clone(), values.clone());
    }

    let mut added: Vec<String> = Vec::new();
    if document {
        added.push(APP_CONNECT_SRC.to_owned());
    }
    if kind.export_main_frame {
        added.push(APP_EXPORT_SANDBOX_CSP.to_owned());
    }
    if !added.is_empty() {
        let key = csp_key.unwrap_or_else(|| "Content-Security-Policy".to_owned());
        out.entry(key).or_default().extend(added);
    }
    if document {
        out.insert("X-DNS-Prefetch-Control".to_owned(), vec!["off".to_owned()]);
    }
    out
}
