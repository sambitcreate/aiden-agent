//! MCP Apps (the MCP UI extension, SEP-1865, spec revision `2026-01-26`): the pure contract
//! shared by main and the renderer (`renderer/shared/mcp-apps.ts`).
//!
//! A tool's `_meta.ui` names a `ui://` resource; the host renders that HTML in a sandboxed frame
//! and talks to it with JSON-RPC 2.0 over `postMessage`. Everything the app sends is untrusted and
//! passes through the parsers here before anything acts on it.

use std::collections::BTreeMap;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;

/// Spec revision supported by Aiden (`MCP_APP_PROTOCOL_VERSION`).
pub const MCP_APP_PROTOCOL_VERSION: &str = "2026-01-26";
/// Required resource MIME type (`MCP_APP_MIME_TYPE`).
pub const MCP_APP_MIME_TYPE: &str = "text/html;profile=mcp-app";
/// Extension capability key advertised on `initialize` (`MCP_APP_EXTENSION_ID`).
pub const MCP_APP_EXTENSION_ID: &str = "io.modelcontextprotocol/ui";
/// Required resource scheme (`MCP_APP_RESOURCE_SCHEME`).
pub const MCP_APP_RESOURCE_SCHEME: &str = "ui://";
/// Host for one-time app documents (`aiden-genui://mcp-app/<token>`).
pub const MCP_APP_DOCUMENT_HOST: &str = "mcp-app";
/// Protocol scheme shared with generative UI (`GENERATIVE_UI_PROTOCOL_SCHEME`).
pub const MCP_APP_DOCUMENT_SCHEME: &str = "aiden-genui";
/// Scripts only: no same-origin, popups, forms, top navigation or downloads.
pub const MCP_APP_IFRAME_SANDBOX: &str = "allow-scripts";
/// Permissions policy denying every sensitive browser device capability.
pub const MCP_APP_PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=(), clipboard-read=(), display-capture=(), usb=(), serial=(), hid=(), bluetooth=(), payment=()";
/// All an app learns when Aiden's rules refuse one of its tool calls (`MCP_APP_REFUSED_TEXT`).
pub const MCP_APP_REFUSED_TEXT: &str = "Refused by your rules.";

/// Default app frame height in CSS pixels (`MCP_APP_DEFAULT_HEIGHT`).
pub const MCP_APP_DEFAULT_HEIGHT: u32 = 320;
/// Minimum app frame height in CSS pixels (`MCP_APP_MIN_HEIGHT`).
pub const MCP_APP_MIN_HEIGHT: u32 = 80;
/// Maximum app frame height in CSS pixels (`MCP_APP_MAX_HEIGHT`).
pub const MCP_APP_MAX_HEIGHT: u32 = 1600;

/// Hard caps shared across main and renderer (`MCP_APP_LIMITS`).
pub mod limits {
    /// One app HTML document (2 MiB).
    pub const HTML_BYTES: usize = 2 * 1024 * 1024;
    /// All app documents and tool data kept for one chat (16 MiB).
    pub const CHAT_BYTES: usize = 16 * 1024 * 1024;
    /// Maximum apps per chat.
    pub const APPS_PER_CHAT: usize = 64;
    /// Tool arguments or result handed to the app (256 KiB).
    pub const TOOL_DATA_BYTES: usize = 256 * 1024;
    /// One `ui/update-model-context` after normalization (16 KiB).
    pub const MODEL_CONTEXT_BYTES: usize = 16 * 1024;
    /// Everything apps add to one turn's note (32 KiB).
    pub const MODEL_CONTEXT_TURN_BYTES: usize = 32 * 1024;
    /// One JSON-RPC message from the frame (256 KiB).
    pub const MESSAGE_BYTES: usize = 256 * 1024;
    /// One `ui/download-file` message (base64 of 10 MiB plus envelope).
    pub const DOWNLOAD_MESSAGE_BYTES: usize = (10_usize * 1024 * 1024 * 4).div_ceil(3) + 64 * 1024;
    /// Maximum characters in `ui/message`.
    pub const MESSAGE_CHARS: usize = 4000;
    /// Maximum CSP domains per directive.
    pub const DOMAINS: usize = 16;
    /// Maximum characters per CSP domain entry.
    pub const DOMAIN_CHARS: usize = 256;
    /// Maximum characters in a `ui://` resource URI.
    pub const RESOURCE_URI_CHARS: usize = 2048;
    /// Maximum total bytes in one `ui/download-file`.
    pub const DOWNLOAD_BYTES: usize = 10 * 1024 * 1024;
    /// Maximum files in one `ui/download-file`.
    pub const DOWNLOAD_FILES: usize = 4;
    /// Maximum concurrent in-flight JSON-RPC requests per frame.
    pub const PENDING_REQUESTS: usize = 16;
    /// Maximum review JSON characters on an approval card; larger calls are refused, never cut.
    pub const APPROVAL_ARGUMENT_CHARS: usize = 4000;
    /// Maximum `tools/call` or `ui/update-model-context` requests per window.
    pub const TOOL_CALLS: usize = 20;
    /// Sliding window for `TOOL_CALLS` (10 seconds).
    pub const TOOL_CALL_WINDOW_MS: u64 = 10_000;
}

/// Supported display modes (`MCP_APP_HOST_DISPLAY_MODES`).
pub const MCP_APP_HOST_DISPLAY_MODES: [&str; 2] = ["inline", "fullscreen"];

// ---------------------------------------------------------------------------
// Tool metadata

/// Who may call a tool (`McpAppVisibility`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpAppVisibility {
    /// Visible to the model.
    Model,
    /// Callable by an MCP App frame.
    App,
}

/// The `ui://` resource a tool renders its results with (`McpAppToolUi`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpAppToolUi {
    /// `ui://...` URI.
    pub resource_uri: String,
}

fn ui_meta(meta: Option<&Value>) -> Option<&Map<String, Value>> {
    meta?.as_object()?.get("ui")?.as_object()
}

fn bounded_text(value: Option<&Value>, limit: usize) -> Option<&str> {
    let text = value?.as_str()?;
    let len = text.encode_utf16().count();
    if len == 0 || len > limit {
        return None;
    }
    if text.chars().any(|c| (c as u32) <= 0x1f || (c as u32) == 0x7f) {
        return None;
    }
    Some(text)
}

/// The `ui://` resource a tool renders its results with, from `_meta.ui.resourceUri` (or the
/// deprecated flat `_meta["ui/resourceUri"]` key) (`mcpAppToolUi`).
pub fn mcp_app_tool_ui(meta: Option<&Value>) -> Option<McpAppToolUi> {
    let nested = ui_meta(meta).and_then(|u| u.get("resourceUri"));
    let flat = meta.and_then(Value::as_object).and_then(|m| m.get("ui/resourceUri"));
    let uri = bounded_text(nested.or(flat), limits::RESOURCE_URI_CHARS)?;
    if !uri.starts_with(MCP_APP_RESOURCE_SCHEME) || uri.len() <= MCP_APP_RESOURCE_SCHEME.len() {
        return None;
    }
    Some(McpAppToolUi { resource_uri: uri.to_owned() })
}

/// Who may call the tool (`mcpAppToolVisibility`). Omitted or unreadable means both.
pub fn mcp_app_tool_visibility(meta: Option<&Value>) -> Vec<McpAppVisibility> {
    let Some(listed) = ui_meta(meta).and_then(|u| u.get("visibility")).and_then(Value::as_array) else {
        return vec![McpAppVisibility::Model, McpAppVisibility::App];
    };
    listed
        .iter()
        .filter_map(|entry| match entry.as_str() {
            Some("model") => Some(McpAppVisibility::Model),
            Some("app") => Some(McpAppVisibility::App),
            _ => None,
        })
        .collect()
}

/// The host must not offer an app-only tool to the model (`mcpAppToolVisibleToModel`).
pub fn mcp_app_tool_visible_to_model(meta: Option<&Value>) -> bool {
    mcp_app_tool_visibility(meta).contains(&McpAppVisibility::Model)
}

/// The host must refuse an app's call to a model-only tool (`mcpAppToolCallableByApp`).
pub fn mcp_app_tool_callable_by_app(meta: Option<&Value>) -> bool {
    mcp_app_tool_visibility(meta).contains(&McpAppVisibility::App)
}

// ---------------------------------------------------------------------------
// Resource contents & CSP

/// Sanitized CSP domains declared by an app resource (`McpAppCsp`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppCsp {
    /// Allowed `connect-src` origins.
    pub connect_domains: Vec<String>,
    /// Allowed resource origins (`script-src`, `style-src`, `img-src`, `font-src`, `media-src`).
    pub resource_domains: Vec<String>,
}

/// Parsed and validated `ui://` resource (`McpAppResource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpAppResource {
    /// UTF-8 HTML document.
    pub html: String,
    /// Validated CSP domains.
    pub csp: McpAppCsp,
    /// Optional border preference.
    pub prefers_border: Option<bool>,
    /// Declared permissions withheld by Aiden.
    pub denied_permissions: Vec<String>,
    /// Declared nested-frame or base-URI domains ignored by Aiden.
    pub ignored_domains: Vec<String>,
}

const NON_PUBLIC_TOP_LEVELS: &[&str] = &[
    "localhost",
    "local",
    "internal",
    "intranet",
    "lan",
    "home",
    "corp",
    "private",
    "localdomain",
    "test",
    "example",
    "invalid",
    "arpa",
    "onion",
];

const SHARED_SECOND_LEVELS: &[&str] = &[
    "ac", "co", "com", "edu", "gov", "govt", "gob", "go", "mil", "net", "ne", "or", "org", "ltd", "plc", "sch", "nic",
];

fn is_valid_host_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn public_domain(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || !labels.iter().all(|l| is_valid_host_label(l)) {
        return false;
    }
    let Some(&top) = labels.last() else { return false };
    let alpha_tld = (2..=63).contains(&top.len()) && top.bytes().all(|b| b.is_ascii_lowercase());
    let punycode_tld = top.starts_with("xn--")
        && top.len() > 4
        && top[4..].bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !alpha_tld && !punycode_tld {
        return false;
    }
    if NON_PUBLIC_TOP_LEVELS.contains(&top) || labels.contains(&"localhost") {
        return false;
    }
    !(labels.len() == 2 && top.len() == 2 && SHARED_SECOND_LEVELS.contains(&labels[0]))
}

/// Validate and normalize one CSP origin (`https://` or `wss://`, optional `*.`, public domain,
/// optional port `1..=65535`).
fn parse_single_domain(entry: &str) -> Option<String> {
    if entry.encode_utf16().count() > limits::DOMAIN_CHARS {
        return None;
    }
    let domain = entry.to_ascii_lowercase();
    let rest = domain.strip_prefix("https://").or_else(|| domain.strip_prefix("wss://"))?;
    let rest = rest.strip_prefix("*.").unwrap_or(rest);
    let (host, port_opt) = match rest.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (rest, None),
    };
    if let Some(port_str) = port_opt {
        if port_str.is_empty() || port_str.len() > 5 || !port_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let port: u32 = port_str.parse().ok()?;
        if !(1..=65535).contains(&port) {
            return None;
        }
    }
    if !public_domain(host) {
        return None;
    }
    Some(domain)
}

/// Parse an array of declared CSP domains (`parseMcpAppDomains`).
pub fn parse_mcp_app_domains(value: Option<&Value>) -> Vec<String> {
    let Some(entries) = value.and_then(Value::as_array) else { return Vec::new() };
    let mut domains = Vec::new();
    for entry in entries {
        let Some(raw) = entry.as_str() else { continue };
        let Some(domain) = parse_single_domain(raw) else { continue };
        if !domains.contains(&domain) {
            domains.push(domain);
            if domains.len() >= limits::DOMAINS {
                break;
            }
        }
    }
    domains
}

/// A spec MIME type with optional whitespace around `;` and any letter case (`isMcpAppMimeType`).
pub fn is_mcp_app_mime_type(value: Option<&str>) -> bool {
    let Some(raw) = value else { return false };
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    compact.eq_ignore_ascii_case(MCP_APP_MIME_TYPE)
}

fn decode_base64_utf8(value: &str) -> Option<String> {
    if value.len() % 4 == 1 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(value))
        .ok()?;
    String::from_utf8(bytes).ok()
}

/// Validate a `resources/read` result for an app's `ui://` resource (`parseMcpAppResource`).
pub fn parse_mcp_app_resource(result: &Value, resource_uri: &str) -> Result<McpAppResource, String> {
    let contents = result
        .as_object()
        .and_then(|o| o.get("contents"))
        .and_then(Value::as_array)
        .ok_or_else(|| "The app's resource read returned no contents.".to_owned())?;
    let entry = contents
        .iter()
        .filter_map(Value::as_object)
        .find(|c| c.get("uri").and_then(Value::as_str) == Some(resource_uri))
        .ok_or_else(|| "The app's resource read did not return the requested resource.".to_owned())?;
    if !is_mcp_app_mime_type(entry.get("mimeType").and_then(Value::as_str)) {
        return Err(format!("The app's resource is not {MCP_APP_MIME_TYPE}."));
    }
    let html = if let Some(text) = entry.get("text").and_then(Value::as_str) {
        text.to_owned()
    } else if let Some(blob) = entry.get("blob").and_then(Value::as_str) {
        if blob.len() > (limits::HTML_BYTES * 4).div_ceil(3) + 4 {
            return Err("The app's document is too large.".to_owned());
        }
        decode_base64_utf8(blob).ok_or_else(|| "The app's document is not valid UTF-8 base64.".to_owned())?
    } else {
        return Err("The app's document is empty.".to_owned());
    };
    if html.trim().is_empty() {
        return Err("The app's document is empty.".to_owned());
    }
    if html.len() > limits::HTML_BYTES {
        return Err("The app's document is too large.".to_owned());
    }
    let ui = entry.get("_meta").and_then(Value::as_object).and_then(|m| m.get("ui")).and_then(Value::as_object);
    let declared = ui.and_then(|u| u.get("csp")).and_then(Value::as_object);
    let permissions = ui.and_then(|u| u.get("permissions")).and_then(Value::as_object);
    let denied_permissions = ["camera", "microphone", "geolocation", "clipboardWrite"]
        .iter()
        .filter(|&&key| permissions.and_then(|p| p.get(key)).is_some_and(Value::is_object))
        .map(|s| (*s).to_owned())
        .collect();
    let mut ignored_domains = parse_mcp_app_domains(declared.and_then(|d| d.get("frameDomains")));
    ignored_domains.extend(parse_mcp_app_domains(declared.and_then(|d| d.get("baseUriDomains"))));
    Ok(McpAppResource {
        html,
        csp: McpAppCsp {
            connect_domains: parse_mcp_app_domains(declared.and_then(|d| d.get("connectDomains"))),
            resource_domains: parse_mcp_app_domains(declared.and_then(|d| d.get("resourceDomains"))),
        },
        prefers_border: ui.and_then(|u| u.get("prefersBorder")).and_then(Value::as_bool),
        denied_permissions,
        ignored_domains,
    })
}

/// Build the strict Content-Security-Policy for an MCP App document (`mcpAppContentSecurityPolicy`).
pub fn mcp_app_content_security_policy(csp: &McpAppCsp) -> String {
    let resources: Vec<String> = csp.resource_domains.iter().filter_map(|d| parse_single_domain(d)).collect();
    let connect: Vec<String> = csp.connect_domains.iter().filter_map(|d| parse_single_domain(d)).collect();
    let with_resources = |base: &str| {
        if resources.is_empty() { base.to_owned() } else { format!("{base} {}", resources.join(" ")) }
    };
    let connect_src =
        if connect.is_empty() { "connect-src 'none'".to_owned() } else { format!("connect-src {}", connect.join(" ")) };
    [
        "default-src 'none'".to_owned(),
        with_resources("script-src 'unsafe-inline'"),
        with_resources("style-src 'unsafe-inline'"),
        with_resources("img-src data: blob:"),
        with_resources("font-src data:"),
        with_resources("media-src data: blob:"),
        connect_src,
        "frame-src 'none'".to_owned(),
        "child-src 'none'".to_owned(),
        "worker-src 'none'".to_owned(),
        "object-src 'none'".to_owned(),
        "base-uri 'none'".to_owned(),
        "form-action 'none'".to_owned(),
        "webrtc 'block'".to_owned(),
    ]
    .join("; ")
}

/// Every origin the app's policy names, connections first, each once.
pub fn mcp_app_allowed_origins(csp: &McpAppCsp) -> Vec<String> {
    let mut origins: Vec<String> = Vec::new();
    for domain in csp.connect_domains.iter().chain(&csp.resource_domains) {
        if let Some(origin) = parse_single_domain(domain).filter(|origin| !origins.contains(origin)) {
            origins.push(origin);
        }
    }
    origins
}

/// Build `aiden-genui://mcp-app/<token>` (`mcpAppDocumentUrl`).
pub fn mcp_app_document_url(token: &str) -> String {
    format!("{MCP_APP_DOCUMENT_SCHEME}://{MCP_APP_DOCUMENT_HOST}/{token}")
}

/// Parse the 64-hex token from `aiden-genui://mcp-app/<token>` (`mcpAppDocumentTokenFromUrl`).
pub fn mcp_app_document_token_from_url(url_string: &str) -> Option<String> {
    let url = Url::parse(url_string).ok()?;
    if url.scheme() != MCP_APP_DOCUMENT_SCHEME || url.host_str() != Some(MCP_APP_DOCUMENT_HOST) {
        return None;
    }
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    let token = url.path().strip_prefix('/')?;
    (token.len() == 64 && token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then(|| token.to_owned())
}

/// An app frame showing its document may not navigate anywhere else (`mcpAppFrameLeavesDocument`).
pub fn mcp_app_frame_leaves_document(target_url: &str, current_url: Option<&str>) -> bool {
    let Some(current) = current_url else { return false };
    mcp_app_document_token_from_url(current).is_some() && target_url != current
}

/// Clamp an app frame's height to `80..=1600` (`clampMcpAppHeight`).
pub fn clamp_mcp_app_height(height: Option<f64>) -> u32 {
    match height {
        Some(h) if h.is_finite() => h.clamp(MCP_APP_MIN_HEIGHT as f64, MCP_APP_MAX_HEIGHT as f64).round() as u32,
        _ => MCP_APP_DEFAULT_HEIGHT,
    }
}

// ---------------------------------------------------------------------------
// Persisted view & Bot conversation keys

/// Tool metadata handed to the app (`McpAppToolInfo`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppToolInfo {
    /// Remote tool name.
    pub name: String,
    /// Optional human title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional JSON Schema for inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Map<String, Value>>,
}

const BOT_CHAT_PREFIX: &str = "bot:";
const BOT_GENERATION_PREFIX: &str = "bot-turn-";

/// The app store's key for a Bot's conversation (`mcpAppBotChatId`).
pub fn mcp_app_bot_chat_id(bot_id: &str) -> String {
    format!("{BOT_CHAT_PREFIX}{bot_id}")
}

/// The Bot whose conversation `chat_id` keys, if it keys one (`mcpAppBotIdOf`).
pub fn mcp_app_bot_id_of(chat_id: &str) -> Option<&str> {
    chat_id.strip_prefix(BOT_CHAT_PREFIX).filter(|id| !id.is_empty())
}

/// Generation id for a Bot MCP App capture (`mcpAppBotGenerationId`).
pub fn mcp_app_bot_generation_id(taken_at_ms: u64, sequence: u64) -> String {
    format!("{BOT_GENERATION_PREFIX}{taken_at_ms}-{sequence}")
}

/// Parse `(taken_at_ms, sequence)` from `bot-turn-<ms>[-<seq>]`.
pub fn mcp_app_bot_taken(generation_id: &str) -> Option<(u64, u64)> {
    let rest = generation_id.strip_prefix(BOT_GENERATION_PREFIX)?;
    let (at_str, seq_str) = match rest.split_once('-') {
        Some((a, s)) => (a, Some(s)),
        None => (rest, None),
    };
    if at_str.is_empty() || at_str.len() > 16 || !at_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let at: u64 = at_str.parse().ok()?;
    let seq = match seq_str {
        None => 0,
        Some(s) => {
            if s.is_empty() || s.len() > 16 || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s.parse().ok()?
        }
    };
    Some((at, seq))
}

/// One finished Bot tool call window (`McpBotAppCall`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpBotAppCall {
    /// Tool call id.
    pub id: String,
    /// Optional start timestamp (inclusive).
    pub since: Option<u64>,
    /// Optional end timestamp (exclusive).
    pub until: Option<u64>,
}

/// Index entry for one rendered app in a chat (`McpAppIndexEntryV1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppIndexEntryV1 {
    /// 32-hex app id.
    pub id: String,
    /// Owning generation id.
    pub generation_id: String,
    /// Public tool-call id.
    pub tool_call_id: String,
    /// Connector display name.
    pub server_name: String,
    /// App title.
    pub title: String,
    /// Taken during an unattended turn; never mounts automatically.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unattended: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Full persisted view handed to the renderer (`McpAppViewV1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppViewV1 {
    /// 32-hex app id.
    pub id: String,
    /// Owning generation id.
    pub generation_id: String,
    /// Public tool-call id.
    pub tool_call_id: String,
    /// Connector display name.
    pub server_name: String,
    /// App title.
    pub title: String,
    /// Taken during an unattended turn; never mounts automatically.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unattended: bool,
    /// Tool metadata.
    pub tool: McpAppToolInfo,
    /// Tool arguments handed to the app.
    pub tool_input: Map<String, Value>,
    /// Tool result handed to the app.
    pub tool_result: Map<String, Value>,
    /// Sanitized CSP domains.
    pub csp: McpAppCsp,
    /// Optional border preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefers_border: Option<bool>,
}

impl McpAppViewV1 {
    /// Project to the lightweight index entry.
    pub fn index_entry(&self) -> McpAppIndexEntryV1 {
        McpAppIndexEntryV1 {
            id: self.id.clone(),
            generation_id: self.generation_id.clone(),
            tool_call_id: self.tool_call_id.clone(),
            server_name: self.server_name.clone(),
            title: self.title.clone(),
            unattended: self.unattended,
        }
    }
}

/// The apps of a Bot turn's calls, in call order (`mcpBotCallApps`).
pub fn mcp_bot_call_apps<'a>(index: &'a [McpAppIndexEntryV1], calls: &[McpBotAppCall]) -> Vec<&'a McpAppIndexEntryV1> {
    let mut apps: Vec<&'a McpAppIndexEntryV1> = Vec::new();
    for call in calls {
        let mut best: Option<(&'a McpAppIndexEntryV1, u64, u64)> = None;
        for entry in index {
            if entry.tool_call_id != call.id {
                continue;
            }
            let Some((at, seq)) = mcp_app_bot_taken(&entry.generation_id) else { continue };
            if call.since.is_some_and(|s| at < s) || call.until.is_some_and(|u| at >= u) {
                continue;
            }
            if best.is_none_or(|(_, ba, bs)| at < ba || (at == ba && seq < bs)) {
                best = Some((entry, at, seq));
            }
        }
        if let Some((entry, _, _)) = best
            && !apps.iter().any(|existing| existing.id == entry.id)
        {
            apps.push(entry);
        }
    }
    apps
}

// ---------------------------------------------------------------------------
// Bridge messages (frame -> host)

/// JSON-RPC 2.0 request/response identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JsonRpcId {
    /// String id (1..=128 chars).
    String(String),
    /// Safe integer id.
    Number(i64),
}

/// One parsed JSON-RPC 2.0 message from the frame (`McpAppInbound`).
#[derive(Debug, Clone, PartialEq)]
pub enum McpAppInbound {
    /// Client request expecting a response.
    Request {
        /// Request id.
        id: JsonRpcId,
        /// Method name.
        method: String,
        /// Object params (empty object when omitted).
        params: Map<String, Value>,
    },
    /// Client notification (no id).
    Notification {
        /// Method name.
        method: String,
        /// Object params (empty object when omitted).
        params: Map<String, Value>,
    },
    /// Response to a host-initiated request (e.g., `ui/resource-teardown`).
    Response {
        /// Matching request id.
        id: JsonRpcId,
    },
}

fn parse_json_rpc_id(value: &Value) -> Option<JsonRpcId> {
    match value {
        Value::String(s) if !s.is_empty() && s.encode_utf16().count() <= 128 => Some(JsonRpcId::String(s.clone())),
        Value::Number(n) => {
            let i = n.as_i64()?;
            // JS Number.isSafeInteger: |i| <= 2^53 - 1
            (i.unsigned_abs() <= 9_007_199_254_740_991).then_some(JsonRpcId::Number(i))
        }
        _ => None,
    }
}

/// UTF-16 serialized size of `value` (`jsonSize`).
pub fn json_utf16_size(value: &Value) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |s| s.encode_utf16().count())
}

/// Whether `value` serializes within `limit` UTF-16 units (`fitsMcpAppData`).
pub fn fits_mcp_app_data(value: &Value, limit: usize) -> bool {
    json_utf16_size(value) <= limit
}

/// Parse one JSON-RPC 2.0 message from the frame (`parseMcpAppMessage`).
pub fn parse_mcp_app_message(data: &Value) -> Option<McpAppInbound> {
    let obj = data.as_object()?;
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return None;
    }
    let limit = if obj.get("method").and_then(Value::as_str) == Some("ui/download-file") {
        limits::DOWNLOAD_MESSAGE_BYTES
    } else {
        limits::MESSAGE_BYTES
    };
    if json_utf16_size(data) > limit {
        return None;
    }
    let params = match obj.get("params") {
        None => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return None,
    };
    if let Some(method) = obj.get("method").and_then(Value::as_str) {
        let len = method.encode_utf16().count();
        if len == 0 || len > 128 {
            return None;
        }
        return match obj.get("id") {
            None => Some(McpAppInbound::Notification { method: method.to_owned(), params }),
            Some(id_val) => {
                Some(McpAppInbound::Request { id: parse_json_rpc_id(id_val)?, method: method.to_owned(), params })
            }
        };
    }
    if !obj.contains_key("method") && (obj.contains_key("result") || obj.contains_key("error")) {
        let id = parse_json_rpc_id(obj.get("id")?)?;
        return Some(McpAppInbound::Response { id });
    }
    None
}

/// Parse `tools/call` params (`parseMcpAppToolCall`).
pub fn parse_mcp_app_tool_call(params: &Map<String, Value>) -> Option<(String, Map<String, Value>)> {
    let name = bounded_text(params.get("name"), 256)?;
    let args = match params.get("arguments") {
        None => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return None,
    };
    Some((name.to_owned(), args))
}

/// Parse `resources/read` params (`parseMcpAppResourceRead`).
pub fn parse_mcp_app_resource_read(params: &Map<String, Value>) -> Option<String> {
    bounded_text(params.get("uri"), limits::RESOURCE_URI_CHARS).map(str::to_owned)
}

/// Parse `ui/message` params (`parseMcpAppUserMessage`).
pub fn parse_mcp_app_user_message(params: &Map<String, Value>) -> Option<String> {
    if params.get("role").and_then(Value::as_str) != Some("user") {
        return None;
    }
    let content = params.get("content")?;
    let blocks: Vec<&Value> = match content {
        Value::Array(arr) => arr.iter().collect(),
        other => vec![other],
    };
    if blocks.is_empty() || blocks.len() > 16 {
        return None;
    }
    let mut texts = Vec::with_capacity(blocks.len());
    for block in blocks {
        let obj = block.as_object()?;
        if obj.get("type").and_then(Value::as_str) != Some("text") {
            return None;
        }
        texts.push(obj.get("text")?.as_str()?);
    }
    let text = texts.join("\n").trim().to_owned();
    (!text.is_empty() && text.encode_utf16().count() <= limits::MESSAGE_CHARS).then_some(text)
}

/// Parse `ui/open-link` params (`parseMcpAppOpenLink`): `https:` without userinfo only.
pub fn parse_mcp_app_open_link(params: &Map<String, Value>) -> Option<String> {
    let raw = bounded_text(params.get("url"), 4096)?;
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https" && url.username().is_empty() && url.password().is_none()).then(|| url.to_string())
}

/// Parse `ui/request-display-mode` params (`parseMcpAppDisplayMode`).
pub fn parse_mcp_app_display_mode(params: &Map<String, Value>) -> Option<String> {
    let mode = params.get("mode")?.as_str()?;
    (mode.encode_utf16().count() <= 32).then(|| mode.to_owned())
}

/// Result of normalizing `ui/update-model-context`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelContextUpdate {
    /// Replace with non-empty text (within 16 KiB).
    Set(String),
    /// Clear the app's model context.
    Clear,
}

/// Normalize `ui/update-model-context` (`normalizeMcpAppModelContext`). Returns `None` if refused.
pub fn normalize_mcp_app_model_context(params: &Map<String, Value>) -> Option<ModelContextUpdate> {
    let content = match params.get("content") {
        None => None,
        Some(Value::Array(arr)) => Some(arr),
        Some(_) => return None,
    };
    let structured = match params.get("structuredContent") {
        None => None,
        Some(Value::Object(map)) => Some(map),
        Some(_) => return None,
    };
    let mut parts = Vec::new();
    for block in content.into_iter().flatten() {
        if let Some(obj) = block.as_object()
            && obj.get("type").and_then(Value::as_str) == Some("text")
            && let Some(text) = obj.get("text").and_then(Value::as_str)
        {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_owned());
            }
        }
    }
    if let Some(map) = structured {
        let json = serde_json::to_string(&Value::Object(map.clone())).ok()?;
        if !json.is_empty() && json != "{}" {
            parts.push(json);
        }
    }
    if parts.is_empty() {
        return Some(ModelContextUpdate::Clear);
    }
    let text = parts.join("\n\n");
    (text.len() <= limits::MODEL_CONTEXT_BYTES).then_some(ModelContextUpdate::Set(text))
}

// ---------------------------------------------------------------------------
// Review JSON & Download sanitization

/// Format characters (bidi overrides/isolates, zero-width marks) and Unicode line/paragraph
/// separators (`[\p{Cf}\p{Zl}\p{Zp}]`).
fn is_invisible_character(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x2028..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// JSON for the person to review (`mcpAppReviewJson`): escapes every invisible character as
/// `\uXXXX` (UTF-16 code units) so `U+202E` cannot reorder what the person reads.
pub fn mcp_app_review_json(value: &Value) -> String {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_owned());
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if is_invisible_character(ch) {
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        } else {
            out.push(ch);
        }
    }
    out
}

const ACTIVE_EXTENSIONS: &[&str] = &[
    "app",
    "action",
    "applescript",
    "bash",
    "bat",
    "bundle",
    "cmd",
    "com",
    "command",
    "configprofile",
    "cpl",
    "crx",
    "csh",
    "deb",
    "desktop",
    "dmg",
    "dylib",
    "exe",
    "fileloc",
    "hta",
    "inetloc",
    "jar",
    "js",
    "jse",
    "kext",
    "ksh",
    "lnk",
    "mobileconfig",
    "mpkg",
    "msi",
    "osax",
    "pkg",
    "pl",
    "plugin",
    "prefpane",
    "ps1",
    "py",
    "rb",
    "reg",
    "rpm",
    "saver",
    "scpt",
    "scptd",
    "scr",
    "sh",
    "shortcut",
    "terminal",
    "tool",
    "url",
    "vbs",
    "webloc",
    "workflow",
    "wsf",
    "xpi",
    "zsh",
    "appimage",
];

/// Sanitize a downloaded file name (`downloadName`): strip invisible/path characters, append `.txt`
/// to executable/active extensions.
pub fn sanitize_mcp_app_download_name(name: Option<&str>, uri: Option<&str>) -> String {
    let raw = match name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(n) => n,
        None => uri.and_then(|u| u.split(['/', '?', '#']).rfind(|seg| !seg.is_empty())).unwrap_or("download"),
    };
    let replaced: String = raw
        .chars()
        .filter(|&c| !is_invisible_character(c))
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || (c as u32) < 32 || (c as u32) == 127
            {
                '-'
            } else {
                c
            }
        })
        .collect();
    let trimmed = replaced.trim_start_matches('.').trim_end_matches(|c: char| c == '.' || c.is_whitespace()).trim();
    let safe: String = trimmed.chars().take(120).collect();
    if safe.is_empty() {
        return "download".to_owned();
    }
    if let Some((_, ext)) = safe.rsplit_once('.')
        && ACTIVE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
    {
        return format!("{safe}.txt");
    }
    safe
}

/// One validated file from `ui/download-file` (`McpAppDownloadFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpAppDownloadFile {
    /// Sanitized file name.
    pub name: String,
    /// Validated MIME type.
    pub mime_type: String,
    /// Raw decoded bytes.
    pub bytes: Vec<u8>,
}

fn is_valid_mime(value: &str) -> bool {
    let Some((top, sub)) = value.split_once('/') else { return false };
    !top.is_empty()
        && !sub.is_empty()
        && !sub.contains('/')
        && top.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
        && sub.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
}

/// Parse embedded files of a `ui/download-file` request (`parseMcpAppDownload`).
pub fn parse_mcp_app_download(params: &Map<String, Value>) -> Option<Vec<McpAppDownloadFile>> {
    let contents = params.get("contents")?.as_array()?;
    if contents.is_empty() || contents.len() > limits::DOWNLOAD_FILES {
        return None;
    }
    let mut files = Vec::with_capacity(contents.len());
    let mut total = 0usize;
    for entry in contents {
        let obj = entry.as_object()?;
        if obj.get("type").and_then(Value::as_str) != Some("resource") {
            return None;
        }
        let resource = obj.get("resource")?.as_object()?;
        let bytes = if let Some(blob) = resource.get("blob").and_then(Value::as_str) {
            if blob.len() % 4 != 0 {
                return None;
            }
            base64::engine::general_purpose::STANDARD.decode(blob).ok()?
        } else {
            let text = resource.get("text").and_then(Value::as_str)?;
            if text.len() > limits::DOWNLOAD_BYTES {
                return None;
            }
            text.as_bytes().to_vec()
        };
        total = total.saturating_add(bytes.len());
        if total > limits::DOWNLOAD_BYTES {
            return None;
        }
        let mime_type = resource
            .get("mimeType")
            .and_then(Value::as_str)
            .filter(|m| is_valid_mime(m))
            .unwrap_or("application/octet-stream")
            .to_owned();
        let name = sanitize_mcp_app_download_name(
            resource.get("name").and_then(Value::as_str),
            resource.get("uri").and_then(Value::as_str),
        );
        files.push(McpAppDownloadFile { name, mime_type, bytes });
    }
    Some(files)
}

// ---------------------------------------------------------------------------
// Host context (host -> frame)

const STYLE_VARIABLES: &[(&str, &str)] = &[
    ("--color-background-primary", "--surface-background"),
    ("--color-background-secondary", "--surface-popover"),
    ("--color-background-tertiary", "--surface-well"),
    ("--color-background-inverse", "--text-primary"),
    ("--color-background-info", "--status-accent-surface"),
    ("--color-background-danger", "--status-red-surface"),
    ("--color-background-success", "--status-green-surface"),
    ("--color-background-warning", "--status-warning-surface"),
    ("--color-text-primary", "--text-primary"),
    ("--color-text-secondary", "--text-secondary"),
    ("--color-text-tertiary", "--text-tertiary"),
    ("--color-text-inverse", "--surface-background"),
    ("--color-text-info", "--status-accent"),
    ("--color-text-danger", "--status-red"),
    ("--color-text-success", "--status-green"),
    ("--color-text-warning", "--status-warning"),
    ("--color-text-disabled", "--text-quaternary"),
    ("--color-border-primary", "--border-separator"),
    ("--color-border-secondary", "--border-field"),
    ("--color-ring-primary", "--focus-ring"),
    ("--font-sans", "--font-ui-family"),
    ("--font-mono", "--font-code-family"),
    ("--border-radius-sm", "--radius-control"),
    ("--border-radius-md", "--radius-card"),
    ("--border-radius-full", "--radius-pill"),
];

/// Map Aiden's sanitized semantic tokens onto the spec's standard CSS variables
/// (`mcpAppStyleVariables`).
pub fn mcp_app_style_variables(vars: &BTreeMap<String, String>) -> Map<String, Value> {
    let mut out = Map::new();
    for &(name, source) in STYLE_VARIABLES {
        if let Some(val) = vars.get(source).filter(|v| !v.trim().is_empty()) {
            out.insert(name.to_owned(), Value::String(val.clone()));
        }
    }
    out
}

/// Build the spec's `hostContext` object (`mcpAppHostContext`).
pub fn mcp_app_host_context(
    theme: &str,
    vars: &BTreeMap<String, String>,
    display_mode: &str,
    width: f32,
    tool: &McpAppToolInfo,
    locale: Option<&str>,
    time_zone: Option<&str>,
) -> Map<String, Value> {
    let mut tool_obj = Map::new();
    tool_obj.insert("inputSchema".to_owned(), json!({ "type": "object" }));
    tool_obj.insert("name".to_owned(), Value::String(tool.name.clone()));
    if let Some(title) = &tool.title {
        tool_obj.insert("title".to_owned(), Value::String(title.clone()));
    }
    if let Some(desc) = &tool.description {
        tool_obj.insert("description".to_owned(), Value::String(desc.clone()));
    }
    if let Some(schema) = &tool.input_schema {
        tool_obj.insert("inputSchema".to_owned(), Value::Object(schema.clone()));
    }
    let mut ctx = Map::new();
    ctx.insert("toolInfo".to_owned(), json!({ "tool": Value::Object(tool_obj) }));
    ctx.insert("theme".to_owned(), Value::String(theme.to_owned()));
    ctx.insert("styles".to_owned(), json!({ "variables": Value::Object(mcp_app_style_variables(vars)) }));
    ctx.insert("displayMode".to_owned(), Value::String(display_mode.to_owned()));
    ctx.insert("availableDisplayModes".to_owned(), json!(MCP_APP_HOST_DISPLAY_MODES));
    ctx.insert(
        "containerDimensions".to_owned(),
        json!({ "width": width.max(0.0).round() as u32, "maxHeight": MCP_APP_MAX_HEIGHT }),
    );
    if let Some(loc) = locale.filter(|s| !s.is_empty()) {
        ctx.insert("locale".to_owned(), Value::String(loc.to_owned()));
    }
    if let Some(tz) = time_zone.filter(|s| !s.is_empty()) {
        ctx.insert("timeZone".to_owned(), Value::String(tz.to_owned()));
    }
    ctx.insert("userAgent".to_owned(), Value::String("aiden-agent".to_owned()));
    ctx.insert("platform".to_owned(), Value::String("desktop".to_owned()));
    ctx.insert("deviceCapabilities".to_owned(), json!({ "touch": false, "hover": true }));
    ctx
}

/// Normalize a tool result handed to the frame (`normalizeMcpAppToolResult`).
pub fn normalize_mcp_app_tool_result(result: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let rec = result.as_object();
    let content = rec.and_then(|r| r.get("content")).and_then(Value::as_array).cloned().unwrap_or_default();
    out.insert("content".to_owned(), Value::Array(content));
    if let Some(sc) = rec.and_then(|r| r.get("structuredContent")).and_then(Value::as_object) {
        out.insert("structuredContent".to_owned(), Value::Object(sc.clone()));
    }
    if rec.and_then(|r| r.get("isError")).and_then(Value::as_bool) == Some(true) {
        out.insert("isError".to_owned(), Value::Bool(true));
    }
    if let Some(meta) = rec.and_then(|r| r.get("_meta")).and_then(Value::as_object) {
        out.insert("_meta".to_owned(), Value::Object(meta.clone()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_ui_and_visibility_match_spec_rules() {
        let nested = json!({ "ui": { "resourceUri": "ui://demo/view", "visibility": ["app"] } });
        assert_eq!(mcp_app_tool_ui(Some(&nested)).unwrap().resource_uri, "ui://demo/view");
        assert!(!mcp_app_tool_visible_to_model(Some(&nested)));
        assert!(mcp_app_tool_callable_by_app(Some(&nested)));

        let flat = json!({ "ui/resourceUri": "ui://legacy/app" });
        assert_eq!(mcp_app_tool_ui(Some(&flat)).unwrap().resource_uri, "ui://legacy/app");
        assert!(mcp_app_tool_visible_to_model(Some(&flat)));
        assert!(mcp_app_tool_callable_by_app(Some(&flat)));

        let bad = json!({ "ui": { "resourceUri": "https://evil.example/app" } });
        assert!(mcp_app_tool_ui(Some(&bad)).is_none());
    }

    #[test]
    fn domain_filter_and_csp_reject_non_public_and_broad_wildcards() {
        let raw = json!([
            "https://api.example.org",
            "wss://*.charts.example.org:8443",
            "http://api.example.org",
            "https://localhost:3000",
            "https://127.0.0.1",
            "https://printer.local",
            "https://intranet.internal",
            "https://*.com",
            "https://*.co.uk",
            "https://api.example.org/path"
        ]);
        let parsed = parse_mcp_app_domains(Some(&raw));
        assert_eq!(parsed, vec!["https://api.example.org", "wss://*.charts.example.org:8443"]);

        let csp = mcp_app_content_security_policy(&McpAppCsp {
            connect_domains: vec!["https://api.example.org".to_owned()],
            resource_domains: vec!["https://cdn.example.org".to_owned()],
        });
        assert!(csp.contains("default-src 'none'"));
        assert!(csp.contains("connect-src https://api.example.org"));
        assert!(csp.contains("script-src 'unsafe-inline' https://cdn.example.org"));
        assert!(csp.contains("frame-src 'none'"));
        assert!(csp.contains("worker-src 'none'"));
        assert!(csp.contains("webrtc 'block'"));
    }

    #[test]
    fn review_json_escapes_bidi_and_download_sanitizes_active_extensions() {
        let reviewed = mcp_app_review_json(&json!({ "name": "safe\u{202e}gnp.exe" }));
        assert!(reviewed.contains("\\u202e"), "{reviewed}");
        assert!(!reviewed.contains('\u{202e}'));

        assert_eq!(sanitize_mcp_app_download_name(Some("report.csv"), None), "report.csv");
        assert_eq!(sanitize_mcp_app_download_name(Some("evil.sh"), None), "evil.sh.txt");
        assert_eq!(sanitize_mcp_app_download_name(Some("../foo/bar\u{202e}.command"), None), "-foo-bar.command.txt");
        // `renderer/shared/mcp-apps.ts:675` on main: the last non-empty part, query included.
        assert_eq!(sanitize_mcp_app_download_name(None, Some("ui://app/export.json")), "export.json");
        assert_eq!(sanitize_mcp_app_download_name(None, Some("ui://app/export.json?v=1")), "v=1");
    }

    #[test]
    fn open_link_download_and_model_context_parsers_enforce_caps() {
        assert!(parse_mcp_app_open_link(json!({ "url": "javascript:alert(1)" }).as_object().unwrap()).is_none());
        assert!(
            parse_mcp_app_open_link(json!({ "url": "https://user:pass@example.org/" }).as_object().unwrap()).is_none()
        );
        assert_eq!(
            parse_mcp_app_open_link(json!({ "url": "https://example.org/docs" }).as_object().unwrap()).as_deref(),
            Some("https://example.org/docs")
        );

        let ctx = normalize_mcp_app_model_context(
            json!({ "content": [{ "type": "text", "text": "Selected row 3" }], "structuredContent": { "id": 3 } })
                .as_object()
                .unwrap(),
        );
        assert_eq!(ctx, Some(ModelContextUpdate::Set("Selected row 3\n\n{\"id\":3}".to_owned())));
        assert_eq!(
            normalize_mcp_app_model_context(json!({ "content": [] }).as_object().unwrap()),
            Some(ModelContextUpdate::Clear)
        );
    }
}
