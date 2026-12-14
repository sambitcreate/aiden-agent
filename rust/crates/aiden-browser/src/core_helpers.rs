//! Core browser URL, viewport, identity-header, local-server, and action-queue primitives
//! (`main/services/browser/core.ts`).

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use regex::Regex;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Notify};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::link_routing::BrowserLinkOpening;
use crate::tools::BrowserAbortSignal;
use crate::types::{BrowserBounds, BrowserServer, BrowserViewport, BrowserViewportMode};

/// Maximum open browser tabs per workspace (`BROWSER_MAX_TABS`).
pub const BROWSER_MAX_TABS: usize = 24;
/// Maximum JSON byte size of an evaluated browser result (`BROWSER_MAX_RESULT_BYTES`).
pub const BROWSER_MAX_RESULT_BYTES: usize = 256_000;
/// Maximum local servers listed in the Browser empty state (`BROWSER_SERVERS_MAX`).
pub const BROWSER_SERVERS_MAX: usize = 12;

/// Reads the saved link preference, migrating the pre-`"ask"` `linkTarget`.
pub fn saved_link_opening(saved: &serde_json::Map<String, serde_json::Value>) -> BrowserLinkOpening {
    if let Some(raw) = saved.get("linkOpening").and_then(serde_json::Value::as_str) {
        match raw {
            "browser" => return BrowserLinkOpening::Browser,
            "external" => return BrowserLinkOpening::External,
            "ask" => return BrowserLinkOpening::Ask,
            _ => {}
        }
    }
    if saved.get("linkTarget").and_then(serde_json::Value::as_str) == Some("external") {
        BrowserLinkOpening::External
    } else {
        BrowserLinkOpening::Ask
    }
}

/// Validates a URL the user asked to open in the system browser (`externalUrl`).
pub fn external_url(value: &str) -> Result<String, String> {
    let refuse = || "This link can't be opened outside Aiden.".to_owned();
    if value.is_empty() || value.len() > 8_192 {
        return Err(refuse());
    }
    let parsed = Url::parse(value).map_err(|_| refuse())?;
    if parsed.scheme() == "mailto" {
        return Ok(parsed.as_str().to_owned());
    }
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(refuse());
    }
    Ok(parsed.as_str().to_owned())
}

/// [`external_url`] over an untyped IPC value: anything but a string is refused (`externalUrl(value: unknown)`).
pub fn external_url_value(value: &serde_json::Value) -> Result<String, String> {
    match value.as_str() {
        Some(text) => external_url(text),
        None => Err("This link can't be opened outside Aiden.".to_owned()),
    }
}

/// Whether two URLs normalize to the same browser page (`sameBrowserPage`).
pub fn same_browser_page(a: &str, b: &str) -> bool {
    match (Url::parse(a), Url::parse(b)) {
        (Ok(ua), Ok(ub)) => ua.as_str() == ub.as_str(),
        _ => false,
    }
}

/// Validates and normalizes a browser navigation URL (`browserUrl`).
pub fn browser_url(value: &str) -> Result<String, String> {
    static PATTERNS: std::sync::LazyLock<Option<(Regex, Regex, Regex)>> = std::sync::LazyLock::new(|| {
        Some((
            Regex::new(r"(?i)^[a-z][a-z\d+.-]*:").ok()?,
            Regex::new(r"^[^/?#]+:\d+(?:[/?#]|$)").ok()?,
            Regex::new(r"(?i)^(?:localhost|127(?:\.\d+){3}|\[::1\])(?::\d+)?(?:[/?#]|$)").ok()?,
        ))
    });
    let Some((explicit_re, host_port_re, loopback_re)) = PATTERNS.as_ref() else {
        return Err("Enter a valid browser URL.".to_owned());
    };
    if value.encode_utf16().count() > 8_192 {
        return Err("Enter a valid browser URL.".to_owned());
    }
    let input = value.trim();
    if input.is_empty() || input == "about:blank" {
        return Ok("about:blank".to_owned());
    }
    let explicit = explicit_re.is_match(input) && !host_port_re.is_match(input);
    let candidate = if explicit {
        input.to_owned()
    } else if loopback_re.is_match(input) {
        format!("http://{input}")
    } else {
        format!("https://{input}")
    };
    let parsed = Url::parse(&candidate).map_err(|_| "Enter a valid browser URL.".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Browser navigation requires an HTTP or HTTPS URL without embedded credentials.".to_owned());
    }
    Ok(parsed.as_str().to_owned())
}

/// Strips the ephemeral `__aiden_preview` capability query parameter from loopback preview URLs
/// (`browserDisplayUrl`).
pub fn browser_display_url(value: &str) -> String {
    if let Ok(mut parsed) = Url::parse(value)
        && parsed.scheme() == "http"
        && parsed.host_str() == Some("127.0.0.1")
        && parsed.query_pairs().any(|(k, _)| k == "__aiden_preview")
    {
        let retained: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| k != "__aiden_preview")
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if retained.is_empty() {
            parsed.set_query(None);
        } else {
            let mut pairs = parsed.query_pairs_mut();
            pairs.clear();
            for (k, v) in retained {
                pairs.append_pair(&k, &v);
            }
        }
        return parsed.as_str().to_owned();
    }
    value.to_owned()
}

/// Recursively strips `__aiden_preview` tokens from any string in a JSON value (`browserRedactPreviewUrls`).
pub fn browser_redact_preview_urls(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(s) if s.contains("__aiden_preview") => {
            serde_json::Value::String(browser_display_url(s))
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(browser_redact_preview_urls).collect())
        }
        serde_json::Value::Object(map) => {
            serde_json::Value::Object(map.iter().map(|(k, v)| (k.clone(), browser_redact_preview_urls(v))).collect())
        }
        other => other.clone(),
    }
}

/// Measured CSS pixel viewport (`width`, `height`), both positive safe integers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasuredViewport {
    /// Width in CSS pixels.
    pub width: u32,
    /// Height in CSS pixels.
    pub height: u32,
}

/// Validate measured CSS pixels without coercing page values (`browserMeasuredViewport`).
pub fn browser_measured_viewport(value: &serde_json::Value) -> Option<MeasuredViewport> {
    let obj = value.as_object()?;
    let w = obj.get("width")?.as_f64()?;
    let h = obj.get("height")?.as_f64()?;
    if !w.is_finite() || !h.is_finite() || w.fract() != 0.0 || h.fract() != 0.0 || w < 1.0 || h < 1.0 {
        return None;
    }
    if w > u32::MAX as f64 || h > u32::MAX as f64 {
        return None;
    }
    Some(MeasuredViewport { width: w as u32, height: h as u32 })
}

/// Tokenized fill-viewport measurement gate (`BrowserFillMeasurements`).
#[derive(Debug, Default)]
pub struct BrowserFillMeasurements {
    latest: u64,
}

impl BrowserFillMeasurements {
    /// Start a presentation pass; earlier tokens can no longer store.
    pub fn begin(&mut self) -> u64 {
        self.latest += 1;
        self.latest
    }

    /// Supersede every pass in flight without starting a new one.
    pub fn invalidate(&mut self) {
        self.latest += 1;
    }

    /// Store `measured` into `viewport` if `token` is still current and `viewport.mode == Fill`.
    pub fn store(&self, token: u64, viewport: &mut BrowserViewport, measured: &serde_json::Value) -> bool {
        let Some(size) = browser_measured_viewport(measured) else {
            return false;
        };
        if token != self.latest || viewport.mode != BrowserViewportMode::Fill {
            return false;
        }
        viewport.width = size.width;
        viewport.height = size.height;
        true
    }
}

/// Native slot bounds excluding responsive letterboxing (`browserPageCaptureBounds`).
pub fn browser_page_capture_bounds(slot_width: f64, slot_height: f64, viewport: &BrowserViewport) -> BrowserBounds {
    let responsive = viewport.mode == BrowserViewportMode::Responsive;
    let scale = if responsive {
        1.0_f64.min(slot_width / viewport.width as f64).min(slot_height / viewport.height as f64)
    } else {
        1.0
    };
    BrowserBounds {
        x: 0.0,
        y: 0.0,
        width: js_round(if responsive { viewport.width as f64 * scale } else { slot_width }).max(1.0),
        height: js_round(if responsive { viewport.height as f64 * scale } else { slot_height }).max(1.0),
    }
}

/// Map a CSS-pixel crop region onto native page capture coordinates (`browserCropBounds`).
pub fn browser_crop_bounds(
    region: BrowserBounds,
    page_width: f64,
    page_height: f64,
    mode: BrowserViewportMode,
    zoom: f64,
    measured: &serde_json::Value,
) -> Result<BrowserBounds, String> {
    let Some(viewport) = browser_measured_viewport(measured) else {
        return Err("The browser viewport cannot be measured safely. Try resizing the browser.".to_owned());
    };
    if !zoom.is_finite() || zoom <= 0.0 {
        return Err("The browser viewport cannot be measured safely. Try resizing the browser.".to_owned());
    }
    let scale_x = if mode == BrowserViewportMode::Fill { zoom } else { page_width / viewport.width as f64 };
    let scale_y = if mode == BrowserViewportMode::Fill { zoom } else { page_height / viewport.height as f64 };
    let x = js_round(region.x * scale_x).max(0.0);
    let y = js_round(region.y * scale_y).max(0.0);
    let width = js_round(region.width * scale_x).min(page_width - x);
    let height = js_round(region.height * scale_y).min(page_height - y);
    if ![x, y, width, height].into_iter().all(is_safe_integer) || width <= 0.0 || height <= 0.0 {
        return Err("The capture region is outside the browser viewport.".to_owned());
    }
    Ok(BrowserBounds { x, y, width, height })
}

/// `Math.round`: halves round toward +Infinity.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `Number.isSafeInteger`.
fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

/// CSS viewport size represented by a native page capture (`browserCaptureCssViewport`).
pub fn browser_capture_css_viewport(
    page_width: f64,
    page_height: f64,
    mode: BrowserViewportMode,
    zoom: f64,
    measured: &serde_json::Value,
) -> Option<(f64, f64)> {
    let viewport = browser_measured_viewport(measured)?;
    if !zoom.is_finite() || zoom <= 0.0 {
        return None;
    }
    if mode == BrowserViewportMode::Fill {
        Some((page_width / zoom, page_height / zoom))
    } else {
        Some((viewport.width as f64, viewport.height as f64))
    }
}

/// Stable partition name for a profile id (`browserPartition`).
pub fn browser_partition(profile_id: &str, incognito: bool) -> String {
    browser_partition_utf16(&profile_id.encode_utf16().collect::<Vec<_>>(), incognito)
}

/// [`browser_partition`] over raw UTF-16 code units, so lone surrogates a JS string can hold
/// keep distinct identities: `JSON.stringify` escapes them as `\udXXX`, never as U+FFFD.
pub fn browser_partition_utf16(profile_id: &[u16], incognito: bool) -> String {
    let digest = Sha256::digest(js_json_stringify_utf16(profile_id).as_bytes());
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    if incognito { format!("aiden-browser-private-{hex}") } else { format!("persist:aiden-browser-profile-{hex}") }
}

/// Well-formed `JSON.stringify(string)` over UTF-16 code units.
fn js_json_stringify_utf16(units: &[u16]) -> String {
    let mut out = String::from("\"");
    for item in char::decode_utf16(units.iter().copied()) {
        match item {
            Ok('"') => out.push_str("\\\""),
            Ok('\\') => out.push_str("\\\\"),
            Ok('\u{8}') => out.push_str("\\b"),
            Ok('\u{c}') => out.push_str("\\f"),
            Ok('\n') => out.push_str("\\n"),
            Ok('\r') => out.push_str("\\r"),
            Ok('\t') => out.push_str("\\t"),
            Ok(c) if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            Ok(c) => out.push(c),
            Err(lone) => {
                out.push_str(&format!("\\u{:04x}", lone.unpaired_surrogate()));
            }
        }
    }
    out.push('"');
    out
}

/// Reduce raw user-agent to standard Chromium major-only identity (`browserGuestUserAgent`).
pub fn browser_guest_user_agent(raw: &str) -> String {
    let mozilla_re = Regex::new(r"^Mozilla/[\d.]+").ok();
    let platform_re = Regex::new(r"\([^)]*\)").ok();
    let major_re = Regex::new(r"Chrome/(\d+)").ok();
    let mozilla = mozilla_re.and_then(|r| r.find(raw).map(|m| m.as_str())).unwrap_or("Mozilla/5.0");
    let platform =
        platform_re.and_then(|r| r.find(raw).map(|m| m.as_str())).unwrap_or("(Macintosh; Intel Mac OS X 10_15_7)");
    let major = major_re.and_then(|r| r.captures(raw).and_then(|c| c.get(1)).map(|m| m.as_str())).unwrap_or("142");
    format!("{mozilla} {platform} AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36")
}

/// Firefox 91 release timestamp in UTC ms (`Date.UTC(2021, 7, 10)`).
const FIREFOX_91_RELEASED_AT_MS: i64 = 1_628_553_600_000;
const FIREFOX_RELEASE_STEP_MS: f64 = 4.1 * 7.0 * 24.0 * 60.0 * 60.0 * 1000.0;

/// Firefox User-Agent used exclusively for `https://accounts.google.com` (`browserGoogleSignInUserAgent`).
pub fn browser_google_sign_in_user_agent(platform: &str, now_ms: i64) -> String {
    let steps = if now_ms <= FIREFOX_91_RELEASED_AT_MS {
        0
    } else {
        ((now_ms - FIREFOX_91_RELEASED_AT_MS) as f64 / FIREFOX_RELEASE_STEP_MS).floor() as i64
    };
    let version = 91 + steps.max(0);
    let os = match platform {
        "darwin" => "Macintosh; Intel Mac OS X 10.15",
        "win32" => "Windows NT 10.0; Win64; x64",
        _ => "X11; Linux x86_64",
    };
    format!("Mozilla/5.0 ({os}; rv:{version}.0) Gecko/20100101 Firefox/{version}.0")
}

fn is_google_sign_in_request(value: &str) -> bool {
    Url::parse(value).ok().is_some_and(|u| u.scheme() == "https" && u.host_str() == Some("accounts.google.com"))
}

const BROWSER_GREASE_CHARS: [&str; 11] = [" ", "(", ":", "-", ".", "/", ")", ";", "=", "?", "_"];
const BROWSER_GREASE_VERSIONS: [&str; 3] = ["8", "99", "24"];

/// Low-entropy Chromium brand entry (`browserGuestBrands`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestBrand {
    /// Brand name.
    pub brand: String,
    /// Brand major version string.
    pub version: String,
}

/// Unbranded Chromium + GREASE brand list matching `navigator.userAgentData` (`browserGuestBrands`).
pub fn browser_guest_brands(user_agent: &str) -> Vec<GuestBrand> {
    let major: usize = Regex::new(r"Chrome/(\d+)")
        .ok()
        .and_then(|r| r.captures(user_agent).and_then(|c| c.get(1)).and_then(|m| m.as_str().parse().ok()))
        .unwrap_or(0);
    let grease = GuestBrand {
        brand: format!(
            "Not{}A{}Brand",
            BROWSER_GREASE_CHARS[major % BROWSER_GREASE_CHARS.len()],
            BROWSER_GREASE_CHARS[(major + 1) % BROWSER_GREASE_CHARS.len()],
        ),
        version: BROWSER_GREASE_VERSIONS[major % BROWSER_GREASE_VERSIONS.len()].to_owned(),
    };
    let chromium = GuestBrand { brand: "Chromium".to_owned(), version: major.to_string() };
    if major.is_multiple_of(2) { vec![grease, chromium] } else { vec![chromium, grease] }
}

fn is_trustworthy_request_url(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    if matches!(url.scheme(), "https" | "wss") {
        return true;
    }
    if !matches!(url.scheme(), "http" | "ws") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") || host == "[::1]" {
        return true;
    }
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

/// Apply consistent guest `User-Agent` and low-entropy `sec-ch-ua*` headers
/// (`applyBrowserGuestIdentityHeaders`).
pub fn apply_browser_guest_identity_headers(
    headers: &BTreeMap<String, String>,
    user_agent: &str,
    request_url: &str,
    platform: &str,
    now_ms: i64,
) -> BTreeMap<String, String> {
    let mut next = BTreeMap::new();
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        if lower != "user-agent" && !lower.starts_with("sec-ch-ua") {
            next.insert(k.clone(), v.clone());
        }
    }
    if is_google_sign_in_request(request_url) {
        next.insert("User-Agent".to_owned(), browser_google_sign_in_user_agent(platform, now_ms));
        return next;
    }
    next.insert("User-Agent".to_owned(), user_agent.to_owned());
    if !is_trustworthy_request_url(request_url) {
        return next;
    }
    let brands = browser_guest_brands(user_agent)
        .into_iter()
        .map(|b| format!("\"{}\";v=\"{}\"", b.brand, b.version))
        .collect::<Vec<_>>()
        .join(", ");
    next.insert("sec-ch-ua".to_owned(), brands);
    next.insert("sec-ch-ua-mobile".to_owned(), "?0".to_owned());
    next.insert(
        "sec-ch-ua-platform".to_owned(),
        match platform {
            "darwin" => "\"macOS\"",
            "win32" => "\"Windows\"",
            _ => "\"Linux\"",
        }
        .to_owned(),
    );
    next
}

/// Validate a finite numeric parameter within `[min, max]` (`browserBoundedNumber`).
pub fn browser_bounded_number(value: Option<f64>, min: f64, max: f64, label: &str) -> Result<f64, String> {
    match value {
        Some(v) if v.is_finite() && v >= min && v <= max => Ok(v),
        _ => Err(format!("{label} must be between {min} and {max}.")),
    }
}

/// Throw the signal's reason when it aborted (`browserAbort`).
pub fn browser_abort(signal: Option<&BrowserAbortSignal>) -> Result<(), String> {
    match signal {
        Some(signal) if signal.is_aborted() => {
            Err(signal.reason().unwrap_or_else(|| "Browser action cancelled.".to_owned()))
        }
        _ => Ok(()),
    }
}

/// Race an async browser operation against a timeout and the abort signal, rejecting with the
/// signal's reason (`browserDeadline`).
pub async fn browser_deadline<T, Fut>(
    operation: Fut,
    milliseconds: u64,
    signal: Option<&BrowserAbortSignal>,
) -> Result<T, String>
where
    Fut: Future<Output = Result<T, String>>,
{
    browser_abort(signal)?;
    let sleep = tokio::time::sleep(Duration::from_millis(milliseconds));
    tokio::pin!(sleep);
    tokio::pin!(operation);
    let aborted = async {
        match signal {
            Some(signal) => signal.aborted().await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(aborted);
    tokio::select! {
        res = &mut operation => res,
        () = &mut sleep => Err("Browser action timed out.".to_owned()),
        () = &mut aborted => Err(browser_abort(signal).err().unwrap_or_else(|| "Browser action cancelled.".to_owned())),
    }
}

/// Enforce the 256 KB serialized JSON result cap (`browserResult`).
pub fn browser_result(value: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
    let val = value.unwrap_or(serde_json::Value::Null);
    let text = serde_json::to_string(&val).map_err(|e| e.to_string())?;
    if text.len() > BROWSER_MAX_RESULT_BYTES {
        return Err("Browser result is too large. Return a smaller value.".to_owned());
    }
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// Extract loopback URLs printed by the workspace terminal (`browserLocalServers`).
/// Never scans or probes ports.
pub fn browser_local_servers(output: &str) -> Vec<BrowserServer> {
    let ansi_re = Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").ok();
    let clean = match ansi_re {
        Some(re) => re.replace_all(output, "").into_owned(),
        None => output.to_owned(),
    };
    let url_re = Regex::new(
        r#"(?i)https?://(?:localhost|127(?:\.\d+){3}|0\.0\.0\.0|\[::1\]|\[::\])(?::\d{1,5})?(?:/[^\s<>"'`]*)?"#,
    );
    let Ok(url_re) = url_re else {
        return Vec::new();
    };
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for m in url_re.find_iter(&clean) {
        let s = m.as_str().to_owned();
        if seen.insert(s.clone()) {
            unique.push(s);
        }
    }
    let start = unique.len().saturating_sub(BROWSER_SERVERS_MAX);
    let mut out = Vec::new();
    for raw in &unique[start..] {
        let normalized = raw
            .replacen("0.0.0.0", "localhost", 1)
            .replacen("[::]", "[::1]", 1)
            .trim_end_matches([')', ',', '.', ';'])
            .to_owned();
        if let Ok(url) = browser_url(&normalized)
            && let Ok(parsed) = Url::parse(&url)
            && let Some(host) = parsed.host_str()
        {
            let label = match parsed.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            };
            out.push(BrowserServer { url, label });
        }
    }
    out
}

/// Merge design-mode servers before terminal servers, deduplicating by URL, capped at 12
/// (`mergeBrowserServers`).
pub fn merge_browser_servers(design: &[BrowserServer], terminal: &[BrowserServer]) -> Vec<BrowserServer> {
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for server in design.iter().chain(terminal.iter()) {
        if !seen.insert(server.url.clone()) {
            continue;
        }
        merged.push(server.clone());
        if merged.len() == BROWSER_SERVERS_MAX {
            break;
        }
    }
    merged
}

/// Origin of a queued browser action (`BrowserActionSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserActionSource {
    /// Initiated by the user.
    User,
    /// Initiated by an agent tool.
    Agent,
}

struct QueuedActionEntry {
    id: u64,
    source: BrowserActionSource,
    cancelled: Arc<AtomicBool>,
}

struct ActiveAction {
    source: BrowserActionSource,
    token: CancellationToken,
}

struct QueueState {
    next_id: u64,
    pending: Vec<QueuedActionEntry>,
    active: Option<ActiveAction>,
}

/// Serialized per-tab action queue with human-input preemption (`BrowserActionQueue`).
pub struct BrowserActionQueue {
    serial: Mutex<()>,
    state: std::sync::Mutex<QueueState>,
    epoch: AtomicU64,
    notify: Notify,
}

impl Default for BrowserActionQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for BrowserActionQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserActionQueue").field("epoch", &self.epoch()).finish_non_exhaustive()
    }
}

impl BrowserActionQueue {
    /// Create an empty action queue.
    pub fn new() -> Self {
        Self {
            serial: Mutex::new(()),
            state: std::sync::Mutex::new(QueueState { next_id: 1, pending: Vec::new(), active: None }),
            epoch: AtomicU64::new(0),
            notify: Notify::new(),
        }
    }

    /// Control revision; advances whenever an interruption takes control or arrives while idle.
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Cancellation token for the currently active action, if any.
    pub fn active_signal(&self) -> Option<CancellationToken> {
        self.state.lock().ok()?.active.as_ref().map(|a| a.token.clone())
    }

    /// Cancel every running and queued action regardless of source (`interrupt`).
    pub fn interrupt(&self) {
        self.cancel(|_| true);
    }

    /// Cancel agent actions only; a person's own command survives both while running and while
    /// queued behind agent work (`interruptForHumanInput`).
    pub fn interrupt_for_human_input(&self) {
        self.cancel(|src| src == BrowserActionSource::Agent);
    }

    fn cancel(&self, matches: impl Fn(BrowserActionSource) -> bool) {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for entry in &guard.pending {
            if matches(entry.source) {
                entry.cancelled.store(true, Ordering::SeqCst);
            }
        }
        if let Some(active) = &guard.active
            && !matches(active.source)
        {
            return;
        }
        self.epoch.fetch_add(1, Ordering::SeqCst);
        if let Some(active) = &guard.active {
            active.token.cancel();
        }
        self.notify.notify_waiters();
    }

    /// Run `operation` serially in the queue (`run(operation, signal, source)`). The action joins
    /// the queue when this is called, not when the returned future is first polled, so an
    /// interruption that arrives before it starts still revokes it.
    pub fn run<'a, T, F, Fut>(
        &'a self,
        source: BrowserActionSource,
        signal: Option<BrowserAbortSignal>,
        operation: F,
    ) -> impl Future<Output = Result<T, String>> + 'a
    where
        T: 'a,
        F: FnOnce(BrowserActionCheck, CancellationToken) -> Fut + 'a,
        Fut: Future<Output = Result<T, String>> + 'a,
    {
        let cancelled = Arc::new(AtomicBool::new(false));
        let registration = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let id = guard.next_id;
            guard.next_id += 1;
            guard.pending.push(QueuedActionEntry { id, source, cancelled: Arc::clone(&cancelled) });
            QueueRegistration { queue: self, id }
        };
        let check: BrowserActionCheck = Arc::new(move || {
            browser_abort(signal.as_ref())?;
            if cancelled.load(Ordering::SeqCst) {
                return Err(BROWSER_ACTION_INTERRUPTED.to_owned());
            }
            Ok(())
        });
        async move {
            let _registration = registration;
            let _lock = self.serial.lock().await;
            check()?;
            let active_token = CancellationToken::new();
            self.state.lock().unwrap_or_else(|e| e.into_inner()).active =
                Some(ActiveAction { source, token: active_token.clone() });
            let res = operation(Arc::clone(&check), active_token).await;
            self.state.lock().unwrap_or_else(|e| e.into_inner()).active = None;
            let value = res?;
            check()?;
            Ok(value)
        }
    }
}

/// The `check()` a queued action calls between awaits: fails once it was interrupted or aborted.
pub type BrowserActionCheck = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// The error every interrupted browser action rejects with.
pub const BROWSER_ACTION_INTERRUPTED: &str = "Browser action interrupted by user input or a closed tab.";

/// Removes a queued action from `pending` when it settles or is dropped (`.finally(() => pending.delete(action))`).
struct QueueRegistration<'a> {
    queue: &'a BrowserActionQueue,
    id: u64,
}

impl Drop for QueueRegistration<'_> {
    fn drop(&mut self) {
        let mut guard = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending.retain(|e| e.id != self.id);
    }
}

/// `redactBrowserData`: every string in a browser result, and every object key, passes through
/// `redact` (the preview service's `redactText`), except the image payload paths. Keys that
/// collide after redaction get ` (2)`, ` (3)`, … suffixes.
pub fn redact_browser_data(value: &serde_json::Value, redact: &dyn Fn(&str) -> String) -> serde_json::Value {
    const IMAGE_PATHS: [&str; 4] =
        ["image.data", "snapshot.image.data", "annotation.image.data", "capture.thumbnail.data"];
    fn visit(item: &serde_json::Value, at: &str, redact: &dyn Fn(&str) -> String) -> serde_json::Value {
        match item {
            serde_json::Value::String(text) => {
                if IMAGE_PATHS.contains(&at) {
                    item.clone()
                } else {
                    serde_json::Value::String(redact(text))
                }
            }
            serde_json::Value::Array(items) => serde_json::Value::Array(
                items.iter().enumerate().map(|(index, entry)| visit(entry, &format!("{at}.{index}"), redact)).collect(),
            ),
            serde_json::Value::Object(map) => {
                let mut keys = HashSet::new();
                let mut out = serde_json::Map::new();
                for (key, entry) in map {
                    let base = redact(key);
                    let mut safe = base.clone();
                    let mut suffix = 2;
                    while keys.contains(&safe) {
                        safe = format!("{base} ({suffix})");
                        suffix += 1;
                    }
                    keys.insert(safe.clone());
                    let path = if at.is_empty() { key.clone() } else { format!("{at}.{key}") };
                    out.insert(safe, visit(entry, &path, redact));
                }
                serde_json::Value::Object(out)
            }
            other => other.clone(),
        }
    }
    visit(value, "", redact)
}
