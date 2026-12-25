//! Browser security & runtime policies:
//! - `permission-policy.ts`: guest permission allow-list (`clipboard-sanitized-write` on same-origin main frame only)
//! - `sign-in-origin.ts`: public `https://` origin normalization
//! - `credential-mask.ts`: pixel masking of password/credential fields before capture reaches a model
//! - `approval.ts`: page-identity & argument-fingerprint approval binding for mutation tools
//! - `snapshot-budget.ts`: bounded model-facing browser snapshot projection

use sha2::{Digest, Sha256};
use url::Url;

use crate::types::{BrowserDiagnostic, BrowserElement, BrowserSnapshot};

/// `BROWSER_MUTATION_TOOL_NAMES` (`main/services/browser-tools.ts`).
pub const BROWSER_MUTATION_TOOL_NAMES: [&str; 5] =
    ["browser_click", "browser_type", "browser_press", "browser_scroll", "browser_evaluate"];

/// `BROWSER_TOOL_NAMES` (`main/services/browser-tools.ts`).
pub const BROWSER_TOOL_NAMES: [&str; 15] = [
    "browser_status",
    "browser_open",
    "browser_close",
    "browser_navigate",
    "browser_resize",
    "browser_set_appearance",
    "browser_snapshot",
    "browser_click",
    "browser_type",
    "browser_press",
    "browser_scroll",
    "browser_evaluate",
    "browser_wait_for",
    "browser_recording_start",
    "browser_recording_stop",
];

/// `BROWSER_BOT_OMITTED_TOOLS`.
pub const BROWSER_BOT_OMITTED_TOOLS: [&str; 3] =
    ["browser_evaluate", "browser_recording_start", "browser_recording_stop"];

/// `isBrowserToolName`.
pub fn is_browser_tool_name(name: &str) -> bool {
    BROWSER_TOOL_NAMES.contains(&name)
}

/// `canUseBrowserTools`.
pub fn can_use_browser_tools(permission: &str, renderer_owner: bool, assistant_mode: bool, bot: bool) -> bool {
    renderer_owner && !assistant_mode && !bot && matches!(permission, "full" | "ask")
}

/// `browserToolApprovalSummary`.
pub fn browser_tool_approval_summary(tool_name: &str) -> &'static str {
    match tool_name {
        "browser_click" => "Click an element in Aiden's browser",
        "browser_type" => "Enter text in Aiden's browser",
        "browser_press" => "Press a key in Aiden's browser",
        "browser_scroll" => "Scroll Aiden's browser",
        "browser_evaluate" => "Run JavaScript in Aiden's browser page",
        _ => "Use Aiden's browser",
    }
}

/// `normalizeBrowserToolUrl` (`main/services/browser-tools.ts`).
pub fn normalize_browser_tool_url(value: &str) -> Result<String, String> {
    let input = value.trim();
    if input.is_empty() {
        return Err("A browser URL is required.".to_owned());
    }
    let looks_host_port = {
        if let Some((head, tail)) = input.split_once(':') {
            !head.is_empty()
                && !head.contains('/')
                && !head.contains('?')
                && !head.contains('#')
                && tail
                    .split(['/', '?', '#'])
                    .next()
                    .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        } else {
            false
        }
    };
    let explicit = {
        let bytes = input.as_bytes();
        let has_scheme = !bytes.is_empty()
            && bytes[0].is_ascii_alphabetic()
            && bytes[1..].iter().position(|&b| b == b':').is_some_and(|idx| {
                bytes[1..=idx].iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
            });
        has_scheme && !looks_host_port
    };
    let lower = input.to_ascii_lowercase();
    let loopback = lower == "localhost"
        || lower.starts_with("localhost:")
        || lower.starts_with("localhost/")
        || lower.starts_with("localhost.")
        || lower.starts_with("127.")
        || lower.starts_with("[::1]");
    let candidate =
        if explicit { input.to_owned() } else { format!("{}://{input}", if loopback { "http" } else { "https" }) };
    let normalized =
        Url::parse(&candidate).map_err(|_| "Only HTTP and HTTPS browser URLs are supported.".to_owned())?;
    if !matches!(normalized.scheme(), "http" | "https") {
        return Err("Only HTTP and HTTPS browser URLs are supported.".to_owned());
    }
    let href = normalized.as_str().to_owned();
    if href.len() > 2048 {
        return Err("The browser URL exceeds 2048 characters.".to_owned());
    }
    Ok(href)
}

// ---------------------------------------------------------------------------
// permission-policy.ts
// ---------------------------------------------------------------------------

fn web_origin(value: Option<&str>) -> Option<String> {
    let raw = value?;
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

/// Kind of permission query (`check` vs `request`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserPermissionKind<'a> {
    /// `setPermissionCheckHandler`.
    Check {
        /// Requesting origin passed by Chromium.
        requesting_origin: &'a str,
    },
    /// `setPermissionRequestHandler`.
    Request,
}

/// `canGrantBrowserPermission`.
pub fn can_grant_browser_permission(
    kind: BrowserPermissionKind<'_>,
    permission: &str,
    guest_url: Option<&str>,
    is_main_frame: bool,
    requesting_url: Option<&str>,
) -> bool {
    if permission != "clipboard-sanitized-write" || !is_main_frame {
        return false;
    }
    let Some(origin) = web_origin(guest_url) else {
        return false;
    };
    if web_origin(requesting_url).as_deref() != Some(origin.as_str()) {
        return false;
    }
    match kind {
        BrowserPermissionKind::Request => true,
        BrowserPermissionKind::Check { requesting_origin } => {
            web_origin(Some(requesting_origin)).as_deref() == Some(origin.as_str())
        }
    }
}

// ---------------------------------------------------------------------------
// sign-in-origin.ts
// ---------------------------------------------------------------------------

const SIGN_IN_ORIGIN_ERROR: &str = "Use an https site name like github.com.";
const MAX_SITE_LENGTH: usize = 2_048;

fn looks_like_host_and_port(input: &str) -> bool {
    let Some((host, rest)) = input.split_once(':') else { return false };
    if host.is_empty() || host.contains(['/', '?', '#', '@']) {
        return false;
    }
    rest.split(['/', '?', '#']).next().is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

/// `normalizeSignInOrigin`.
pub fn normalize_sign_in_origin(site: &str) -> Result<String, String> {
    let input = site.trim();
    if input.is_empty() || input.len() > MAX_SITE_LENGTH {
        return Err(SIGN_IN_ORIGIN_ERROR.to_owned());
    }
    let has_scheme = input.as_bytes()[0].is_ascii_alphabetic()
        && input.find(':').is_some_and(|idx| {
            input.as_bytes()[1..idx].iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        });
    let explicit = input.contains("://") || (has_scheme && !looks_like_host_and_port(input));
    let candidate = if explicit { input.to_owned() } else { format!("https://{input}") };
    let url = Url::parse(&candidate).map_err(|_| SIGN_IN_ORIGIN_ERROR.to_owned())?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return Err(SIGN_IN_ORIGIN_ERROR.to_owned());
    }
    let raw_host = url.host_str().unwrap_or("");
    let host = raw_host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.starts_with('[') || host.contains(':') {
        return Err(SIGN_IN_ORIGIN_ERROR.to_owned());
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 4 && parts.iter().all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit())) {
        return Err(SIGN_IN_ORIGIN_ERROR.to_owned());
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return Err(SIGN_IN_ORIGIN_ERROR.to_owned());
    }
    if parts.len() < 2 || parts.iter().any(|p| p.is_empty()) {
        return Err(SIGN_IN_ORIGIN_ERROR.to_owned());
    }
    Ok(format!("https://{host}"))
}

// ---------------------------------------------------------------------------
// credential-mask.ts
// ---------------------------------------------------------------------------

/// `CREDENTIAL_MASK_PADDING`.
pub const CREDENTIAL_MASK_PADDING: f64 = 4.0;
/// `CREDENTIAL_MASK_GRAY`.
pub const CREDENTIAL_MASK_GRAY: u8 = 0x8a;

/// CSS rectangle reported from a guest page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CssRect {
    /// X offset in CSS pixels.
    pub x: f64,
    /// Y offset in CSS pixels.
    pub y: f64,
    /// Width in CSS pixels.
    pub width: f64,
    /// Height in CSS pixels.
    pub height: f64,
}

/// Whole-pixel rectangle inside a captured image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    /// X pixel.
    pub x: u32,
    /// Y pixel.
    pub y: u32,
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
}

/// `cssRectsToImageRects`.
pub fn css_rects_to_image_rects(
    rects: &[CssRect],
    viewport_width: f64,
    viewport_height: f64,
    image_width: u32,
    image_height: u32,
    padding: f64,
) -> Result<Vec<PixelRect>, String> {
    if !(viewport_width > 0.0 && viewport_height > 0.0 && image_width > 0 && image_height > 0) {
        return Err("The page image can't be matched to the page.".to_owned());
    }
    let scale_x = f64::from(image_width) / viewport_width;
    let scale_y = f64::from(image_height) / viewport_height;
    let mut out = Vec::new();
    for rect in rects {
        if !(rect.x.is_finite() && rect.y.is_finite() && rect.width.is_finite() && rect.height.is_finite()) {
            return Err("A password field's position could not be read.".to_owned());
        }
        let left = ((rect.x - padding) * scale_x).floor().clamp(0.0, f64::from(image_width)) as u32;
        let top = ((rect.y - padding) * scale_y).floor().clamp(0.0, f64::from(image_height)) as u32;
        let right = ((rect.x + rect.width + padding) * scale_x).ceil().clamp(0.0, f64::from(image_width)) as u32;
        let bottom = ((rect.y + rect.height + padding) * scale_y).ceil().clamp(0.0, f64::from(image_height)) as u32;
        if right > left && bottom > top {
            out.push(PixelRect { x: left, y: top, width: right - left, height: bottom - top });
        }
    }
    Ok(out)
}

/// `paintRects`: fills every rectangle with opaque neutral gray in place (4 bytes/pixel RGBA/BGRA).
pub fn paint_rects(width: u32, height: u32, data: &mut [u8], rects: &[PixelRect], gray: u8) -> Result<(), String> {
    let expected = (width as usize).saturating_mul(height as usize).saturating_mul(4);
    if data.len() != expected {
        return Err("The page image has an unexpected pixel layout.".to_owned());
    }
    for rect in rects {
        let x0 = rect.x.min(width);
        let y0 = rect.y.min(height);
        let x1 = rect.x.saturating_add(rect.width).min(width);
        let y1 = rect.y.saturating_add(rect.height).min(height);
        for y in y0..y1 {
            let row = (y as usize) * (width as usize) * 4;
            for x in x0..x1 {
                let at = row + (x as usize) * 4;
                data[at] = gray;
                data[at + 1] = gray;
                data[at + 2] = gray;
                data[at + 3] = 0xff;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// approval.ts
// ---------------------------------------------------------------------------

/// `BrowserApprovalTarget`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserApprovalTarget {
    /// Owning workspace id.
    pub workspace_id: String,
    /// Target tab id.
    pub tab_id: String,
    /// Page URL.
    pub url: String,
    /// Changes on navigation start and commit, including reload.
    pub document_revision: String,
    /// Changes when a person takes control or the tab closes.
    pub control_revision: u64,
}

/// `BrowserToolApproval`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserToolApproval {
    /// Mutation tool name.
    pub tool_name: String,
    /// Captured page target.
    pub target: BrowserApprovalTarget,
    /// SHA-256 fingerprint of sorted arguments + pinned `tabId`.
    pub arguments_fingerprint: String,
    /// Approval prompt summary.
    pub summary: String,
}

/// `BrowserApprovalExpiredError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "The browser page or action changed while approval was pending ({reason}). Inspect the current page and ask again."
)]
pub struct BrowserApprovalExpiredError {
    /// Specific drift reason.
    pub reason: String,
}

impl BrowserApprovalExpiredError {
    /// Error code matching TS `BROWSER_APPROVAL_EXPIRED`.
    pub const CODE: &'static str = "BROWSER_APPROVAL_EXPIRED";

    fn new(reason: &str) -> Self {
        Self { reason: reason.to_owned() }
    }
}

fn valid_approval_target(t: &BrowserApprovalTarget) -> bool {
    // JS `.length` counts UTF-16 units; `Number.isSafeInteger(controlRevision) && >= 0`.
    let js_len = |s: &str| s.encode_utf16().count();
    !t.workspace_id.is_empty()
        && js_len(&t.workspace_id) <= 200
        && !t.tab_id.is_empty()
        && js_len(&t.tab_id) <= 200
        && js_len(&t.url) <= 8192
        && !t.document_revision.is_empty()
        && js_len(&t.document_revision) <= 200
        && t.control_revision <= 9_007_199_254_740_991
}

fn canonicalize_json(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<(&String, &serde_json::Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            let mut out = serde_json::Map::new();
            for (k, v) in entries {
                out.insert(k.clone(), canonicalize_json(v));
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(arr) => serde_json::Value::Array(arr.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

fn approval_fingerprint(args: &serde_json::Value, tab_id: &str) -> Result<String, BrowserApprovalExpiredError> {
    let Some(map) = args.as_object() else {
        return Err(BrowserApprovalExpiredError::new("stale target"));
    };
    if let Some(arg_tab) = map.get("tabId")
        && arg_tab.as_str() != Some(tab_id)
    {
        return Err(BrowserApprovalExpiredError::new("stale target"));
    }
    let mut with_tab = map.clone();
    with_tab.insert("tabId".to_owned(), serde_json::Value::String(tab_id.to_owned()));
    let canonical = canonicalize_json(&serde_json::Value::Object(with_tab));
    let encoded = serde_json::to_string(&canonical).unwrap_or_default();
    let digest = Sha256::digest(encoded.as_bytes());
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// `prepareBrowserToolApproval`.
pub fn prepare_browser_tool_approval(
    tool_name: &str,
    args: &serde_json::Value,
    target: BrowserApprovalTarget,
) -> Result<BrowserToolApproval, BrowserApprovalExpiredError> {
    if !BROWSER_MUTATION_TOOL_NAMES.contains(&tool_name) || !valid_approval_target(&target) {
        return Err(BrowserApprovalExpiredError::new("stale target"));
    }
    let arguments_fingerprint = approval_fingerprint(args, &target.tab_id)?;
    let summary = format!("{}\n{}", browser_tool_approval_summary(tool_name), target.url);
    Ok(BrowserToolApproval { tool_name: tool_name.to_owned(), target, arguments_fingerprint, summary })
}

/// `assertBrowserToolApproval`.
pub fn assert_browser_tool_approval(
    approval: &BrowserToolApproval,
    tool_name: &str,
    args: &serde_json::Value,
    current: &BrowserApprovalTarget,
) -> Result<(), BrowserApprovalExpiredError> {
    if !valid_approval_target(current) {
        return Err(BrowserApprovalExpiredError::new("invalid target"));
    }
    if approval.tool_name != tool_name {
        return Err(BrowserApprovalExpiredError::new("tool changed"));
    }
    if current.workspace_id != approval.target.workspace_id || current.tab_id != approval.target.tab_id {
        return Err(BrowserApprovalExpiredError::new("tab changed"));
    }
    if current.url != approval.target.url || current.document_revision != approval.target.document_revision {
        return Err(BrowserApprovalExpiredError::new("page navigated"));
    }
    if current.control_revision != approval.target.control_revision {
        return Err(BrowserApprovalExpiredError::new("user took control"));
    }
    if approval_fingerprint(args, &approval.target.tab_id)? != approval.arguments_fingerprint {
        return Err(BrowserApprovalExpiredError::new("arguments changed"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// snapshot-budget.ts
// ---------------------------------------------------------------------------

/// `BROWSER_SNAPSHOT_CONTEXT_LIMITS`.
pub const SNAPSHOT_LIMIT_TOTAL: usize = 32_000;
/// `pageText` limit.
pub const SNAPSHOT_LIMIT_PAGE_TEXT: usize = 8_000;
/// `elements` limit.
pub const SNAPSHOT_LIMIT_ELEMENTS: usize = 12_000;
/// `diagnostics` limit.
pub const SNAPSHOT_LIMIT_DIAGNOSTICS: usize = 3_000;

/// Truncate a string keeping both head and tail around `…[truncated]…` within `max` serialized chars.
pub fn truncate_snapshot_string(source: &str, max: usize, truncated_count: &mut usize) -> String {
    let encoded_len = serde_json::to_string(source).map(|s| s.len()).unwrap_or(source.len());
    if source.len() <= max && encoded_len <= max {
        return source.to_owned();
    }
    *truncated_count += 1;
    let marker = "…[truncated]…";
    let chars: Vec<char> = source.chars().collect();
    let mut low = 0usize;
    let mut high = chars.len().min(max);
    let mut best = marker.to_owned();
    while low <= high {
        let size = (low + high) / 2;
        let tail = size / 2;
        let head = size - tail;
        let mut candidate = String::new();
        for &c in &chars[..head] {
            candidate.push(c);
        }
        candidate.push_str(marker);
        if tail > 0 {
            for &c in &chars[chars.len() - tail..] {
                candidate.push(c);
            }
        }
        let len = serde_json::to_string(&candidate).map(|s| s.len()).unwrap_or(usize::MAX);
        if len <= max {
            best = candidate;
            low = size + 1;
        } else if size == 0 {
            break;
        } else {
            high = size - 1;
        }
    }
    best
}

/// `browserSnapshotTextCharacters` (excludes `image`).
pub fn browser_snapshot_text_characters(snapshot: &BrowserSnapshot) -> usize {
    let mut copy = snapshot.clone();
    copy.image = None;
    serde_json::to_string(&copy).map(|s| s.len()).unwrap_or(0)
}

/// Omission counters in [`BrowserSnapshotContextBudget`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotOmittedCounts {
    /// Omitted elements.
    pub elements: usize,
    /// Omitted AX nodes.
    pub accessibility_nodes: usize,
    /// Omitted diagnostics.
    pub diagnostics: usize,
    /// Omitted console entries.
    pub console_entries: usize,
    /// Omitted network entries.
    pub network_entries: usize,
    /// Omitted actions.
    pub actions: usize,
}

/// Omitted failure counters in [`BrowserSnapshotContextBudget`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotOmittedFailures {
    /// Omitted error diagnostics.
    pub diagnostics: usize,
    /// Omitted error console entries.
    pub console_entries: usize,
    /// Omitted failed network entries.
    pub network_entries: usize,
    /// Omitted failed actions.
    pub actions: usize,
}

/// `BrowserSnapshotContextBudget`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSnapshotContextBudget {
    /// Total character budget (`32_000`).
    pub max_characters: usize,
    /// Final serialized character count.
    pub serialized_characters: usize,
    /// `ceil(serialized_characters / 4)`.
    pub estimated_tokens: usize,
    /// Number of strings truncated.
    pub truncated_strings: usize,
    /// Deduplicated console entries.
    pub duplicate_console_entries: usize,
    /// Omitted item counts.
    pub omitted: SnapshotOmittedCounts,
    /// Omitted failure counts.
    pub omitted_failures: SnapshotOmittedFailures,
}

/// `BoundedBrowserSnapshot`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundedBrowserSnapshot {
    /// Bounded snapshot payload.
    #[serde(flatten)]
    pub snapshot: BrowserSnapshot,
    /// Budget metadata.
    pub context_budget: BrowserSnapshotContextBudget,
}

const ALLOWED_ELEMENT_ATTRIBUTES: &[&str] = &[
    "id",
    "name",
    "type",
    "role",
    "href",
    "src",
    "alt",
    "title",
    "placeholder",
    "autocomplete",
    "aria-label",
    "aria-describedby",
    "aria-expanded",
    "aria-selected",
    "aria-checked",
    "aria-disabled",
    "aria-invalid",
    "data-testid",
    "data-test-id",
    "data-cy",
];

fn is_diagnostic_failure(d: &BrowserDiagnostic) -> bool {
    let lvl = d.level.to_ascii_lowercase();
    lvl.contains("error") || lvl.contains("fatal") || lvl.contains("fail")
}

fn is_network_failure(v: &serde_json::Value) -> bool {
    v.get("failed").and_then(|x| x.as_bool()) == Some(true)
        || v.get("status").and_then(|x| x.as_u64()).is_some_and(|s| s >= 400)
}

fn is_action_failure(v: &serde_json::Value) -> bool {
    v.get("status").and_then(|x| x.as_str()) == Some("failed") || v.get("error").is_some()
}

fn compact_network_entry(v: &serde_json::Value, truncated: &mut usize) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    if let Some(url) = v.get("url").and_then(|x| x.as_str()) {
        out.insert("url".to_owned(), serde_json::Value::String(truncate_snapshot_string(url, 320, truncated)));
    }
    if let Some(status) = v.get("status") {
        out.insert("status".to_owned(), status.clone());
    }
    if let Some(failed) = v.get("failed") {
        out.insert("failed".to_owned(), failed.clone());
    }
    if let Some(method) = v.get("method") {
        out.insert("method".to_owned(), method.clone());
    }
    if let Some(ts) = v.get("timestamp") {
        out.insert("timestamp".to_owned(), ts.clone());
    }
    serde_json::Value::Object(out)
}

fn compact_action_entry(v: &serde_json::Value, truncated: &mut usize) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    for key in ["id", "action", "status", "startedAt", "completedAt"] {
        if let Some(val) = v.get(key) {
            out.insert(key.to_owned(), val.clone());
        }
    }
    if let Some(err) = v.get("error").and_then(|x| x.as_str()) {
        out.insert("error".to_owned(), serde_json::Value::String(truncate_snapshot_string(err, 320, truncated)));
    }
    serde_json::Value::Object(out)
}

fn compact_ax_tree(
    tree: &serde_json::Value,
    budget: usize,
    truncated: &mut usize,
    omitted_ax: &mut usize,
) -> Option<serde_json::Value> {
    let nodes = tree.get("nodes")?.as_array()?;
    let mut kept = Vec::new();
    let mut used = 16usize;
    for node in nodes {
        let ignored = node.get("ignored").and_then(|v| v.as_bool()).unwrap_or(false);
        let role_str =
            node.get("role").and_then(|r| r.as_str().or_else(|| r.get("value").and_then(|v| v.as_str()))).unwrap_or("");
        if ignored || role_str == "StaticText" || role_str == "InlineTextBox" {
            *omitted_ax += 1;
            continue;
        }
        let mut out = serde_json::Map::new();
        for key in ["nodeId", "parentId", "backendDOMNodeId"] {
            if let Some(v) = node.get(key) {
                out.insert(key.to_owned(), v.clone());
            }
        }
        if !role_str.is_empty() {
            out.insert("role".to_owned(), serde_json::Value::String(truncate_snapshot_string(role_str, 64, truncated)));
        }
        if let Some(name) =
            node.get("name").and_then(|n| n.as_str().or_else(|| n.get("value").and_then(|v| v.as_str())))
            && !name.is_empty()
        {
            out.insert("name".to_owned(), serde_json::Value::String(truncate_snapshot_string(name, 200, truncated)));
        }
        if let Some(props) = node.get("properties").and_then(|p| p.as_array()) {
            let flat: Vec<serde_json::Value> = props
                .iter()
                .filter_map(|prop| {
                    let name = prop.get("name")?.as_str()?;
                    let val = prop.get("value").and_then(|v| v.get("value").or(Some(v)))?;
                    Some(serde_json::json!({ "name": name, "value": val }))
                })
                .collect();
            if !flat.is_empty() {
                out.insert("properties".to_owned(), serde_json::Value::Array(flat));
            }
        }
        let val = serde_json::Value::Object(out);
        let cost = serde_json::to_string(&val).map(|s| s.len() + 1).unwrap_or(0);
        if used + cost <= budget {
            used += cost;
            kept.push(val);
        } else {
            *omitted_ax += 1;
        }
    }
    Some(serde_json::json!({ "nodes": kept }))
}

/// `boundBrowserSnapshot`: keeps failures first, then interactive elements, within 32,000 chars.
pub fn bound_browser_snapshot(snapshot: &BrowserSnapshot) -> BoundedBrowserSnapshot {
    let mut truncated_strings = 0usize;
    let mut tab = snapshot.tab.clone();
    tab.favicon = None;
    tab.url = truncate_snapshot_string(&tab.url, 8_300, &mut truncated_strings);
    tab.title = truncate_snapshot_string(&tab.title, 1_024, &mut truncated_strings);
    if let Some(err) = &tab.error {
        tab.error = Some(truncate_snapshot_string(err, 2_000, &mut truncated_strings));
    }
    let page_text = truncate_snapshot_string(&snapshot.text, SNAPSHOT_LIMIT_PAGE_TEXT, &mut truncated_strings);

    let mut omitted = SnapshotOmittedCounts::default();
    let mut omitted_failures = SnapshotOmittedFailures::default();

    // Deduplicate consoleEntries when identical to diagnostics.
    let mut duplicate_console_entries = 0usize;
    if let Some(console) = &snapshot.console_entries {
        let diag_json: Vec<serde_json::Value> =
            snapshot.diagnostics.iter().filter_map(|d| serde_json::to_value(d).ok()).collect();
        if *console == diag_json {
            duplicate_console_entries = console.len();
        }
    }

    // Diagnostics: failures first, then newest.
    let mut diag_budget = SNAPSHOT_LIMIT_DIAGNOSTICS;
    let mut ranked_diags: Vec<(usize, bool, u8, BrowserDiagnostic)> = snapshot
        .diagnostics
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let failure = is_diagnostic_failure(d);
            let prio = if failure {
                2
            } else if d.level.to_ascii_lowercase().contains("warn") {
                1
            } else {
                0
            };
            let cleaned = BrowserDiagnostic {
                level: truncate_snapshot_string(&d.level, 64, &mut truncated_strings),
                message: truncate_snapshot_string(&d.message, 500, &mut truncated_strings),
                timestamp: d.timestamp,
            };
            (i, failure, prio, cleaned)
        })
        .collect();
    ranked_diags.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0)));
    let mut chosen_diag_idx = std::collections::BTreeSet::new();
    for (idx, failure, _, d) in &ranked_diags {
        let cost = serde_json::to_string(d).map(|s| s.len() + 1).unwrap_or(0);
        if cost <= diag_budget {
            diag_budget -= cost;
            chosen_diag_idx.insert(*idx);
        } else {
            omitted.diagnostics += 1;
            if *failure {
                omitted_failures.diagnostics += 1;
            }
        }
    }
    let mut diagnostics: Vec<(usize, BrowserDiagnostic)> = ranked_diags
        .into_iter()
        .filter(|(i, _, _, _)| chosen_diag_idx.contains(i))
        .map(|(i, _, _, d)| (i, d))
        .collect();
    diagnostics.sort_by_key(|(i, _)| *i);
    let diagnostics: Vec<BrowserDiagnostic> = diagnostics.into_iter().map(|(_, d)| d).collect();

    // Network entries: failures first, then newest.
    let network_entries = snapshot.network_entries.as_ref().map(|entries| {
        let mut budget = 2_500usize;
        let mut ranked: Vec<(usize, bool, serde_json::Value)> = entries
            .iter()
            .enumerate()
            .map(|(i, v)| (i, is_network_failure(v), compact_network_entry(v, &mut truncated_strings)))
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        let mut chosen = std::collections::BTreeSet::new();
        for (idx, fail, v) in &ranked {
            let cost = serde_json::to_string(v).map(|s| s.len() + 1).unwrap_or(0);
            if cost <= budget {
                budget -= cost;
                chosen.insert(*idx);
            } else {
                omitted.network_entries += 1;
                if *fail {
                    omitted_failures.network_entries += 1;
                }
            }
        }
        let mut kept: Vec<(usize, serde_json::Value)> =
            ranked.into_iter().filter(|(i, _, _)| chosen.contains(i)).map(|(i, _, v)| (i, v)).collect();
        kept.sort_by_key(|(i, _)| *i);
        kept.into_iter().map(|(_, v)| v).collect::<Vec<_>>()
    });

    // Action timeline: failures first, then newest.
    let action_timeline = snapshot.action_timeline.as_ref().map(|entries| {
        let mut budget = 2_500usize;
        let mut ranked: Vec<(usize, bool, serde_json::Value)> = entries
            .iter()
            .enumerate()
            .map(|(i, v)| (i, is_action_failure(v), compact_action_entry(v, &mut truncated_strings)))
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        let mut chosen = std::collections::BTreeSet::new();
        for (idx, fail, v) in &ranked {
            let cost = serde_json::to_string(v).map(|s| s.len() + 1).unwrap_or(0);
            if cost <= budget {
                budget -= cost;
                chosen.insert(*idx);
            } else {
                omitted.actions += 1;
                if *fail {
                    omitted_failures.actions += 1;
                }
            }
        }
        let mut kept: Vec<(usize, serde_json::Value)> =
            ranked.into_iter().filter(|(i, _, _)| chosen.contains(i)).map(|(i, _, v)| (i, v)).collect();
        kept.sort_by_key(|(i, _)| *i);
        kept.into_iter().map(|(_, v)| v).collect::<Vec<_>>()
    });

    // Accessibility tree projection.
    let accessibility_tree = snapshot
        .accessibility_tree
        .as_ref()
        .and_then(|t| compact_ax_tree(t, 4_000, &mut truncated_strings, &mut omitted.accessibility_nodes));

    // Elements: keep safe attributes only, never truncate selectors (omit oversized locators whole).
    let mut elem_budget = SNAPSHOT_LIMIT_ELEMENTS;
    let mut elements: Vec<BrowserElement> = Vec::new();
    for e in &snapshot.elements {
        if e.selector.len() > 2_048 {
            omitted.elements += 1;
            continue;
        }
        let filtered_attrs = e.attributes.as_ref().map(|attrs| {
            let mut out = std::collections::BTreeMap::new();
            for (k, v) in attrs {
                if ALLOWED_ELEMENT_ATTRIBUTES.contains(&k.as_str()) {
                    out.insert(k.clone(), truncate_snapshot_string(v, 160, &mut truncated_strings));
                }
            }
            out
        });
        let cleaned = BrowserElement {
            ref_id: truncate_snapshot_string(&e.ref_id, 128, &mut truncated_strings),
            tag: truncate_snapshot_string(&e.tag, 48, &mut truncated_strings),
            role: e.role.as_ref().map(|r| truncate_snapshot_string(r, 64, &mut truncated_strings)),
            text: truncate_snapshot_string(&e.text, 240, &mut truncated_strings),
            selector: e.selector.clone(),
            bounds: e.bounds,
            attributes: filtered_attrs,
            source: e.source.clone(),
        };
        let cost = serde_json::to_string(&cleaned).map(|s| s.len() + 1).unwrap_or(0);
        if cost <= elem_budget {
            elem_budget -= cost;
            elements.push(cleaned);
        } else {
            omitted.elements += 1;
        }
    }

    let mut bounded = BrowserSnapshot {
        tab,
        text: page_text,
        elements,
        image: snapshot.image.clone(),
        image_note: snapshot.image_note.as_ref().map(|n| truncate_snapshot_string(n, 400, &mut truncated_strings)),
        diagnostics,
        accessibility_tree,
        console_entries: None,
        network_entries,
        action_timeline,
    };
    // Final hard cap at SNAPSHOT_LIMIT_TOTAL (trim trailing elements if total still exceeds).
    while browser_snapshot_text_characters(&bounded) > SNAPSHOT_LIMIT_TOTAL && !bounded.elements.is_empty() {
        bounded.elements.pop();
        omitted.elements += 1;
    }
    let serialized_characters = browser_snapshot_text_characters(&bounded);
    let estimated_tokens = serialized_characters.div_ceil(4);
    BoundedBrowserSnapshot {
        snapshot: bounded,
        context_budget: BrowserSnapshotContextBudget {
            max_characters: SNAPSHOT_LIMIT_TOTAL,
            serialized_characters,
            estimated_tokens,
            truncated_strings,
            duplicate_console_entries,
            omitted,
            omitted_failures,
        },
    }
}
