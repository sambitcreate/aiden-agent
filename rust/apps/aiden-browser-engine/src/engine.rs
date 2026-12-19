//! Multi-tab CEF OSR engine manager serving the unified NDJSON RPC protocol.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cef::{
    Browser, BrowserHost, BrowserSettings, CefString, ImplBrowser, ImplBrowserHost, ImplDictionaryValue, ImplFrame,
    MouseButtonType, MouseEvent, PaintElementType, Registration, RequestContext, RequestContextSettings, WindowInfo,
    sys,
};
use serde_json::{Value, json};

use crate::handlers::{
    EventSink, PaintedFrame, SidecarTabClient, TabCdpObserver, TabDialogHandler, TabDisplayHandler, TabDownloadHandler,
    TabFindHandler, TabLifeSpanHandler, TabLoadHandler, TabMeta, TabPermissionHandler, TabRenderHandler,
    TabRequestHandler, ViewRectState, bgra_to_png,
};
use crate::keys::{MenuEdit, cef_mods, menu_edit, send_key};
use crate::protocol::{DownloadInfo, EnginePageInfo, WireCookie};

mod design_page;

const BASE_BG_COLOR: u32 = 0xFFFF_FFFF;

pub struct ManagedTab {
    pub browser: Browser,
    pub host: BrowserHost,
    pub view_state: Arc<Mutex<ViewRectState>>,
    pub last_frame: Arc<Mutex<Option<PaintedFrame>>>,
    pub meta: Arc<Mutex<TabMeta>>,
    pub cdp_replies: Arc<Mutex<HashMap<i32, Result<Value, String>>>>,
    pub _stream_frames: Arc<AtomicBool>,
    pub _request_context: Option<RequestContext>,
    pub _cdp_reg: Option<Registration>,
    /// Whether the panel shows this tab (`tab.visible`; Electron attaches the view to its window).
    pub presented: bool,
    /// The browser profile whose request context the tab uses.
    pub profile_id: String,
    /// `webContents.getBackgroundThrottling()`: a tab that is not shown is hidden from Chromium
    /// (no painting, throttled timers, no animation frames) unless an active operation lifted it.
    pub background_throttling: bool,
    /// Frame contexts and attached iframe sessions from the tab's DevTools events.
    pub frames: crate::handlers::SharedFrameTracking,
    /// Sessions (`""` = the page) whose `Runtime` domain is enabled for frame tracking.
    pub runtime_sessions: std::collections::HashSet<String>,
    /// What the engine last told Chromium (`CefBrowserHost::WasHidden`).
    pub hidden: bool,
}

impl ManagedTab {
    /// Electron hides a guest that is not attached to its window, and its scheduler stays
    /// throttled unless `setBackgroundThrottling(false)` holds it awake. The OSR equivalent is
    /// `WasHidden`: hidden while not presented and throttling is allowed.
    fn apply_scheduling(&mut self) {
        let hidden = !self.presented && self.background_throttling;
        if hidden == self.hidden {
            return;
        }
        self.hidden = hidden;
        self.host.was_hidden(i32::from(hidden));
        if !hidden {
            self.host.invalidate(PaintElementType::default());
        }
    }
}

pub struct EngineManager {
    tabs: HashMap<String, ManagedTab>,
    /// CEF `root_cache_path`: persistent partitions are profiles in `<root>/<name>`.
    profile_root: PathBuf,
    downloads_dir: PathBuf,
    downloads: Arc<Mutex<Vec<DownloadInfo>>>,
    next_dl: Arc<AtomicU64>,
    next_cdp_id: AtomicI32,
    sink: EventSink,
    stream_frames_default: bool,
    private_contexts: HashMap<String, RequestContext>,
    /// Private sessions whose storage a `private_session_clear` wiped: the next tab of that
    /// profile gets a fresh in-memory context, and the cache/auth parts still reach the old one.
    retired_contexts: HashMap<String, RequestContext>,
    /// NOTE O-browser13: the default profile's context: the global one's storage with the guest
    /// identity handler (created on first use).
    default_context: Option<RequestContext>,
    /// NOTE O-browser13: the host's guest identity, for requests no tab owns (service workers).
    guest_identity: crate::handlers::SharedGuestHeaders,
    /// File-preview grants the host serves (`preview_grants_set`), read by every tab's requests.
    preview_grants: crate::handlers::PreviewGrants,
    /// Running recordings by tab id (`tab.recording` in service.ts).
    recordings: HashMap<String, RecordingSession>,
    /// A recording the five-minute limit stopped; the next `record_stop` returns it.
    auto_stopped: HashMap<String, Result<Value, String>>,
    /// Isolated-world execution contexts by (tab id, world name), valid for one committed
    /// navigation (`executeJavaScriptInIsolatedWorld`).
    isolated_worlds: HashMap<(String, String), (u64, i64)>,
    /// NOTE O-browser10: each tab's slot size in points (`create_page`/`resize`): a fill viewport
    /// fills it again (`Emulation.clearDeviceMetricsOverride`), a responsive one emulates its own.
    slot_sizes: HashMap<String, (f32, f32)>,
    /// NOTE O-browser14: tabs showing a responsive viewport, by its CSS size. Electron's
    /// `setDeviceMetricsOverride` keeps that size while the panel slot changes, so a slot resize
    /// only records the slot (for a later fill) and leaves the page's size alone.
    responsive_sizes: HashMap<String, (f32, f32)>,
    /// NOTE O-browser13: the `load_seq` each tab's favicon was last read for.
    favicon_loads: HashMap<String, u64>,
    /// NOTE O-browser14: the `--test-hooks` control surface is on (never in a production launch:
    /// the app starts the engine without the flag, and every `test_*` method refuses then).
    test_hooks: bool,
    /// NOTE O-browser14: the load the last RPC started and waits for; the main loop answers it
    /// later (`take_deferred` / `poll_deferred`) so other commands keep running meanwhile, as
    /// Electron's `loadURL` promise does.
    deferred: Option<PendingLoad>,
    /// NOTE O-browser14: deferred replies by request id.
    pending_loads: Vec<(u64, PendingLoad)>,
    /// NOTE O-browser14 (test hooks only): one-shot DevTools reply scripts by tab
    /// (`test_cdp_script`), TS's patched `debugger.sendCommand`.
    cdp_scripts: HashMap<String, CdpScript>,
    /// NOTE O-browser14: `navigate` loads to start once the request's handler has returned, as
    /// Electron's `loadURL` starts its navigation after the call (`did-start-navigation` never
    /// fires inside it). CEF's `LoadURL` would otherwise run `OnBeforeBrowse` inside the request.
    queued_loads: Vec<(String, String)>,
    /// The design canvas pages ([`design_page`]).
    design: design_page::DesignPages,
}

/// NOTE O-browser14: a navigation, reload or history step whose reply waits for its load.
pub struct PendingLoad {
    tab_id: String,
    meta: Arc<Mutex<TabMeta>>,
    prev_seq: u64,
    deadline: Option<Instant>,
    /// Pumped a little longer after the load so its first paint lands before the reply.
    settle_until: Option<Instant>,
}

/// NOTE O-browser14 (test hooks only): what happens right after one DevTools reply arrives.
struct CdpScript {
    method: String,
    contains: Option<String>,
    then: CdpThen,
}

enum CdpThen {
    /// Re-deliver the current document's commit (`guest.emit("did-navigate")`).
    Commit,
    /// Load `url` and hold the reply until that document commits.
    Navigate(String),
}

/// One tab's recording: a hidden offline recorder page (canvas `captureStream` + `MediaRecorder`)
/// fed with the tab's painted frames, as `startRecording`/`recordFrame` in service.ts.
struct RecordingSession {
    recorder_id: String,
    /// NOTE O-browser13: on macOS the tab's frames go to an H.264 MP4 writer instead of the
    /// recorder page (`video/mp4;codecs=avc1.42E01E`, service.ts's first choice; CEF's
    /// MediaRecorder has no H.264). `recorder_id` is empty then.
    #[cfg(target_os = "macos")]
    mp4: Option<crate::mp4_writer::Mp4Writer>,
    started: Instant,
    frame_interval: Duration,
    last_push: Instant,
    last_frame_id: u64,
    failed: Option<String>,
}

/// `RECORDING_MAX_BYTES` (service.ts).
const RECORDING_MAX_BYTES: u64 = 128 * 1024 * 1024;
/// A recording stops itself after five minutes.
const RECORDING_LIMIT: Duration = Duration::from_secs(5 * 60);
const RECORDER_PAGE: &str = "<!doctype html><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data: blob:\"><canvas></canvas>";

impl EngineManager {
    pub fn new(profile_root: PathBuf, sink: EventSink) -> Self {
        let downloads_dir = profile_root.join("aiden-page-downloads");
        std::fs::create_dir_all(&downloads_dir).ok();
        Self {
            tabs: HashMap::new(),
            profile_root,
            downloads_dir,
            downloads: Arc::new(Mutex::new(Vec::new())),
            next_dl: Arc::new(AtomicU64::new(1)),
            next_cdp_id: AtomicI32::new(1),
            sink,
            stream_frames_default: true,
            private_contexts: HashMap::new(),
            retired_contexts: HashMap::new(),
            default_context: None,
            guest_identity: Arc::default(),
            preview_grants: crate::handlers::PreviewGrants::default(),
            recordings: HashMap::new(),
            auto_stopped: HashMap::new(),
            isolated_worlds: HashMap::new(),
            slot_sizes: HashMap::new(),
            responsive_sizes: HashMap::new(),
            favicon_loads: HashMap::new(),
            test_hooks: false,
            deferred: None,
            pending_loads: Vec::new(),
            cdp_scripts: HashMap::new(),
            queued_loads: Vec::new(),
            design: design_page::DesignPages::default(),
        }
    }

    /// NOTE O-browser14: turns on the `test_*` control surface (`--test-hooks`).
    pub fn enable_test_hooks(&mut self) {
        self.test_hooks = true;
        self.sink.enable_nav_log();
    }

    /// NOTE O-browser14: start the loads `navigate` requests queued (see `queued_loads`).
    pub fn start_queued_loads(&mut self) {
        for (tab_id, url) in std::mem::take(&mut self.queued_loads) {
            if let Some(frame) = self.tabs.get(&tab_id).and_then(|tab| tab.browser.main_frame()) {
                frame.load_url(Some(&CefString::from(url.as_str())));
            }
        }
    }

    /// NOTE O-browser14: the load the RPC just handled waits for; its reply is deferred.
    pub fn take_deferred(&mut self) -> Option<PendingLoad> {
        self.deferred.take()
    }

    /// NOTE O-browser14: answer request `id` when `load` finishes.
    pub fn defer(&mut self, id: u64, load: PendingLoad) {
        self.pending_loads.push((id, load));
    }

    /// NOTE O-browser14: the deferred replies whose loads finished (or timed out, or whose tab
    /// closed), as `wait_for_load` used to decide inside the RPC.
    pub fn poll_deferred(&mut self) -> Vec<(u64, Result<Value, String>)> {
        let now = Instant::now();
        let mut done = Vec::new();
        let tabs = &self.tabs;
        self.pending_loads.retain_mut(|(id, load)| {
            if !tabs.contains_key(&load.tab_id) {
                done.push((*id, Err(format!("Tab {} closed", load.tab_id))));
                return false;
            }
            if load.settle_until.is_none() {
                let m = load.meta.lock().unwrap_or_else(|e| e.into_inner());
                let finished = (m.load_seq > load.prev_seq && !m.loading) || m.crashed;
                if finished || load.deadline.is_some_and(|d| now >= d) {
                    load.settle_until = Some(now + Duration::from_millis(80));
                }
            }
            if load.settle_until.is_some_and(|t| now >= t) {
                let info = Self::page_info(&load.meta);
                done.push((*id, serde_json::to_value(&info).map_err(|e| e.to_string())));
                return false;
            }
            true
        });
        done
    }

    fn defer_load(&mut self, tab_id: &str, meta: Arc<Mutex<TabMeta>>, prev_seq: u64, timeout: Option<Duration>) {
        self.deferred = Some(PendingLoad {
            tab_id: tab_id.to_owned(),
            meta,
            prev_seq,
            deadline: timeout.map(|t| Instant::now() + t),
            settle_until: None,
        });
    }

    pub fn has_tabs(&self) -> bool {
        !self.tabs.is_empty()
    }

    pub fn pump_once() {
        cef::do_message_loop_work();
        #[cfg(target_os = "macos")]
        crate::mac_app::pump_run_loop(0.004);
        #[cfg(not(target_os = "macos"))]
        std::thread::sleep(Duration::from_millis(4));
    }

    fn wait_for_load(&self, meta: &Arc<Mutex<TabMeta>>, prev_seq: u64, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            Self::pump_once();
            let guard = meta.lock().unwrap_or_else(|e| e.into_inner());
            if guard.load_seq > prev_seq && !guard.loading {
                break;
            }
            if guard.crashed {
                break;
            }
        }
        // Pump a few frames so the initial paint lands before returning.
        let settle = Instant::now() + Duration::from_millis(80);
        while Instant::now() < settle {
            Self::pump_once();
        }
    }

    fn cdp_call(&self, tab: &ManagedTab, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.cdp_session_call(tab, None, method, params, timeout)
    }

    /// A DevTools call on the page, or on a flattened child session (an out-of-process iframe).
    fn cdp_session_call(
        &self,
        tab: &ManagedTab,
        session: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.next_cdp_id.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session.filter(|s| !s.is_empty()) {
            message["sessionId"] = json!(session);
        }
        let payload = message.to_string();
        if tab.host.send_dev_tools_message(Some(payload.as_bytes())) != 1 {
            return Err("DevTools message rejected by browser host".to_owned());
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            Self::pump_once();
            if let Some(reply) = tab.cdp_replies.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                return reply;
            }
        }
        Err(format!("CDP {method} timed out"))
    }

    /// NOTE O-browser14: a DevTools call that a `test_cdp_script` may act on once its reply came.
    fn cdp_call_scripted(
        &mut self,
        tab_id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let reply = self.cdp_call(tab, method, params.clone(), timeout);
        if self.test_hooks {
            self.run_cdp_script(tab_id, method, &params);
        }
        reply
    }

    fn cdp_eval(&self, tab: &ManagedTab, expr: &str, await_promise: bool, timeout: Duration) -> Result<Value, String> {
        let res = self.cdp_call(
            tab,
            "Runtime.evaluate",
            json!({
                "expression": expr,
                "returnByValue": true,
                "awaitPromise": await_promise,
            }),
            timeout,
        )?;
        if let Some(exc) = res.get("exceptionDetails") {
            let text = exc
                .pointer("/exception/description")
                .or_else(|| exc.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("Script evaluation failed");
            return Err(text.to_owned());
        }
        Ok(res.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    /// TS `executeJavaScriptInIsolatedWorld`: the script runs in a named isolated world of the
    /// main frame, so the page cannot see its globals. The world is created once per committed
    /// navigation and reused until the next one.
    fn eval_in_isolated_world(&mut self, tab_id: &str, world: &str, script: &str) -> Result<Value, String> {
        let timeout = Duration::from_secs(10);
        let key = (tab_id.to_owned(), world.to_owned());
        for attempt in 0..2 {
            let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
            let navigation = tab.meta.lock().unwrap_or_else(|e| e.into_inner()).committed_navigation;
            let cached = self.isolated_worlds.get(&key).filter(|(nav, _)| *nav == navigation).map(|(_, id)| *id);
            let context_id = match cached {
                Some(id) => id,
                None => {
                    let tree = self.cdp_call_scripted(tab_id, "Page.getFrameTree", json!({}), timeout)?;
                    let frame = tree.pointer("/frameTree/frame").cloned().unwrap_or(Value::Null);
                    let frame_id = frame.get("id").and_then(Value::as_str).ok_or("The page has no main frame.")?;
                    let created = self.cdp_call_scripted(
                        tab_id,
                        "Page.createIsolatedWorld",
                        json!({ "frameId": frame_id, "worldName": world, "grantUniveralAccess": false }),
                        timeout,
                    )?;
                    let id = created
                        .get("executionContextId")
                        .and_then(Value::as_i64)
                        .filter(|id| *id > 0)
                        .ok_or("The browser did not create the isolated world.")?;
                    // NOTE O-browser14: `evaluate(…, isolated)` in service.ts: "Native commit
                    // events may be delivered after getFrameTree already observed that document.
                    // Compare Chromium's document identity itself." A world set up while the page
                    // navigated belongs to the old document: never fall back to the new one.
                    let current = self.cdp_call_scripted(tab_id, "Page.getFrameTree", json!({}), timeout)?;
                    let current = current.pointer("/frameTree/frame").cloned().unwrap_or(Value::Null);
                    if current.get("id") != frame.get("id") || current.get("loaderId") != frame.get("loaderId") {
                        return Err("The browser page changed before isolated evaluation. Try again.".to_owned());
                    }
                    // Publish only a fully initialized world for this same document.
                    self.isolated_worlds.insert(key.clone(), (navigation, id));
                    id
                }
            };
            let res = self.cdp_call_scripted(
                tab_id,
                "Runtime.evaluate",
                json!({ "expression": script, "contextId": context_id, "returnByValue": true, "awaitPromise": true }),
                timeout,
            );
            // A context from a document that has since gone away: create the world again once.
            if attempt == 0 && cached.is_some() && res.as_ref().is_err_and(|err| err.contains("context")) {
                self.isolated_worlds.remove(&key);
                continue;
            }
            let res = res?;
            if let Some(exc) = res.get("exceptionDetails") {
                let text = exc
                    .pointer("/exception/description")
                    .or_else(|| exc.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("Script evaluation failed");
                return Err(text.to_owned());
            }
            return Ok(res.pointer("/result/value").cloned().unwrap_or(Value::Null));
        }
        Err("The isolated world is unavailable.".to_owned())
    }

    fn page_info(meta: &Arc<Mutex<TabMeta>>) -> EnginePageInfo {
        let m = meta.lock().unwrap_or_else(|e| e.into_inner());
        EnginePageInfo {
            url: m.url.clone(),
            title: m.title.clone(),
            can_go_back: m.can_go_back,
            can_go_forward: m.can_go_forward,
        }
    }

    fn context_for_profile(&mut self, profile_id: &str) -> Option<RequestContext> {
        self.context_for_partition(profile_id, None)
    }

    /// `session.fromPartition(browserPartition(profile))`: the `default` profile is the global
    /// context; another profile whose `partition` is `persist:<name>` keeps its own on-disk
    /// context in `<root>/<name>`; any other profile (incognito, guest pages) is
    /// in memory. Contexts are keyed by profile id, so `private_session_clear` still finds them.
    fn context_for_partition(&mut self, profile_id: &str, partition: Option<&str>) -> Option<RequestContext> {
        if profile_id == "default" || profile_id.is_empty() {
            return None;
        }
        if let Some(existing) = self.private_contexts.get(profile_id) {
            return Some(existing.clone());
        }
        self.retired_contexts.remove(profile_id);
        if let Some(name) = partition.and_then(|p| p.strip_prefix("persist:"))
            && !name.is_empty()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            // CEF's Chrome runtime only creates a profile directly under `root_cache_path`.
            let path = self.profile_root.join(name);
            std::fs::create_dir_all(&path).ok();
            let settings = RequestContextSettings {
                cache_path: CefString::from(path.to_string_lossy().as_ref()),
                persist_session_cookies: 1,
                ..Default::default()
            };
            let mut handler = crate::handlers::GuestContextHandler::new(Arc::clone(&self.guest_identity));
            let ctx = cef::request_context_create_context(Some(&settings), Some(&mut handler))?;
            self.private_contexts.insert(profile_id.to_owned(), ctx.clone());
            return Some(ctx);
        }
        // Incognito / isolated profile: in-memory RequestContext (empty cache_path).
        let settings = RequestContextSettings { persist_session_cookies: 0, ..Default::default() };
        let mut handler = crate::handlers::GuestContextHandler::new(Arc::clone(&self.guest_identity));
        let ctx = cef::request_context_create_context(Some(&settings), Some(&mut handler))?;
        self.private_contexts.insert(profile_id.to_owned(), ctx.clone());
        Some(ctx)
    }

    /// NOTE O-browser13: the default profile's tabs share the global context's storage through a
    /// context that carries the guest identity handler (`CefRequestContext::CreateContext(global,
    /// handler)`).
    fn default_context(&mut self) -> Option<RequestContext> {
        if self.default_context.is_none() {
            let mut global = cef::request_context_get_global_context()?;
            let mut handler = crate::handlers::GuestContextHandler::new(Arc::clone(&self.guest_identity));
            self.default_context =
                cef::request_context_cef_create_context_shared(Some(&mut global), Some(&mut handler));
        }
        self.default_context.clone()
    }

    /// Dispatch a single unified NDJSON RPC request. Returns `(response, should_continue)`.
    pub fn handle_rpc(&mut self, method: &str, params: Value) -> (Result<Value, String>, bool) {
        match method {
            "hello" => {
                if let Some(sf) = params.get("softwareFrames").and_then(Value::as_bool) {
                    self.stream_frames_default = sf;
                }
                (
                    Ok(json!({
                        "chromiumMajor": sys::CHROME_VERSION_MAJOR as u32,
                        "pid": std::process::id(),
                        "protocol": "aiden-ndjson-v1",
                    })),
                    true,
                )
            }
            "create_page" => (self.cmd_create_page(params), true),
            "create_design_page" => (self.cmd_create_design_page(&params), true),
            "design_net_reply" | "design_fetch_reply" | "design_headers_reply" | "design_post" | "design_own_ports" => {
                (self.cmd_design_message(method, &params), true)
            }
            "record_start" => (self.cmd_record_start(params), true),
            "record_stop" => (self.cmd_record_stop(params), true),
            "navigate" => (self.cmd_navigate(params), true),
            "reload" => (self.cmd_reload(params), true),
            "go_back" => (self.cmd_history(params, -1), true),
            "go_forward" => (self.cmd_history(params, 1), true),
            "stop" => (self.cmd_stop(params), true),
            "close_page" => (self.cmd_close_page(params), true),
            "set_page_state" => (self.cmd_set_page_state(params), true),
            "resize" => (self.cmd_resize(params), true),
            "set_scheduling" => (self.cmd_set_scheduling(params), true),
            "scheduling" => (self.cmd_scheduling(params), true),
            "input_mouse" => (self.cmd_input_mouse(params), true),
            "input_wheel" => (self.cmd_input_wheel(params), true),
            "input_key" => (self.cmd_input_key(params), true),
            "find" => (self.cmd_find(params), true),
            "stop_find" => (self.cmd_stop_find(params), true),
            "screenshot" => (self.cmd_screenshot(params), true),
            "snapshot" => (self.cmd_snapshot(params), true),
            "interact" => (self.cmd_interact(params), true),
            "cookies_list" => (self.cmd_cookies_list(params), true),
            "cookies_set" => (self.cmd_cookies_set(params), true),
            "cookie_delete" => (self.cmd_cookie_delete(params), true),
            "clear_site" => (self.cmd_clear_site(params), true),
            "private_session_clear" => (self.cmd_private_session_clear(params), true),
            "preview_grants_set" => {
                let grants: Vec<crate::handlers::PreviewGrant> =
                    params.get("grants").cloned().and_then(|g| serde_json::from_value(g).ok()).unwrap_or_default();
                *self.preview_grants.lock().unwrap_or_else(|e| e.into_inner()) = grants;
                (Ok(json!({ "ok": true })), true)
            }
            "downloads_list" => {
                let list = self.downloads.lock().unwrap_or_else(|e| e.into_inner()).clone();
                (Ok(json!({ "downloads": list })), true)
            }
            "grab" => (self.cmd_grab(params), true),
            "devtools_open" => (self.cmd_devtools_open(params), true),
            "route_blocked" => (
                self.with_tab(&params, |tab| {
                    let m = tab.meta.lock().unwrap_or_else(|e| e.into_inner());
                    json!({ "urls": m.route_blocked })
                }),
                true,
            ),
            "devtools_close" => (
                self.with_tab(&params, |tab| {
                    tab.host.close_dev_tools();
                    json!({ "ok": true })
                }),
                true,
            ),
            "devtools_state" => (self.with_tab(&params, |tab| json!({ "open": tab.host.has_dev_tools() == 1 })), true),
            "shutdown" => {
                // Persistent partitions write their cookie store lazily: flush before CEF goes away.
                for ctx in self.private_contexts.values() {
                    if let Some(manager) = cef::ImplRequestContext::cookie_manager(ctx, None) {
                        let _ = cef::ImplCookieManager::flush_store(&manager, None);
                    }
                }
                let ids: Vec<String> = self.tabs.keys().cloned().collect();
                for id in ids {
                    if let Some(tab) = self.tabs.remove(&id) {
                        tab.host.close_browser(1);
                    }
                }
                for _ in 0..20 {
                    Self::pump_once();
                }
                (Ok(json!({ "ok": true })), false)
            }
            hook if hook.starts_with("test_") => (self.cmd_test_hook(hook, &params), true),
            other => (Err(format!("Unknown sidecar method: {other}")), true),
        }
    }

    /// NOTE O-browser14: the test-only control surface (`--test-hooks`): it holds and re-delivers
    /// a tab's engine events and DevTools replies, the way the TS lifecycle and trust specs patch
    /// `guest.emit`, `loadURL` and `debugger.sendCommand` inside Electron's main process. Without
    /// the flag every method is refused, so a production engine has no such surface.
    fn cmd_test_hook(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        if !self.test_hooks {
            return Err("Engine test hooks are disabled.".to_owned());
        }
        let tab_id = params.get("tabId").and_then(Value::as_str).unwrap_or_default().to_owned();
        let meta = || -> Result<Arc<Mutex<TabMeta>>, String> {
            self.tabs.get(&tab_id).map(|t| Arc::clone(&t.meta)).ok_or_else(|| format!("Tab {tab_id} not found"))
        };
        match method {
            // `guest.emit = …` holding the listed notification kinds.
            "test_hold_nav" => {
                let kinds = params
                    .get("kinds")
                    .and_then(Value::as_array)
                    .map(|k| k.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>())
                    .unwrap_or_default();
                self.sink.hold_nav(&tab_id, kinds);
                Ok(json!({ "ok": true }))
            }
            // `deliver()`: emit what was held, read the guest's state at that moment.
            "test_release_nav" => {
                let meta = meta()?;
                let native = meta.lock().unwrap_or_else(|e| e.into_inner()).native();
                let delivered = self.sink.release_nav(&tab_id, &native);
                let mut out = native;
                out["delivered"] = json!(delivered);
                Ok(out)
            }
            // `guest.emit(kind, …)` by hand: a synthetic notification with the guest's state,
            // fields in `params.fields` overriding (`isLoadingMainFrame = () => false`).
            "test_emit_nav" => {
                let meta = meta()?;
                let kind = params.get("kind").and_then(Value::as_str).ok_or("missing kind")?;
                let m = meta.lock().unwrap_or_else(|e| e.into_inner());
                let mut fields = params.get("fields").cloned().unwrap_or_else(|| json!({}));
                if let (Some(target), Value::Object(native)) = (fields.as_object_mut(), m.native()) {
                    for (k, v) in native {
                        target.entry(k).or_insert(v);
                    }
                }
                let mut event = json!({ "tabId": tab_id, "kind": kind });
                if let (Some(target), Value::Object(f)) = (event.as_object_mut(), fields) {
                    target.extend(f);
                }
                drop(m);
                self.sink.emit("nav", event);
                Ok(json!({ "ok": true }))
            }
            // `guest.loadURL = () => new Promise(() => {})` for the next navigation.
            "test_hold_load" => {
                let emit_start = params.get("emitStart").and_then(Value::as_bool).unwrap_or(false);
                meta()?.lock().unwrap_or_else(|e| e.into_inner()).hold_next_load = Some(emit_start);
                Ok(json!({ "ok": true }))
            }
            // `{ crashed: isCrashed(), loading: isLoadingMainFrame(), live: getOSProcessId() > 0,
            // url: getURL() }` now.
            "test_native" => {
                let tab = self.tabs.get(&tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
                let mut out = tab.meta.lock().unwrap_or_else(|e| e.into_inner()).native();
                out["url"] =
                    json!(tab.browser.main_frame().map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default());
                Ok(out)
            }
            // The probe's recorded `did-stop-loading` / `render-process-gone` / `did-fail-load`.
            "test_nav_log" => Ok(json!({ "events": self.sink.nav_log(&tab_id) })),
            // The held notifications waiting for `deliver()` (`arrived`).
            "test_held_nav" => Ok(json!({ "held": self.sink.held_nav(&tab_id) })),
            // The wrapped `loadURL` / `reload` / `stop` counters and where starts happened.
            "test_counts" => {
                let meta = meta()?;
                let calls = meta.lock().unwrap_or_else(|e| e.into_inner()).calls;
                serde_json::to_value(calls).map_err(|e| e.to_string())
            }
            "test_held_loads" => {
                let meta = meta()?;
                let m = meta.lock().unwrap_or_else(|e| e.into_inner());
                Ok(json!({ "held": m.held_loads, "pending": m.hold_next_load.is_some() }))
            }
            // `guest.getOSProcessId = () => 0` until restored.
            "test_force_dead" => {
                let dead = params.get("dead").and_then(Value::as_bool).unwrap_or(true);
                meta()?.lock().unwrap_or_else(|e| e.into_inner()).force_dead = dead;
                Ok(json!({ "ok": true }))
            }
            // `guest.emit("will-navigate", { preventDefault }, url)`: the engine's own policy.
            "test_will_navigate" => {
                let url = params.get("url").and_then(Value::as_str).ok_or("missing url")?;
                Ok(json!({ "prevented": !crate::handlers::will_navigate_allowed(url) }))
            }
            // A patched `debugger.sendCommand`: after `method`'s reply (whose params contain
            // `contains`, if given) re-deliver the commit or load `url` and hold the reply until it
            // commits. One shot.
            "test_cdp_script" => {
                meta()?;
                let then = match params.get("then").and_then(Value::as_str) {
                    Some("commit") => CdpThen::Commit,
                    Some("navigate") => {
                        CdpThen::Navigate(params.get("url").and_then(Value::as_str).ok_or("missing url")?.to_owned())
                    }
                    _ => return Err("then must be commit or navigate".to_owned()),
                };
                let method = params.get("method").and_then(Value::as_str).ok_or("missing method")?.to_owned();
                let contains = params.get("contains").and_then(Value::as_str).map(str::to_owned);
                self.cdp_scripts.insert(tab_id, CdpScript { method, contains, then });
                Ok(json!({ "ok": true }))
            }
            "test_cdp_script_pending" => Ok(json!({ "pending": self.cdp_scripts.contains_key(&tab_id) })),
            // `guest.emit("did-navigate", {}, guest.getURL())`: the current document's commit
            // delivered (again).
            "test_commit" => {
                let meta = meta()?;
                Self::deliver_commit(&self.sink, &tab_id, &meta);
                Ok(json!({ "ok": true }))
            }
            other => Err(format!("Unknown test hook: {other}")),
        }
    }

    fn deliver_commit(sink: &EventSink, tab_id: &str, meta: &Arc<Mutex<TabMeta>>) {
        let mut m = meta.lock().unwrap_or_else(|e| e.into_inner());
        m.committed_navigation = m.committed_navigation.saturating_add(1);
        crate::handlers::emit_tab_update_pub(sink, tab_id, &m);
        let url = m.url.clone();
        crate::handlers::emit_nav(sink, tab_id, &m, "commit", json!({ "url": url }));
    }

    /// NOTE O-browser14 (test hooks only): run a `test_cdp_script` waiting on this reply.
    fn run_cdp_script(&mut self, tab_id: &str, method: &str, params: &Value) {
        let matches = self.cdp_scripts.get(tab_id).is_some_and(|script| {
            script.method == method
                && script.contains.as_deref().is_none_or(|needle| params.to_string().contains(needle))
        });
        if !matches {
            return;
        }
        let Some(script) = self.cdp_scripts.remove(tab_id) else { return };
        let Some(tab) = self.tabs.get(tab_id) else { return };
        let meta = Arc::clone(&tab.meta);
        match script.then {
            CdpThen::Commit => Self::deliver_commit(&self.sink, tab_id, &meta),
            CdpThen::Navigate(url) => {
                let committed = meta.lock().unwrap_or_else(|e| e.into_inner()).committed_navigation;
                if let Some(frame) = tab.browser.main_frame() {
                    meta.lock().unwrap_or_else(|e| e.into_inner()).expected_starts = 1;
                    frame.load_url(Some(&CefString::from(url.as_str())));
                }
                let deadline = Instant::now() + Duration::from_secs(10);
                while Instant::now() < deadline {
                    Self::pump_once();
                    let m = meta.lock().unwrap_or_else(|e| e.into_inner());
                    if m.committed_navigation > committed && m.url == url {
                        break;
                    }
                }
            }
        }
    }

    fn cmd_create_page(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?.to_owned();
        let profile_id = params.get("profileId").and_then(Value::as_str).unwrap_or("default");
        let raw_url = params.get("url").and_then(Value::as_str).unwrap_or("about:blank");
        let initial_url = if raw_url.trim().is_empty() { "about:blank" } else { raw_url.trim() };
        // Inline visual guests are as short as 64 px (`clamp_inline_visual_height`).
        let width_pt = params.get("width").and_then(Value::as_f64).unwrap_or(1024.0).clamp(16.0, 4096.0) as f32;
        let height_pt = params.get("height").and_then(Value::as_f64).unwrap_or(720.0).clamp(16.0, 4096.0) as f32;
        let scale = params.get("scale").and_then(Value::as_f64).unwrap_or(1.0).clamp(1.0, 3.0) as f32;
        let offline_only = params.get("offlineOnly").and_then(Value::as_bool).unwrap_or(false);
        // `page.addInitScript(script)`: registered before the first navigation, so it runs at the
        // start of every document the tab loads (the script decides which frames it serves).
        let init_script = params.get("initScript").and_then(Value::as_str).map(str::to_owned);
        // NOTE O-browser9: `applyBrowserGuestIdentityHeaders` for `https://accounts.google.com`
        // (Firefox `User-Agent`, no `sec-ch-ua*`). Chromium adds the client hints after
        // `OnBeforeResourceLoad`, so the requests are paused through CDP `Fetch` instead.
        let sign_in_user_agent = if offline_only {
            None
        } else {
            params.get("signInUserAgent").and_then(Value::as_str).filter(|ua| !ua.is_empty()).map(str::to_owned)
        };
        // NOTE O-browser12: the guest identity (`session.setUserAgent(browserGuestUserAgent(...))`
        // + `applyBrowserGuestIdentityHeaders`), applied by Chromium on every request.
        let guest_override = if offline_only {
            None
        } else {
            params.get("guestIdentity").and_then(crate::handlers::guest_user_agent_override)
        };
        // The interception must be on before the first request, so such a tab starts empty.
        let deferred_load = init_script.is_some() || sign_in_user_agent.is_some() || guest_override.is_some();

        if let Some(old) = self.tabs.remove(&tab_id) {
            old.host.close_browser(1);
        }

        let view_state = Arc::new(Mutex::new(ViewRectState { width_pt, height_pt, scale }));
        self.slot_sizes.insert(tab_id.clone(), (width_pt, height_pt));
        let last_frame = Arc::new(Mutex::new(None));
        let route_only = params.get("routeOnly").and_then(Value::as_str).map(str::to_owned);
        let meta = Arc::new(Mutex::new(TabMeta {
            url: initial_url.to_owned(),
            route_only,
            // NOTE O-browser14: the first document is the engine's own load.
            expected_starts: 1,
            ..Default::default()
        }));
        let cdp_replies = Arc::new(Mutex::new(HashMap::new()));
        let stream_frames = Arc::new(AtomicBool::new(self.stream_frames_default));

        let render = TabRenderHandler::new(
            tab_id.clone(),
            Arc::clone(&view_state),
            Arc::clone(&last_frame),
            Arc::new(AtomicU64::new(0)),
            Arc::clone(&stream_frames),
            self.sink.clone(),
        );
        let display = TabDisplayHandler::new(tab_id.clone(), Arc::clone(&meta), self.sink.clone());
        let load = TabLoadHandler::new(tab_id.clone(), Arc::clone(&meta), self.sink.clone());
        let workspace_id = params.get("workspaceId").and_then(Value::as_str).unwrap_or_default().to_owned();
        let request = TabRequestHandler::new(
            tab_id.clone(),
            offline_only,
            Arc::clone(&meta),
            self.sink.clone(),
            workspace_id,
            Arc::clone(&self.preview_grants),
            guest_override.as_ref().and_then(crate::handlers::GuestHeaders::from_override),
        );
        let permission = TabPermissionHandler::new();
        let jsdialog = TabDialogHandler::new();
        let life_span = TabLifeSpanHandler::new(tab_id.clone(), Some(self.sink.clone()));
        let download = TabDownloadHandler::new(
            tab_id.clone(),
            self.downloads_dir.clone(),
            Arc::clone(&self.downloads),
            Arc::clone(&self.next_dl),
            self.sink.clone(),
        );
        let find = TabFindHandler::new(
            tab_id.clone(),
            Arc::new(AtomicU32::new(0)),
            Arc::new(AtomicU32::new(0)),
            self.sink.clone(),
        );

        let mut client =
            SidecarTabClient::new(render, display, load, request, permission, jsdialog, life_span, download, find);

        let mut win_info = WindowInfo::default().set_as_windowless(Default::default());
        win_info.shared_texture_enabled = 0;
        win_info.external_begin_frame_enabled = 0;

        let browser_settings =
            BrowserSettings { windowless_frame_rate: 30, background_color: BASE_BG_COLOR, ..Default::default() };

        let extra = cef::dictionary_value_create().inspect(|d| {
            d.set_bool(Some(&CefString::from("aiden.print_gated")), 1);
        });

        let partition = params.get("partition").and_then(Value::as_str);
        if let Some(identity) = guest_override.as_ref().and_then(crate::handlers::GuestHeaders::from_override) {
            *self.guest_identity.lock().unwrap_or_else(|e| e.into_inner()) = Some(identity);
        }
        let mut req_ctx = self.context_for_partition(profile_id, partition);
        if req_ctx.is_none() && guest_override.is_some() {
            req_ctx = self.default_context();
        }
        // A new on-disk partition profile initializes asynchronously; until it has, CEF refuses
        // to create a browser in it, so keep the loop turning for up to two seconds.
        let mut attempts = 0;
        let browser = loop {
            let created = cef::browser_host_create_browser_sync(
                Some(&win_info),
                Some(&mut client),
                Some(&CefString::from(if init_script.is_some() {
                    "about:blank"
                } else if deferred_load {
                    ""
                } else {
                    initial_url
                })),
                Some(&browser_settings),
                extra.clone().as_mut(),
                req_ctx.as_mut(),
            );
            match created {
                Some(browser) => break browser,
                None if req_ctx.is_some() && attempts < 100 => {
                    attempts += 1;
                    Self::pump_once();
                    std::thread::sleep(Duration::from_millis(20));
                }
                None => return Err("CEF failed to create browser tab".to_owned()),
            }
        };
        let host = browser.host().ok_or_else(|| "CEF browser has no host".to_owned())?;

        let frames = crate::handlers::SharedFrameTracking::default();
        let mut observer = TabCdpObserver::new(
            Arc::clone(&cdp_replies),
            Arc::clone(&frames),
            sign_in_user_agent.clone(),
            guest_override.clone(),
        );
        let cdp_reg = host.add_dev_tools_message_observer(Some(&mut observer));
        host.was_resized();

        let managed = ManagedTab {
            browser,
            host,
            view_state,
            last_frame,
            meta: Arc::clone(&meta),
            cdp_replies,
            _stream_frames: stream_frames,
            _request_context: req_ctx,
            _cdp_reg: cdp_reg,
            presented: true,
            profile_id: profile_id.to_owned(),
            frames,
            runtime_sessions: std::collections::HashSet::new(),
            background_throttling: true,
            hidden: false,
        };
        if let Some(app) = params.get("appearance").and_then(Value::as_str) {
            self.apply_appearance(&managed, app);
        }

        if let Some(guest_override) = &guest_override {
            // Not awaited: the browser side stores the override at once (navigation requests use
            // it), but the reply waits for a renderer, and this tab has not loaded anything yet.
            crate::handlers::send_observer_message(
                &managed.host,
                None,
                "Emulation.setUserAgentOverride",
                guest_override.clone(),
            );
        }
        if sign_in_user_agent.is_some() {
            self.cdp_call(
                &managed,
                "Fetch.enable",
                crate::handlers::google_sign_in_fetch_params(),
                Duration::from_secs(5),
            )?;
        }
        if sign_in_user_agent.is_some() || guest_override.is_some() {
            // Out-of-process iframes make their own requests through their own sessions: attach
            // them from the start (the observer pauses the sign-in host and applies the guest
            // identity there before they run).
            self.cdp_call(
                &managed,
                "Target.setAutoAttach",
                crate::handlers::sign_in_auto_attach_params(),
                Duration::from_secs(5),
            )?;
        }
        if let Some(source) = &init_script {
            // Chromium's page agent runs new-document scripts only while the domain is enabled.
            self.cdp_call(&managed, "Page.enable", json!({}), Duration::from_secs(5))?;
            self.cdp_call(
                &managed,
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": source }),
                Duration::from_secs(5),
            )?;
            if initial_url != "about:blank"
                && let Some(frame) = managed.browser.main_frame()
            {
                meta.lock().unwrap_or_else(|e| e.into_inner()).expected_starts = 1;
                frame.load_url(Some(&CefString::from(initial_url)));
            }
        }
        if deferred_load
            && init_script.is_none()
            && let Some(frame) = managed.browser.main_frame()
        {
            meta.lock().unwrap_or_else(|e| e.into_inner()).expected_starts = 1;
            frame.load_url(Some(&CefString::from(initial_url)));
        }
        if initial_url != "about:blank" {
            let timeout_ms = params.get("timeoutMs").and_then(Value::as_u64).unwrap_or(10_000);
            self.wait_for_load(&meta, 0, Duration::from_millis(timeout_ms));
        } else {
            for _ in 0..8 {
                Self::pump_once();
            }
        }

        let mut managed = managed;
        // A tab the panel does not show starts hidden (`this.hide(tab)` in `create`), after its
        // first load so the initial document still commits at full speed.
        if params.get("visible").and_then(Value::as_bool) == Some(false) {
            managed.presented = false;
            managed.apply_scheduling();
        }
        let info = Self::page_info(&meta);
        self.tabs.insert(tab_id, managed);
        serde_json::to_value(&info).map_err(|e| e.to_string())
    }

    /// `set_scheduling {tabId, visible?, backgroundThrottling?}`: the panel showing or hiding the
    /// tab, and `webContents.setBackgroundThrottling(enabled)` from a throttling lease.
    fn cmd_set_scheduling(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get_mut(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        if let Some(visible) = params.get("visible").and_then(Value::as_bool) {
            tab.presented = visible;
        }
        if let Some(enabled) = params.get("backgroundThrottling").and_then(Value::as_bool) {
            tab.background_throttling = enabled;
        }
        tab.apply_scheduling();
        Ok(json!({ "visible": tab.presented, "backgroundThrottling": tab.background_throttling, "hidden": tab.hidden }))
    }

    /// `scheduling {tabId}`: the tab's scheduling as Chromium sees it, with the page's own
    /// `document.visibilityState` when the page answers. The scheduling is the engine's own
    /// state (`webContents.getBackgroundThrottling()` never asks the renderer); a hidden tab's
    /// renderer is backgrounded and may miss the deadline on a busy machine, and that must not
    /// lose the rest of the answer.
    fn cmd_scheduling(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let visibility = self.cdp_eval(tab, "document.visibilityState", false, Duration::from_secs(3)).ok();
        Ok(json!({
            "visible": tab.presented,
            "backgroundThrottling": tab.background_throttling,
            "hidden": tab.hidden,
            "visibilityState": visibility,
        }))
    }

    fn cmd_navigate(&mut self, params: Value) -> Result<Value, String> {
        let result = self.cmd_navigate_call(&params);
        // NOTE O-browser14 (test hooks' counters): the host's `loadURL` call has returned.
        if let Some(tab) = params.get("tabId").and_then(Value::as_str).and_then(|id| self.tabs.get(id)) {
            tab.meta.lock().unwrap_or_else(|e| e.into_inner()).calls.in_load_url = false;
        }
        result
    }

    fn cmd_navigate_call(&mut self, params: &Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let url = params.get("url").and_then(Value::as_str).ok_or("missing url")?;
        let timeout_ms = params.get("timeoutMs").and_then(Value::as_u64).unwrap_or(10_000);
        // NOTE O-browser14: `readiness: "none"`: answer once the load started.
        let wait = params.get("wait").and_then(Value::as_bool).unwrap_or(true);
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let meta = Arc::clone(&tab.meta);
        let (prev_seq, held) = {
            let mut m = meta.lock().unwrap_or_else(|e| e.into_inner());
            let held = if self.test_hooks { m.hold_next_load.take() } else { None };
            m.calls.navigates += 1;
            m.calls.in_load_url = true;
            if held.is_some() {
                m.held_loads += 1;
            } else {
                m.expected_starts = 1;
            }
            (m.load_seq, held)
        };
        match held {
            // NOTE O-browser14 (test hooks only): a stubbed `loadURL` whose promise never settles;
            // `Some(true)` also reports the start the stub emits (`guest.emit("did-start-navigation")`).
            Some(emit_start) => {
                if emit_start {
                    let m = meta.lock().unwrap_or_else(|e| e.into_inner());
                    crate::handlers::emit_nav(
                        &self.sink,
                        tab_id,
                        &m,
                        "start",
                        json!({ "url": url, "renderer": false }),
                    );
                }
                if wait {
                    self.defer_load(tab_id, meta, u64::MAX, None);
                    return Ok(Value::Null);
                }
            }
            None => {
                self.queued_loads.push((tab_id.to_owned(), url.to_owned()));
                if wait {
                    self.defer_load(tab_id, meta, prev_seq, Some(Duration::from_millis(timeout_ms)));
                    return Ok(Value::Null);
                }
            }
        }
        let info = Self::page_info(&meta);
        serde_json::to_value(&info).map_err(|e| e.to_string())
    }

    fn cmd_reload(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let ignore_cache = params.get("ignoreCache").and_then(Value::as_bool).unwrap_or(false);
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let prev_seq = {
            let mut m = tab.meta.lock().unwrap_or_else(|e| e.into_inner());
            m.expected_starts = 1;
            m.calls.reloads += 1;
            m.load_seq
        };
        if ignore_cache {
            tab.browser.reload_ignore_cache();
        } else {
            tab.browser.reload();
        }
        let meta = Arc::clone(&tab.meta);
        // NOTE O-browser14: `wait: false` (`void wc.reload()`) answers once the reload started.
        if !params.get("wait").and_then(Value::as_bool).unwrap_or(true) {
            let info = Self::page_info(&meta);
            return serde_json::to_value(&info).map_err(|e| e.to_string());
        }
        self.defer_load(tab_id, meta, prev_seq, Some(Duration::from_secs(10)));
        Ok(Value::Null)
    }

    fn cmd_history(&mut self, params: Value, delta: i32) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let prev_seq = {
            let mut m = tab.meta.lock().unwrap_or_else(|e| e.into_inner());
            m.expected_starts = 1;
            m.load_seq
        };
        if delta < 0 {
            tab.browser.go_back();
        } else {
            tab.browser.go_forward();
        }
        let meta = Arc::clone(&tab.meta);
        self.defer_load(tab_id, meta, prev_seq, Some(Duration::from_secs(8)));
        Ok(Value::Null)
    }

    fn cmd_stop(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        tab.browser.stop_load();
        let mut m = tab.meta.lock().unwrap_or_else(|e| e.into_inner());
        m.loading = false;
        m.calls.stops += 1;
        Ok(json!({ "ok": true }))
    }

    fn cmd_close_page(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        // A closed tab ends its recording without keeping the video (`closeTab` destroys the
        // recorder).
        if let Some(session) = self.recordings.remove(tab_id) {
            #[cfg(target_os = "macos")]
            if let Some(mp4) = session.mp4 {
                mp4.cancel();
            }
            self.close_recorder(&session.recorder_id);
        }
        self.close_design_page(tab_id);
        self.auto_stopped.remove(tab_id);
        self.isolated_worlds.retain(|(tab, _), _| tab != tab_id);
        self.slot_sizes.remove(tab_id);
        self.responsive_sizes.remove(tab_id);
        self.favicon_loads.remove(tab_id);
        if let Some(tab) = self.tabs.remove(tab_id) {
            tab.host.close_browser(1);
            for _ in 0..8 {
                Self::pump_once();
            }
        }
        Ok(json!({ "ok": true }))
    }

    fn close_recorder(&mut self, recorder_id: &str) {
        if let Some(recorder) = self.tabs.remove(recorder_id) {
            recorder.host.close_browser(1);
            for _ in 0..4 {
                Self::pump_once();
            }
        }
    }

    /// The tab's newest painted frame as a JPEG data URL (quality 80, as the TS screencast), with
    /// its frame id. The frame is sampled down to the tab's CSS size (at most 1920x1080, the
    /// screencast's `maxWidth`/`maxHeight`): the recorder canvas has that size anyway.
    fn frame_data_url(tab: &ManagedTab) -> Option<(u64, String)> {
        use base64::Engine as _;
        let frame = tab.last_frame.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        if frame.width == 0 || frame.height == 0 {
            return None;
        }
        let vs = tab.view_state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let width = (vs.width_pt.round() as u32).clamp(1, 1920).min(frame.width);
        let height = (vs.height_pt.round() as u32).clamp(1, 1080).min(frame.height);
        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            let sy = (u64::from(y) * u64::from(frame.height) / u64::from(height)) as usize;
            let row = sy * frame.width as usize * 4;
            for x in 0..width {
                let sx = (u64::from(x) * u64::from(frame.width) / u64::from(width)) as usize;
                let at = row + sx * 4;
                let px = frame.bgra.get(at..at + 4)?;
                rgb.extend_from_slice(&[px[2], px[1], px[0]]);
            }
        }
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut std::io::Cursor::new(&mut jpeg), 80)
            .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
            .ok()?;
        Some((
            frame.frame_id,
            format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpeg)),
        ))
    }

    /// `startRecording(tab, fps)`.
    fn with_tab(&self, params: &Value, f: impl FnOnce(&ManagedTab) -> Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Unknown tab: {tab_id}"))?;
        Ok(f(tab))
    }

    /// `webContents.openDevTools({mode:'detach'})`: the tab's DevTools front-end opens as a
    /// windowless page (never an OS window), so `has_dev_tools` reports it as TS's
    /// `isDevToolsOpened()` does.
    fn cmd_devtools_open(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?.to_owned();
        let tab = self.tabs.get(&tab_id).ok_or_else(|| format!("Unknown tab: {tab_id}"))?;
        if tab.host.has_dev_tools() == 0 {
            let render = TabRenderHandler::new(
                format!("{tab_id}#devtools"),
                Arc::new(Mutex::new(ViewRectState { width_pt: 800.0, height_pt: 600.0, scale: 1.0 })),
                Arc::new(Mutex::new(None)),
                Arc::new(AtomicU64::new(0)),
                Arc::new(AtomicBool::new(false)),
                self.sink.clone(),
            );
            let mut client = crate::handlers::DevToolsClient::new(render);
            let mut win_info = WindowInfo::default().set_as_windowless(Default::default());
            win_info.shared_texture_enabled = 0;
            win_info.external_begin_frame_enabled = 0;
            let settings = BrowserSettings { windowless_frame_rate: 1, ..Default::default() };
            tab.host.show_dev_tools(Some(&win_info), Some(&mut client), Some(&settings), None);
        }
        for _ in 0..200 {
            if tab.host.has_dev_tools() == 1 {
                return Ok(json!({ "open": true }));
            }
            Self::pump_once();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(json!({ "open": tab.host.has_dev_tools() == 1 }))
    }

    fn cmd_record_start(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?.to_owned();
        let fps = params.get("fps").and_then(Value::as_f64).unwrap_or(30.0);
        if self.recordings.contains_key(&tab_id) {
            return Err("This browser tab is already recording.".to_owned());
        }
        if !(1.0..=60.0).contains(&fps) {
            return Err("Recording frame rate must be between 1 and 60.".to_owned());
        }
        let (width, height, initial) = {
            let tab = self.tabs.get(&tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
            let vs = tab.view_state.lock().unwrap_or_else(|e| e.into_inner()).clone();
            (
                (vs.width_pt.round() as u32).clamp(1, 1920),
                (vs.height_pt.round() as u32).clamp(1, 1080),
                Self::frame_data_url(tab),
            )
        };
        // A new recording supersedes an unclaimed automatic stop.
        self.auto_stopped.remove(&tab_id);
        #[cfg(target_os = "macos")]
        if let Some(started) = self.start_mp4_recording(&tab_id, width, height, fps) {
            return started;
        }
        let recorder_id = format!("__aiden-recorder-{tab_id}");
        use base64::Engine as _;
        let page = format!("data:text/html;base64,{}", base64::engine::general_purpose::STANDARD.encode(RECORDER_PAGE));
        self.cmd_create_page(
            json!({ "tabId": recorder_id, "url": page, "offlineOnly": true, "width": 160, "height": 120 }),
        )?;
        let initial_draw = initial.as_ref().map_or(String::new(), |(_, url)| {
            format!(
                "const initialImage=new Image();initialImage.src={};await initialImage.decode();context.drawImage(initialImage,0,0,canvas.width,canvas.height);",
                serde_json::to_string(url).unwrap_or_default()
            )
        });
        let setup = format!(
            r#"(async () => {{
            const canvas=document.querySelector('canvas');
            canvas.width={width};
            canvas.height={height};
            const context=canvas.getContext('2d');
            const stream=canvas.captureStream({fps});
            const mime=['video/mp4;codecs=avc1.42E01E','video/webm;codecs=vp9','video/webm'].find(type=>MediaRecorder.isTypeSupported(type))||'video/webm';
            const media=new MediaRecorder(stream,{{mimeType:mime,videoBitsPerSecond:4000000,...(mime.startsWith('video/mp4')?{{videoKeyFrameIntervalDuration:1000}}:{{}})}});
            const state=globalThis.__aidenRecording={{canvas,media,chunks:[],stream,bytes:0,error:null,type:mime.startsWith('video/mp4')?'video/mp4':'video/webm'}};
            media.ondataavailable=e=>{{
              if(!e.data.size)return;
              state.bytes+=e.data.size;
              if(state.bytes>{RECORDING_MAX_BYTES}){{
                state.error='Recording reached its size limit.';
                if(media.state!=='inactive')media.stop();
              }}else state.chunks.push(e.data);
            }};
            media.onerror=e=>{{state.error=e.error?.message||'The video encoder failed.';}};
            state.publish=()=>{{
              if(media.state!=='recording')return;
              context.drawImage(canvas,0,0);
              stream.getVideoTracks()[0].requestFrame?.();
            }};
            media.start(100);
            context.fillStyle='white';context.fillRect(0,0,canvas.width,canvas.height);
            {initial_draw}
            state.publish();
          }})()"#
        );
        let started = (|| -> Result<(), String> {
            let recorder = self.tabs.get(&recorder_id).ok_or("The browser recorder did not open.")?;
            self.cdp_eval(recorder, &setup, true, Duration::from_secs(5))?;
            // Readiness is encoded data, not elapsed time: an immediate Stop must yield a video.
            let first_frame_deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let status = self.cdp_eval(
                    recorder,
                    "(() => { const state=globalThis.__aidenRecording; state.publish(); return {bytes:state.bytes,error:state.error}; })()",
                    false,
                    Duration::from_secs(1),
                )?;
                if let Some(error) = status.get("error").and_then(Value::as_str) {
                    return Err(error.to_owned());
                }
                if status.get("bytes").and_then(Value::as_u64).unwrap_or(0) > 0 {
                    return Ok(());
                }
                if Instant::now() >= first_frame_deadline {
                    return Err("The browser video encoder did not produce its first frame.".to_owned());
                }
                let pause = Instant::now() + Duration::from_millis((1000.0 / fps).min(100.0) as u64);
                while Instant::now() < pause {
                    Self::pump_once();
                }
            }
        })();
        if let Err(error) = started {
            self.close_recorder(&recorder_id);
            return Err(error);
        }
        let now = Instant::now();
        self.recordings.insert(
            tab_id,
            RecordingSession {
                recorder_id,
                #[cfg(target_os = "macos")]
                mp4: None,
                started: now,
                frame_interval: Duration::from_secs_f64(1.0 / fps),
                last_push: now,
                last_frame_id: initial.map_or(0, |(id, _)| id),
                failed: None,
            },
        );
        Ok(json!({ "ok": true }))
    }

    /// NOTE O-browser13: starts an H.264 MP4 recording of `tab_id` (macOS). `None` when the
    /// writer cannot start, so the caller falls back to the recorder page's WebM, as service.ts
    /// falls back when `MediaRecorder.isTypeSupported('video/mp4;codecs=avc1.42E01E')` is false.
    #[cfg(target_os = "macos")]
    fn start_mp4_recording(
        &mut self,
        tab_id: &str,
        width: u32,
        height: u32,
        fps: f64,
    ) -> Option<Result<Value, String>> {
        let folder = self.profile_root.join("aiden-recordings");
        std::fs::create_dir_all(&folder).ok()?;
        let safe: String =
            tab_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
        let mut writer =
            crate::mp4_writer::Mp4Writer::start(&folder.join(format!("{safe}.mp4")), width, height).ok()?;
        let tab = self.tabs.get(tab_id)?;
        let frame = tab.last_frame.lock().unwrap_or_else(|e| e.into_inner());
        let first =
            frame.as_ref().map(|f| crate::mp4_writer::BgraFrame { bgra: &f.bgra, width: f.width, height: f.height });
        let last_frame_id = frame.as_ref().map_or(0, |f| f.frame_id);
        // Readiness is encoded data, not elapsed time: the first frame (white before the page
        // paints, as the recorder page fills its canvas) is in the video before start returns.
        if let Err(error) = writer.push(first, Duration::ZERO) {
            drop(frame);
            writer.cancel();
            return Some(Err(error));
        }
        drop(frame);
        let now = Instant::now();
        self.recordings.insert(
            tab_id.to_owned(),
            RecordingSession {
                recorder_id: String::new(),
                mp4: Some(writer),
                started: now,
                frame_interval: Duration::from_secs_f64(1.0 / fps),
                last_push: now,
                last_frame_id,
                failed: None,
            },
        );
        Some(Ok(json!({ "ok": true })))
    }

    /// NOTE O-browser13: appends the tab's newest painted frame to its MP4 (`recordFrame`), and
    /// stops at the size limit as the recorder page does.
    #[cfg(target_os = "macos")]
    fn push_mp4_frame(&mut self, tab_id: &str) {
        let (Some(tab), Some(session)) = (self.tabs.get(tab_id), self.recordings.get_mut(tab_id)) else { return };
        let frame = tab.last_frame.lock().unwrap_or_else(|e| e.into_inner());
        let Some(painted) = frame.as_ref().filter(|f| f.frame_id != session.last_frame_id) else { return };
        let Some(mp4) = session.mp4.as_mut() else { return };
        let pushed = mp4.push(
            Some(crate::mp4_writer::BgraFrame { bgra: &painted.bgra, width: painted.width, height: painted.height }),
            session.started.elapsed(),
        );
        session.last_frame_id = painted.frame_id;
        session.last_push = Instant::now();
        if let Err(error) = pushed {
            session.failed = Some(error.chars().take(200).collect());
        } else if mp4.bytes_written() > RECORDING_MAX_BYTES {
            session.failed = Some("Recording reached its size limit.".to_owned());
        }
    }

    /// NOTE O-browser13: `page-favicon-updated`. Windowless CEF does not call
    /// `OnFaviconURLChange`, so after each finished main-frame load the engine reads the page's
    /// icon links in an isolated world (page script cannot forge them there), with Chromium's
    /// default `/favicon.ico` candidate when the page names none, and reports the first candidate
    /// service.ts keeps (`http(s):` or `data:image/`, under 32,000 characters).
    pub fn tick_favicons(&mut self) {
        let due: Vec<String> = self
            .tabs
            .iter()
            .filter(|(id, _)| !id.starts_with("__aiden-recorder-") && !id.ends_with("#devtools"))
            .filter_map(|(id, tab)| {
                let m = tab.meta.lock().unwrap_or_else(|e| e.into_inner());
                let due = !m.loading
                    && m.load_seq > 0
                    && self.favicon_loads.get(id) != Some(&m.load_seq)
                    && (m.url.starts_with("http://") || m.url.starts_with("https://"));
                due.then(|| id.clone())
            })
            .collect();
        for tab_id in due {
            let Some(load_seq) =
                self.tabs.get(&tab_id).map(|tab| tab.meta.lock().unwrap_or_else(|e| e.into_inner()).load_seq)
            else {
                continue;
            };
            self.favicon_loads.insert(tab_id.clone(), load_seq);
            let Ok(Value::Array(urls)) = self.eval_in_isolated_world(
                &tab_id,
                "aiden-favicon",
                "(() => { const links=[...document.querySelectorAll('link[rel][href]')].filter(link=>/(^|\\s)icon(\\s|$)/i.test(link.rel)).map(link=>link.href); return links.length ? links : (/^https?:$/.test(location.protocol) ? [new URL('/favicon.ico', location.href).href] : []); })()",
            ) else {
                continue;
            };
            let urls = urls.into_iter().filter_map(|url| url.as_str().map(str::to_owned));
            let Some(candidate) = crate::handlers::favicon_candidate(urls) else { continue };
            let Some(tab) = self.tabs.get(&tab_id) else { continue };
            let mut m = tab.meta.lock().unwrap_or_else(|e| e.into_inner());
            if m.favicon.as_deref() != Some(candidate.as_str()) {
                m.favicon = Some(candidate);
                crate::handlers::emit_tab_update_pub(&self.sink, &tab_id, &m);
            }
        }
    }

    /// `recordFrame`: draws each new painted frame of a recording tab into its recorder, at most
    /// once per frame interval; the five-minute limit stops the recording on its own.
    pub fn tick_recordings(&mut self) {
        if self.recordings.is_empty() {
            return;
        }
        let tab_ids: Vec<String> = self.recordings.keys().cloned().collect();
        for tab_id in tab_ids {
            let Some(session) = self.recordings.get(&tab_id) else { continue };
            if session.started.elapsed() >= RECORDING_LIMIT {
                let stopped = self.finish_recording(&tab_id);
                self.auto_stopped.insert(tab_id, stopped);
                continue;
            }
            if session.failed.is_some() || session.last_push.elapsed() < session.frame_interval {
                continue;
            }
            #[cfg(target_os = "macos")]
            if session.mp4.is_some() {
                self.push_mp4_frame(&tab_id);
                continue;
            }
            let last_frame_id = session.last_frame_id;
            let recorder_id = session.recorder_id.clone();
            let Some(frame) = self
                .tabs
                .get(&tab_id)
                .and_then(|tab| {
                    let id = tab.last_frame.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|f| f.frame_id)?;
                    (id != last_frame_id).then_some(tab)
                })
                .and_then(Self::frame_data_url)
            else {
                continue;
            };
            let draw = format!(
                "(async () => {{ const state=globalThis.__aidenRecording; const image=new Image(); image.src={}; await image.decode(); state.canvas.getContext('2d').drawImage(image,0,0,state.canvas.width,state.canvas.height); state.publish(); }})()",
                serde_json::to_string(&frame.1).unwrap_or_default()
            );
            let result = match self.tabs.get(&recorder_id) {
                Some(recorder) => self.cdp_eval(recorder, &draw, true, Duration::from_secs(3)).map(drop),
                None => Err("The browser recorder closed.".to_owned()),
            };
            if let Some(session) = self.recordings.get_mut(&tab_id) {
                session.last_push = Instant::now();
                session.last_frame_id = frame.0;
                if let Err(error) = result {
                    session.failed = Some(error.chars().take(200).collect());
                }
            }
        }
    }

    /// `stopRecording`'s encoder half: stops the recorder and returns the video as base64.
    fn finish_recording(&mut self, tab_id: &str) -> Result<Value, String> {
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut session = self.recordings.remove(tab_id).ok_or("This browser tab is not recording.")?;
        #[cfg(target_os = "macos")]
        if let Some(mp4) = session.mp4.take() {
            use base64::Engine as _;
            if let Some(failed) = session.failed {
                mp4.cancel();
                return Err(failed);
            }
            let bytes = mp4.finish(session.started.elapsed())?;
            if bytes.is_empty() || bytes.len() as u64 > RECORDING_MAX_BYTES {
                return Err("Recording output is invalid or too large.".to_owned());
            }
            return Ok(json!({
                "mimeType": "video/mp4",
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                "durationMs": session.started.elapsed().as_millis() as u64,
            }));
        }
        let encoded = (|| -> Result<Value, String> {
            if let Some(failed) = &session.failed {
                return Err(failed.clone());
            }
            let recorder = self.tabs.get(&session.recorder_id).ok_or("The browser recorder closed.")?;
            self.cdp_eval(
                recorder,
                "(async () => { const state=globalThis.__aidenRecording; if(state.media.state!=='inactive') await new Promise(resolve=>{state.media.onstop=resolve;state.media.stop();}); for(const track of state.stream.getTracks())track.stop(); if(state.error)throw new Error(state.error); const blob=new Blob(state.chunks,{type:state.type}); const data=await new Promise(resolve=>{const reader=new FileReader();reader.onload=()=>resolve(String(reader.result).split(',')[1]);reader.readAsDataURL(blob);}); return {type:state.type,data}; })()",
                true,
                Duration::from_secs(15),
            )
        })();
        self.close_recorder(&session.recorder_id);
        let output = encoded?;
        let mime_type = match output.get("type").and_then(Value::as_str) {
            Some(t @ ("video/mp4" | "video/webm")) => t.to_owned(),
            _ => return Err("Recording output is invalid or too large.".to_owned()),
        };
        let data = output.get("data").and_then(Value::as_str).unwrap_or_default();
        if data.is_empty() || data.len() as f64 > RECORDING_MAX_BYTES as f64 * 1.4 {
            return Err("Recording output is invalid or too large.".to_owned());
        }
        Ok(json!({
            "mimeType": mime_type,
            "data": data,
            "durationMs": session.started.elapsed().as_millis() as u64,
        }))
    }

    /// `stopRecording(tab)`.
    fn cmd_record_stop(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?.to_owned();
        if !self.recordings.contains_key(&tab_id) {
            return match self.auto_stopped.remove(&tab_id) {
                Some(stopped) => stopped,
                None => Err("This browser tab is not recording.".to_owned()),
            };
        }
        self.finish_recording(&tab_id)
    }

    fn apply_appearance(&self, tab: &ManagedTab, appearance: &str) {
        let features = match appearance {
            "dark" => json!([{ "name": "prefers-color-scheme", "value": "dark" }]),
            "light" => json!([{ "name": "prefers-color-scheme", "value": "light" }]),
            _ => json!([]),
        };
        self.cdp_call(tab, "Emulation.setEmulatedMedia", json!({ "features": features }), Duration::from_secs(2)).ok();
    }

    fn cmd_set_page_state(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        if let Some(vp) = params.get("viewport").and_then(Value::as_object) {
            let w = vp.get("width").and_then(Value::as_f64).unwrap_or(1024.0).clamp(160.0, 4096.0) as f32;
            let h = vp.get("height").and_then(Value::as_f64).unwrap_or(720.0).clamp(120.0, 4096.0) as f32;
            // NOTE O-browser10: only a responsive viewport sets its own size; a fill viewport
            // (`mode: "fill"`, Electron's cleared device metrics) fills the tab's slot again.
            let (w, h) = if vp.get("mode").and_then(Value::as_str) == Some("fill") {
                self.responsive_sizes.remove(tab_id);
                self.slot_sizes.get(tab_id).copied().unwrap_or((w, h))
            } else {
                self.responsive_sizes.insert(tab_id.to_owned(), (w, h));
                (w, h)
            };
            {
                let mut vs = tab.view_state.lock().unwrap_or_else(|e| e.into_inner());
                vs.width_pt = w;
                vs.height_pt = h;
            }
            tab.host.was_resized();
            // NOTE O-browser14: TS awaits `Emulation.setDeviceMetricsOverride`, so the page reads
            // its new size right after the command; the resize here lands asynchronously, so a
            // shown tab replies once it painted at the new size (bounded).
            if !tab.hidden {
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline
                    && !tab
                        .last_frame
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .is_some_and(|f| Self::frame_has_view_size(tab, f))
                {
                    Self::pump_once();
                }
            }
        }
        if let Some(zoom) = params.get("zoom").and_then(Value::as_f64) {
            // CEF zoom level = log_1.2(factor)
            let level = zoom.max(0.25).ln() / 1.2_f64.ln();
            tab.host.set_zoom_level(level);
        }
        if let Some(appearance) = params.get("appearance").and_then(Value::as_str) {
            self.apply_appearance(tab, appearance);
        }
        if let Some(muted) = params.get("muted").and_then(Value::as_bool) {
            tab.host.set_audio_muted(i32::from(muted));
        }
        tab.host.invalidate(PaintElementType::default());
        Ok(json!({ "ok": true }))
    }

    fn cmd_resize(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let w = params.get("width").and_then(Value::as_f64).unwrap_or(1024.0).clamp(16.0, 4096.0) as f32;
        let h = params.get("height").and_then(Value::as_f64).unwrap_or(720.0).clamp(16.0, 4096.0) as f32;
        let s = params.get("scale").and_then(Value::as_f64).unwrap_or(1.0).clamp(1.0, 3.0) as f32;
        {
            let (page_w, page_h) = self.responsive_sizes.get(tab_id).copied().unwrap_or((w, h));
            let mut vs = tab.view_state.lock().unwrap_or_else(|e| e.into_inner());
            vs.width_pt = page_w;
            vs.height_pt = page_h;
            vs.scale = s;
        }
        self.slot_sizes.insert(tab_id.to_owned(), (w, h));
        tab.host.was_resized();
        tab.host.invalidate(PaintElementType::default());
        Ok(json!({ "ok": true }))
    }

    fn cmd_input_mouse(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let kind = params.get("kind").and_then(Value::as_str).unwrap_or("move");
        let x = params.get("x").and_then(Value::as_f64).unwrap_or(0.0).round() as i32;
        let y = params.get("y").and_then(Value::as_f64).unwrap_or(0.0).round() as i32;
        let mods = cef_mods(params.get("mods").and_then(Value::as_u64).unwrap_or(0) as u8);
        let ev = MouseEvent { x, y, modifiers: mods };
        match kind {
            "move" => {
                let leave = i32::from(params.get("leave").and_then(Value::as_bool).unwrap_or(false));
                tab.host.send_mouse_move_event(Some(&ev), leave);
            }
            "down" | "up" => {
                let btn = match params.get("button").and_then(Value::as_str).unwrap_or("primary") {
                    "secondary" | "right" => sys::cef_mouse_button_type_t::MBT_RIGHT,
                    "middle" => sys::cef_mouse_button_type_t::MBT_MIDDLE,
                    _ => sys::cef_mouse_button_type_t::MBT_LEFT,
                };
                let clicks = params.get("clicks").and_then(Value::as_i64).unwrap_or(1).clamp(1, 3) as i32;
                tab.host.send_mouse_click_event(Some(&ev), MouseButtonType::from(btn), i32::from(kind == "up"), clicks);
            }
            _ => {}
        }
        Ok(json!({ "ok": true }))
    }

    fn cmd_input_wheel(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let x = params.get("x").and_then(Value::as_f64).unwrap_or(0.0).round() as i32;
        let y = params.get("y").and_then(Value::as_f64).unwrap_or(0.0).round() as i32;
        let dx = params.get("dx").and_then(Value::as_f64).unwrap_or(0.0).round() as i32;
        let dy = params.get("dy").and_then(Value::as_f64).unwrap_or(0.0).round() as i32;
        let mods = cef_mods(params.get("mods").and_then(Value::as_u64).unwrap_or(0) as u8);
        let ev = MouseEvent { x, y, modifiers: mods };
        tab.host.send_mouse_wheel_event(Some(&ev), dx, dy);
        Ok(json!({ "ok": true }))
    }

    fn cmd_input_key(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let down = params.get("down").and_then(Value::as_bool).unwrap_or(true);
        let text = params.get("text").and_then(Value::as_str);
        let named = params.get("named").and_then(Value::as_str);
        let mods = cef_mods(params.get("mods").and_then(Value::as_u64).unwrap_or(0) as u8);
        send_key(&tab.host, down, text, named, mods);
        if down
            && let Some(edit) = text.and_then(|key| menu_edit(key, mods))
            && let Some(frame) = tab.browser.focused_frame()
        {
            match edit {
                MenuEdit::SelectAll => frame.select_all(),
                MenuEdit::Copy => frame.copy(),
                MenuEdit::Cut => frame.cut(),
                MenuEdit::Paste => frame.paste(),
                MenuEdit::Undo => frame.undo(),
                MenuEdit::Redo => frame.redo(),
            }
        }
        Ok(json!({ "ok": true }))
    }

    fn cmd_find(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let query = params.get("query").and_then(Value::as_str).unwrap_or("");
        let forward = i32::from(params.get("forward").and_then(Value::as_bool).unwrap_or(true));
        let match_case = i32::from(params.get("matchCase").and_then(Value::as_bool).unwrap_or(false));
        let find_next = i32::from(params.get("findNext").and_then(Value::as_bool).unwrap_or(false));
        tab.host.find(Some(&CefString::from(query)), forward, match_case, find_next);
        Ok(json!({ "ok": true }))
    }

    fn cmd_stop_find(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let clear = i32::from(params.get("clearSelection").and_then(Value::as_bool).unwrap_or(true));
        tab.host.stop_finding(clear);
        Ok(json!({ "ok": true }))
    }

    fn capture_tab_png(&self, tab: &ManagedTab) -> Result<(Vec<u8>, u32, u32), String> {
        // The service holds a throttling lease around each capture, so the tab normally paints
        // already; a direct capture of a hidden tab wakes it for this one paint only.
        if tab.hidden {
            tab.host.was_hidden(0);
        }
        let result = self.capture_painted_png(tab);
        if tab.hidden {
            tab.host.was_hidden(1);
        }
        result
    }

    /// NOTE O-browser14: whether `frame` was painted at the view's current pixel size.
    fn frame_has_view_size(tab: &ManagedTab, frame: &crate::handlers::PaintedFrame) -> bool {
        let v = tab.view_state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (w, h) = ((v.width_pt * v.scale).round(), (v.height_pt * v.scale).round());
        (frame.width as f32 - w).abs() <= 1.0 && (frame.height as f32 - h).abs() <= 1.0
    }

    fn capture_painted_png(&self, tab: &ManagedTab) -> Result<(Vec<u8>, u32, u32), String> {
        let before = tab.last_frame.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|f| f.frame_id);
        tab.host.invalidate(PaintElementType::default());
        // Prefer the paint this capture asked for (a tab that was hidden until now holds a stale
        // frame); a page that paints nothing new keeps its last frame.
        // NOTE O-browser14: a viewport or zoom change resizes the view asynchronously; a fresh
        // paint still at the previous size is not this capture's frame (TS captures after the
        // emulation settled), so the paint must also match the view's current pixel size.
        let sized = |frame: &crate::handlers::PaintedFrame| Self::frame_has_view_size(tab, frame);
        let fresh_deadline = Instant::now() + Duration::from_millis(500);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            Self::pump_once();
            let frame = tab.last_frame.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(frame) = frame
                && ((before.is_none_or(|id| frame.frame_id != id) && sized(&frame)) || Instant::now() >= fresh_deadline)
            {
                let png = bgra_to_png(frame.width, frame.height, &frame.bgra)?;
                return Ok((png, frame.width, frame.height));
            }
        }
        Err("No painted frame available yet".to_owned())
    }

    fn cmd_screenshot(&mut self, params: Value) -> Result<Value, String> {
        use base64::Engine as _;
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let (png, width, height) = self.capture_tab_png(tab)?;
        Ok(json!({
            "pngBase64": base64::engine::general_purpose::STANDARD.encode(png),
            "width": width,
            "height": height,
        }))
    }

    fn cmd_snapshot(&mut self, params: Value) -> Result<Value, String> {
        use base64::Engine as _;
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let include_image = params.get("includeImage").and_then(Value::as_bool).unwrap_or(false);
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let dom_js = r###"(function(){
            const text = (document.body && document.body.innerText) ? document.body.innerText : "";
            const els = [];
            const nodes = document.querySelectorAll("a,button,input,textarea,select,[role=button],[role=link],[role=textbox],[tabindex]");
            let idx = 0;
            for (const el of nodes) {
                if (idx >= 80) break;
                const r = el.getBoundingClientRect();
                const tag = el.tagName.toLowerCase();
                const type = el.getAttribute("type") || "";
                const nameAttr = el.getAttribute("name") || "";
                const ariaLabel = el.getAttribute("aria-label") || "";
                const placeholder = el.getAttribute("placeholder") || "";
                const autocomplete = el.getAttribute("autocomplete") || "";
                const isPwd = tag === "input" && type.toLowerCase() === "password";
                const visibleText = isPwd ? (ariaLabel || placeholder) : (ariaLabel || el.innerText || placeholder || nameAttr || "");
                const role = el.getAttribute("role") || (tag === "a" ? "link" : tag === "button" ? "button" : tag === "input" ? "textbox" : tag);
                const selector = el.id ? ("#" + el.id) : (tag + (nameAttr ? ("[name=" + JSON.stringify(nameAttr) + "]") : ""));
                const attrs = {};
                if (type) attrs.type = type;
                if (nameAttr) attrs.name = nameAttr;
                if (ariaLabel) attrs["aria-label"] = ariaLabel;
                if (placeholder) attrs.placeholder = placeholder;
                if (autocomplete) attrs.autocomplete = autocomplete;
                els.push({
                    ref_id: "e" + (++idx),
                    tag,
                    role,
                    text: visibleText.trim().slice(0, 500),
                    selector,
                    bounds: { x: Math.round(r.x), y: Math.round(r.y), width: Math.round(r.width), height: Math.round(r.height) },
                    attributes: Object.keys(attrs).length ? attrs : null
                });
            }
            return { text: text.slice(0, 64000), elements: els, title: document.title || "", url: location.href, viewport: { width: innerWidth, height: innerHeight } };
        })()"###;
        let dom = self.cdp_eval(tab, dom_js, false, Duration::from_secs(5)).unwrap_or_else(|_| json!({}));
        let text = dom.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
        let elements = dom.get("elements").cloned().unwrap_or_else(|| json!([]));
        let image = if include_image {
            self.capture_tab_png(tab).ok().map(|(png, w, h)| {
                json!({
                    "mimeType": "image/png",
                    "data": base64::engine::general_purpose::STANDARD.encode(png),
                    "width": w,
                    "height": h,
                })
            })
        } else {
            None
        };
        // NOTE O-browser14: `accessibilityTree: { nodes: (await send("Accessibility.getFullAXTree"))
        // .nodes?.slice(0, 1_000) }` (service.ts snapshot); a failed read fails the snapshot as there.
        let tree = self.cdp_call(tab, "Accessibility.getFullAXTree", json!({}), Duration::from_secs(5))?;
        let nodes = tree
            .get("nodes")
            .and_then(Value::as_array)
            .map(|nodes| nodes.iter().take(1_000).cloned().collect::<Vec<_>>());
        let console_entries = tab.meta.lock().unwrap_or_else(|e| e.into_inner()).console_entries.clone();
        Ok(json!({
            "text": text,
            "elements": elements,
            "image": image,
            "accessibilityTree": { "nodes": nodes },
            "viewport": dom.get("viewport").cloned(),
            "diagnostics": [],
            "consoleEntries": console_entries,
            "networkEntries": [],
        }))
    }

    /// Turn on frame tracking for a session (`""` = the page): its main-world execution contexts
    /// and, on the page, auto-attached out-of-process iframes (flattened sessions).
    fn ensure_frame_tracking(&mut self, tab_id: &str, session: &str) -> Result<(), String> {
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        if tab.runtime_sessions.contains(session) {
            return Ok(());
        }
        let timeout = Duration::from_secs(5);
        let on = (!session.is_empty()).then_some(session);
        self.cdp_session_call(tab, on, "Runtime.enable", json!({}), timeout)?;
        self.cdp_session_call(
            tab,
            on,
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
            timeout,
        )?;
        // Let the replayed `executionContextCreated` / `attachedToTarget` events land.
        for _ in 0..6 {
            Self::pump_once();
        }
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.runtime_sessions.insert(session.to_owned());
        }
        Ok(())
    }

    /// Playwright `page.frames()`: the main frame, then every descendant in document order
    /// (depth first), out-of-process iframes included. Each entry keeps the session to evaluate in.
    ///
    /// A cross-process child (a sandboxed `allow-scripts` guest has an opaque origin, so site
    /// isolation puts it in its own renderer) is missing from its parent's `Page.getFrameTree`:
    /// it is an attached `iframe` target whose own tree names its `parentId`, and it is grafted
    /// there after the parent's in-process children.
    fn frame_list(&mut self, tab_id: &str) -> Result<Vec<(Value, String, String)>, String> {
        self.ensure_frame_tracking(tab_id, "")?;
        let timeout = Duration::from_secs(5);
        let mut out = Vec::new();
        let mut pending: Vec<(Value, String)> = Vec::new();
        {
            let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
            let tree = self.cdp_call(tab, "Page.getFrameTree", json!({}), timeout)?;
            pending.push((tree["frameTree"].clone(), String::new()));
        }
        // Every attached out-of-process frame: its own tree, keyed by its parent frame id.
        let attached: Vec<(String, String)> = self
            .tabs
            .get(tab_id)
            .map(|t| {
                let mut all: Vec<(String, String)> =
                    t.frames.lock().unwrap_or_else(|e| e.into_inner()).sessions.clone().into_iter().collect();
                all.sort();
                all
            })
            .unwrap_or_default();
        let mut grafted: HashMap<String, Vec<(Value, String)>> = HashMap::new();
        let out_of_process: std::collections::HashSet<String> = attached.iter().map(|(id, _)| id.clone()).collect();
        for (_, child) in attached {
            self.ensure_frame_tracking(tab_id, &child)?;
            let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
            let Ok(tree) = self.cdp_session_call(tab, Some(&child), "Page.getFrameTree", json!({}), timeout) else {
                continue;
            };
            let parent = tree["frameTree"]["frame"]["parentId"].as_str().unwrap_or_default().to_owned();
            grafted.entry(parent).or_default().push((tree["frameTree"].clone(), child));
        }
        let mut seen = std::collections::HashSet::new();
        while let Some((node, session)) = pending.pop() {
            let frame = &node["frame"];
            let id = frame["id"].as_str().unwrap_or_default().to_owned();
            if id.is_empty() || !seen.insert(id.clone()) {
                continue;
            }
            let url = format!(
                "{}{}",
                frame["url"].as_str().unwrap_or_default(),
                frame["urlFragment"].as_str().unwrap_or_default()
            );
            let entry = json!({
                "url": url,
                "name": frame["name"].as_str().unwrap_or_default(),
                "isMain": out.is_empty(),
            });
            out.push((entry, id.clone(), session.clone()));
            // A child that lives in another process is described by its own session (grafted).
            let mut children: Vec<(Value, String)> = node["childFrames"]
                .as_array()
                .map(|c| {
                    c.iter()
                        .filter(|child| !child["frame"]["id"].as_str().is_some_and(|id| out_of_process.contains(id)))
                        .map(|child| (child.clone(), session.clone()))
                        .collect()
                })
                .unwrap_or_default();
            children.extend(grafted.remove(&id).unwrap_or_default());
            for child in children.into_iter().rev() {
                pending.push(child);
            }
        }
        Ok(out)
    }

    /// `frame.evaluate(expression)` in the main world of the frame at `index` (`page.frames()`).
    fn eval_in_frame(&mut self, tab_id: &str, index: usize, script: &str) -> Result<Value, String> {
        let frames = self.frame_list(tab_id)?;
        let (_, frame_id, session) = frames.get(index).cloned().ok_or("The frame is gone.")?;
        self.ensure_frame_tracking(tab_id, &session)?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let context = loop {
            let found = tab
                .frames
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contexts
                .get(&(session.clone(), frame_id.clone()))
                .copied();
            if let Some(id) = found {
                break id;
            }
            if Instant::now() >= deadline {
                return Err("The frame has no script context.".to_owned());
            }
            Self::pump_once();
        };
        let on = (!session.is_empty()).then_some(session.as_str());
        let res = self.cdp_session_call(
            tab,
            on,
            "Runtime.evaluate",
            json!({ "expression": script, "contextId": context, "returnByValue": true, "awaitPromise": true }),
            Duration::from_secs(10),
        )?;
        if let Some(exc) = res.get("exceptionDetails") {
            let text = exc
                .pointer("/exception/description")
                .or_else(|| exc.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("Script evaluation failed");
            return Err(text.to_owned());
        }
        Ok(res.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    fn cmd_interact(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let action = params.get("action").and_then(Value::as_str).ok_or("missing action")?;
        let action_params = params.get("params").cloned().unwrap_or_else(|| json!({}));
        if action == "frames" {
            let frames = self.frame_list(tab_id)?;
            let frames: Vec<Value> = frames
                .into_iter()
                .enumerate()
                .map(|(index, (mut entry, _, _))| {
                    entry["index"] = json!(index);
                    entry
                })
                .collect();
            return Ok(json!({ "frames": frames }));
        }
        // NOTE O-browser13: the tab strip's `<img src={tab.favicon}>`: CEF downloads the page's
        // favicon through the tab's own request context (`DownloadImage`, is_favicon) and the
        // engine returns it as PNG; a failed download is the `<img>`'s onError.
        if action == "favicon_image" {
            use base64::Engine as _;
            let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
            let url = action_params.get("url").and_then(Value::as_str).ok_or("missing url")?;
            let slot: crate::handlers::FaviconSlot = Arc::new(Mutex::new(None));
            let mut callback = crate::handlers::FaviconDownload::new(Arc::clone(&slot));
            tab.host.download_image(Some(&CefString::from(url)), 1, 64, 0, Some(&mut callback));
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(result) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let png = result?;
                    return Ok(json!({ "data": base64::engine::general_purpose::STANDARD.encode(png) }));
                }
                if Instant::now() >= deadline {
                    return Err("The favicon did not load.".to_owned());
                }
                Self::pump_once();
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        // NOTE O-browser13: `webContents.printToPDF({ pageSize: "A4" })` -> the PDF's bytes
        // (base64), through DevTools `Page.printToPDF` (A4 is 8.27 x 11.69 in).
        if action == "print_pdf" {
            let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
            let printed = self.cdp_call(
                tab,
                "Page.printToPDF",
                json!({ "paperWidth": 8.27, "paperHeight": 11.69, "printBackground": false }),
                Duration::from_secs(20),
            )?;
            let data = printed.get("data").and_then(Value::as_str).ok_or("The page could not be printed.")?;
            return Ok(json!({ "data": data }));
        }
        if action == "evaluate"
            && let Some(index) = action_params.get("frame").and_then(Value::as_u64)
        {
            let script = action_params
                .get("expression")
                .or_else(|| action_params.get("script"))
                .and_then(Value::as_str)
                .ok_or("missing script")?
                .to_owned();
            let value = self.eval_in_frame(tab_id, index as usize, &script)?;
            return Ok(json!({ "value": value }));
        }
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;

        // The guest's own view of itself (Electron `isCrashed()` / `isLoadingMainFrame()` /
        // `getURL()`): the page updates cannot tell, because a crash clears `meta.loading`.
        if action == "native_state" {
            let crashed = tab.meta.lock().unwrap_or_else(|e| e.into_inner()).crashed;
            let url = tab.browser.main_frame().map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
            return Ok(json!({ "crashed": crashed, "loading": tab.browser.is_loading() == 1, "url": url }));
        }

        // `webContents.forcefullyCrashRenderer()`: SIGKILL the renderer processes and wait for
        // `on_render_process_terminated`. `Page.crash` needs a live DevTools agent in the page,
        // which a navigation still waiting on its first response does not have.
        if action == "kill_renderers" {
            let children = std::process::Command::new("pgrep")
                .args(["-P", &std::process::id().to_string()])
                .output()
                .map_err(|e| e.to_string())?;
            for pid in String::from_utf8_lossy(&children.stdout).split_whitespace() {
                let command = std::process::Command::new("ps")
                    .args(["-o", "command=", "-p", pid])
                    .output()
                    .map_err(|e| e.to_string())?;
                if String::from_utf8_lossy(&command.stdout).contains("--type=renderer") {
                    drop(std::process::Command::new("kill").args(["-9", pid]).status());
                }
            }
            let meta = Arc::clone(&tab.meta);
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && !meta.lock().unwrap_or_else(|e| e.into_inner()).crashed {
                Self::pump_once();
            }
            return Ok(json!({}));
        }

        match action {
            // A raw DevTools protocol command on the tab (`webContents.debugger.sendCommand`).
            // `Page.crash` is `webContents.forcefullyCrashRenderer()`: its reply never comes.
            "cdp" => {
                let method = action_params.get("method").and_then(Value::as_str).ok_or("missing method")?;
                let cdp_params = action_params.get("params").cloned().unwrap_or_else(|| json!({}));
                if method == "Page.crash" {
                    let id = self.next_cdp_id.fetch_add(1, Ordering::Relaxed);
                    let payload = json!({ "id": id, "method": method, "params": cdp_params }).to_string();
                    tab.host.send_dev_tools_message(Some(payload.as_bytes()));
                    let meta = Arc::clone(&tab.meta);
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while Instant::now() < deadline && !meta.lock().unwrap_or_else(|e| e.into_inner()).crashed {
                        Self::pump_once();
                    }
                    return Ok(json!({}));
                }
                self.cdp_call(tab, method, cdp_params, Duration::from_secs(10))
            }
            // NOTE O-browser9 (O-browser8 REQUEST): `guest.isCrashed()`, `isLoadingMainFrame()` and
            // `getURL()` as Chromium reports them, not as the last `tab_update` said.
            "native_state" => {
                let meta = tab.meta.lock().unwrap_or_else(|e| e.into_inner());
                let url =
                    tab.browser.main_frame().map(|frame| CefString::from(&frame.url()).to_string()).unwrap_or_default();
                Ok(json!({ "crashed": meta.crashed, "loading": tab.browser.is_loading() == 1, "url": url }))
            }
            "evaluate" => {
                let script = action_params
                    .get("expression")
                    .or_else(|| action_params.get("script"))
                    .and_then(Value::as_str)
                    .ok_or("missing script")?;
                let val = match action_params.get("world").and_then(Value::as_str) {
                    Some(world) => self.eval_in_isolated_world(tab_id, world, script)?,
                    None => self.cdp_eval(tab, script, true, Duration::from_secs(10))?,
                };
                Ok(json!({ "value": val }))
            }
            "click" => {
                let selector = action_params.get("selector").and_then(Value::as_str);
                let locator = action_params.get("locator").and_then(Value::as_str);
                if let Some(sel) = selector.or(locator) {
                    let js = format!(
                        "(function(){{ const el = document.querySelector({}); if (!el) throw new Error('Element not found'); el.click(); return {{ clicked: true }}; }})()",
                        serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_owned())
                    );
                    self.cdp_eval(tab, &js, false, Duration::from_secs(5))
                } else {
                    let x = action_params.get("x").and_then(Value::as_f64).unwrap_or(0.0).round() as i32;
                    let y = action_params.get("y").and_then(Value::as_f64).unwrap_or(0.0).round() as i32;
                    let ev = MouseEvent { x, y, modifiers: 0 };
                    tab.host.send_mouse_click_event(
                        Some(&ev),
                        MouseButtonType::from(sys::cef_mouse_button_type_t::MBT_LEFT),
                        0,
                        1,
                    );
                    tab.host.send_mouse_click_event(
                        Some(&ev),
                        MouseButtonType::from(sys::cef_mouse_button_type_t::MBT_LEFT),
                        1,
                        1,
                    );
                    Self::pump_once();
                    Ok(json!({ "clicked": true }))
                }
            }
            "type" => {
                let text = action_params.get("text").and_then(Value::as_str).unwrap_or("");
                if let Some(sel) = action_params.get("selector").and_then(Value::as_str) {
                    let js = format!(
                        "(function(){{ const el = document.querySelector({}); if (!el) throw new Error('Element not found'); el.focus(); el.value = {}; el.dispatchEvent(new Event('input', {{bubbles:true}})); return {{ typed: true }}; }})()",
                        serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_owned()),
                        serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
                    );
                    self.cdp_eval(tab, &js, false, Duration::from_secs(5))
                } else {
                    send_key(&tab.host, true, Some(text), None, 0);
                    send_key(&tab.host, false, Some(text), None, 0);
                    Self::pump_once();
                    Ok(json!({ "typed": true }))
                }
            }
            "press" => {
                let key = action_params.get("key").and_then(Value::as_str).unwrap_or("Enter");
                send_key(&tab.host, true, None, Some(key), 0);
                send_key(&tab.host, false, None, Some(key), 0);
                Self::pump_once();
                Ok(json!({ "pressed": key }))
            }
            "scroll" => {
                let dx = action_params.get("deltaX").and_then(Value::as_f64).unwrap_or(0.0);
                let dy = action_params.get("deltaY").and_then(Value::as_f64).unwrap_or(400.0);
                let js = format!(
                    "(function(){{ window.scrollBy({dx}, {dy}); return {{ x: window.scrollX, y: window.scrollY }}; }})()"
                );
                self.cdp_eval(tab, &js, false, Duration::from_secs(5))
            }
            "wait_for" => {
                let timeout_ms = action_params.get("timeoutMs").and_then(Value::as_u64).unwrap_or(5_000);
                let text = action_params.get("text").and_then(Value::as_str);
                let selector = action_params.get("selector").and_then(Value::as_str);
                let deadline = Instant::now() + Duration::from_millis(timeout_ms);
                while Instant::now() < deadline {
                    Self::pump_once();
                    let check = if let Some(t) = text {
                        format!(
                            "Boolean(document.body && document.body.innerText && document.body.innerText.includes({}))",
                            serde_json::to_string(t).unwrap_or_else(|_| "\"\"".to_owned())
                        )
                    } else if let Some(s) = selector {
                        format!(
                            "Boolean(document.querySelector({}))",
                            serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned())
                        )
                    } else {
                        "document.readyState === 'complete'".to_owned()
                    };
                    if self.cdp_eval(tab, &check, false, Duration::from_secs(2)).ok().and_then(|v| v.as_bool())
                        == Some(true)
                    {
                        return Ok(json!({ "matched": true }));
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err("wait_for timed out".to_owned())
            }
            other => Err(format!("Unsupported interact action: {other}")),
        }
    }

    fn cmd_cookies_list(&mut self, params: Value) -> Result<Value, String> {
        let profile_id = params.get("profileId").and_then(Value::as_str).unwrap_or("default");
        let url = params.get("url").and_then(Value::as_str);
        let ctx = self.context_for_profile(profile_id);
        let cookies = crate::cookies::list_cookies(ctx.as_ref(), url);
        Ok(json!({ "cookies": cookies }))
    }

    fn cmd_cookies_set(&mut self, params: Value) -> Result<Value, String> {
        let profile_id = params.get("profileId").and_then(Value::as_str).unwrap_or("default");
        let cookies: Vec<WireCookie> =
            serde_json::from_value(params.get("cookies").cloned().unwrap_or_else(|| json!([])))
                .map_err(|e| e.to_string())?;
        let ctx = self.context_for_profile(profile_id);
        let mut imported = 0u32;
        for c in &cookies {
            if crate::cookies::set_cookie(ctx.as_ref(), c) {
                imported += 1;
            }
        }
        Ok(json!({ "imported": imported }))
    }

    fn cmd_cookie_delete(&mut self, params: Value) -> Result<Value, String> {
        let profile_id = params.get("profileId").and_then(Value::as_str).unwrap_or("default");
        let url = params.get("url").and_then(Value::as_str).unwrap_or("");
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let ctx = self.context_for_profile(profile_id);
        crate::cookies::delete_cookies(ctx.as_ref(), url, name);
        Ok(json!({ "ok": true }))
    }

    /// `BrowserPrivateSession.clear()`'s three parts for a private profile (`clearStorageData`,
    /// `clearCache`, `clearAuthCache`). The session is in memory only, so wiping storage retires
    /// the whole request context: the next private tab starts from an empty one, as a cleared
    /// Electron session does.
    fn cmd_private_session_clear(&mut self, params: Value) -> Result<Value, String> {
        let profile_id = params.get("profileId").and_then(Value::as_str).ok_or("missing profileId")?;
        let part = params.get("part").and_then(Value::as_str).ok_or("missing part")?;
        if self.tabs.values().any(|tab| tab.profile_id == profile_id) {
            return Err("Close every private tab before clearing the private session.".to_owned());
        }
        let ctx = self.private_contexts.get(profile_id).or_else(|| self.retired_contexts.get(profile_id)).cloned();
        let Some(ctx) = ctx else { return Ok(json!({ "ok": true })) };
        match part {
            "storage" => {
                crate::cookies::delete_cookies(Some(&ctx), "", "");
                if let Some(ctx) = self.private_contexts.remove(profile_id) {
                    self.retired_contexts.insert(profile_id.to_owned(), ctx);
                }
            }
            "cache" => crate::cookies::close_connections(&ctx)?,
            "auth" => crate::cookies::clear_auth_cache(&ctx)?,
            other => return Err(format!("Unknown private session part: {other}")),
        }
        Ok(json!({ "ok": true }))
    }

    fn cmd_clear_site(&mut self, params: Value) -> Result<Value, String> {
        let profile_id = params.get("profileId").and_then(Value::as_str).unwrap_or("default");
        let url = params.get("url").and_then(Value::as_str).unwrap_or("");
        let ctx = self.context_for_profile(profile_id);
        crate::cookies::delete_cookies(ctx.as_ref(), url, "");
        Ok(json!({ "ok": true }))
    }

    fn cmd_grab(&mut self, params: Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let enabled = params.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let js = format!("window.__aidenGrabActive = {}; true;", enabled);
        self.cdp_eval(tab, &js, false, Duration::from_secs(2)).ok();
        Ok(json!({ "ok": true, "enabled": enabled }))
    }
}
