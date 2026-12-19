//! The `aiden-design://` custom protocol request handler
//! (`main/services/design-canvas/protocol.ts` and `protocol-main.ts`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_design_core::url::DESIGN_SCHEME;
use aiden_fs::read_regular_file;
use indexmap::IndexMap;

use crate::canvas_store::grants::DesignGrantRegistry;
use crate::canvas_store::resolve_core::{DESIGN_MAX_FILE_BYTES, DesignResolveResult, resolve_design_file};
use crate::canvas_store::store::BoxFuture;

/// Fixed Content-Security-Policy carried by every `aiden-design://` response.
pub const DESIGN_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src aiden-design: 'unsafe-inline'; style-src aiden-design: 'unsafe-inline'; img-src aiden-design: data: blob:; font-src aiden-design: data:; media-src aiden-design: blob:; connect-src 'none'; frame-src 'none'; form-action 'none'; base-uri 'none'";

/// Fixed relative path of the injected host bridge script.
pub const DESIGN_BRIDGE_PATH: &str = "__aiden/bridge.js";

const LIBRARY_PREFIX: &str = "__aiden/lib/";

/// Real host bridge JavaScript source served from `__aiden/bridge.js`, embedded byte-identical
/// from the built `design-bridge.js` resource (`main/services/design-canvas/bridge-source.ts`).
pub const DESIGN_BRIDGE_SOURCE: &str = include_str!("../../resources/design-bridge.js");

/// Returns the embedded host bridge JavaScript source (`designBridgeSource()`).
pub fn design_bridge_source() -> &'static str {
    DESIGN_BRIDGE_SOURCE
}

/// Vendored host library payload served under `__aiden/lib/<name>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignLibrary {
    /// Raw library bytes.
    pub bytes: Vec<u8>,
    /// MIME type header value.
    pub mime_type: String,
}

/// Incoming request to the `aiden-design://` protocol handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignRequest {
    /// Raw request URL.
    pub url: String,
    /// HTTP method (defaults to `"GET"`).
    pub method: String,
}

impl DesignRequest {
    /// Creates a `GET` request for `url`.
    pub fn get(url: impl Into<String>) -> Self {
        Self { url: url.into(), method: "GET".to_owned() }
    }

    /// Creates a request with an explicit HTTP method.
    pub fn with_method(url: impl Into<String>, method: impl Into<String>) -> Self {
        Self { url: url.into(), method: method.into() }
    }
}

/// HTTP-like response produced by [`design_response`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignResponse {
    /// HTTP status code.
    pub status: u16,
    /// Optional status reason phrase.
    pub status_text: String,
    /// Lowercase header map (multi-value headers joined with `", "` on append, matching Fetch `Headers`).
    headers: IndexMap<String, String>,
    /// Response body bytes (empty for `HEAD`).
    pub body: Vec<u8>,
}

impl DesignResponse {
    /// Creates a response with status, status text, headers, and body.
    pub fn new(status: u16, status_text: impl Into<String>, headers: IndexMap<String, String>, body: Vec<u8>) -> Self {
        let mut normalized = IndexMap::new();
        for (k, v) in headers {
            normalized.insert(k.to_ascii_lowercase(), v);
        }
        Self { status, status_text: status_text.into(), headers: normalized, body }
    }

    /// Gets a header value case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }

    /// Every header, lowercase names first seen first.
    pub fn headers(&self) -> &IndexMap<String, String> {
        &self.headers
    }

    /// Appends a header value (joining with `", "` if already present, matching Fetch `Headers.append`).
    pub fn append_header(&mut self, name: &str, value: &str) {
        let key = name.to_ascii_lowercase();
        if let Some(existing) = self.headers.get_mut(&key) {
            existing.push_str(", ");
            existing.push_str(value);
        } else {
            self.headers.insert(key, value.to_owned());
        }
    }

    /// Decodes the body as UTF-8 (lossy for binary/latin1 tests).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// File reader hook for [`DesignResponseDeps`].
pub type ReadFileFn = Arc<dyn Fn(PathBuf) -> BoxFuture<'static, Result<Vec<u8>, String>> + Send + Sync>;

/// Vendored library reader hook for [`DesignResponseDeps`].
pub type ReadLibraryFn = Arc<dyn Fn(String) -> BoxFuture<'static, Option<DesignLibrary>> + Send + Sync>;

/// Dependencies for [`design_response`].
#[derive(Clone)]
pub struct DesignResponseDeps {
    /// Live grant registry.
    pub grants: Arc<DesignGrantRegistry>,
    /// Reads resolved workspace file bytes.
    pub read_file: ReadFileFn,
    /// Reads a vendored library under `__aiden/lib/<name>`.
    pub read_library: ReadLibraryFn,
}

/// Optional overrides for [`design_protocol_handler`] and [`register_design_protocol`].
pub struct DesignProtocolDeps {
    /// Live grant registry.
    pub grants: Arc<DesignGrantRegistry>,
    /// Optional custom file reader (defaults to [`read_design_file`]).
    pub read_file: Option<ReadFileFn>,
    /// Optional custom library reader (defaults to [`read_design_host_library`]).
    pub read_library: Option<ReadLibraryFn>,
}

fn status_text(status: u16) -> &'static str {
    match status {
        403 => "Forbidden",
        404 => "Not found",
        405 => "Method not allowed",
        413 => "Too large",
        _ => "",
    }
}

fn standard_headers(content_type: &str) -> IndexMap<String, String> {
    let mut h = IndexMap::new();
    h.insert("content-type".to_owned(), content_type.to_owned());
    h.insert("content-security-policy".to_owned(), DESIGN_CONTENT_SECURITY_POLICY.to_owned());
    h.insert("cache-control".to_owned(), "no-store".to_owned());
    h.insert("x-content-type-options".to_owned(), "nosniff".to_owned());
    h
}

fn failure(status: u16) -> DesignResponse {
    let text = status_text(status);
    DesignResponse::new(status, text, standard_headers("text/plain; charset=utf-8"), text.as_bytes().to_vec())
}

fn ok(bytes: Vec<u8>, content_type: &str, head: bool) -> DesignResponse {
    DesignResponse::new(200, "OK", standard_headers(content_type), if head { Vec::new() } else { bytes })
}

fn is_valid_library_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 || name.contains("..") {
        return false;
    }
    if !matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9') {
        return false;
    }
    bytes[1..].iter().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-'))
}

/// Splits the raw `aiden-design://` URL without WHATWG normalization so encoded `..` stays visible.
fn parse_design_url(url: &str) -> Option<(&str, &str)> {
    let prefix = format!("{DESIGN_SCHEME}://");
    if url.len() < prefix.len() || !url.is_char_boundary(prefix.len()) {
        return None;
    }
    if !url[..prefix.len()].eq_ignore_ascii_case(&prefix) {
        return None;
    }
    let rest = &url[prefix.len()..];
    let without_query = match rest.find(['?', '#']) {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    let slash = without_query.find('/')?;
    if slash == 0 {
        return None;
    }
    Some((&without_query[..slash], &without_query[slash + 1..]))
}

fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// Finds the byte index just past the closing `>` of the first `<tag` followed by whitespace, `>`, or `/`.
fn after_tag_bytes(bytes: &[u8], needle_lower: &[u8], anchored_start: bool, allow_slash: bool) -> Option<usize> {
    let n = needle_lower.len();
    let start_pos = if anchored_start {
        let mut i = 0;
        while i < bytes.len() && is_ascii_ws(bytes[i]) {
            i += 1;
        }
        i
    } else {
        0
    };
    let end_limit = if anchored_start { start_pos.saturating_add(1).min(bytes.len()) } else { bytes.len() };
    for i in start_pos..end_limit {
        if i + n >= bytes.len() {
            break;
        }
        let matches = bytes[i..i + n].iter().zip(needle_lower.iter()).all(|(a, b)| a.to_ascii_lowercase() == *b);
        if !matches {
            continue;
        }
        let next = bytes[i + n];
        let boundary_ok = is_ascii_ws(next) || next == b'>' || (allow_slash && next == b'/');
        if !boundary_ok {
            continue;
        }
        if let Some(rel_close) = bytes[i..].iter().position(|&b| b == b'>') {
            return Some(i + rel_close + 1);
        }
        return None;
    }
    None
}

/// Injects the host bridge `<script>` tag right after `<head …>`, else `<html …>`, else a leading
/// `<!doctype …>`, else at byte 0. Operates directly on raw bytes (latin1-equivalent) so non-UTF-8
/// bytes in the design document are preserved byte-for-byte.
pub fn inject_design_bridge(bytes: &[u8], grant: &str) -> Vec<u8> {
    let tag = format!("<script src=\"{DESIGN_SCHEME}://{grant}/{DESIGN_BRIDGE_PATH}\"></script>");
    let at = after_tag_bytes(bytes, b"<head", false, true)
        .or_else(|| after_tag_bytes(bytes, b"<html", false, true))
        .or_else(|| after_tag_bytes(bytes, b"<!doctype", true, false))
        .unwrap_or(0);
    let mut out = Vec::with_capacity(bytes.len() + tag.len());
    out.extend_from_slice(&bytes[..at]);
    out.extend_from_slice(tag.as_bytes());
    out.extend_from_slice(&bytes[at..]);
    out
}

/// Handles one `aiden-design://` request.
pub async fn design_response(request: &DesignRequest, deps: &DesignResponseDeps) -> DesignResponse {
    let method = request.method.to_ascii_uppercase();
    let Some((raw_grant, raw_path)) = parse_design_url(&request.url) else {
        return failure(404);
    };
    let Some(grant) = deps.grants.resolve(raw_grant) else {
        return failure(404);
    };
    if method != "GET" && method != "HEAD" {
        return failure(405);
    }
    let head = method == "HEAD";

    if raw_path == DESIGN_BRIDGE_PATH {
        return ok(DESIGN_BRIDGE_SOURCE.as_bytes().to_vec(), "text/javascript; charset=utf-8", head);
    }
    if raw_path.starts_with("__aiden/") {
        let name = raw_path.strip_prefix(LIBRARY_PREFIX).unwrap_or("");
        if !is_valid_library_name(name) {
            return failure(404);
        }
        return match (deps.read_library)(name.to_owned()).await {
            Some(lib) => ok(lib.bytes, &lib.mime_type, head),
            None => failure(404),
        };
    }

    let resolved = resolve_design_file(Path::new(&grant.workspace_root), raw_path);
    let (absolute, mime_type) = match resolved {
        DesignResolveResult::Ok { absolute, mime_type, .. } => (absolute, mime_type),
        DesignResolveResult::Err { status } => return failure(status),
    };
    let bytes = match (deps.read_file)(absolute).await {
        Ok(b) => b,
        Err(_) => return failure(404),
    };
    if bytes.len() as u64 > DESIGN_MAX_FILE_BYTES {
        return failure(413);
    }
    let body = if mime_type.starts_with("text/html") { inject_design_bridge(&bytes, raw_grant) } else { bytes };
    ok(body, mime_type, head)
}

/// Opens without following a final symlink (`O_NOFOLLOW | O_NONBLOCK`) and reads up to [`DESIGN_MAX_FILE_BYTES`].
pub fn read_design_file(absolute: &Path) -> Result<Vec<u8>, String> {
    read_regular_file(absolute, Some(DESIGN_MAX_FILE_BYTES), None).map_err(|e| e.to_string())
}

/// Default vendored host library reader backed by [`aiden_genui_core::host_libraries::read_generative_ui_host_library`].
pub fn read_design_host_library(name: &str) -> Option<DesignLibrary> {
    aiden_genui_core::host_libraries::read_generative_ui_host_library(name)
        .map(|payload| DesignLibrary { bytes: payload.bytes, mime_type: payload.mime_type.to_owned() })
}

/// Async handler type registered for the `aiden-design` scheme.
pub type DesignProtocolHandlerFn = Arc<dyn Fn(DesignRequest) -> BoxFuture<'static, DesignResponse> + Send + Sync>;

/// Builds the protocol handler for `aiden-design://`, catching panics as 404.
pub fn design_protocol_handler(deps: DesignProtocolDeps) -> DesignProtocolHandlerFn {
    let read_file: ReadFileFn =
        deps.read_file.unwrap_or_else(|| Arc::new(|path| Box::pin(async move { read_design_file(&path) })));
    let read_library: ReadLibraryFn =
        deps.read_library.unwrap_or_else(|| Arc::new(|name| Box::pin(async move { read_design_host_library(&name) })));
    let handler_deps = Arc::new(DesignResponseDeps { grants: deps.grants, read_file, read_library });
    Arc::new(move |request: DesignRequest| {
        let deps = Arc::clone(&handler_deps);
        Box::pin(async move { design_response(&request, &deps).await })
    })
}

/// Protocol registration target abstraction (mirrors Electron `protocol.handle`).
pub trait DesignProtocolTarget: Send + Sync {
    /// Registers `handler` for `scheme`.
    fn handle(&self, scheme: &str, handler: DesignProtocolHandlerFn);
}

/// Deduplicated protocol registrar (mirrors `registeredTargets` `WeakSet` in `protocol.ts`).
#[derive(Default)]
pub struct DesignProtocolRegistrar {
    registered: Mutex<HashSet<usize>>,
}

impl DesignProtocolRegistrar {
    /// Creates an empty registrar.
    pub fn new() -> Self {
        Self::default()
    }

    /// Wires the `aiden-design` handler to `target` at most once per target instance.
    pub fn register<T: DesignProtocolTarget>(&self, target: &Arc<T>, deps: DesignProtocolDeps) {
        let key = Arc::as_ptr(target) as usize;
        {
            let mut set = self.registered.lock().unwrap_or_else(|e| e.into_inner());
            if !set.insert(key) {
                return;
            }
        }
        target.handle(DESIGN_SCHEME, design_protocol_handler(deps));
    }
}
