//! The native browser agent tools (`main/services/browser-tools.ts`).
//!
//! Each turn gets its own tool instances, bound to one workspace, chat and generation. The tools
//! never touch the engine directly: every effect goes through a [`BrowserToolPort`] the host
//! builds (desktop: `BrowserService`), so model input can never retarget another workspace.
//! Calls are serialized per instance; a failed or interrupted call invalidates the calls queued
//! behind it until a fresh one is admitted.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_json::{Object, Value};
use aiden_pi_ai::{Content, ImageContent};
use async_trait::async_trait;
use tokio::sync::Mutex as AsyncMutex;

pub use crate::discovery::{BROWSER_AGENT_GUIDANCE, BrowserRevalidateFn};
use crate::policies::bound_browser_snapshot;
pub use crate::policies::{
    BROWSER_BOT_OMITTED_TOOLS, BROWSER_MUTATION_TOOL_NAMES, BROWSER_TOOL_NAMES, browser_tool_approval_summary,
    can_use_browser_tools, is_browser_tool_name, normalize_browser_tool_url,
};
use crate::types::{
    BROWSER_VIEWPORT_PRESETS, BrowserRecording, BrowserSnapshot, BrowserState, BrowserTab, BrowserViewport,
    BrowserViewportMode, resolve_browser_agent_access,
};

/// `BROWSER_MUTATION_TOOL_NAMES.has(name)`.
pub fn is_browser_mutation_tool(name: &str) -> bool {
    BROWSER_MUTATION_TOOL_NAMES.contains(&name)
}

const BOT_LOCAL_FILE_REFUSED: &str = "A Bot's browser opens web pages only, not local files.";
const GENERATION_CANCELLED: &str = "Browser generation was cancelled.";
const QUEUE_INVALIDATED: &str =
    "A previous browser action failed or was interrupted. Inspect a fresh snapshot before retrying queued actions.";

/// What a [`BrowserToolPort::command`] returns (`BrowserCommandResult` as the tools read it).
#[derive(Debug, Clone)]
pub struct BrowserToolCommandResult {
    /// The workspace state after the command.
    pub state: BrowserState,
    /// The tab the command created or acted on.
    pub tab_id: Option<String>,
    /// `evaluate`'s value.
    pub value: Option<serde_json::Value>,
    /// `snapshot`'s page.
    pub snapshot: Option<BrowserSnapshot>,
    /// `record_stop`'s saved file.
    pub recording: Option<BrowserRecording>,
}

impl BrowserToolCommandResult {
    /// A result carrying only `state`.
    pub fn state(state: BrowserState) -> Self {
        Self { state, tab_id: None, value: None, snapshot: None, recording: None }
    }
}

/// `BrowserToolPort`: main constructs it with a fixed workspace and generation.
///
/// `command` receives the TS `BrowserCommand` object (`{ action, tabId, ... }`, absent fields
/// omitted), the call's abort signal and the tool call id.
#[async_trait]
pub trait BrowserToolPort: Send + Sync {
    /// `getState()`.
    async fn get_state(&self) -> Result<BrowserState, String>;
    /// `command(command, signal, callId)`.
    async fn command(
        &self,
        command: serde_json::Value,
        signal: &BrowserAbortSignal,
        call_id: &str,
    ) -> Result<BrowserToolCommandResult, String>;
    /// `command(command, { ..., beforeEffect })`: [`Self::command`] for a call that was allowed for one
    /// page. `before_effect` fails once that is over; a port that waits before it acts asks it again
    /// right before the page changes. The default is for a port that acts at once.
    async fn allowed_command(
        &self,
        command: serde_json::Value,
        signal: &BrowserAbortSignal,
        call_id: &str,
        before_effect: crate::core_helpers::BrowserActionCheck,
    ) -> Result<BrowserToolCommandResult, String> {
        before_effect()?;
        self.command(command, signal, call_id).await
    }
}

/// An `AbortSignal` with its `reason`: the generation's, or a call's combined with it.
#[derive(Debug, Clone, Default)]
pub struct BrowserAbortSignal {
    token: CancelSignal,
    reason: Arc<Mutex<Option<String>>>,
    parent: Option<Box<BrowserAbortSignal>>,
    listeners: AbortListeners,
}

type AbortListener = (u64, Box<dyn FnOnce() + Send>);

/// Synchronous `abort` listeners (`signal.addEventListener("abort", fn, { once: true })`).
#[derive(Clone, Default)]
struct AbortListeners(Arc<Mutex<Vec<AbortListener>>>);

impl std::fmt::Debug for AbortListeners {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AbortListeners").finish_non_exhaustive()
    }
}

/// Removes its listener when dropped (`signal.removeEventListener("abort", fn)`).
#[must_use = "dropping the registration removes the listener"]
pub struct BrowserAbortRegistration {
    listeners: AbortListeners,
    id: u64,
}

impl std::fmt::Debug for BrowserAbortRegistration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserAbortRegistration").field("id", &self.id).finish()
    }
}

impl Drop for BrowserAbortRegistration {
    fn drop(&mut self) {
        self.listeners.0.lock().unwrap_or_else(PoisonError::into_inner).retain(|(id, _)| *id != self.id);
    }
}

impl BrowserAbortSignal {
    /// A live signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// A signal that follows an agent-loop [`CancelSignal`].
    pub fn from_cancel(token: CancelSignal) -> Self {
        Self { token, reason: Arc::default(), parent: None, listeners: AbortListeners::default() }
    }

    /// `controller.abort(new Error(reason))`.
    pub fn abort(&self, reason: impl Into<String>) {
        let mut slot = self.reason.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() && !self.token.is_cancelled() {
            *slot = Some(reason.into());
        }
        drop(slot);
        self.token.cancel();
        let listeners = std::mem::take(&mut *self.listeners.0.lock().unwrap_or_else(PoisonError::into_inner));
        for (_, listener) in listeners {
            listener();
        }
    }

    /// `signal.addEventListener("abort", listener, { once: true })`: runs `listener` synchronously
    /// inside [`Self::abort`] on this signal. Cancellation that arrives only through the followed
    /// agent-loop token or a parent signal is observed with [`Self::aborted`] instead.
    pub fn on_abort(&self, listener: impl FnOnce() + Send + 'static) -> BrowserAbortRegistration {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        self.listeners.0.lock().unwrap_or_else(PoisonError::into_inner).push((id, Box::new(listener)));
        BrowserAbortRegistration { listeners: self.listeners.clone(), id }
    }

    /// `signal.aborted`.
    pub fn is_aborted(&self) -> bool {
        self.token.is_cancelled() || self.parent.as_ref().is_some_and(|p| p.is_aborted())
    }

    /// `signal.reason?.message`, or `None` when aborted without one.
    pub fn reason(&self) -> Option<String> {
        if let Some(parent) = &self.parent
            && parent.is_aborted()
        {
            return parent.reason();
        }
        self.reason.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Resolves once this signal (or the signal it follows) aborts: `signal.addEventListener("abort")`.
    pub fn aborted(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            match &self.parent {
                Some(parent) => {
                    tokio::select! {
                        () = self.token.cancelled() => {}
                        () = parent.aborted() => {}
                    }
                }
                None => self.token.cancelled().await,
            }
        })
    }

    /// `AbortSignal.any([self, other])`, keeping the first aborted signal's reason.
    pub fn any(&self, call: &BrowserAbortSignal) -> BrowserAbortSignal {
        BrowserAbortSignal {
            token: call.token.clone(),
            reason: Arc::clone(&call.reason),
            parent: Some(Box::new(self.clone())),
            listeners: call.listeners.clone(),
        }
    }

    fn ensure_live(&self) -> Result<(), ToolFailure> {
        if self.is_aborted() {
            return Err(ToolFailure(self.reason().unwrap_or_else(|| GENERATION_CANCELLED.to_owned())));
        }
        Ok(())
    }
}

/// `selection`: the generation's pinned tab, shared with approval admission.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserToolSelection {
    /// Whether the active tab was read once.
    pub initialized: bool,
    /// The pinned tab.
    pub tab_id: Option<String>,
    /// Tabs these tools opened: the only ones `browser_close` closes without a `tabId`.
    pub opened_tab_ids: HashSet<String>,
}

/// `profile`: the workspace browser, or a Bot's own (no page scripts, recording or local files).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BrowserToolProfile {
    /// Ordinary workspace browser.
    #[default]
    Workspace,
    /// A Bot's browser.
    Bot,
}

/// `BrowserToolContext`.
#[derive(Clone)]
pub struct BrowserToolContext {
    /// Bound workspace.
    pub workspace_id: String,
    /// Bound chat.
    pub chat_id: String,
    /// Bound generation.
    pub generation_id: String,
    /// The generation's abort signal.
    pub signal: BrowserAbortSignal,
    /// Whether the model reads images.
    pub supports_images: bool,
    /// The browser port.
    pub port: Arc<dyn BrowserToolPort>,
    /// Re-checks generation authority before every read and dispatch.
    pub revalidate: Option<BrowserRevalidateFn>,
    /// Shared tab selection (a fresh one when `None`).
    pub selection: Option<Arc<Mutex<BrowserToolSelection>>>,
    /// `profile`.
    pub profile: BrowserToolProfile,
}

const ADVERTISED_OMITTED_KEYWORDS: [&str; 7] =
    ["minLength", "maxLength", "minItems", "maxItems", "minimum", "maximum", "default"];

/// `advertisedBrowserSchema`: the strict schema without its length and range limits.
pub fn advertised_browser_schema(schema: &Value) -> Value {
    match schema {
        Value::Array(items) => Value::Array(items.iter().map(advertised_browser_schema).collect()),
        Value::Object(object) => {
            let mut out = Object::new();
            for (key, value) in object.iter() {
                if key.as_str() == "properties"
                    && let Value::Object(props) = value
                {
                    let mut mapped = Object::new();
                    for (name, child) in props.iter() {
                        mapped.insert(name.clone(), advertised_browser_schema(child));
                    }
                    out.insert(key.clone(), Value::Object(mapped));
                } else if !ADVERTISED_OMITTED_KEYWORDS.contains(&key.as_str()) {
                    out.insert(key.clone(), advertised_browser_schema(value));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `browserLocalFileRequest`'s result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserLocalFileRequest {
    /// Absolute or workspace-relative document path.
    pub path: String,
    /// Listed asset paths, when given.
    pub asset_paths: Option<Vec<String>>,
}

fn has(args: &Object, key: &str) -> bool {
    args.get(key).is_some()
}

/// `browserLocalFileRequest`: shared by admission and execution so a local-file approval covers
/// the same exact target.
pub fn browser_local_file_request(name: &str, args: &Object) -> Result<Option<BrowserLocalFileRequest>, String> {
    if name != "browser_open" && name != "browser_navigate" {
        return Ok(None);
    }
    if usize::from(has(args, "path")) + usize::from(has(args, "url")) + usize::from(has(args, "target")) > 1 {
        return Err("Provide exactly one of path, url or target.".to_owned());
    }
    let destination_url = args
        .get("target")
        .and_then(Value::as_object)
        .filter(|t| t.get("kind").and_then(Value::as_str) == Some("url"))
        .and_then(|t| t.get("url").cloned());
    let supplied = args.get("path").cloned().or_else(|| args.get("url").cloned()).or(destination_url);
    let mut file_path = supplied.as_ref().and_then(Value::as_str).map(|s| s.trim().to_owned());
    if let Some(raw) = file_path.clone()
        && raw.len() >= 5
        && raw[..5].eq_ignore_ascii_case("file:")
    {
        file_path = Some(file_url_to_path(&raw)?);
    } else if !has(args, "path") && !file_path.as_deref().is_some_and(|p| p.starts_with('/')) {
        file_path = None;
    }
    let Some(path) = file_path.filter(|p| !p.is_empty()) else {
        if has(args, "assetPaths") || has(args, "path") {
            return Err("assetPaths requires a nonblank local document path.".to_owned());
        }
        return Ok(None);
    };
    let asset_paths = args.get("assetPaths").map(|v| {
        v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
    });
    Ok(Some(BrowserLocalFileRequest { path, asset_paths }))
}

/// Node's `fileURLToPath` on POSIX: only an empty or `localhost` host.
fn file_url_to_path(raw: &str) -> Result<String, String> {
    let parsed = url::Url::parse(raw).map_err(|_| "Invalid URL".to_owned())?;
    if parsed.scheme() != "file" {
        return Err("The URL must be of scheme file".to_owned());
    }
    if parsed.host_str().is_some_and(|h| !h.is_empty() && h != "localhost") {
        return Err("File URL host must be \"localhost\" or empty on darwin".to_owned());
    }
    let path = parsed.path();
    if path.to_ascii_lowercase().contains("%2f") {
        return Err("File URL path must not include encoded / characters".to_owned());
    }
    let decoded = percent_decode(path);
    Ok(decoded)
}

fn percent_decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&path[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn selector_fields(args: &Object) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    if has(args, "locator") && has(args, "selector") {
        return Err("Provide at most one of locator or selector.".to_owned());
    }
    let blank = |key: &str| args.get(key).and_then(Value::as_str).is_some_and(|s| s.trim().is_empty());
    if blank("locator") || blank("selector") {
        return Err("Browser selectors cannot be blank.".to_owned());
    }
    let mut out = serde_json::Map::new();
    for key in ["locator", "selector"] {
        if let Some(s) = args.get(key).and_then(Value::as_str) {
            out.insert(key.to_owned(), serde_json::Value::String(s.to_owned()));
        }
    }
    Ok(out)
}

fn num(args: &Object, key: &str) -> Option<f64> {
    args.get(key).and_then(Value::as_f64)
}

fn viewport_for(args: &Object) -> Result<BrowserViewport, String> {
    let mode = args.get("mode").and_then(Value::as_str);
    if mode == Some("fill") {
        if has(args, "width") || has(args, "height") || has(args, "preset") || has(args, "orientation") {
            return Err("Fill mode does not accept dimensions, preset, or orientation.".to_owned());
        }
        return Ok(BrowserViewport {
            mode: BrowserViewportMode::Fill,
            width: 1280,
            height: 720,
            device_name: None,
            ratio_locked: None,
        });
    }
    if mode == Some("preset") {
        let preset_id = args.get("preset").and_then(Value::as_str);
        let preset = BROWSER_VIEWPORT_PRESETS.iter().find(|p| Some(p.id) == preset_id);
        let Some(preset) = preset.filter(|_| !has(args, "width") && !has(args, "height")) else {
            return Err("Preset mode requires a known preset and no custom dimensions.".to_owned());
        };
        let orientation = args.get("orientation").and_then(Value::as_str);
        let swap = (orientation == Some("landscape") && preset.height > preset.width)
            || (orientation == Some("portrait") && preset.width > preset.height);
        return Ok(BrowserViewport {
            mode: BrowserViewportMode::Responsive,
            width: if swap { preset.height } else { preset.width },
            height: if swap { preset.width } else { preset.height },
            device_name: Some(preset.name.to_owned()),
            ratio_locked: None,
        });
    }
    let (Some(width), Some(height)) = (num(args, "width"), num(args, "height")) else {
        return Err("Freeform mode requires width and height without preset or orientation.".to_owned());
    };
    if has(args, "preset") || has(args, "orientation") {
        return Err("Freeform mode requires width and height without preset or orientation.".to_owned());
    }
    if width * height > 3840.0 * 2160.0 {
        return Err("Viewport area must not exceed 3840 × 2160 pixels.".to_owned());
    }
    Ok(BrowserViewport {
        mode: BrowserViewportMode::Responsive,
        width: width as u32,
        height: height as u32,
        device_name: None,
        ratio_locked: None,
    })
}

/// `status(state, tab)`.
fn status(state: &BrowserState, tab: Option<&BrowserTab>) -> serde_json::Value {
    let access = resolve_browser_agent_access(state.defaults.agent_access, state.agent_access_override);
    let mut out = serde_json::json!({
        "available": access && tab.is_some_and(|t| !t.crashed),
        "visible": tab.is_some_and(|t| t.visible.unwrap_or(t.floating || state.active_tab_id.as_deref() == Some(t.id.as_str()))),
        "tabId": tab.map(|t| t.id.clone()),
        "url": tab.map(|t| t.url.clone()),
        "title": tab.map(|t| t.title.clone()),
        "loading": tab.is_some_and(|t| t.loading),
    });
    if let Some(t) = tab
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("viewportSetting".to_owned(), serde_json::to_value(&t.viewport).unwrap_or_default());
        obj.insert(
            "viewport".to_owned(),
            serde_json::json!({ "width": t.viewport.width, "height": t.viewport.height }),
        );
    }
    out
}

fn text_result(value: &serde_json::Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![Content::text(serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned()))],
        details: None,
        ..AgentToolResult::default()
    }
}

fn to_json(value: &Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(serde_json::Value::Null)
}

fn insert_opt(map: &mut serde_json::Map<String, serde_json::Value>, key: &str, value: Option<&Value>) {
    if let Some(v) = value {
        map.insert(key.to_owned(), to_json(v));
    }
}

fn parse_recording_recap(recording: &BrowserRecording) -> Option<serde_json::Value> {
    const MIME_TYPES: [&str; 2] = ["video/mp4", "video/webm"];
    let id_ok = recording.id.strip_prefix("recording-").is_some_and(|rest| {
        let parts: Vec<&str> = rest.split('-').collect();
        parts.iter().map(|p| p.len()).collect::<Vec<_>>() == [8, 4, 4, 4, 12]
            && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    });
    let duration_ok = recording.duration_ms <= 6 * 60_000;
    let size_ok = (1..=128 * 1024 * 1024).contains(&recording.size_bytes);
    (id_ok && MIME_TYPES.contains(&recording.mime_type.as_str()) && duration_ok && size_ok).then(|| {
        serde_json::json!({
            "id": recording.id,
            "mimeType": recording.mime_type,
            "durationMs": recording.duration_ms,
            "sizeBytes": recording.size_bytes,
        })
    })
}

struct Shared {
    context: BrowserToolContext,
    selection: Arc<Mutex<BrowserToolSelection>>,
    queue: AsyncMutex<()>,
    queue_revision: AtomicU64,
}

/// One browser tool bound to a generation.
pub struct BrowserAgentTool {
    name: &'static str,
    label: &'static str,
    description: &'static str,
    strict: Value,
    advertised: Value,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for BrowserAgentTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserAgentTool").field("name", &self.name).finish_non_exhaustive()
    }
}

fn schema(properties: Value) -> Value {
    let mut props = Object::new();
    props.insert("tabId", aiden_json::json!({ "type": "string", "minLength": 1, "maxLength": 128 }));
    if let Value::Object(extra) = properties {
        for (k, v) in extra.iter() {
            props.insert(k.clone(), v.clone());
        }
    }
    let required: Vec<Value> = props
        .iter()
        .filter(|(_, v)| v.get("__required").and_then(Value::as_bool) == Some(true))
        .map(|(k, _)| Value::from(k.as_str()))
        .collect();
    let mut cleaned = Object::new();
    for (k, v) in props.iter() {
        let mut v = v.clone();
        if let Value::Object(o) = &mut v {
            o.remove("__required");
        }
        cleaned.insert(k.clone(), v);
    }
    let mut out = Object::new();
    out.insert("type", Value::from("object"));
    out.insert("properties", Value::Object(cleaned));
    if !required.is_empty() {
        out.insert("required", Value::Array(required));
    }
    out.insert("additionalProperties", Value::Bool(false));
    Value::Object(out)
}

fn required(mut v: Value) -> Value {
    if let Value::Object(o) = &mut v {
        o.insert("__required", Value::Bool(true));
    }
    v
}

fn enum_type(values: &[&str]) -> Value {
    aiden_json::json!({ "type": "string", "enum": values.iter().map(|v| Value::from(*v)).collect::<Vec<_>>() })
}

fn definitions(bot: bool) -> Vec<(&'static str, &'static str, &'static str, Value)> {
    let timeout = || aiden_json::json!({ "type": "integer", "minimum": 1, "maximum": 60000, "default": 15000 });
    let locator = || aiden_json::json!({ "type": "string", "minLength": 1, "description": "Playwright locator, e.g. role=button[name='Save']." });
    let selector = || aiden_json::json!({ "type": "string", "minLength": 1, "description": "CSS selector." });
    let page_url = || {
        if bot {
            aiden_json::json!({ "type": "string", "minLength": 1, "maxLength": 2048, "description": "Web URL or host." })
        } else {
            aiden_json::json!({ "type": "string", "minLength": 1, "maxLength": 2048, "description": "Web URL, host or file URL." })
        }
    };
    let files = |obj: &mut Object| {
        if !bot {
            obj.insert("path", aiden_json::json!({ "type": "string", "minLength": 1, "maxLength": 4096, "description": "Local HTML or PDF to preview; Aiden serves it." }));
            obj.insert("assetPaths", aiden_json::json!({ "type": "array", "items": { "type": "string", "minLength": 1, "maxLength": 4096 }, "maxItems": 64, "description": "Local files the page loads; others are blocked." }));
        }
    };
    let boolean = || aiden_json::json!({ "type": "boolean" });
    let presets: Vec<&str> = BROWSER_VIEWPORT_PRESETS.iter().map(|p| p.id).collect();

    let mut open = Object::new();
    files(&mut open);
    open.insert("url", page_url());
    open.insert("open", boolean());
    open.insert("show", boolean());
    open.insert("reuseExistingTab", boolean());

    let mut navigate = Object::new();
    files(&mut navigate);
    navigate.insert("url", page_url());
    navigate.insert(
        "target",
        aiden_json::json!({ "anyOf": [
            { "type": "object", "properties": { "kind": { "const": "url", "type": "string" }, "url": { "type": "string", "minLength": 1, "maxLength": 2048 } }, "required": ["kind", "url"], "additionalProperties": false },
            { "type": "object", "properties": { "kind": { "const": "environment-port", "type": "string" }, "port": { "type": "integer", "minimum": 1, "maximum": 65535 }, "protocol": { "type": "string", "enum": ["http", "https"] }, "path": { "type": "string" } }, "required": ["kind", "port"], "additionalProperties": false }
        ] }),
    );
    navigate.insert("readiness", enum_type(&["load", "domContentLoaded", "none"]));
    navigate.insert("timeoutMs", timeout());

    let mut resize = Object::new();
    resize.insert("mode", required(enum_type(&["fill", "freeform", "preset"])));
    resize.insert("preset", enum_type(&presets));
    resize.insert("width", aiden_json::json!({ "type": "integer", "minimum": 240, "maximum": 3840 }));
    resize.insert("height", aiden_json::json!({ "type": "integer", "minimum": 240, "maximum": 3840 }));
    resize.insert("orientation", enum_type(&["portrait", "landscape"]));
    resize.insert("timeoutMs", timeout());

    let mut appearance = Object::new();
    appearance.insert("colorScheme", required(enum_type(&["system", "light", "dark"])));

    let mut snapshot = Object::new();
    snapshot.insert("includeImage", boolean());

    let mut click = Object::new();
    click.insert("locator", locator());
    click.insert("selector", selector());
    click.insert("x", aiden_json::json!({ "type": "number" }));
    click.insert("y", aiden_json::json!({ "type": "number" }));
    click.insert("timeoutMs", timeout());

    let mut type_ = Object::new();
    type_.insert("text", required(aiden_json::json!({ "type": "string" })));
    type_.insert("locator", locator());
    type_.insert("selector", selector());
    type_.insert("clear", boolean());
    type_.insert("timeoutMs", timeout());

    let mut press = Object::new();
    press.insert("key", required(aiden_json::json!({ "type": "string", "minLength": 1 })));
    press.insert("modifiers", aiden_json::json!({ "type": "array", "items": { "type": "string", "enum": ["Alt", "Control", "Meta", "Shift"] } }));

    let mut scroll = Object::new();
    scroll.insert("locator", locator());
    scroll.insert("selector", selector());
    scroll.insert("deltaX", aiden_json::json!({ "type": "number" }));
    scroll.insert("deltaY", aiden_json::json!({ "type": "number" }));

    let mut evaluate = Object::new();
    evaluate
        .insert("expression", required(aiden_json::json!({ "type": "string", "minLength": 1, "maxLength": 64000 })));
    evaluate.insert("awaitPromise", boolean());
    evaluate.insert("returnByValue", boolean());

    let mut wait = Object::new();
    wait.insert("locator", locator());
    wait.insert("selector", selector());
    wait.insert("text", aiden_json::json!({ "type": "string", "minLength": 1 }));
    wait.insert("urlIncludes", aiden_json::json!({ "type": "string", "minLength": 1 }));
    wait.insert("timeoutMs", timeout());

    vec![
        (
            "browser_status",
            "Browser status",
            "Current tab URL, title, loading state and viewport.",
            schema(Value::Object(Object::new())),
        ),
        (
            "browser_open",
            "Open browser",
            "Open a tab (reuses the current one unless reuseExistingTab=false; open=false keeps it hidden).",
            schema(Value::Object(open)),
        ),
        (
            "browser_close",
            "Close browser tab",
            "Close a browser tab (closes this turn's tab unless given tabId).",
            schema(Value::Object(Object::new())),
        ),
        (
            "browser_navigate",
            "Navigate browser",
            "Go to a url, path or dev-server port; waits for load by default.",
            schema(Value::Object(navigate)),
        ),
        (
            "browser_resize",
            "Resize browser",
            "Set the viewport: fill, an exact size or a device preset (keeps the desktop user agent).",
            schema(Value::Object(resize)),
        ),
        (
            "browser_set_appearance",
            "Set browser appearance",
            "Emulate the page's prefers-color-scheme.",
            schema(Value::Object(appearance)),
        ),
        (
            "browser_snapshot",
            "Inspect browser page",
            "Page text, elements, accessibility, console and a screenshot (includeImage=false: text only).",
            schema(Value::Object(snapshot)),
        ),
        ("browser_click", "Click in browser", "Click a locator, selector or x/y point.", schema(Value::Object(click))),
        (
            "browser_type",
            "Type in browser",
            "Type into a locator, selector or the focused field; clear=true replaces its text.",
            schema(Value::Object(type_)),
        ),
        (
            "browser_press",
            "Press browser key",
            "Press a key such as Enter, with optional modifiers.",
            schema(Value::Object(press)),
        ),
        (
            "browser_scroll",
            "Scroll browser",
            "Scroll the page or a container by deltaX/deltaY pixels.",
            schema(Value::Object(scroll)),
        ),
        (
            "browser_evaluate",
            "Evaluate browser JavaScript",
            "Run JavaScript in the page when no other tool fits.",
            schema(Value::Object(evaluate)),
        ),
        (
            "browser_wait_for",
            "Wait for browser page",
            "Wait until every given locator, text and URL condition matches.",
            schema(Value::Object(wait)),
        ),
        (
            "browser_recording_start",
            "Start browser recording",
            "Start recording the tab.",
            schema(Value::Object(Object::new())),
        ),
        (
            "browser_recording_stop",
            "Stop browser recording",
            "Stop recording and return the saved video.",
            schema(Value::Object(Object::new())),
        ),
    ]
}

/// `createBrowserAgentTools`: each instance holds its own tab selection and serializes calls.
pub fn create_browser_agent_tools(context: BrowserToolContext) -> Result<Vec<Arc<dyn AgentTool>>, String> {
    Ok(create_browser_agent_tool_set(context)?.into_iter().map(|tool| tool as Arc<dyn AgentTool>).collect())
}

/// [`create_browser_agent_tools`] with the concrete tools (for [`BrowserAgentTool::execute_with_signal`]).
pub fn create_browser_agent_tool_set(context: BrowserToolContext) -> Result<Vec<Arc<BrowserAgentTool>>, String> {
    if context.workspace_id.is_empty() || context.chat_id.is_empty() || context.generation_id.is_empty() {
        return Err("Browser tools require a generation-bound workspace and chat.".to_owned());
    }
    let bot = context.profile == BrowserToolProfile::Bot;
    let selection = context.selection.clone().unwrap_or_default();
    let shared = Arc::new(Shared { context, selection, queue: AsyncMutex::new(()), queue_revision: AtomicU64::new(0) });
    Ok(definitions(bot)
        .into_iter()
        .filter(|(name, ..)| !bot || !BROWSER_BOT_OMITTED_TOOLS.contains(name))
        .map(|(name, label, description, strict)| {
            let advertised = advertised_browser_schema(&strict);
            Arc::new(BrowserAgentTool { name, label, description, strict, advertised, shared: Arc::clone(&shared) })
        })
        .collect())
}

#[async_trait]
impl AgentTool for BrowserAgentTool {
    fn name(&self) -> &str {
        self.name
    }

    fn label(&self) -> &str {
        self.label
    }

    fn description(&self) -> &str {
        self.description
    }

    fn parameters(&self) -> &Value {
        &self.advertised
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.execute_with_signal(tool_call_id, arguments, Some(BrowserAbortSignal::from_cancel(signal))).await
    }
}

impl BrowserAgentTool {
    /// The strict schema execution validates against.
    pub fn strict_parameters(&self) -> &Value {
        &self.strict
    }

    /// `tool.execute(callId, raw, callSignal)` with the call signal's abort reason.
    pub async fn execute_with_signal(
        &self,
        call_id: &str,
        raw: Object,
        call_signal: Option<BrowserAbortSignal>,
    ) -> Result<AgentToolResult, ToolFailure> {
        let args = aiden_agent_core::validate::validate_tool_arguments(self.name, &self.strict, &raw, None)
            .map_err(ToolFailure)?;
        let shared = Arc::clone(&self.shared);
        let signal = match &call_signal {
            Some(call) => shared.context.signal.any(call),
            None => shared.context.signal.clone(),
        };
        let admitted = shared.queue_revision.load(Ordering::SeqCst);
        let _turn = shared.queue.lock().await;
        let result = self.operation(call_id, &args, &signal, admitted).await;
        if result.is_err() {
            shared.queue_revision.fetch_add(1, Ordering::SeqCst);
        }
        result
    }

    async fn revalidate(&self, signal: &BrowserAbortSignal) -> Result<(), ToolFailure> {
        signal.ensure_live()?;
        if let Some(revalidate) = &self.shared.context.revalidate {
            revalidate().await.map_err(ToolFailure)?;
        }
        signal.ensure_live()
    }

    async fn run(
        &self,
        command: serde_json::Value,
        signal: &BrowserAbortSignal,
        call_id: &str,
    ) -> Result<BrowserToolCommandResult, ToolFailure> {
        self.revalidate(signal).await?;
        let result = self.shared.context.port.command(command, signal, call_id).await.map_err(ToolFailure)?;
        signal.ensure_live()?;
        if result.state.workspace_id != self.shared.context.workspace_id {
            return Err(ToolFailure("Browser returned a different workspace.".to_owned()));
        }
        Ok(result)
    }

    fn select(&self, tab_id: &str) {
        self.shared.selection.lock().unwrap_or_else(PoisonError::into_inner).tab_id = Some(tab_id.to_owned());
    }

    fn opened(&self, tab_id: &str) {
        let mut selection = self.shared.selection.lock().unwrap_or_else(PoisonError::into_inner);
        selection.opened_tab_ids.insert(tab_id.to_owned());
    }

    /// `browser_close`: the tab named, or the pinned one when these tools opened it.
    async fn close(
        &self,
        tab_id: &str,
        named: bool,
        signal: &BrowserAbortSignal,
        call_id: &str,
    ) -> Result<AgentToolResult, ToolFailure> {
        let selection = || self.shared.selection.lock().unwrap_or_else(PoisonError::into_inner);
        if !named && !selection().opened_tab_ids.contains(tab_id) {
            return Err(ToolFailure("Pass tabId to close a tab you did not open.".to_owned()));
        }
        let result = self.run(serde_json::json!({ "action": "close", "tabId": tab_id }), signal, call_id).await?;
        let mut selection = selection();
        selection.opened_tab_ids.remove(tab_id);
        // Never fall through to another tab: the next one may be the person's.
        if selection.tab_id.as_deref() == Some(tab_id) {
            selection.tab_id = None;
        }
        Ok(text_result(&serde_json::json!({
            "closed": true,
            "tabId": tab_id,
            "activeTabId": result.state.active_tab_id,
            "remainingTabs": result.state.tabs.len(),
        })))
    }

    #[allow(clippy::too_many_lines, reason = "one branch per tool, as in browser-tools.ts")]
    async fn operation(
        &self,
        call_id: &str,
        args: &Object,
        signal: &BrowserAbortSignal,
        admitted: u64,
    ) -> Result<AgentToolResult, ToolFailure> {
        let ctx = &self.shared.context;
        let name = self.name;
        let fail = |m: &str| Err(ToolFailure(m.to_owned()));
        signal.ensure_live()?;
        if admitted != self.shared.queue_revision.load(Ordering::SeqCst) {
            return fail(QUEUE_INVALIDATED);
        }
        self.revalidate(signal).await?;
        let state = ctx.port.get_state().await.map_err(ToolFailure)?;
        signal.ensure_live()?;
        if state.workspace_id != ctx.workspace_id {
            return fail("Browser workspace authority changed.");
        }
        if !resolve_browser_agent_access(state.defaults.agent_access, state.agent_access_override) {
            return fail("Browser agent access is disabled for this workspace.");
        }
        let pinned = {
            let mut sel = self.shared.selection.lock().unwrap_or_else(PoisonError::into_inner);
            if !sel.initialized {
                sel.tab_id = state.active_tab_id.clone();
                sel.initialized = true;
            }
            sel.tab_id.clone()
        };
        let explicit_id = args.get("tabId").and_then(Value::as_str).map(str::to_owned);
        let tab_id = explicit_id.clone().or(pinned);
        let tab =
            state.tabs.iter().find(|t| Some(&t.id) == tab_id.as_ref() && t.workspace_id == ctx.workspace_id).cloned();
        if explicit_id.is_some() && tab.is_none() {
            return fail("The selected browser tab does not belong to this workspace or was closed.");
        }
        if name == "browser_status" {
            if let Some(id) = &explicit_id {
                self.select(id);
            }
            return Ok(text_result(&status(&state, tab.as_ref())));
        }
        let bot = ctx.profile == BrowserToolProfile::Bot;
        let reuse_false = args.get("reuseExistingTab").and_then(Value::as_bool) == Some(false);
        let show =
            args.get("open").or_else(|| args.get("show")).and_then(Value::as_bool).unwrap_or(state.defaults.auto_show);
        let file = browser_local_file_request(name, args).map_err(ToolFailure)?;
        if file.is_some() && bot {
            return fail(BOT_LOCAL_FILE_REFUSED);
        }
        if let Some(file) = file {
            if name == "browser_navigate" && tab.is_none() {
                return fail("No current browser tab is available. Call browser_open first.");
            }
            if explicit_id.is_some() && reuse_false {
                return fail("tabId cannot be combined with reuseExistingTab=false.");
            }
            let mut command = serde_json::Map::new();
            command.insert("action".to_owned(), "open_file".into());
            command.insert("path".to_owned(), file.path.clone().into());
            if let Some(assets) = &file.asset_paths {
                command.insert("assetPaths".to_owned(), serde_json::json!(assets));
            }
            if let Some(t) = tab.as_ref().filter(|_| !reuse_false) {
                command.insert("tabId".to_owned(), t.id.clone().into());
            }
            command.insert("show".to_owned(), show.into());
            command
                .insert("readiness".to_owned(), args.get("readiness").and_then(Value::as_str).unwrap_or("load").into());
            insert_opt(&mut command, "timeoutMs", args.get("timeoutMs"));
            let result = self.run(serde_json::Value::Object(command), signal, call_id).await?;
            let Some(opened) = result.state.tabs.iter().find(|t| Some(&t.id) == result.tab_id.as_ref()).cloned() else {
                return fail("Browser did not return the local preview tab.");
            };
            if state.tabs.iter().all(|t| t.id != opened.id) {
                self.opened(&opened.id);
            }
            self.select(&opened.id);
            return Ok(text_result(&status(&result.state, Some(&opened))));
        }
        if name == "browser_open" {
            if explicit_id.is_some() && reuse_false {
                return fail("tabId cannot be combined with reuseExistingTab=false.");
            }
            let normalized = args
                .get("url")
                .and_then(Value::as_str)
                .map(normalize_browser_tool_url)
                .transpose()
                .map_err(ToolFailure)?;
            if tab.is_none() || reuse_false {
                let before: Vec<String> = state.tabs.iter().map(|t| t.id.clone()).collect();
                let mut command = serde_json::Map::new();
                command.insert("action".to_owned(), "create".into());
                if let Some(u) = &normalized {
                    command.insert("url".to_owned(), u.clone().into());
                }
                command.insert("show".to_owned(), show.into());
                let result = self.run(serde_json::Value::Object(command), signal, call_id).await?;
                let created = match &result.tab_id {
                    Some(id) => result.state.tabs.iter().find(|t| &t.id == id).cloned(),
                    None => {
                        let fresh: Vec<&BrowserTab> =
                            result.state.tabs.iter().filter(|t| !before.contains(&t.id)).collect();
                        (fresh.len() == 1).then(|| fresh[0].clone())
                    }
                };
                let Some(created) = created else {
                    return fail("Browser did not return the newly created tab.");
                };
                self.opened(&created.id);
                self.select(&created.id);
                return Ok(text_result(&status(&result.state, Some(&created))));
            }
            let tab = tab.ok_or_else(|| ToolFailure("No current browser tab is available.".to_owned()))?;
            let mut result = BrowserToolCommandResult::state(state.clone());
            if let Some(u) = &normalized {
                result = self
                    .run(
                        serde_json::json!({ "action": "navigate", "tabId": tab.id, "url": u, "readiness": "none" }),
                        signal,
                        call_id,
                    )
                    .await?;
            }
            if show {
                result = self.run(serde_json::json!({ "action": "select", "tabId": tab.id }), signal, call_id).await?;
            }
            self.select(&tab.id);
            let updated = result.state.tabs.iter().find(|t| t.id == tab.id).cloned();
            return Ok(text_result(&status(&result.state, updated.as_ref())));
        }
        let Some(tab) = tab else {
            return fail("No current browser tab is available. Call browser_open first.");
        };
        let selected = tab.id.clone();
        if name == "browser_close" {
            return self.close(&selected, explicit_id.is_some(), signal, call_id).await;
        }
        let mut command = serde_json::Map::new();
        let mut set = |k: &str, v: serde_json::Value| {
            command.insert(k.to_owned(), v);
        };
        match name {
            "browser_navigate" => {
                if usize::from(has(args, "url")) + usize::from(has(args, "target")) != 1 {
                    return fail("Provide exactly one of url or target.");
                }
                let destination = args.get("target").and_then(Value::as_object);
                let mut requested = args.get("url").and_then(Value::as_str).map(str::to_owned);
                match destination.and_then(|d| d.get("kind")).and_then(Value::as_str) {
                    Some("url") => {
                        requested = destination.and_then(|d| d.get("url")).and_then(Value::as_str).map(str::to_owned);
                    }
                    Some("environment-port") => {
                        let d = destination.ok_or_else(|| ToolFailure("target".to_owned()))?;
                        let path = d.get("path").and_then(Value::as_str).unwrap_or("/");
                        let scheme_like = path.split_once(':').is_some_and(|(head, _)| {
                            let b = head.as_bytes();
                            !b.is_empty()
                                && b[0].is_ascii_alphabetic()
                                && b.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'.' | b'-'))
                        });
                        if path.starts_with("//") || path.contains('\\') || scheme_like {
                            return fail("Environment-port path must stay on the selected local server.");
                        }
                        let protocol = d.get("protocol").and_then(Value::as_str).unwrap_or("http");
                        let port = d.get("port").and_then(Value::as_f64).unwrap_or_default() as u32;
                        let suffix =
                            if path.starts_with(['/', '?', '#']) { path.to_owned() } else { format!("/{path}") };
                        requested = Some(format!("{protocol}://localhost:{port}{suffix}"));
                    }
                    _ => {}
                }
                let url = normalize_browser_tool_url(requested.as_deref().unwrap_or_default()).map_err(ToolFailure)?;
                set("action", "navigate".into());
                set("tabId", selected.clone().into());
                set("url", url.into());
                set("readiness", args.get("readiness").and_then(Value::as_str).unwrap_or("load").into());
                if let Some(t) = args.get("timeoutMs") {
                    set("timeoutMs", to_json(t));
                }
            }
            "browser_resize" => {
                let viewport = viewport_for(args).map_err(ToolFailure)?;
                set("action", "viewport".into());
                set("tabId", selected.clone().into());
                set("viewport", serde_json::to_value(&viewport).unwrap_or_default());
            }
            "browser_set_appearance" => {
                set("action", "appearance".into());
                set("tabId", selected.clone().into());
                set("appearance", args.get("colorScheme").map(to_json).unwrap_or_default());
            }
            "browser_snapshot" => {
                set("action", "snapshot".into());
                set("tabId", selected.clone().into());
                set(
                    "includeImage",
                    (ctx.supports_images && args.get("includeImage").and_then(Value::as_bool) != Some(false)).into(),
                );
            }
            "browser_click" => {
                let fields = selector_fields(args).map_err(ToolFailure)?;
                if has(args, "x") != has(args, "y") {
                    return fail("Coordinates require both x and y.");
                }
                let targets = usize::from(fields.contains_key("selector"))
                    + usize::from(fields.contains_key("locator"))
                    + usize::from(has(args, "x"));
                if targets != 1 {
                    return fail("Provide exactly one click target.");
                }
                set("action", "click".into());
                set("tabId", selected.clone().into());
                for (k, v) in fields {
                    set(&k, v);
                }
                for key in ["x", "y", "timeoutMs"] {
                    if let Some(v) = args.get(key) {
                        set(key, to_json(v));
                    }
                }
            }
            "browser_type" => {
                let fields = selector_fields(args).map_err(ToolFailure)?;
                set("action", "type".into());
                set("tabId", selected.clone().into());
                set("text", args.get("text").map(to_json).unwrap_or_default());
                for (k, v) in fields {
                    set(&k, v);
                }
                for key in ["clear", "timeoutMs"] {
                    if let Some(v) = args.get(key) {
                        set(key, to_json(v));
                    }
                }
            }
            "browser_press" => {
                set("action", "press".into());
                set("tabId", selected.clone().into());
                set("key", args.get("key").map(to_json).unwrap_or_default());
                if let Some(v) = args.get("modifiers") {
                    set("modifiers", to_json(v));
                }
            }
            "browser_scroll" => {
                if !has(args, "deltaX") && !has(args, "deltaY") {
                    return fail("Provide deltaX or deltaY.");
                }
                let fields = selector_fields(args).map_err(ToolFailure)?;
                set("action", "scroll".into());
                set("tabId", selected.clone().into());
                for (k, v) in fields {
                    set(&k, v);
                }
                set("deltaX", serde_json::json!(num(args, "deltaX").unwrap_or(0.0)));
                set("deltaY", serde_json::json!(num(args, "deltaY").unwrap_or(0.0)));
            }
            "browser_evaluate" => {
                let expression = args.get("expression").and_then(Value::as_str).unwrap_or_default();
                if expression.trim().is_empty() {
                    return fail("The expression cannot be blank.");
                }
                set("action", "evaluate".into());
                set("tabId", selected.clone().into());
                set("expression", expression.into());
                for key in ["awaitPromise", "returnByValue"] {
                    if let Some(v) = args.get(key) {
                        set(key, to_json(v));
                    }
                }
            }
            "browser_wait_for" => {
                let fields = selector_fields(args).map_err(ToolFailure)?;
                if fields.is_empty() && !has(args, "text") && !has(args, "urlIncludes") {
                    return fail("Provide at least one wait condition.");
                }
                set("action", "wait".into());
                set("tabId", selected.clone().into());
                for (k, v) in fields {
                    set(&k, v);
                }
                for key in ["text", "urlIncludes", "timeoutMs"] {
                    if let Some(v) = args.get(key) {
                        set(key, to_json(v));
                    }
                }
            }
            "browser_recording_start" => {
                set("action", "record_start".into());
                set("tabId", selected.clone().into());
            }
            "browser_recording_stop" => {
                set("action", "record_stop".into());
                set("tabId", selected.clone().into());
            }
            _ => return fail("Unknown browser tool."),
        }
        let result = self.run(serde_json::Value::Object(command), signal, call_id).await?;
        self.select(&selected);
        let updated = result.state.tabs.iter().find(|t| t.id == selected).cloned();
        match name {
            "browser_navigate" => Ok(text_result(&status(&result.state, updated.as_ref()))),
            "browser_resize" => Ok(text_result(&serde_json::json!({
                "tabId": selected,
                "setting": updated.as_ref().map(|t| serde_json::to_value(&t.viewport).unwrap_or_default()),
                "viewport": updated.as_ref().map(|t| serde_json::json!({ "width": t.viewport.width, "height": t.viewport.height })),
            }))),
            "browser_set_appearance" => Ok(text_result(&serde_json::json!({
                "tabId": selected,
                "colorScheme": updated.as_ref().map(|t| serde_json::to_value(t.appearance).unwrap_or_default()),
            }))),
            "browser_evaluate" => Ok(text_result(&result.value.unwrap_or(serde_json::Value::Null))),
            "browser_recording_start" => Ok(text_result(&serde_json::json!({
                "tabId": selected,
                "recording": updated.as_ref().is_some_and(|t| t.recording),
            }))),
            "browser_recording_stop" => {
                let mut payload = serde_json::json!({ "tabId": selected });
                if let (Some(obj), Some(rec)) = (payload.as_object_mut(), result.recording.as_ref())
                    && let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(rec)
                {
                    obj.extend(fields);
                }
                let mut response = text_result(&payload);
                // The model gets the saved file; the step carries a display-only recap (Remote revision 46).
                response.details = result
                    .recording
                    .as_ref()
                    .and_then(parse_recording_recap)
                    .map(|recap| aiden_json::json!({ "recording": aiden_json::parse(&recap.to_string()).unwrap_or(Value::Null) }));
                Ok(response)
            }
            "browser_snapshot" => {
                let Some(snapshot) = result.snapshot else {
                    return fail("Browser snapshot was unavailable.");
                };
                let bounded = bound_browser_snapshot(&snapshot);
                let image = bounded.snapshot.image.clone();
                let mut page = serde_json::to_value(&bounded).unwrap_or_default();
                if let Some(obj) = page.as_object_mut() {
                    obj.remove("image");
                }
                let mut response = text_result(&page);
                if ctx.supports_images
                    && args.get("includeImage").and_then(Value::as_bool) != Some(false)
                    && let Some(image) = image
                {
                    response
                        .content
                        .push(Content::Image(ImageContent { data: image.data, mime_type: image.mime_type }));
                }
                Ok(response)
            }
            _ => Ok(text_result(&serde_json::json!({}))),
        }
    }
}
