//! CEF handlers for OSR rendering (`on_paint` BGRA + macOS Mach `IOSurface`), navigation,
//! permissions, JS dialogs, downloads, find-in-page, CDP messages, and offline snapshot blocking.

#![allow(
    clippy::too_many_arguments,
    reason = "cef wrap_client! generates a constructor taking one argument per handler"
)]

use std::collections::HashMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cef::rc::Rc as _;
use cef::{
    AcceleratedPaintInfo, BeforeDownloadCallback, Browser, Callback, CefString, Client, CommandHandler, CursorInfo,
    CursorType, DevToolsMessageObserver, DisplayHandler, DownloadHandler, DownloadItem, DownloadItemCallback,
    Errorcode, FindHandler, Frame, ImplBeforeDownloadCallback, ImplClient, ImplCommandHandler,
    ImplDevToolsMessageObserver, ImplDisplayHandler, ImplDownloadHandler, ImplDownloadItem, ImplFindHandler, ImplFrame,
    ImplJsdialogCallback, ImplJsdialogHandler, ImplLifeSpanHandler, ImplLoadHandler, ImplMediaAccessCallback,
    ImplPermissionHandler, ImplPermissionPromptCallback, ImplRenderHandler, ImplRequest, ImplRequestHandler,
    ImplResourceRequestHandler, JsdialogCallback, JsdialogHandler, JsdialogType, LifeSpanHandler, LoadHandler,
    MediaAccessCallback, PaintElementType, PermissionHandler, PermissionPromptCallback, Rect, RenderHandler, Request,
    RequestHandler, ResourceRequestHandler, ReturnValue, ScreenInfo, TerminationStatus, TransitionType,
    WindowOpenDisposition, WrapClient, WrapCommandHandler, WrapDevToolsMessageObserver, WrapDisplayHandler,
    WrapDownloadHandler, WrapFindHandler, WrapJsdialogHandler, WrapLifeSpanHandler, WrapLoadHandler,
    WrapPermissionHandler, WrapRenderHandler, WrapRequestHandler, WrapResourceRequestHandler, sys, wrap_client,
    wrap_command_handler, wrap_dev_tools_message_observer, wrap_display_handler, wrap_download_handler,
    wrap_find_handler, wrap_jsdialog_handler, wrap_life_span_handler, wrap_load_handler, wrap_permission_handler,
    wrap_render_handler, wrap_request_handler, wrap_resource_request_handler,
};
use cef::{ImplRequestContextHandler, RequestContextHandler, WrapRequestContextHandler, wrap_request_context_handler};
use cef::{ImplResponse, Response, UrlrequestStatus};
use serde_json::{Value, json};

use crate::protocol::{DownloadInfo, SidecarEvent};

/// `X-Aiden-Preview-Authorization` (`BROWSER_PREVIEW_AUTH_HEADER` in files.ts).
const PREVIEW_AUTH_HEADER: &str = "X-Aiden-Preview-Authorization";

/// One live file-preview listener the host serves (`BrowserFileService` lease): its workspace,
/// loopback origin, bearer token, and the exact `/`-joined decoded routes it serves.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewGrant {
    pub workspace_id: String,
    pub origin: String,
    pub token: String,
    #[serde(default)]
    pub routes: Vec<String>,
}

/// The engine's grant table, replaced whole by `preview_grants_set`.
pub type PreviewGrants = Arc<Mutex<Vec<PreviewGrant>>>;

/// `request_segments` (files.ts `requestSegments`): the decoded path segments of a preview URL, or
/// `None` for a path a preview never serves.
fn preview_route(path: &str) -> Option<String> {
    if !path.starts_with('/') || path.starts_with("//") || path.len() > 8192 {
        return None;
    }
    let mut segments = Vec::new();
    for part in path[1..].split('/') {
        let bytes = part.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                decoded.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            } else {
                decoded.push(bytes[i]);
                i += 1;
            }
        }
        let segment = String::from_utf8(decoded).ok()?;
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains(['/', '\\', '\0']) {
            return None;
        }
        segments.push(segment);
    }
    Some(segments.join("/"))
}

/// `browserFileService.authorizationForRequest(workspaceId, url, frame.origin)`: a token only for
/// a same-origin request, without credentials, to a route the workspace's grant serves.
fn preview_authorization(grants: &[PreviewGrant], workspace_id: &str, url: &str, frame_origin: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let origin = parsed.origin().ascii_serialization();
    if origin != frame_origin || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let route = preview_route(parsed.path())?;
    grants
        .iter()
        .find(|g| g.workspace_id == workspace_id && g.origin == origin && g.routes.contains(&route))
        .map(|g| g.token.clone())
}

/// `browserPreviewRequestHeaders(details.requestHeaders, authorization)`: no page can send or
/// replay the preview header or the `aiden_preview_` cookies; only a granted request carries it.
fn rewrite_preview_headers(request: &mut Request, frame: Option<&Frame>, workspace_id: &str, grants: &PreviewGrants) {
    let url = CefString::from(&request.url()).to_string();
    let frame_origin = frame
        .map(|f| CefString::from(&f.url()).to_string())
        .and_then(|u| url::Url::parse(&u).ok())
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default();
    let authorization = if workspace_id.is_empty() {
        None
    } else {
        let grants = grants.lock().unwrap_or_else(|e| e.into_inner());
        preview_authorization(&grants, workspace_id, &url, &frame_origin)
    };
    let mut headers = cef::CefStringMultimap::new();
    request.header_map(Some(&mut headers));
    let mut rewritten = cef::CefStringMultimap::new();
    let mut changed = authorization.is_some();
    for (name, values) in headers {
        for value in values {
            if name.eq_ignore_ascii_case(PREVIEW_AUTH_HEADER) {
                changed = true;
                continue;
            }
            if name.eq_ignore_ascii_case("cookie") {
                let retained: Vec<&str> =
                    value.split(';').map(str::trim).filter(|p| !p.starts_with("aiden_preview_")).collect();
                let retained = retained.join("; ");
                if retained != value {
                    changed = true;
                }
                if !retained.is_empty() {
                    rewritten.append(&name, &retained);
                }
                continue;
            }
            rewritten.append(&name, &value);
        }
    }
    if let Some(token) = authorization {
        rewritten.append(PREVIEW_AUTH_HEADER, &token);
    }
    if changed {
        request.set_header_map(Some(&mut rewritten));
    }
}

/// NOTE O-browser13: the guest identity's request headers (`applyBrowserGuestIdentityHeaders`).
#[derive(Clone, Debug)]
pub struct GuestHeaders {
    user_agent: String,
    brands: String,
    mobile: bool,
    platform: String,
}

impl GuestHeaders {
    /// From the `Emulation.setUserAgentOverride` params [`guest_user_agent_override`] built.
    pub fn from_override(guest_override: &Value) -> Option<Self> {
        let user_agent = guest_override.get("userAgent").and_then(Value::as_str).filter(|ua| !ua.is_empty())?;
        let metadata = guest_override.get("userAgentMetadata").cloned().unwrap_or_default();
        let brands = metadata
            .get("brands")
            .and_then(Value::as_array)
            .map(|brands| {
                brands
                    .iter()
                    .map(|b| {
                        format!(
                            "\"{}\";v=\"{}\"",
                            b.get("brand").and_then(Value::as_str).unwrap_or_default(),
                            b.get("version").and_then(Value::as_str).unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        Some(Self {
            user_agent: user_agent.to_owned(),
            brands,
            mobile: metadata.get("mobile").and_then(Value::as_bool).unwrap_or(false),
            platform: metadata.get("platform").and_then(Value::as_str).unwrap_or_default().to_owned(),
        })
    }
}

/// `browserTrustworthyRequestUrl`: https/wss, or http/ws to a loopback host.
fn trustworthy_request_url(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else { return false };
    match url.scheme() {
        "https" | "wss" => true,
        "http" | "ws" => match url.host() {
            Some(url::Host::Domain(host)) => {
                let host = host.to_ascii_lowercase();
                host == "localhost" || host.ends_with(".localhost")
            }
            Some(url::Host::Ipv4(ip)) => ip.octets()[0] == 127,
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        },
        _ => false,
    }
}

/// NOTE O-browser13: `applyBrowserGuestIdentityHeaders` on every request a tab's session makes,
/// its dedicated and service workers' included (Electron's `onBeforeSendHeaders` sees those too;
/// Chromium sends a worker's requests with no UA client hints at all): the `User-Agent` and, on
/// a trustworthy URL, exactly the low-entropy `sec-ch-ua*` hints of the guest identity. The
/// Google sign-in host keeps its own rewrite (the CDP `Fetch` pause).
fn apply_guest_identity_headers(request: &mut Request, identity: &GuestHeaders) {
    let url = CefString::from(&request.url()).to_string();
    if is_google_sign_in_request(&url) {
        return;
    }
    let mut headers = cef::CefStringMultimap::new();
    request.header_map(Some(&mut headers));
    let mut rewritten = cef::CefStringMultimap::new();
    for (name, values) in headers {
        let lower = name.to_ascii_lowercase();
        if lower == "user-agent" || lower.starts_with("sec-ch-ua") {
            continue;
        }
        for value in values {
            rewritten.append(&name, &value);
        }
    }
    rewritten.append("User-Agent", &identity.user_agent);
    if trustworthy_request_url(&url) {
        rewritten.append("sec-ch-ua", &identity.brands);
        rewritten.append("sec-ch-ua-mobile", if identity.mobile { "?1" } else { "?0" });
        rewritten.append("sec-ch-ua-platform", &format!("\"{}\"", identity.platform));
    }
    request.set_header_map(Some(&mut rewritten));
}

/// NOTE O-browser13: the host's guest identity, for the requests no tab owns.
pub type SharedGuestHeaders = Arc<Mutex<Option<GuestHeaders>>>;

wrap_resource_request_handler! {
    pub struct ContextResourceRequestHandler {
        identity: SharedGuestHeaders,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let Some(request) = request else { return ReturnValue::CONTINUE };
            let lower = CefString::from(&request.url()).to_string().trim().to_ascii_lowercase();
            if lower.starts_with("file:") {
                return ReturnValue::CANCEL;
            }
            let identity = self.identity.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(identity) = identity {
                apply_guest_identity_headers(request, &identity);
            }
            ReturnValue::CONTINUE
        }
    }
}

// NOTE O-browser13: a profile's request context. A service worker's requests belong to no
// browser, so CEF asks the context: they get the guest identity as a tab's requests do
// (Electron's `session.setUserAgent` and `onBeforeSendHeaders` cover the whole session).
wrap_request_context_handler! {
    pub struct GuestContextHandler {
        identity: SharedGuestHeaders,
    }

    impl RequestContextHandler {
        fn resource_request_handler(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            // A tab's own requests already went through its `TabResourceRequestHandler`.
            if browser.is_some() {
                return None;
            }
            Some(ContextResourceRequestHandler::new(Arc::clone(&self.identity)))
        }
    }
}

#[cfg(target_os = "macos")]
type NativeCursor = *mut u8;
#[cfg(target_os = "linux")]
type NativeCursor = sys::cef_cursor_handle_t;
#[cfg(windows)]
type NativeCursor = sys::HCURSOR;

#[derive(Clone, Debug)]
pub struct ViewRectState {
    pub width_pt: f32,
    pub height_pt: f32,
    pub scale: f32,
}

#[derive(Clone, Debug)]
pub struct PaintedFrame {
    #[allow(dead_code)]
    pub frame_id: u64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct TabMeta {
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub error: Option<String>,
    pub crashed: bool,
    pub load_seq: u64,
    /// Main-frame navigations started (`navigationSequence` in service.ts): advances on every
    /// navigation start, a same-URL reload included.
    pub navigation_sequence: u64,
    /// Main-frame documents committed (`committedNavigation`).
    pub committed_navigation: u64,
    pub console: crate::diagnostics::DiagnosticBuffer,
    /// The document (`committed_navigation`) that last started to be heard.
    pub sounded_in: Option<u64>,
    /// `page.route('**/*')` that fulfils one entry URL and aborts the rest: when set, every
    /// network request other than this URL (and `data:`/`about:`/`blob:`) is cancelled and
    /// recorded in `route_blocked`.
    pub route_only: Option<String>,
    /// The requests `route_only` aborted, in order.
    pub route_blocked: Vec<String>,
    /// NOTE O-browser13: `page-favicon-updated`'s first `http(s):` or `data:image/` URL under
    /// 32,000 characters (`tab.state.favicon` in service.ts).
    pub favicon: Option<String>,
    /// NOTE O-browser14: the main frame's renderer died and no new one is ready yet
    /// (`webContents.getOSProcessId() === 0`).
    pub renderer_dead: bool,
    /// NOTE O-browser14: main-frame starts this engine asked for itself (`loadURL`, `reload`,
    /// history); a start that does not consume one came from the page (`will-navigate`).
    pub expected_starts: u32,
    /// NOTE O-browser14 (test hooks only): the next `navigate` never loads (a stubbed `loadURL`
    /// whose promise never settles); `Some(true)` also reports its main-frame start.
    pub hold_next_load: Option<bool>,
    /// NOTE O-browser14 (test hooks only): navigations `hold_next_load` swallowed.
    pub held_loads: u32,
    /// NOTE O-browser14 (test hooks only): report the renderer as gone (`getOSProcessId() === 0`).
    pub force_dead: bool,
    /// NOTE O-browser14 (test hooks only): `loadURL` / `reload` / `stop` calls the host made
    /// (TS wraps `guest.loadURL`, `guest.reload` and `guest.stop` to count them).
    pub calls: TabCalls,
    /// NOTE Gate-rest2: a cross-document main-frame navigation started (`OnBeforeBrowse`) and has
    /// not committed, failed or stopped. An address change without one is a same-document
    /// navigation (fragment, `pushState`), which CEF reports only through `OnAddressChange`.
    pub cross_document_pending: bool,
}

/// NOTE O-browser14 (test hooks only): what the host asked of one page, and where each native
/// main-frame start happened relative to the `loadURL` call that asked for it.
#[derive(Debug, Default, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabCalls {
    pub navigates: u32,
    pub reloads: u32,
    pub stops: u32,
    /// Set while the host's `loadURL` runs (`inLoadURL`).
    #[serde(skip)]
    pub in_load_url: bool,
    pub starts_inside_call: u32,
    pub starts_after_call: u32,
}

impl TabMeta {
    /// NOTE O-browser14: the guest's own state as Electron reads it at an event
    /// (`isCrashed()`, `isLoadingMainFrame()`, `getOSProcessId() > 0`).
    pub fn native(&self) -> Value {
        json!({ "crashed": self.crashed, "loading": self.loading, "live": !self.renderer_dead && !self.force_dead })
    }
}

/// NOTE O-browser14: `browserUrl(url)` for a page-initiated main-frame navigation or redirect
/// (`will-navigate` / `will-redirect` in service.ts): `about:blank`, or an HTTP(S) URL with a host
/// and no embedded credentials.
pub fn will_navigate_allowed(url: &str) -> bool {
    let input = url.trim();
    if input == "about:blank" {
        return true;
    }
    let lower = input.to_ascii_lowercase();
    let rest = match (lower.strip_prefix("http://"), lower.strip_prefix("https://")) {
        (Some(rest), _) | (_, Some(rest)) => rest,
        _ => return false,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.is_empty() && !authority.contains('@') && !authority.starts_with(':')
}

/// NOTE O-browser14: one ordered main-frame navigation event of a tab (`nav` push event): the
/// webContents/webRequest events `service.ts` observes, each stamped with the guest's state.
/// Kinds: `start` (`did-start-navigation`, `renderer` for a page-initiated start), `request`
/// (`onBeforeRequest`, main frame), `response` (`onHeadersReceived`), `request_error`
/// (`onErrorOccurred`), `commit` (`did-navigate`), `fail` (`did-fail-load`), `stop`
/// (`did-stop-loading`), `gone` (`render-process-gone`), `renderer` (a new main-frame renderer:
/// `frame-created` for the main frame).
pub fn emit_nav(sink: &EventSink, tab_id: &str, m: &TabMeta, kind: &str, extra: Value) {
    let mut params = json!({ "tabId": tab_id, "kind": kind });
    if let (Some(target), Value::Object(fields)) = (params.as_object_mut(), extra) {
        target.extend(fields);
    }
    if let (Some(target), Value::Object(native)) = (params.as_object_mut(), m.native()) {
        target.extend(native);
    }
    sink.emit("nav", params);
}

/// NOTE O-browser13: the favicon candidate service.ts keeps from `page-favicon-updated`.
pub fn favicon_candidate(urls: impl IntoIterator<Item = String>) -> Option<String> {
    urls.into_iter()
        .find(|url| url.starts_with("http://") || url.starts_with("https://") || url.starts_with("data:image/"))
        .filter(|url| url.len() < 32_000)
}

#[derive(Clone)]
pub struct EventSink {
    tx: std::sync::mpsc::Sender<String>,
    frames: Arc<FrameQueue>,
    /// NOTE O-browser14 (test hooks only): `nav` events held per tab and kind until the test
    /// releases them (TS replaces `guest.emit` to hold `render-process-gone`).
    held: Arc<Mutex<HashMap<String, HeldNav>>>,
    /// NOTE O-browser14 (test hooks only): each tab's `stop` / `gone` / `fail` notifications with
    /// the guest's state when they were emitted (TS's probe records `{ event, crashed, loading,
    /// osProcessId }` inside its `guest.emit` wrapper). `None` unless test hooks are on.
    nav_log: NavLog,
}

/// NOTE O-browser14 (test hooks only): recorded notifications per tab; `None` while off.
type NavLog = Arc<Mutex<Option<HashMap<String, Vec<Value>>>>>;

/// NOTE O-browser14: one tab's held `nav` kinds and the events they caught, in order.
#[derive(Default)]
struct HeldNav {
    kinds: std::collections::HashSet<String>,
    events: Vec<Value>,
}

/// NOTE O-browser9: streamed frames waiting for the encoder thread, newest per tab. Base64 +
/// JSON of a 3–12 MB frame used to run on the CEF UI thread inside `on_paint`, 30 times a
/// second; an unoptimized engine could not keep up and every DevTools call (a recording's start
/// included) timed out behind it. Now `on_paint` only copies the pixels, and a tab that paints
/// faster than frames are written keeps only its newest one (the host draws only the newest).
#[derive(Default)]
struct FrameQueue {
    pending: Mutex<(HashMap<String, PaintedFrame>, bool)>,
    ready: std::sync::Condvar,
}

fn frame_encoder(frames: &FrameQueue, tx: &std::sync::mpsc::Sender<String>) {
    use base64::Engine as _;
    loop {
        let batch: Vec<(String, PaintedFrame)> = {
            let mut pending = frames.pending.lock().unwrap_or_else(|e| e.into_inner());
            while pending.0.is_empty() {
                pending = frames.ready.wait(pending).unwrap_or_else(|e| e.into_inner());
            }
            pending.0.drain().collect()
        };
        for (tab_id, frame) in batch {
            let params = json!({
                "tabId": tab_id,
                "frameId": frame.frame_id,
                "width": frame.width,
                "height": frame.height,
                "bgraBase64": base64::engine::general_purpose::STANDARD.encode(&frame.bgra),
            });
            let Ok(line) = serde_json::to_string(&SidecarEvent { event: "frame".to_owned(), params }) else { continue };
            if tx.send(line).is_err() {
                return;
            }
        }
    }
}

impl EventSink {
    pub fn new(tx: std::sync::mpsc::Sender<String>) -> Self {
        Self { tx, frames: Arc::default(), held: Arc::default(), nav_log: Arc::default() }
    }

    /// NOTE O-browser14 (test hooks only): start recording [`Self::nav_log`].
    pub fn enable_nav_log(&self) {
        self.nav_log.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new);
    }

    /// NOTE O-browser14 (test hooks only): `tab_id`'s recorded notifications so far.
    pub fn nav_log(&self, tab_id: &str) -> Vec<Value> {
        self.nav_log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|log| log.get(tab_id).cloned())
            .unwrap_or_default()
    }

    /// NOTE O-browser14 (test hooks only): from now on hold `tab_id`'s `nav` events of `kinds`.
    pub fn hold_nav(&self, tab_id: &str, kinds: impl IntoIterator<Item = String>) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        held.entry(tab_id.to_owned()).or_default().kinds.extend(kinds);
    }

    /// NOTE O-browser14 (test hooks only): how many of `tab_id`'s events are held.
    pub fn held_nav(&self, tab_id: &str) -> usize {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).get(tab_id).map_or(0, |h| h.events.len())
    }

    /// NOTE O-browser14 (test hooks only): stop holding `tab_id`'s events and deliver what was
    /// held, each re-stamped with the guest's state now (`native`), as TS reads `isCrashed()` and
    /// `isLoadingMainFrame()` when it finally emits the held notification. Returns how many.
    pub fn release_nav(&self, tab_id: &str, native: &Value) -> usize {
        let events = self.held.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id).map(|h| h.events);
        let events = events.unwrap_or_default();
        let count = events.len();
        for mut params in events {
            if let (Some(target), Some(fields)) = (params.as_object_mut(), native.as_object()) {
                target.extend(fields.clone());
            }
            self.send("nav", params);
        }
        count
    }

    fn send(&self, event: &str, params: Value) {
        if let Ok(line) = serde_json::to_string(&SidecarEvent { event: event.to_owned(), params }) {
            self.tx.send(line).ok();
        }
    }

    /// A `frame` push event for `tab_id`, encoded and written by the frame encoder thread.
    pub fn emit_frame(&self, tab_id: &str, frame: PaintedFrame) {
        let mut pending = self.frames.pending.lock().unwrap_or_else(|e| e.into_inner());
        if !pending.1 {
            let (frames, tx) = (Arc::clone(&self.frames), self.tx.clone());
            let started = std::thread::Builder::new()
                .name("aiden-cef-frame-encoder".into())
                .spawn(move || frame_encoder(&frames, &tx))
                .is_ok();
            if !started {
                return;
            }
            pending.1 = true;
        }
        pending.0.insert(tab_id.to_owned(), frame);
        self.frames.ready.notify_one();
    }

    pub fn emit(&self, event: &str, params: Value) {
        if event == "nav"
            && let (Some(tab_id), Some(kind)) =
                (params.get("tabId").and_then(Value::as_str), params.get("kind").and_then(Value::as_str))
        {
            if matches!(kind, "stop" | "gone" | "fail")
                && let Some(log) = self.nav_log.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
            {
                log.entry(tab_id.to_owned()).or_default().push(json!({
                    "event": kind,
                    "crashed": params.get("crashed").cloned().unwrap_or(Value::Null),
                    "loading": params.get("loading").cloned().unwrap_or(Value::Null),
                    "live": params.get("live").cloned().unwrap_or(Value::Null),
                }));
            }
            let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hold) = held.get_mut(tab_id).filter(|h| h.kinds.contains(kind)) {
                hold.events.push(params);
                return;
            }
        }
        self.send(event, params);
    }
}

/// Convert raw BGRA8888 pixels from CEF `on_paint` into PNG bytes.
pub fn bgra_to_png(width: u32, height: u32, bgra: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 || bgra.len() < (width as usize) * (height as usize) * 4 {
        return Err("empty frame buffer".to_owned());
    }
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    for (src, dst) in bgra.as_chunks::<4>().0.iter().zip(rgba.as_chunks_mut::<4>().0.iter_mut()) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
    let img = image::RgbaImage::from_raw(width, height, rgba).ok_or_else(|| "invalid RGBA buffer".to_owned())?;
    let mut png = Vec::new();
    img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(png)
}

wrap_render_handler! {
    pub struct TabRenderHandler {
        tab_id: String,
        view_state: Arc<Mutex<ViewRectState>>,
        last_frame: Arc<Mutex<Option<PaintedFrame>>>,
        frame_seq: Arc<AtomicU64>,
        stream_frames: Arc<AtomicBool>,
        sink: EventSink,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            let Some(rect) = rect else { return };
            let v = self.view_state.lock().unwrap_or_else(|e| e.into_inner());
            rect.x = 0;
            rect.y = 0;
            rect.width = v.width_pt.round().max(1.0) as i32;
            rect.height = v.height_pt.round().max(1.0) as i32;
        }

        fn screen_info(&self, _browser: Option<&mut Browser>, info: Option<&mut ScreenInfo>) -> i32 {
            let Some(info) = info else { return 0 };
            let v = self.view_state.lock().unwrap_or_else(|e| e.into_inner());
            let r = Rect {
                x: 0,
                y: 0,
                width: v.width_pt.round().max(1.0) as i32,
                height: v.height_pt.round().max(1.0) as i32,
            };
            info.device_scale_factor = v.scale;
            info.depth = 32;
            info.depth_per_component = 8;
            info.is_monochrome = 0;
            info.rect = r.clone();
            info.available_rect = r;
            1
        }

        fn on_accelerated_paint(
            &self,
            _browser: Option<&mut Browser>,
            _type_: PaintElementType,
            _dirty: Option<&[Rect]>,
            _info: Option<&AcceleratedPaintInfo>,
        ) {
            // Software `on_paint` delivers BGRA frames for both Rune `NativeSurface::push_bytes`
            // and offscreen PNG screenshots / HTML visual snapshots.
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty: Option<&[Rect]>,
            buffer: *const u8,
            width: i32,
            height: i32,
        ) {
            if type_ != PaintElementType::default() || buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            let frame_id = self.frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
            let len = (width as usize) * (height as usize) * 4;
            // SAFETY: CEF guarantees `buffer` is valid for `width * height * 4` BGRA bytes
            // for the duration of `on_paint`.
            let bgra = unsafe { std::slice::from_raw_parts(buffer, len) }.to_vec();
            if self.stream_frames.load(Ordering::Acquire) {
                self.sink.emit_frame(
                    &self.tab_id,
                    PaintedFrame { frame_id, width: width as u32, height: height as u32, bgra: bgra.clone() },
                );
            }
            *self.last_frame.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(PaintedFrame { frame_id, width: width as u32, height: height as u32, bgra });
        }
    }
}

wrap_display_handler! {
    pub struct TabDisplayHandler {
        tab_id: String,
        meta: Arc<Mutex<TabMeta>>,
        sink: EventSink,
    }

    impl DisplayHandler {
        fn on_address_change(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            if frame.as_deref().is_some_and(|f| f.is_main() != 1) {
                return;
            }
            let Some(url) = url else { return };
            let url_s = url.to_string();
            let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            // NOTE Gate-rest2: a same-document navigation: `did-start-navigation` with
            // `isSameDocument` then `did-navigate-in-page` (CEF never calls `OnBeforeBrowse` for it).
            let in_page = !m.cross_document_pending && !m.url.is_empty() && m.url != url_s;
            m.url = url_s.clone();
            emit_tab_update(&self.sink, &self.tab_id, &m);
            if in_page {
                emit_nav(&self.sink, &self.tab_id, &m, "start", json!({ "url": url_s, "sameDocument": true }));
                emit_nav(&self.sink, &self.tab_id, &m, "in_page", json!({ "url": url_s }));
            }
        }

        fn on_favicon_urlchange(&self, _browser: Option<&mut Browser>, icon_urls: Option<&mut cef::CefStringList>) {
            let Some(urls) = icon_urls else { return };
            let urls: Vec<String> = urls.clone().into_iter().collect();
            let Some(candidate) = favicon_candidate(urls) else { return };
            let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if m.favicon.as_deref() != Some(candidate.as_str()) {
                m.favicon = Some(candidate);
                emit_tab_update(&self.sink, &self.tab_id, &m);
            }
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            let Some(title) = title else { return };
            let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            m.title = title.to_string();
            emit_tab_update(&self.sink, &self.tab_id, &m);
        }

        fn on_cursor_change(
            &self,
            _browser: Option<&mut Browser>,
            _cursor: NativeCursor,
            _type_: CursorType,
            _custom: Option<&CursorInfo>,
        ) -> i32 {
            1
        }

        fn on_console_message(
            &self,
            _browser: Option<&mut Browser>,
            level: cef::LogSeverity,
            message: Option<&CefString>,
            source: Option<&CefString>,
            line: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let msg = message.map(CefString::to_string).unwrap_or_default();
            let src = source.map(CefString::to_string).unwrap_or_default();
            // An inline HTML visual's host page (`aiden_browser::guest_page`) relays its guest's
            // `load` and `message` events. Only the `data:` host page itself may relay: the
            // sandboxed guest runs as `about:srcdoc` and its console lines stay console lines.
            if let Some(record) = msg.strip_prefix(GUEST_RELAY_PREFIX)
                && src.starts_with("data:")
            {
                if let Ok(record) = serde_json::from_str::<Value>(record) {
                    self.sink.emit("guest_message", json!({ "tabId": self.tab_id, "record": record }));
                }
                return 1;
            }
            let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            m.console.push(json!({ "level": format!("{level:?}"), "message": msg, "source": src, "line": line }));
            0
        }
    }
}

wrap_load_handler! {
    pub struct TabLoadHandler {
        tab_id: String,
        meta: Arc<Mutex<TabMeta>>,
        sink: EventSink,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            is_loading: i32,
            can_go_back: i32,
            can_go_forward: i32,
        ) {
            let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            m.loading = is_loading != 0;
            m.can_go_back = can_go_back != 0;
            m.can_go_forward = can_go_forward != 0;
            emit_tab_update(&self.sink, &self.tab_id, &m);
            // NOTE O-browser14: `did-stop-loading`.
            if is_loading == 0 {
                m.cross_document_pending = false;
                emit_nav(&self.sink, &self.tab_id, &m, "stop", json!({}));
            }
        }

        fn on_load_start(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _transition_type: TransitionType,
        ) {
            if frame.as_deref().is_some_and(|f| f.is_main() == 1) {
                let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                m.loading = true;
                m.error = None;
                m.crashed = false;
                m.renderer_dead = false;
                // The main frame's new document has committed.
                m.committed_navigation = m.committed_navigation.saturating_add(1);
                m.cross_document_pending = false;
                let url = frame.as_deref().map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
                // NOTE Gate-rest2: the committed document's address, so its own address change
                // (whichever order CEF sends the two in) never reads as a same-document navigation.
                if !url.is_empty() {
                    m.url = url.clone();
                }
                emit_tab_update(&self.sink, &self.tab_id, &m);
                // NOTE O-browser14: `did-navigate`.
                emit_nav(&self.sink, &self.tab_id, &m, "commit", json!({ "url": url }));
            }
        }

        fn on_load_end(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, http_status_code: i32) {
            if frame.as_deref().is_some_and(|f| f.is_main() != 1) {
                return;
            }
            let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            m.loading = false;
            if http_status_code > 0 {
                m.error = None;
            }
            m.load_seq = m.load_seq.saturating_add(1);
            emit_tab_update(&self.sink, &self.tab_id, &m);
            // NOTE Gate-rest2: `did-finish-load` for the main frame.
            emit_nav(&self.sink, &self.tab_id, &m, "finish", json!({}));
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            error_code: Errorcode,
            error_text: Option<&CefString>,
            failed_url: Option<&CefString>,
        ) {
            if frame.as_deref().is_some_and(|f| f.is_main() != 1) {
                return;
            }
            let code = *error_code.as_ref() as i32;
            let failed = failed_url.map(CefString::to_string).unwrap_or_default();
            // ERR_ABORTED (-3) happens on user Stop / superseding navigation: the page keeps its
            // state, but `did-fail-load` still reports it (the host's load waiter decides).
            if code == -3 {
                let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                m.cross_document_pending = false;
                emit_nav(
                    &self.sink,
                    &self.tab_id,
                    &m,
                    "fail",
                    json!({ "code": code, "description": "ERR_ABORTED", "url": failed }),
                );
                return;
            }
            let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            m.cross_document_pending = false;
            if !failed.is_empty() {
                m.url = failed.clone();
            }
            let txt = error_text.map(CefString::to_string).unwrap_or_default();
            m.error = Some(if txt.is_empty() { format!("net error {code}") } else { txt });
            m.loading = false;
            m.load_seq = m.load_seq.saturating_add(1);
            emit_tab_update(&self.sink, &self.tab_id, &m);
            // NOTE O-browser14: `did-fail-load` for the main frame.
            let description = m.error.clone().unwrap_or_default();
            // NOTE Gate-rest2: `errorDescription` is Chromium's short name (`ErrorToShortString`),
            // `validatedURL` the URL that failed.
            let name = error_text.map(CefString::to_string).filter(|t| !t.is_empty()).unwrap_or_else(|| "ERR_FAILED".to_owned());
            emit_nav(
                &self.sink,
                &self.tab_id,
                &m,
                "fail",
                json!({ "code": code, "description": description, "name": name, "url": failed }),
            );
        }
    }
}

/// Whether a page that may load only from `origins` (`https://host[:port]`, where the host may
/// start with `*.`) may load `url`.
pub fn origin_admits(origins: &[String], url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default().to_ascii_lowercase();
    // An address with a name or password in it is never what an app declared.
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let split = |text: &str| match text.split_once(':') {
        Some((host, port)) => (host.to_owned(), port.to_owned()),
        None => (text.to_owned(), "443".to_owned()),
    };
    let (host, port) = split(&authority);
    origins.iter().any(|origin| {
        let Some((allowed_scheme, allowed)) = origin.split_once("://") else { return false };
        let (allowed_host, allowed_port) = split(&allowed.to_ascii_lowercase());
        let same_host = match allowed_host.strip_prefix("*.") {
            Some(parent) => host.strip_suffix(parent).is_some_and(|sub| sub.len() > 1 && sub.ends_with('.')),
            None => host == allowed_host,
        };
        scheme.eq_ignore_ascii_case(allowed_scheme) && same_host && port == allowed_port
    })
}

wrap_resource_request_handler! {
    pub struct TabResourceRequestHandler {
        offline_only: bool,
        allowed_origins: Arc<[String]>,
        workspace_id: String,
        grants: PreviewGrants,
        meta: Arc<Mutex<TabMeta>>,
        guest_headers: Option<GuestHeaders>,
        // NOTE O-browser14: this is the main frame's navigation request (`resourceType ===
        // "mainFrame"`), reported as `nav` request events.
        main_navigation: bool,
        tab_id: String,
        sink: EventSink,
    }

    impl ResourceRequestHandler {
        // NOTE O-browser14: `onHeadersReceived` for the main frame's navigation request.
        fn on_resource_response(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            response: Option<&mut Response>,
        ) -> ::std::os::raw::c_int {
            if self.main_navigation
                && let (Some(request), Some(response)) = (request, response)
            {
                let m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                let id = request.identifier();
                emit_nav(&self.sink, &self.tab_id, &m, "response", json!({ "id": id, "status": response.status() }));
            }
            0
        }

        // NOTE O-browser14: `onErrorOccurred` (or completion) of the main frame's navigation request.
        fn on_resource_load_complete(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _response: Option<&mut Response>,
            status: UrlrequestStatus,
            _received_content_length: i64,
        ) {
            if self.main_navigation
                && let Some(request) = request
                && status != UrlrequestStatus::SUCCESS
            {
                let m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                emit_nav(&self.sink, &self.tab_id, &m, "request_error", json!({ "id": request.identifier() }));
            }
        }

        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let Some(request) = request else { return ReturnValue::CONTINUE };
            // Every request (redirects included) loses the preview header and cookies; a granted
            // same-origin preview request gets its token (`onBeforeSendHeaders` in service.ts).
            rewrite_preview_headers(request, frame.as_deref(), &self.workspace_id, &self.grants);
            if let Some(identity) = &self.guest_headers {
                apply_guest_identity_headers(request, identity);
            }
            let url = CefString::from(&request.url()).to_string();
            let lower = url.trim().to_ascii_lowercase();
            {
                let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = m.route_only.clone() {
                    let local = lower.starts_with("data:") || lower.starts_with("about:") || lower.starts_with("blob:");
                    if local || url == entry {
                        return ReturnValue::CONTINUE;
                    }
                    // CEF asks for the top page's favicon itself; Playwright's headless Chromium never
                    // does, so it is refused without being recorded as a page request.
                    if request.resource_type() != cef::ResourceType::FAVICON {
                        m.route_blocked.push(url);
                    }
                    return ReturnValue::CANCEL;
                }
            }
            if self.offline_only {
                let allowed = lower.starts_with("data:")
                    || lower.starts_with("about:")
                    || lower.starts_with("blob:")
                    || origin_admits(&self.allowed_origins, url.trim());
                return if allowed { ReturnValue::CONTINUE } else { ReturnValue::CANCEL };
            }
            // Never allow direct `file://` access from web pages.
            if lower.starts_with("file:") {
                return ReturnValue::CANCEL;
            }
            // NOTE O-browser14: `onBeforeRequest` for the main frame's navigation request.
            if self.main_navigation {
                let m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                emit_nav(&self.sink, &self.tab_id, &m, "request", json!({ "id": request.identifier(), "url": url }));
            }
            ReturnValue::CONTINUE
        }
    }
}

wrap_request_handler! {
    pub struct TabRequestHandler {
        tab_id: String,
        offline_only: bool,
        // What an offline page may still load from: the origins a connector's app declared.
        allowed_origins: Arc<[String]>,
        meta: Arc<Mutex<TabMeta>>,
        sink: EventSink,
        workspace_id: String,
        grants: PreviewGrants,
        guest_headers: Option<GuestHeaders>,
    }

    impl RequestHandler {
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            let main_navigation = is_navigation != 0
                && frame.as_deref().is_some_and(|f| f.is_main() == 1)
                && request.as_deref().is_some_and(|r| r.resource_type() == cef::ResourceType::MAIN_FRAME);
            Some(TabResourceRequestHandler::new(
                self.offline_only,
                Arc::clone(&self.allowed_origins),
                self.workspace_id.clone(),
                Arc::clone(&self.grants),
                Arc::clone(&self.meta),
                self.guest_headers.clone(),
                main_navigation,
                self.tab_id.clone(),
                self.sink.clone(),
            ))
        }

        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: ::std::os::raw::c_int,
            is_redirect: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            let lower = url.trim().to_ascii_lowercase();
            // An offline page (HTML visual snapshot or guest) navigates nowhere
            // (`will-navigate`/`will-frame-navigate` in visual-snapshot-main.ts): only its own
            // data: host and the srcdoc guest load. Cancelling here keeps the current document,
            // as Electron's preventDefault does.
            let mut cancel = self.offline_only && !(lower.starts_with("data:") || lower.starts_with("about:"));
            if !cancel && frame.as_deref().is_some_and(|f| f.is_main() == 1) {
                let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                // NOTE O-browser14: a start this engine did not ask for is the page's own
                // (`will-navigate`); a redirect is not a new start (`will-redirect`).
                let renderer = is_redirect == 0 && {
                    let expected = m.expected_starts > 0;
                    m.expected_starts = m.expected_starts.saturating_sub(1);
                    !expected
                };
                // `will-navigate` / `will-redirect`: `browserUrl(url)` or `preventDefault()`.
                if !self.offline_only && (renderer || is_redirect != 0) && !will_navigate_allowed(&url) {
                    cancel = true;
                } else {
                    // `did-start-navigation` on the main frame: a pending browser approval for this
                    // page is stale from here on, whether or not the navigation commits.
                    m.navigation_sequence = m.navigation_sequence.saturating_add(1);
                    emit_tab_update(&self.sink, &self.tab_id, &m);
                    m.cross_document_pending = true;
                    if is_redirect == 0 {
                        if m.calls.in_load_url {
                            m.calls.starts_inside_call += 1;
                        } else {
                            m.calls.starts_after_call += 1;
                        }
                        emit_nav(&self.sink, &self.tab_id, &m, "start", json!({ "url": url, "renderer": renderer }));
                    }
                }
            }
            i32::from(cancel)
        }

        // NOTE O-browser14: a new renderer for the main frame (`RenderViewReady` resets
        // `isCrashed()`; `frame-created` for the main frame).
        fn on_render_view_ready(&self, _browser: Option<&mut Browser>) {
            let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if m.renderer_dead || m.crashed {
                m.renderer_dead = false;
                m.crashed = false;
                emit_nav(&self.sink, &self.tab_id, &m, "renderer", json!({}));
            }
        }

        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            _status: TerminationStatus,
            _error_code: i32,
            _error_string: Option<&CefString>,
        ) {
            let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            m.loading = false;
            m.crashed = true;
            m.renderer_dead = true;
            m.error = Some("page_crashed".to_owned());
            emit_tab_update(&self.sink, &self.tab_id, &m);
            // NOTE O-browser14: `render-process-gone` (`details.reason === "crashed"`).
            emit_nav(&self.sink, &self.tab_id, &m, "gone", json!({ "reason": "crashed" }));
        }
    }
}

// TS `canGrantBrowserPermission` (main/services/browser/permission-policy.ts): the only
// grantable permission is `clipboard-sanitized-write` from the main frame of the page's own
// origin. Chromium grants that one without a prompt, so every prompt CEF raises (camera,
// microphone, geolocation, notifications, clipboard read, ...) and every media request is a
// permission the policy refuses. There is no bypass switch.
wrap_permission_handler! {
    pub struct TabPermissionHandler;

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _requesting_origin: Option<&CefString>,
            _requested_permissions: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> ::std::os::raw::c_int {
            if let Some(cb) = callback {
                cb.cancel();
            }
            1
        }

        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            _prompt_id: u64,
            _requesting_origin: Option<&CefString>,
            _requested_permissions: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> ::std::os::raw::c_int {
            // No CEF prompt type is `clipboard-sanitized-write`, so the policy denies every prompt.
            if let Some(cb) = callback {
                cb.cont(sys::cef_permission_request_result_t::CEF_PERMISSION_RESULT_DENY.into());
            }
            1
        }
    }
}

wrap_jsdialog_handler! {
    pub struct TabDialogHandler;

    impl JsdialogHandler {
        fn on_jsdialog(
            &self,
            _browser: Option<&mut Browser>,
            _origin_url: Option<&CefString>,
            _dialog_type: JsdialogType,
            _message_text: Option<&CefString>,
            _default_prompt_text: Option<&CefString>,
            callback: Option<&mut JsdialogCallback>,
            _suppress_message: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            if let Some(cb) = callback {
                cb.cont(0, None);
            }
            1
        }

        fn on_before_unload_dialog(
            &self,
            _browser: Option<&mut Browser>,
            _message_text: Option<&CefString>,
            _is_reload: ::std::os::raw::c_int,
            callback: Option<&mut JsdialogCallback>,
        ) -> ::std::os::raw::c_int {
            if let Some(cb) = callback {
                cb.cont(1, None);
            }
            1
        }
    }
}

wrap_life_span_handler! {
    pub struct TabLifeSpanHandler {
        tab_id: String,
        sink: Option<EventSink>,
    }

    impl LifeSpanHandler {
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: ::std::os::raw::c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&cef::PopupFeatures>,
            _window_info: Option<&mut cef::WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut cef::BrowserSettings>,
            _extra_info: Option<&mut Option<cef::DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            // Never open unmanaged OS browser windows. The client decides where the page goes
            // (`setWindowOpenHandler`: a new Aiden tab, or the system browser).
            if let Some(sink) = &self.sink {
                let url = target_url.map(CefString::to_string).unwrap_or_default();
                if !url.is_empty() {
                    sink.emit(
                        "popup",
                        serde_json::json!({ "tabId": self.tab_id, "url": url, "userGesture": user_gesture != 0 }),
                    );
                }
            }
            1
        }
    }
}

wrap_download_handler! {
    pub struct TabDownloadHandler {
        tab_id: String,
        downloads_dir: PathBuf,
        downloads: Arc<Mutex<Vec<DownloadInfo>>>,
        next_dl: Arc<AtomicU64>,
        sink: EventSink,
    }

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            url: Option<&CefString>,
            _method: Option<&CefString>,
        ) -> ::std::os::raw::c_int {
            let u = url.map(CefString::to_string).unwrap_or_default().to_ascii_lowercase();
            i32::from(u.starts_with("http://") || u.starts_with("https://") || u.starts_with("blob:"))
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            _item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(cb) = callback else { return 1 };
            let raw = suggested_name.map(CefString::to_string).unwrap_or_else(|| "download".to_owned());
            let clean: String = raw
                .chars()
                .filter(|c| !c.is_control() && *c != '/' && *c != '\\' && *c != '\0')
                .take(120)
                .collect();
            let safe = if clean.is_empty() || clean == "." || clean == ".." { "download".to_owned() } else { clean };
            let id_num = self.next_dl.fetch_add(1, Ordering::Relaxed) + 1;
            let dir = self.downloads_dir.join(format!("dl-{id_num}"));
            std::fs::create_dir_all(&dir).ok();
            let target = dir.join(&safe);
            cb.cont(Some(&CefString::from(target.to_string_lossy().as_ref())), 0);
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            item: Option<&mut DownloadItem>,
            _callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = item else { return };
            let id = format!("dl-{}", item.id());
            let path = CefString::from(&item.full_path()).to_string();
            let name = std::path::Path::new(&path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "download".to_owned());
            let info = DownloadInfo {
                id: id.clone(),
                tab_id: self.tab_id.clone(),
                name,
                mime: CefString::from(&item.mime_type()).to_string(),
                bytes: item.received_bytes().max(0) as u64,
                path,
                done: item.is_complete() != 0,
                error: (item.is_canceled() != 0).then(|| "canceled".to_owned()),
            };
            {
                let mut list = self.downloads.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(existing) = list.iter_mut().find(|d| d.id == id) {
                    *existing = info.clone();
                } else {
                    list.push(info.clone());
                }
            }
            self.sink.emit("download", serde_json::to_value(&info).unwrap_or(Value::Null));
        }
    }
}

wrap_find_handler! {
    pub struct TabFindHandler {
        tab_id: String,
        last_count: Arc<AtomicU32>,
        last_active: Arc<AtomicU32>,
        sink: EventSink,
    }

    impl FindHandler {
        fn on_find_result(
            &self,
            _browser: Option<&mut Browser>,
            _identifier: ::std::os::raw::c_int,
            count: ::std::os::raw::c_int,
            _selection_rect: Option<&Rect>,
            active_match_ordinal: ::std::os::raw::c_int,
            final_update: ::std::os::raw::c_int,
        ) {
            let c = if count >= 0 {
                self.last_count.store(count as u32, Ordering::Relaxed);
                count as u32
            } else {
                self.last_count.load(Ordering::Relaxed)
            };
            let a = if active_match_ordinal >= 0 {
                self.last_active.store(active_match_ordinal as u32, Ordering::Relaxed);
                active_match_ordinal as u32
            } else {
                self.last_active.load(Ordering::Relaxed)
            };
            self.sink.emit(
                "find_result",
                json!({
                    "tabId": self.tab_id,
                    "count": c,
                    "activeMatch": a,
                    "finalUpdate": final_update != 0,
                }),
            );
        }
    }
}

wrap_command_handler! {
    pub struct TabCommandHandler;

    impl CommandHandler {
        fn on_chrome_command(
            &self,
            _browser: Option<&mut Browser>,
            _command_id: ::std::os::raw::c_int,
            _disposition: WindowOpenDisposition,
        ) -> ::std::os::raw::c_int {
            1
        }
    }
}

/// What a tab's DevTools events say about its frames: the main-world execution context of each
/// frame, and the out-of-process iframe targets `Target.setAutoAttach` attached (flattened
/// sessions), so an evaluation can run in a given frame (Playwright `frame.evaluate`).
#[derive(Debug, Default)]
pub struct FrameTracking {
    /// Default execution context id by (session id, `""` for the page itself; frame id).
    pub contexts: HashMap<(String, String), i64>,
    /// Attached iframe target (its frame id) → flattened session id.
    pub sessions: HashMap<String, String>,
}

pub type SharedFrameTracking = Arc<Mutex<FrameTracking>>;

/// `aiden_browser::guest_page::GUEST_RELAY_PREFIX`: the console prefix an inline visual's
/// host page relays its guest's events under.
const GUEST_RELAY_PREFIX: &str = "\u{1}aiden-genui-host:";

fn track_frame_event(frames: &SharedFrameTracking, message: &Value) {
    let Some(method) = message.get("method").and_then(Value::as_str) else { return };
    let session = message.get("sessionId").and_then(Value::as_str).unwrap_or_default().to_owned();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let mut f = frames.lock().unwrap_or_else(|e| e.into_inner());
    match method {
        "Runtime.executionContextCreated" => {
            let context = &params["context"];
            if context.pointer("/auxData/isDefault").and_then(Value::as_bool) == Some(true)
                && let (Some(frame), Some(id)) =
                    (context.pointer("/auxData/frameId").and_then(Value::as_str), context["id"].as_i64())
            {
                f.contexts.insert((session, frame.to_owned()), id);
            }
        }
        "Runtime.executionContextDestroyed" => {
            if let Some(id) = params["executionContextId"].as_i64() {
                f.contexts.retain(|(s, _), v| !(*s == session && *v == id));
            }
        }
        "Runtime.executionContextsCleared" => f.contexts.retain(|(s, _), _| *s != session),
        "Target.attachedToTarget" => {
            let info = &params["targetInfo"];
            if info["type"].as_str() == Some("iframe")
                && let (Some(target), Some(child)) = (info["targetId"].as_str(), params["sessionId"].as_str())
            {
                f.sessions.insert(target.to_owned(), child.to_owned());
            }
        }
        "Target.detachedFromTarget" => {
            if let Some(child) = params["sessionId"].as_str() {
                f.sessions.retain(|_, s| s != child);
                f.contexts.retain(|(s, _), _| s != child);
            }
        }
        _ => {}
    }
}

/// DevTools message ids the observer sends itself (`Fetch.continueRequest`): far above the
/// engine's own `cdp_call` ids, and their results are not kept.
const OBSERVER_MESSAGE_BASE: i32 = 0x4000_0000;
static NEXT_OBSERVER_MESSAGE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(OBSERVER_MESSAGE_BASE);

/// The URL pattern the engine pauses (`Fetch.enable`) to give Google sign-in its own identity.
pub const GOOGLE_SIGN_IN_FETCH_PATTERN: &str = "https://accounts.google.com/*";

/// `browserGoogleSignInRequest`: an `https:` request to exactly `accounts.google.com`.
pub fn is_google_sign_in_request(value: &str) -> bool {
    url::Url::parse(value).ok().is_some_and(|u| u.scheme() == "https" && u.host_str() == Some("accounts.google.com"))
}

/// `applyBrowserGuestIdentityHeaders` for the Google sign-in host: every header but
/// `User-Agent` and `sec-ch-ua*` is kept, and the Firefox `User-Agent` replaces them ("Firefox
/// sends no UA Client Hints, so the Google sign-in host gets none").
pub fn google_sign_in_headers(headers: &serde_json::Map<String, Value>, user_agent: &str) -> Vec<Value> {
    let mut next: Vec<Value> = headers
        .iter()
        .filter(|(name, _)| {
            let lower = name.to_ascii_lowercase();
            lower != "user-agent" && !lower.starts_with("sec-ch-ua")
        })
        .filter_map(|(name, value)| value.as_str().map(|v| json!({ "name": name, "value": v })))
        .collect();
    next.push(json!({ "name": "User-Agent", "value": user_agent }));
    next
}

/// A DevTools command the observer sends itself, on the page or on a flattened child session;
/// its reply is dropped (ids from [`OBSERVER_MESSAGE_BASE`]).
pub fn send_observer_message(host: &cef::BrowserHost, session: Option<&str>, method: &str, params: Value) {
    let id = NEXT_OBSERVER_MESSAGE.fetch_add(1, Ordering::Relaxed);
    let mut message = json!({ "id": id, "method": method, "params": params });
    if let Some(session) = session.filter(|s| !s.is_empty()) {
        message["sessionId"] = json!(session);
    }
    cef::ImplBrowserHost::send_dev_tools_message(host, Some(message.to_string().as_bytes()));
}

/// `Fetch.enable` params that pause the sign-in host's requests.
pub fn google_sign_in_fetch_params() -> Value {
    json!({ "patterns": [{ "urlPattern": GOOGLE_SIGN_IN_FETCH_PATTERN, "requestStage": "Request" }] })
}

/// `Target.setAutoAttach` params for a sign-in tab, set when the tab is created. Chromium attaches
/// an out-of-process iframe when its navigation starts (before its document arrives), and the
/// observer enables the sign-in pause on that session right away ([`prepare_attached_target`]),
/// so the frame's own requests are covered. `waitForDebuggerOnStart` stays off: with it, CEF 156
/// detached the paused frame on `Runtime.runIfWaitingForDebugger` and it never loaded.
/// NOTE O-browser12: `Emulation.setUserAgentOverride` params for the host's guest identity
/// (`guestIdentity {userAgent, brands, platform, mobile}` from `browserGuestUserAgent` and
/// `browserGuestBrands`), so Chromium itself sends that `User-Agent` and those low-entropy
/// `sec-ch-ua*` hints on every request and the page's `navigator.userAgentData` agrees.
pub fn guest_user_agent_override(identity: &Value) -> Option<Value> {
    let user_agent = identity.get("userAgent").and_then(Value::as_str).filter(|ua| !ua.is_empty())?;
    let brands = identity.get("brands").cloned().unwrap_or_else(|| json!([]));
    Some(json!({
        "userAgent": user_agent,
        "userAgentMetadata": {
            "brands": brands,
            "platform": identity.get("platform").and_then(Value::as_str).unwrap_or_default(),
            "platformVersion": "",
            "architecture": "",
            "model": "",
            "mobile": identity.get("mobile").and_then(Value::as_bool).unwrap_or(false),
        },
    }))
}

pub fn sign_in_auto_attach_params() -> Value {
    json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true })
}

/// `Target.attachedToTarget` on a sign-in tab: `onBeforeSendHeaders` in TS covers every request
/// of the session, and an out-of-process frame's own requests go through its own DevTools
/// session, so pause the sign-in host there too, attach its children the same way, then let it run.
fn prepare_attached_target(host: &cef::BrowserHost, params: &Value, sign_in: bool, guest_override: Option<&Value>) {
    let Some(child) = params.get("sessionId").and_then(Value::as_str) else { return };
    // NOTE O-browser12: the guest identity (`session.setUserAgent` + `applyBrowserGuestIdentityHeaders`
    // in TS) covers an out-of-process frame's own requests and `navigator.userAgentData` too.
    if let Some(guest_override) = guest_override {
        send_observer_message(host, Some(child), "Emulation.setUserAgentOverride", guest_override.clone());
    }
    if sign_in {
        send_observer_message(host, Some(child), "Fetch.enable", google_sign_in_fetch_params());
    }
    send_observer_message(host, Some(child), "Target.setAutoAttach", sign_in_auto_attach_params());
    if params.get("waitingForDebugger").and_then(Value::as_bool) == Some(true) {
        send_observer_message(host, Some(child), "Runtime.runIfWaitingForDebugger", json!({}));
    }
}

/// `Fetch.requestPaused` for the sign-in pattern (on the page or on `session`): continue it with
/// the rewritten headers, or unchanged when it is not the sign-in host after all.
fn continue_paused_request(host: &cef::BrowserHost, session: Option<&str>, params: &Value, user_agent: Option<&str>) {
    let Some(request_id) = params.get("requestId").and_then(Value::as_str) else { return };
    let url = params.pointer("/request/url").and_then(Value::as_str).unwrap_or_default();
    let mut continued = json!({ "requestId": request_id });
    if let Some(user_agent) = user_agent
        && is_google_sign_in_request(url)
        && let Some(headers) = params.pointer("/request/headers").and_then(Value::as_object)
    {
        continued["headers"] = Value::Array(google_sign_in_headers(headers, user_agent));
    }
    send_observer_message(host, session, "Fetch.continueRequest", continued);
}

// `sign_in_user_agent`: the Firefox `User-Agent` for `https://accounts.google.com`
// (`browserGoogleSignInUserAgent`), when the host asked for sign-in interception.
wrap_dev_tools_message_observer! {
    pub struct TabCdpObserver {
        replies: Arc<Mutex<HashMap<i32, Result<Value, String>>>>,
        frames: SharedFrameTracking,
        sign_in_user_agent: Option<String>,
        guest_override: Option<Value>,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_message(&self, browser: Option<&mut Browser>, message: Option<&[u8]>) -> ::std::os::raw::c_int {
            let Some(bytes) = message else { return 0 };
            // A reply to a command sent on a flattened child session (an out-of-process frame)
            // ends with its `sessionId`; CEF's own result parser does not deliver those, so
            // they are answered here. Page-level replies (screenshots, snapshots) are left to
            // `on_dev_tools_method_result` and never parsed twice.
            let tail = &bytes[bytes.len().saturating_sub(160)..];
            let session_reply = tail.windows(12).any(|w| w == b"\"sessionId\":");
            if !session_reply && bytes.len() >= 64 * 1024 {
                return 0;
            }
            let Ok(parsed) = serde_json::from_slice::<Value>(bytes) else { return 0 };
            if let Some(id) = parsed.get("id").and_then(Value::as_i64) {
                if parsed.get("sessionId").is_none() {
                    return 0;
                }
                if id >= i64::from(OBSERVER_MESSAGE_BASE) {
                    return 1;
                }
                let outcome = match parsed.get("error") {
                    Some(error) => Err(error
                        .get("message")
                        .and_then(Value::as_str)
                        .map_or_else(|| error.to_string(), str::to_owned)),
                    None => Ok(parsed.get("result").cloned().unwrap_or(Value::Null)),
                };
                self.replies.lock().unwrap_or_else(|e| e.into_inner()).insert(id as i32, outcome);
                return 1;
            }
            let method = parsed.get("method").and_then(Value::as_str);
            let session = parsed.get("sessionId").and_then(Value::as_str);
            let host = browser.and_then(|b| cef::ImplBrowser::host(b));
            if method == Some("Fetch.requestPaused") {
                if let Some(host) = &host {
                    let params = parsed.get("params").cloned().unwrap_or(Value::Null);
                    continue_paused_request(host, session, &params, self.sign_in_user_agent.as_deref());
                }
                return 1;
            }
            if method == Some("Target.attachedToTarget")
                && (self.sign_in_user_agent.is_some() || self.guest_override.is_some())
                && let Some(host) = &host
            {
                prepare_attached_target(
                    host,
                    parsed.get("params").unwrap_or(&Value::Null),
                    self.sign_in_user_agent.is_some(),
                    self.guest_override.as_ref(),
                );
            }
            track_frame_event(&self.frames, &parsed);
            0
        }

        fn on_dev_tools_method_result(
            &self,
            _browser: Option<&mut Browser>,
            message_id: i32,
            success: i32,
            result: Option<&[u8]>,
        ) {
            if message_id >= OBSERVER_MESSAGE_BASE {
                return;
            }
            let parsed = result
                .and_then(|b| serde_json::from_slice::<Value>(b).ok())
                .unwrap_or(Value::Null);
            let outcome = if success != 0 {
                Ok(parsed)
            } else {
                let msg = parsed
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| parsed.to_string());
                Err(msg)
            };
            self.replies.lock().unwrap_or_else(|e| e.into_inner()).insert(message_id, outcome);
        }
    }
}

wrap_client! {
    pub struct SidecarTabClient {
        render: RenderHandler,
        display: DisplayHandler,
        load: LoadHandler,
        request: RequestHandler,
        permission: PermissionHandler,
        jsdialog: JsdialogHandler,
        life_span: LifeSpanHandler,
        download: DownloadHandler,
        find: FindHandler,
        audio: Option<cef::AudioHandler>,
    }

    impl Client {
        fn audio_handler(&self) -> Option<cef::AudioHandler> {
            self.audio.clone()
        }
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render.clone())
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.display.clone())
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(self.load.clone())
        }
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(self.request.clone())
        }
        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(self.permission.clone())
        }
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            Some(self.jsdialog.clone())
        }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }
        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(self.download.clone())
        }
        fn find_handler(&self) -> Option<FindHandler> {
            Some(self.find.clone())
        }
        fn command_handler(&self) -> Option<CommandHandler> {
            Some(TabCommandHandler::new())
        }
    }
}

// The client of a tab's DevTools front-end (`webContents.openDevTools({mode:'detach'})`).
// It is windowless like every engine page, so no OS window ever appears, and it only paints
// into a render handler that streams nothing.
wrap_client! {
    pub struct DevToolsClient {
        render: RenderHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render.clone())
        }
    }
}

/// NOTE O-browser13: `emit_tab_update` for the engine manager (favicon reads).
pub fn emit_tab_update_pub(sink: &EventSink, tab_id: &str, m: &TabMeta) {
    emit_tab_update(sink, tab_id, m);
}

fn emit_tab_update(sink: &EventSink, tab_id: &str, m: &TabMeta) {
    sink.emit(
        "tab_update",
        json!({
            "tabId": tab_id,
            "url": m.url,
            "title": m.title,
            "loading": m.loading,
            "canGoBack": m.can_go_back,
            "canGoForward": m.can_go_forward,
            "error": m.error,
            "crashed": m.crashed,
            "navigationSequence": m.navigation_sequence,
            "committedNavigation": m.committed_navigation,
            "favicon": m.favicon,
        }),
    );
}

/// NOTE O-browser13: one favicon download's PNG bytes (or failure), filled by CEF's
/// `DownloadImage` callback on the UI thread.
pub type FaviconSlot = Arc<Mutex<Option<Result<Vec<u8>, String>>>>;

use cef::{DownloadImageCallback, ImplDownloadImageCallback, WrapDownloadImageCallback};

cef::wrap_download_image_callback! {
    pub struct FaviconDownload {
        slot: FaviconSlot,
    }

    impl DownloadImageCallback {
        fn on_download_image_finished(
            &self,
            _image_url: Option<&CefString>,
            http_status_code: ::std::os::raw::c_int,
            image: Option<&mut cef::Image>,
        ) {
            use cef::{ImplBinaryValue as _, ImplImage as _};
            let png = image
                .filter(|image| image.is_empty() == 0)
                // CEF refuses a PNG without the pixel-size out-parameters.
                .and_then(|image| {
                    let (mut width, mut height) = (0, 0);
                    image.as_png(1.0, 1, Some(&mut width), Some(&mut height))
                })
                .map(|binary| {
                    let mut bytes = vec![0u8; binary.size()];
                    let read = binary.data(Some(&mut bytes), 0);
                    bytes.truncate(read);
                    bytes
                })
                .filter(|bytes| !bytes.is_empty());
            let result = png.ok_or_else(|| format!("The favicon did not load (HTTP {http_status_code})."));
            *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_page_loads_only_from_the_origins_it_declared() {
        let origins = ["https://api.example.org".to_owned(), "https://*.example.net:8443".to_owned()];
        for admitted in
            ["https://api.example.org/v1?q=1", "HTTPS://API.example.org:443", "https://a.b.example.net:8443/x"]
        {
            assert!(origin_admits(&origins, admitted), "{admitted}");
        }
        for refused in [
            "http://api.example.org/",
            "https://api.example.org:444/",
            "https://api.example.org.evil.test/",
            "https://evil.test\\.api.example.org/",
            "https://api.example.org@evil.test/",
            "https://example.net:8443/",
            "https://badexample.net:8443/",
            "https://a.example.net/",
            "file:///etc/passwd",
        ] {
            assert!(!origin_admits(&origins, refused), "{refused}");
        }
        assert!(!origin_admits(&[], "https://api.example.org/"));
    }
}
