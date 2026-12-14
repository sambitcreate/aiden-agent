//! Base64-VLQ Source Map v3 decoder and loopback/workspace-confined local resolver
//! (`main/services/browser/grab-source-map.ts`).

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_shared::browser_element_grab::GrabbedElementSourceLocation;
use base64::Engine as _;
use indexmap::IndexMap;
use regex::Regex;
use url::Url;

const MAX_SOURCE_MAP_BYTES: usize = 10 * 1024 * 1024;
const SOURCE_MAP_TIMEOUT_MS: u64 = 1_500;
const SOURCE_MAP_CACHE_LIMIT: usize = 25;
const MAX_SOURCE_MAPPING_PRAGMA_CHARS: usize = (MAX_SOURCE_MAP_BYTES * 4).div_ceil(3) + 1024;
const SOURCE_MAPPING_URL_KEY: &str = "sourceMappingURL=";

/// Raw source hint from React/DOM inspector.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawGrabSourceHint {
    /// Original file name if available.
    #[serde(default)]
    pub file_name: Option<String>,
    /// 1-based line number.
    #[serde(default)]
    pub line_number: Option<u32>,
    /// 1-based column number.
    #[serde(default)]
    pub column_number: Option<u32>,
    /// React 19 `_debugStack`.
    #[serde(default)]
    pub debug_stack: Option<String>,
}

/// Decoded original source position (`DecodedSourcePosition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedSourcePosition {
    /// Source file path or URL.
    pub source: String,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number.
    pub column: u32,
}

/// Parsed Source Map v3 JSON (`ParsedSourceMapV3`).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedSourceMapV3 {
    /// Must be `3`.
    pub version: u32,
    /// Original source names.
    pub sources: Vec<String>,
    /// Optional sourceRoot prefix.
    #[serde(default)]
    pub source_root: Option<String>,
    /// Base64-VLQ mappings string.
    pub mappings: String,
}

#[derive(Debug, Clone)]
struct DecodedSegment {
    gen_col: i32,
    source_idx: i32,
    orig_line: i32,
    orig_col: i32,
}

/// Pre-indexed per-line Source Map v3 (`IndexedSourceMap`).
#[derive(Debug, Clone)]
pub struct IndexedSourceMap {
    sources: Vec<String>,
    source_root: String,
    lines: Vec<Vec<DecodedSegment>>,
}

fn vlq_digit(b: u8) -> i32 {
    match b {
        b'A'..=b'Z' => (b - b'A') as i32,
        b'a'..=b'z' => (b - b'a') as i32 + 26,
        b'0'..=b'9' => (b - b'0') as i32 + 52,
        b'+' => 62,
        b'/' => 63,
        _ => -1,
    }
}

/// Decode standard Base64-VLQ Source Map v3 mappings (`decodeSourceMapMappings`).
pub fn decode_source_map_mappings(map: &ParsedSourceMapV3) -> IndexedSourceMap {
    let bytes = map.mappings.as_bytes();
    let len = bytes.len();
    let mut index = 0usize;
    let mut lines = Vec::new();
    let mut current_line = Vec::new();

    let mut gen_col: i32 = 0;
    let mut source_idx: i32 = 0;
    let mut orig_line: i32 = 0;
    let mut orig_col: i32 = 0;

    let decode_vlq = |idx: &mut usize| -> Option<i32> {
        let mut result: i32 = 0;
        let mut shift: u32 = 0;
        while *idx < len {
            let digit = vlq_digit(bytes[*idx]);
            if digit < 0 {
                return None;
            }
            *idx += 1;
            result |= (digit & 31) << shift;
            shift += 5;
            if (digit & 32) == 0 {
                let negative = (result & 1) == 1;
                let value = result >> 1;
                return Some(if negative { -value } else { value });
            }
            if shift > 30 {
                return None;
            }
        }
        None
    };

    while index < len {
        match bytes[index] {
            b';' => {
                lines.push(std::mem::take(&mut current_line));
                gen_col = 0;
                index += 1;
            }
            b',' => {
                index += 1;
            }
            _ => {
                let Some(gen_col_delta) = decode_vlq(&mut index) else {
                    break;
                };
                gen_col += gen_col_delta;
                if index < len && bytes[index] != b',' && bytes[index] != b';' {
                    let (Some(src_d), Some(line_d), Some(col_d)) =
                        (decode_vlq(&mut index), decode_vlq(&mut index), decode_vlq(&mut index))
                    else {
                        break;
                    };
                    source_idx += src_d;
                    orig_line += line_d;
                    orig_col += col_d;
                    if index < len && bytes[index] != b',' && bytes[index] != b';' {
                        let _ = decode_vlq(&mut index);
                    }
                    current_line.push(DecodedSegment { gen_col, source_idx, orig_line, orig_col });
                }
            }
        }
    }
    lines.push(current_line);

    IndexedSourceMap { sources: map.sources.clone(), source_root: map.source_root.clone().unwrap_or_default(), lines }
}

/// Look up a 1-based generated `(line, column)` (`lookupOriginalPosition`).
pub fn lookup_original_position(
    indexed: &IndexedSourceMap,
    generated_line: u32,
    generated_column: u32,
) -> Option<DecodedSourcePosition> {
    if generated_line < 1 || (generated_line as usize) > indexed.lines.len() {
        return None;
    }
    let line_segments = &indexed.lines[(generated_line - 1) as usize];
    if line_segments.is_empty() {
        return None;
    }
    let target_col = generated_column.saturating_sub(1) as i32;
    let mut lo = 0isize;
    let mut hi = (line_segments.len() - 1) as isize;
    let mut best = -1isize;
    while lo <= hi {
        let mid = (lo + hi) >> 1;
        if line_segments[mid as usize].gen_col <= target_col {
            best = mid;
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }
    let seg = if best >= 0 { &line_segments[best as usize] } else { &line_segments[0] };
    let raw_source = indexed.sources.get(usize::try_from(seg.source_idx).ok()?)?;
    if raw_source.is_empty() {
        return None;
    }
    let has_scheme = Regex::new(r"^[a-zA-Z][a-zA-Z\d+.-]*:").ok().is_some_and(|r| r.is_match(raw_source));
    let combined = if !indexed.source_root.is_empty() && !raw_source.starts_with('/') && !has_scheme {
        format!("{}/{}", indexed.source_root.trim_end_matches('/'), raw_source.trim_start_matches('/'))
    } else {
        raw_source.clone()
    };
    Some(DecodedSourcePosition {
        source: combined,
        line: (seg.orig_line + 1).max(1) as u32,
        column: (seg.orig_col + 1).max(1) as u32,
    })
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

fn is_strictly_inside(root: &Path, file: &Path) -> bool {
    file != root && file.strip_prefix(root).is_ok()
}

fn has_allowed_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "js" | "mjs" | "cjs" | "map"))
}

/// Validates a `file://` URL points to `.js`/`.mjs`/`.cjs`/`.map` strictly inside `workspace_root`
/// (`allowedLocalSourceMapFilePath`).
pub fn allowed_local_source_map_file_path(raw_url: &str, workspace_root: Option<&Path>) -> Option<PathBuf> {
    let parsed = Url::parse(raw_url).ok()?;
    if parsed.scheme() != "file" {
        return None;
    }
    let file_path = parsed.to_file_path().ok()?;
    if !has_allowed_extension(&file_path) {
        return None;
    }
    let root = workspace_root?;
    let resolved_root = std::fs::canonicalize(root).unwrap_or_else(|_| normalize_lexical(root));
    let resolved_file = std::fs::canonicalize(&file_path).unwrap_or_else(|_| normalize_lexical(&file_path));
    if !has_allowed_extension(&resolved_file) {
        return None;
    }
    is_strictly_inside(&resolved_root, &resolved_file).then_some(resolved_file)
}

/// Strict loopback-or-file-only URL guard (`isAllowedSourceMapUrl`).
pub fn is_allowed_source_map_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    if parsed.scheme() == "file" {
        return true;
    }
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    matches!(
        parsed.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    )
}

/// Where a page's own source hints may be read from (`GrabSourceAuthority`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrabSourceAuthority {
    /// Exact loopback HTTP(S) origin.
    Http { origin: String },
    /// Local `file://` document inside workspace.
    File,
}

/// Derive source authority from the authoritative page URL (`grabSourceAuthority`).
pub fn grab_source_authority(page_url: Option<&str>) -> Option<GrabSourceAuthority> {
    let page_url = page_url?;
    let mut parsed = Url::parse(page_url).ok()?;
    if parsed.scheme() == "file" {
        return Some(GrabSourceAuthority::File);
    }
    let _ignored = parsed.set_username("");
    let _ignored = parsed.set_password(None);
    is_allowed_source_map_url(parsed.as_str())
        .then(|| GrabSourceAuthority::Http { origin: parsed.origin().ascii_serialization() })
}

/// Whether two page URLs grant the same source authority (`sameGrabSourceAuthority`).
pub fn same_grab_source_authority(first: Option<&str>, second: Option<&str>) -> bool {
    grab_source_authority(first) == grab_source_authority(second)
}

/// Whether a guest-supplied bundle or map URL falls under `authority` (`isAuthorizedSourceUrl`).
pub fn is_authorized_source_url(raw_url: &str, authority: Option<&GrabSourceAuthority>) -> bool {
    let Some(authority) = authority else {
        return false;
    };
    if !is_allowed_source_map_url(raw_url) {
        return false;
    }
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    match authority {
        GrabSourceAuthority::File => parsed.scheme() == "file",
        GrabSourceAuthority::Http { origin } => {
            parsed.scheme() != "file" && parsed.origin().ascii_serialization() == *origin
        }
    }
}

/// Normalize Webpack, Turbopack, Vite, RSC, and `file://` paths (`normalizeBundlerSourcePath`).
pub fn normalize_bundler_source_path(raw_path: &str, workspace_root: Option<&Path>) -> String {
    let mut cleaned = raw_path.trim().to_owned();
    if cleaned.is_empty() {
        return String::new();
    }
    if let Some(idx) = cleaned.find(['?', '#']) {
        cleaned.truncate(idx);
    }
    if let Ok(re) = Regex::new(r"(?i)^rsc://React/Server/") {
        cleaned = re.replace(&cleaned, "").into_owned();
    }
    if let Ok(re) = Regex::new(r"(?i)^webpack-internal:///(?:\([^)]+\)/)?\.?/") {
        cleaned = re.replace(&cleaned, "").into_owned();
    }
    if let Ok(re) = Regex::new(r"(?i)^webpack://[^/]*/\.?/") {
        cleaned = re.replace(&cleaned, "").into_owned();
    }
    if let Ok(re) = Regex::new(r"(?i)^webpack:///") {
        cleaned = re.replace(&cleaned, "").into_owned();
    }
    if let Ok(re) = Regex::new(r"(?i)^turbopack:///\[project\]/") {
        cleaned = re.replace(&cleaned, "").into_owned();
    }
    if let Ok(re) = Regex::new(r"(?i)^turbopack:///") {
        cleaned = re.replace(&cleaned, "").into_owned();
    }
    if let Ok(re) = Regex::new(r"(?i)^\[project\]/") {
        cleaned = re.replace(&cleaned, "").into_owned();
    }
    if let Some(rest) = cleaned.strip_prefix("/@fs/") {
        cleaned = rest.to_owned();
    } else if let Ok(re) = Regex::new(r"(?i)^https?://(?:localhost|127\.0\.0\.1|\[::1\])(?::\d+)?/@fs/") {
        cleaned = re.replace(&cleaned, "/").into_owned();
    }
    if cleaned.starts_with("file://") {
        if let Ok(u) = Url::parse(&cleaned)
            && let Ok(p) = u.to_file_path()
        {
            cleaned = p.to_string_lossy().into_owned();
        } else if let Ok(re) = Regex::new(r"(?i)^file://") {
            cleaned = re.replace(&cleaned, "").into_owned();
        }
    }
    if let Some(rest) = cleaned.strip_prefix("./") {
        cleaned = rest.to_owned();
    }
    if let Some(root) = workspace_root
        && Path::new(&cleaned).is_absolute()
    {
        let resolved_root = normalize_lexical(root);
        let resolved_file = normalize_lexical(Path::new(&cleaned));
        if let Ok(rel) = resolved_file.strip_prefix(&resolved_root)
            && !rel.as_os_str().is_empty()
        {
            cleaned = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        }
    }
    cleaned.chars().take(512).collect()
}

/// One parsed stack frame (`ParsedStackFrame`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedStackFrame {
    /// Script URL.
    pub url: String,
    /// 1-based line.
    pub line: u32,
    /// 1-based column.
    pub column: u32,
}

/// Extract userland frames from a React 19 `_debugStack` (`parseDebugStackFrames`).
pub fn parse_debug_stack_frames(debug_stack: &str) -> Vec<ParsedStackFrame> {
    let ignored = Regex::new(
        r"(?i)/node_modules/|react-dom|react_jsx|scheduler\.development|webpack/runtime|__vite/client|@react-refresh",
    )
    .ok();
    let paren_re = Regex::new(r"\(([^()]+):(\d+):(\d+)\)\s*$").ok();
    let at_re = Regex::new(r"^\s*at\s+(?:async\s+)?([^\s()]+):(\d+):(\d+)\s*$").ok();
    let ff_re = Regex::new(r"@([^\s@]+):(\d+):(\d+)\s*$").ok();

    let mut frames = Vec::new();
    for raw_line in debug_stack.lines().take(30) {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let caps = paren_re
            .as_ref()
            .and_then(|r| r.captures(line))
            .or_else(|| at_re.as_ref().and_then(|r| r.captures(line)))
            .or_else(|| ff_re.as_ref().and_then(|r| r.captures(line)));
        let Some(caps) = caps else { continue };
        let url = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
        let Ok(line_num) = caps.get(2).map(|m| m.as_str()).unwrap_or("").parse::<u32>() else { continue };
        let Ok(col_num) = caps.get(3).map(|m| m.as_str()).unwrap_or("").parse::<u32>() else { continue };
        if url.is_empty() || line_num < 1 || col_num < 1 {
            continue;
        }
        if ignored.as_ref().is_some_and(|r| r.is_match(url)) {
            continue;
        }
        frames.push(ParsedStackFrame { url: url.to_owned(), line: line_num, column: col_num });
    }
    frames
}

fn extract_source_mapping_url(js_content: &str) -> Option<String> {
    let tail = if js_content.len() > MAX_SOURCE_MAPPING_PRAGMA_CHARS {
        let start = js_content.len() - MAX_SOURCE_MAPPING_PRAGMA_CHARS;
        // Align to char boundary
        let mut s = start;
        while s < js_content.len() && !js_content.is_char_boundary(s) {
            s += 1;
        }
        &js_content[s..]
    } else {
        js_content
    };
    let pragma_re = Regex::new(r"^\s*//[#@]\s*$").ok()?;
    let mut from = tail.len();
    while from > 0 {
        let idx = tail[..from].rfind(SOURCE_MAPPING_URL_KEY)?;
        from = idx;
        let line_start = tail[..idx].rfind('\n').map(|p| p + 1).unwrap_or(0);
        if !pragma_re.is_match(&tail[line_start..idx]) {
            continue;
        }
        let rest = &tail[idx + SOURCE_MAPPING_URL_KEY.len()..];
        let url: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
        if !url.is_empty() {
            return Some(url);
        }
    }
    None
}

fn parse_inline_data_source_map(data_url: &str) -> Option<ParsedSourceMapV3> {
    let re = Regex::new(r"(?i)^data:application/json(?:;charset=[^;,]+)?;base64,([A-Za-z0-9+/=]+)$").ok()?;
    let caps = re.captures(data_url.trim())?;
    let b64 = caps.get(1)?.as_str();
    if (b64.len() * 3) / 4 > MAX_SOURCE_MAP_BYTES {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    if decoded.len() > MAX_SOURCE_MAP_BYTES {
        return None;
    }
    let parsed: ParsedSourceMapV3 = serde_json::from_slice(&decoded).ok()?;
    (parsed.version == 3).then_some(parsed)
}

/// Request options the resolver passes with every loopback fetch (the TS `fetchImpl` init).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceMapFetchOptions {
    /// Always `"GET"`.
    pub method: &'static str,
    /// Always `"error"`: a redirect fails the fetch instead of leaving loopback.
    pub redirect: &'static str,
    /// Abort deadline in milliseconds (1500).
    pub timeout_ms: u64,
}

const SOURCE_MAP_FETCH_OPTIONS: SourceMapFetchOptions =
    SourceMapFetchOptions { method: "GET", redirect: "error", timeout_ms: SOURCE_MAP_TIMEOUT_MS };

/// Injectable fetcher for loopback HTTP and local workspace source maps.
pub trait SourceMapTransport: Send + Sync {
    /// Fetch a loopback HTTP(S) URL honouring `options` (`redirect: error`, 1500ms timeout).
    fn fetch_text(&self, url: &str, options: &SourceMapFetchOptions) -> Option<String>;
    /// Read a canonical local workspace file.
    fn read_file(&self, path: &Path) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }
    /// Canonicalize a local path.
    fn realpath(&self, path: &Path) -> Option<PathBuf> {
        std::fs::canonicalize(path).ok()
    }
}

/// Default loopback HTTP transport using `ureq` with `max_redirects(0)` and 1500ms timeout.
pub struct DefaultSourceMapTransport;

impl SourceMapTransport for DefaultSourceMapTransport {
    fn fetch_text(&self, url: &str, options: &SourceMapFetchOptions) -> Option<String> {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(options.timeout_ms)))
            .max_redirects(if options.redirect == "error" { 0 } else { 10 })
            .build();
        let agent: ureq::Agent = config.into();
        let mut resp = agent.get(url).call().ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let mut buf = Vec::new();
        use std::io::Read as _;
        resp.body_mut().as_reader().take((MAX_SOURCE_MAP_BYTES + 1) as u64).read_to_end(&mut buf).ok()?;
        if buf.len() > MAX_SOURCE_MAP_BYTES {
            return None;
        }
        String::from_utf8(buf).ok()
    }
}

/// Local VLQ source-map resolver with 25-entry LRU cache (`LocalGrabSourceMapResolver`).
pub struct LocalGrabSourceMapResolver {
    cache: Mutex<IndexMap<String, Option<IndexedSourceMap>>>,
    transport: Arc<dyn SourceMapTransport>,
}

impl Default for LocalGrabSourceMapResolver {
    fn default() -> Self {
        Self::new(Arc::new(DefaultSourceMapTransport))
    }
}

impl LocalGrabSourceMapResolver {
    /// Create a resolver backed by `transport`.
    pub fn new(transport: Arc<dyn SourceMapTransport>) -> Self {
        Self { cache: Mutex::new(IndexMap::new()), transport }
    }

    fn canonical_workspace_file(&self, url: &str, workspace_root: Option<&Path>) -> Option<PathBuf> {
        let lexical = allowed_local_source_map_file_path(url, workspace_root)?;
        let root = self.transport.realpath(workspace_root?)?;
        let file = self.transport.realpath(&lexical)?;
        if !has_allowed_extension(&file) || !is_strictly_inside(&root, &file) {
            return None;
        }
        Some(file)
    }

    fn cache_get(&self, key: &str) -> Option<Option<IndexedSourceMap>> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let val = guard.shift_remove(key)?;
        guard.insert(key.to_owned(), val.clone());
        Some(val)
    }

    fn cache_set(&self, key: String, value: Option<IndexedSourceMap>) {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.shift_remove(&key);
        guard.insert(key, value);
        while guard.len() > SOURCE_MAP_CACHE_LIMIT {
            guard.shift_remove_index(0);
        }
    }

    fn fetch_local_text(
        &self,
        url: &str,
        authority: &GrabSourceAuthority,
        workspace_root: Option<&Path>,
    ) -> Option<String> {
        if !is_authorized_source_url(url, Some(authority)) {
            return None;
        }
        let parsed = Url::parse(url).ok()?;
        if parsed.scheme() == "file" {
            let file_path = self.canonical_workspace_file(url, workspace_root)?;
            let buf = self.transport.read_file(&file_path)?;
            if buf.len() > MAX_SOURCE_MAP_BYTES {
                return None;
            }
            return String::from_utf8(buf).ok();
        }
        self.transport.fetch_text(url, &SOURCE_MAP_FETCH_OPTIONS)
    }

    fn load_source_map_for_bundle(
        &self,
        bundle_url: &str,
        authority: &GrabSourceAuthority,
        workspace_root: Option<&Path>,
    ) -> Option<IndexedSourceMap> {
        if !is_authorized_source_url(bundle_url, Some(authority)) {
            return None;
        }
        if bundle_url.starts_with("file:") && allowed_local_source_map_file_path(bundle_url, workspace_root).is_none() {
            return None;
        }
        let cache_key = if bundle_url.starts_with("file:") {
            format!("{}::{bundle_url}", workspace_root.map(|p| p.to_string_lossy()).unwrap_or_default())
        } else {
            bundle_url.to_owned()
        };
        if let Some(cached) = self.cache_get(&cache_key) {
            return cached;
        }

        let mut parsed_map: Option<ParsedSourceMapV3> = None;
        if let Some(js_text) = self.fetch_local_text(bundle_url, authority, workspace_root)
            && let Some(mapping_ref) = extract_source_mapping_url(&js_text)
        {
            if mapping_ref.starts_with("data:") {
                parsed_map = parse_inline_data_source_map(&mapping_ref);
            } else if let Ok(base) = Url::parse(bundle_url)
                && let Ok(map_url) = base.join(&mapping_ref)
                && let Some(map_text) = self.fetch_local_text(map_url.as_str(), authority, workspace_root)
                && let Ok(parsed) = serde_json::from_str::<ParsedSourceMapV3>(&map_text)
                && parsed.version == 3
            {
                parsed_map = Some(parsed);
            }
        }
        if parsed_map.is_none() {
            let direct = format!("{}.map", bundle_url.split(['?', '#']).next().unwrap_or(bundle_url));
            if let Some(map_text) = self.fetch_local_text(&direct, authority, workspace_root)
                && let Ok(parsed) = serde_json::from_str::<ParsedSourceMapV3>(&map_text)
                && parsed.version == 3
            {
                parsed_map = Some(parsed);
            }
        }
        let indexed = parsed_map.as_ref().map(decode_source_map_mappings);
        self.cache_set(cache_key, indexed.clone());
        indexed
    }

    /// Resolve a raw source hint into a normalized [`GrabbedElementSourceLocation`] (`resolveSourceHint`).
    pub fn resolve_source_hint(
        &self,
        hint: Option<&RawGrabSourceHint>,
        workspace_root: Option<&Path>,
        page_url: Option<&str>,
    ) -> Option<GrabbedElementSourceLocation> {
        let hint = hint?;
        let authority = grab_source_authority(page_url);
        if let Some(file_name) = &hint.file_name {
            let normalized = normalize_bundler_source_path(file_name, workspace_root);
            if !normalized.is_empty() {
                return Some(GrabbedElementSourceLocation {
                    file_path: normalized,
                    line: hint.line_number.map(u64::from),
                    column: hint.column_number.map(u64::from),
                    symbolicated: Some(false),
                });
            }
        }
        if let Some(debug_stack) = &hint.debug_stack {
            let frames = parse_debug_stack_frames(debug_stack);
            for frame in frames.iter().take(4) {
                if let Some(auth) = &authority
                    && is_authorized_source_url(&frame.url, Some(auth))
                    && let Some(map) = self.load_source_map_for_bundle(&frame.url, auth, workspace_root)
                    && let Some(orig) = lookup_original_position(&map, frame.line, frame.column)
                {
                    let file_path = normalize_bundler_source_path(&orig.source, workspace_root);
                    if !file_path.is_empty() {
                        return Some(GrabbedElementSourceLocation {
                            file_path,
                            line: Some(u64::from(orig.line)),
                            column: Some(u64::from(orig.column)),
                            symbolicated: Some(true),
                        });
                    }
                }
                let fallback = normalize_bundler_source_path(&frame.url, workspace_root);
                if !fallback.is_empty() {
                    return Some(GrabbedElementSourceLocation {
                        file_path: fallback,
                        line: Some(u64::from(frame.line)),
                        column: Some(u64::from(frame.column)),
                        symbolicated: Some(false),
                    });
                }
            }
        }
        None
    }
}
