//! What main's default session decides for the design canvas's live pages.
//!
//! In React one `BrowserWindow` holds every live frame, and main hears its requests, navigations,
//! console and load results (`default-session-web-request.ts`, `main-window-navigation.ts`,
//! `main-window-console.ts`, `app-network-main.ts`). Here each frame is its own engine page
//! ([`aiden_browser::design_page`]); this module presents them all to the same policy as subframes
//! of one window, and passes what the canvas should see on to the page host.
//!
//! Everything here runs on the engine's reader thread and answers without waiting for the engine.
//! A request whose page is already gone, or that comes before the policy is installed, is refused.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak};

use aiden_browser::design_page::{DesignPageEvent, DesignPageFrame, DesignPageMessage};
use aiden_browser::engine::BrowserEngine;
use aiden_core::{Clock as _, SystemClock};
use aiden_design_canvas::app_frames::app_frame_guard::{
    GuardContext, GuardNavigation, RedirectAction, decide_blocked_load, decide_frame_navigation, decide_redirect,
};
use aiden_design_canvas::app_frames::app_frame_ref::{FrameLike, MainFrameOwner, NamedFrameRef, app_frame_ref};
use aiden_design_canvas::app_frames::app_frame_registry::{AdmitInitiator, AppFrameRegistry, FrameEventPayload};
use aiden_design_canvas::app_frames::app_network_main::{
    AppForOriginFn, AppNetwork, AppNetworkDeps, LoopbackPortsProvider, MainContentsLike, install_app_network,
};
use aiden_design_canvas::app_frames::support::{
    BeforeRequestDetails, BeforeRequestListener, DesignFrameNavigationGuard, DevicePermissionHandler,
    DisplayMediaHandler, HeadersReceivedDetails, HeadersReceivedListener, PermissionCheckHandler,
    PermissionRequestHandler, PermissionTarget, SelectDeviceListener, WebRequestTarget, WillDownloadListener,
    claim_default_session_permissions, claim_default_session_web_request,
};
use aiden_design_canvas::canvas_store::protocol::{DesignProtocolHandlerFn, DesignRequest};
use aiden_design_canvas::canvas_tools::inspect::{
    DESIGN_INSPECT_PROBE_STRING_CHARS, DesignConsoleEntry, collect_design_console_entry,
};
use aiden_design_core::app_frame_events::{AppFrameDialogKind, AppFrameLoadFailure, DesignAppFrameEvent};
use aiden_design_core::unicode_prefix::bounded_unicode_prefix;
use url::Url;

use super::ipc::DesignWakeFn;

/// The renderer's origin in a packaged app (`loadFile`).
const RENDERER_ORIGIN: &str = "file://";
/// The one window every live page counts as a subframe of.
const WINDOW_ID: i64 = 1;
const MAIN_FRAME_ID: i64 = 1;
/// `ERR_ABORTED`, `ERR_BLOCKED_BY_RESPONSE` and `ERR_BLOCKED_BY_CSP` (`NOT_LOAD_FAILURES`).
const NOT_LOAD_FAILURES: [i64; 3] = [-3, -27, -30];
/// `DIALOG_EVERY_MS`.
const DIALOG_EVERY_MS: i64 = 5_000;
/// Page events waiting for the canvas; a page that floods loses its oldest ones.
const MAX_EVENTS: usize = 4_096;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Something the canvas's frame should see.
#[derive(Clone, Debug)]
pub enum PageNotice {
    /// The iframe's `load` event.
    Load { tab_id: String },
    /// A `message` event from the iframe's window.
    Message { tab_id: String, origin: String, data: serde_json::Value },
    /// The page's process died.
    Gone { tab_id: String },
    /// `designCanvas:appFrame`.
    AppFrame(DesignAppFrameEvent),
}

struct PageRecord {
    /// The iframe's own frame tree node id, stable for the page's life.
    node_id: i64,
    /// The iframe's `name`.
    name: String,
    /// The committed document of the iframe.
    url: String,
    /// Node ids of the frames inside the iframe, by the engine's frame id.
    nested: HashMap<String, i64>,
    /// When each suppressed dialog kind was last reported.
    dialogs: HashMap<&'static str, i64>,
    /// When the page last asked for something (`lastExportRequest`).
    last_request_ms: Option<i64>,
    /// What went wrong on a page that is being checked.
    faults: Option<PageFaults>,
}

/// What a page said and did not get while it was drawn (`inspectDesignFrame`).
#[derive(Clone, Debug, Default)]
pub struct PageFaults {
    pub console: Vec<DesignConsoleEntry>,
    /// The workspace files it asked for that are not there (`watchDesignOfflineMissingFiles`).
    pub missing_files: Vec<String>,
}

/// Missing files kept for one check.
const MAX_MISSING_FILES: usize = 50;

/// One frame as it was when the engine asked.
struct FrameSnapshot {
    id: i64,
    url: String,
    origin: String,
    name: String,
    parent: Option<Arc<FrameSnapshot>>,
}

impl FrameLike for FrameSnapshot {
    fn frame_tree_node_id(&self) -> Result<i64, String> {
        Ok(self.id)
    }

    fn parent(&self) -> Result<Option<Arc<dyn FrameLike>>, String> {
        Ok(self.parent.clone().map(|p| p as Arc<dyn FrameLike>))
    }

    fn url(&self) -> Result<String, String> {
        Ok(self.url.clone())
    }

    fn origin(&self) -> Result<String, String> {
        Ok(self.origin.clone())
    }

    fn name(&self) -> Result<String, String> {
        Ok(self.name.clone())
    }

    fn detached(&self) -> Result<bool, String> {
        Ok(false)
    }
}

fn main_frame() -> Arc<FrameSnapshot> {
    Arc::new(FrameSnapshot {
        id: MAIN_FRAME_ID,
        url: "file:///index.html".to_owned(),
        origin: RENDERER_ORIGIN.to_owned(),
        name: String::new(),
        parent: None,
    })
}

/// A frame's origin; a blank document has its parent's.
fn origin_of(url: &str, parent: &str) -> String {
    if url.is_empty() || url.starts_with("about:") {
        return parent.to_owned();
    }
    Url::parse(url).map_or_else(|_| "null".to_owned(), |u| u.origin().ascii_serialization())
}

#[derive(Default)]
struct Pages {
    records: HashMap<String, PageRecord>,
}

impl Pages {
    /// The frame a request came from, innermost first in `frames`, as a subframe of the window.
    fn frame(&mut self, tab_id: &str, frames: &[DesignPageFrame], next_id: &AtomicI64) -> Option<Arc<FrameSnapshot>> {
        let record = self.records.get_mut(tab_id)?;
        let mut current = main_frame();
        // The last entry is the host page, which stands in for the window's own document.
        let inside = frames.iter().rev().filter(|f| !f.main);
        for (depth, frame) in inside.enumerate() {
            let (id, name) = if depth == 0 {
                (record.node_id, record.name.clone())
            } else {
                let id =
                    *record.nested.entry(frame.id.clone()).or_insert_with(|| next_id.fetch_add(1, Ordering::Relaxed));
                (id, String::new())
            };
            current = Arc::new(FrameSnapshot {
                id,
                origin: origin_of(&frame.url, &current.origin),
                url: frame.url.clone(),
                name,
                parent: Some(current),
            });
        }
        (current.id != MAIN_FRAME_ID).then_some(current)
    }
}

/// The window the installed policy sees: every live page's iframe is one of its subframes.
struct PageWindow {
    pages: Mutex<Pages>,
    notices: Mutex<VecDeque<PageNotice>>,
    wake: Mutex<Option<DesignWakeFn>>,
    closed: AtomicBool,
}

impl PageWindow {
    fn notify(&self, notice: PageNotice) {
        {
            let mut notices = lock(&self.notices);
            if notices.len() >= MAX_EVENTS {
                notices.pop_front();
            }
            notices.push_back(notice);
        }
        let wake = lock(&self.wake).clone();
        if let Some(wake) = wake {
            wake();
        }
    }
}

impl MainFrameOwner for PageWindow {
    fn main_frame_tree_node_id(&self) -> Result<Option<i64>, String> {
        Ok(Some(MAIN_FRAME_ID))
    }
}

impl MainContentsLike for PageWindow {
    fn id(&self) -> i64 {
        WINDOW_ID
    }

    fn frames_in_subtree(&self) -> Result<Vec<Arc<dyn FrameLike>>, String> {
        let main = main_frame();
        let mut frames: Vec<Arc<dyn FrameLike>> = vec![Arc::clone(&main) as Arc<dyn FrameLike>];
        for record in lock(&self.pages).records.values() {
            frames.push(Arc::new(FrameSnapshot {
                id: record.node_id,
                url: record.url.clone(),
                origin: origin_of(&record.url, RENDERER_ORIGIN),
                name: record.name.clone(),
                parent: Some(Arc::clone(&main)),
            }));
        }
        Ok(frames)
    }

    fn send_app_frame_event(&self, _channel: &str, event: DesignAppFrameEvent) -> Result<(), String> {
        self.notify(PageNotice::AppFrame(event));
        Ok(())
    }

    fn is_destroyed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

/// `session.defaultSession.webRequest`: holds the dispatcher's two listeners.
#[derive(Default)]
struct PageSession {
    before: RwLock<Option<BeforeRequestListener>>,
    headers: RwLock<Option<HeadersReceivedListener>>,
}

impl WebRequestTarget for PageSession {
    fn set_before_request(&self, listener: Option<BeforeRequestListener>) {
        *self.before.write().unwrap_or_else(PoisonError::into_inner) = listener;
    }

    fn set_headers_received(&self, listener: Option<HeadersReceivedListener>) {
        *self.headers.write().unwrap_or_else(PoisonError::into_inner) = listener;
    }
}

/// The engine refuses every permission, download and device chooser of a design page itself, so
/// the policy's deny layer has nothing to be asked about.
struct DeniedPermissions;

impl PermissionTarget for DeniedPermissions {
    fn set_permission_check_handler(&self, _handler: Option<PermissionCheckHandler>) {}
    fn set_permission_request_handler(&self, _handler: Option<PermissionRequestHandler>) {}
    fn set_display_media_request_handler(&self, _handler: Option<DisplayMediaHandler>) {}
    fn set_device_permission_handler(&self, _handler: Option<DevicePermissionHandler>) {}
    fn set_will_download_listener(&self, _listener: Option<WillDownloadListener>) {}
    fn set_select_device_listener(&self, _listener: Option<SelectDeviceListener>) {}
}

/// Every loopback port one of Aiden's own services listens on (`aidenLoopbackPorts`).
struct AidenPorts;

impl LoopbackPortsProvider for AidenPorts {
    fn snapshot(&self) -> HashSet<u16> {
        let mut ports: HashSet<u16> = aiden_core::loopback_ports::aiden_loopback_ports().ports().into_iter().collect();
        ports.extend(aiden_devices::device_hub_proxy::proxy_loopback_ports());
        ports
    }
}

/// What the policy needs to know of the workspace's own servers.
pub struct PageBrokerDeps {
    pub live: Arc<AtomicBool>,
    pub is_app_origin: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub app_for_origin: AppForOriginFn,
    pub files: DesignProtocolHandlerFn,
    pub runtime: Option<tokio::runtime::Handle>,
}

/// Decides and answers for every live design page.
pub struct DesignPageBroker {
    window: Arc<PageWindow>,
    session: Arc<PageSession>,
    network: OnceLock<Arc<AppNetwork>>,
    v1: DesignFrameNavigationGuard,
    next_id: AtomicI64,
    live: Arc<AtomicBool>,
    files: DesignProtocolHandlerFn,
    runtime: Option<tokio::runtime::Handle>,
    engine: Mutex<Option<Weak<dyn BrowserEngine>>>,
    is_app_origin: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl std::fmt::Debug for DesignPageBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesignPageBroker")
            .field("pages", &lock(&self.window.pages).records.len())
            .finish_non_exhaustive()
    }
}

/// Where the app frame policy reports what it refused to install or allow.
type PageLog = dyn Fn(&str, aiden_json::Value) + Send + Sync;

impl DesignPageBroker {
    /// Installs the app frame policy for the live pages. Without it no app page gets a request out.
    pub fn new(deps: PageBrokerDeps) -> Arc<Self> {
        let window = Arc::new(PageWindow {
            pages: Mutex::default(),
            notices: Mutex::default(),
            wake: Mutex::default(),
            closed: AtomicBool::new(false),
        });
        let session = Arc::new(PageSession::default());
        let log: Arc<PageLog> = Arc::new(|event, fields| eprintln!("[design-pages] {event} {fields:?}"));
        let target: Arc<dyn WebRequestTarget> = Arc::clone(&session) as Arc<dyn WebRequestTarget>;
        let installed = install_app_network(AppNetworkDeps {
            enabled: true,
            web_request: Arc::new(claim_default_session_web_request(target, None, Some(Arc::clone(&log)))),
            permissions: Arc::new(claim_default_session_permissions(Arc::new(DeniedPermissions))),
            is_app_origin: Arc::clone(&deps.is_app_origin),
            main_contents: {
                let window = Arc::downgrade(&window);
                Arc::new(move || window.upgrade().map(|w| w as Arc<dyn MainContentsLike>))
            },
            renderer_origin: RENDERER_ORIGIN.to_owned(),
            loopback_ports: Arc::new(AidenPorts),
            switch_value: Arc::new(|_| String::new()),
            inspector_url: Arc::new(|| None),
            // The pages' session is in memory: no service worker outlives the engine.
            service_workers: None,
            log,
            record_file: None,
            clock: None,
            scheduler: None,
            app_for_origin: Some(deps.app_for_origin),
            frameless: None,
        });
        let network = OnceLock::new();
        match installed {
            Ok(Some(installed)) => drop(network.set(installed)),
            Ok(None) => {}
            Err(error) => eprintln!("[design-pages] the app frame policy was not installed: {error}"),
        }
        Arc::new(Self {
            window,
            session,
            network,
            v1: DesignFrameNavigationGuard::new(),
            next_id: AtomicI64::new(MAIN_FRAME_ID + 1),
            live: deps.live,
            files: deps.files,
            runtime: deps.runtime,
            engine: Mutex::new(None),
            is_app_origin: deps.is_app_origin,
        })
    }

    /// The registry the canvas records its mounts in (`expectPlacement`).
    pub fn registry(&self) -> Option<AppFrameRegistry> {
        self.network.get().map(|n| n.registry.clone())
    }

    /// Whether `origin` is one of the workspace's app or board servers.
    pub fn knows_origin(&self, origin: &str) -> bool {
        (self.is_app_origin)(origin)
    }

    /// Aiden's own loopback ports, which no page may reach.
    pub fn own_ports(&self) -> HashSet<u16> {
        self.network.get().map(|n| n.own_ports()).unwrap_or_default()
    }

    /// Answers `engine`'s design pages from now on, and calls `wake` when the canvas has news.
    pub fn serve(self: &Arc<Self>, engine: &Arc<dyn BrowserEngine>, wake: Option<DesignWakeFn>) {
        *lock(&self.engine) = Some(Arc::downgrade(engine));
        *lock(&self.window.wake) = wake;
        let broker = Arc::downgrade(self);
        engine.set_design_page_handler(Some(Arc::new(move |event| {
            if let Some(broker) = broker.upgrade() {
                broker.hear(event);
            }
        })));
    }

    /// Answers for `engine`'s pages unless it already does: a frame can be drawn for a file
    /// before any live page is open.
    pub fn serve_if_idle(self: &Arc<Self>, engine: &Arc<dyn BrowserEngine>) {
        let served = lock(&self.engine).as_ref().and_then(Weak::upgrade);
        if !served.is_some_and(|served| Arc::ptr_eq(&served, engine)) {
            let wake = lock(&self.window.wake).clone();
            self.serve(engine, wake);
        }
    }

    /// The HTML document at an `aiden-design:` address. Blocks; run it off the async workers.
    pub fn read_document(&self, url: &str) -> Result<String, String> {
        let runtime = self.runtime.as_ref().ok_or("The page could not be read.")?;
        let response = runtime.block_on((self.files)(DesignRequest::with_method(url.to_owned(), "GET".to_owned())));
        let html = response.header("content-type").is_some_and(|kind| kind.starts_with("text/html"));
        if response.status != 200 || !html {
            return Err("The page could not be read.".to_owned());
        }
        String::from_utf8(response.body).map_err(|e| e.to_string())
    }

    /// The image at an `aiden-design:` address, as a data URL.
    pub async fn read_image(&self, url: String) -> Option<String> {
        let response = (self.files)(DesignRequest::with_method(url, "GET".to_owned())).await;
        let kind = response.header("content-type").filter(|kind| kind.starts_with("image/"))?.to_owned();
        let kind = kind.split(';').next().unwrap_or_default().trim().to_owned();
        (response.status == 200).then(|| {
            let data = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &response.body);
            format!("data:{kind};base64,{data}")
        })
    }

    /// A page is about to open for an `<iframe name>`.
    pub fn open(&self, tab_id: &str, name: &str) {
        let record = PageRecord {
            node_id: self.next_id.fetch_add(1, Ordering::Relaxed),
            name: name.to_owned(),
            url: String::new(),
            nested: HashMap::new(),
            dialogs: HashMap::new(),
            last_request_ms: None,
            faults: None,
        };
        lock(&self.window.pages).records.insert(tab_id.to_owned(), record);
    }

    /// Keeps what goes wrong on `tab_id`'s page from now on, for [`Self::faults`].
    pub fn watch_faults(&self, tab_id: &str) {
        if let Some(record) = lock(&self.window.pages).records.get_mut(tab_id) {
            record.faults = Some(PageFaults::default());
        }
    }

    /// What went wrong on `tab_id`'s page since [`Self::watch_faults`].
    pub fn faults(&self, tab_id: &str) -> PageFaults {
        lock(&self.window.pages).records.get(tab_id).and_then(|record| record.faults.clone()).unwrap_or_default()
    }

    fn missing_file(&self, tab_id: &str, url: &str) {
        let mut pages = lock(&self.window.pages);
        let Some(faults) = pages.records.get_mut(tab_id).and_then(|record| record.faults.as_mut()) else { return };
        let url = bounded_unicode_prefix(url, DESIGN_INSPECT_PROBE_STRING_CHARS);
        if faults.missing_files.len() < MAX_MISSING_FILES && !faults.missing_files.iter().any(|known| known == url) {
            faults.missing_files.push(url.to_owned());
        }
    }

    /// When `tab_id`'s page last started a request, on the system clock.
    pub fn last_request_ms(&self, tab_id: &str) -> Option<i64> {
        lock(&self.window.pages).records.get(tab_id)?.last_request_ms
    }

    /// The page's iframe was removed.
    pub fn close(&self, tab_id: &str) {
        lock(&self.window.pages).records.remove(tab_id);
    }

    /// What happened on the pages since the last call, oldest first.
    pub fn take_notices(&self) -> Vec<PageNotice> {
        lock(&self.window.notices).drain(..).collect()
    }

    /// Takes the policy down; every later request is refused.
    pub fn dispose(&self) {
        self.window.closed.store(true, Ordering::Release);
        lock(&self.window.pages).records.clear();
        if let Some(network) = self.network.get() {
            network.dispose();
        }
        let engine = lock(&self.engine).take().and_then(|e| e.upgrade());
        if let Some(engine) = engine {
            engine.set_design_page_handler(None);
        }
    }

    fn send(&self, message: &DesignPageMessage) {
        let engine = lock(&self.engine).as_ref().and_then(Weak::upgrade);
        if let Some(engine) = engine {
            // A page whose engine is gone has nobody waiting for the answer.
            drop(engine.design_page_message(message));
        }
    }

    fn hear(self: &Arc<Self>, event: DesignPageEvent) {
        // The registry's timers run on the design runtime.
        let _runtime = self.runtime.as_ref().map(tokio::runtime::Handle::enter);
        match event {
            DesignPageEvent::Net {
                tab_id, id, url, resource_type, initiator, frames, navigation, redirect, ..
            } => {
                let frame = {
                    let mut pages = lock(&self.window.pages);
                    if let Some(record) = pages.records.get_mut(&tab_id) {
                        record.last_request_ms = Some(SystemClock::new().now_ms());
                    }
                    pages.frame(&tab_id, &frames, &self.next_id)
                };
                let allow = frame.is_some_and(|frame| {
                    (!navigation || self.may_navigate(&url, &frame, redirect))
                        && self.may_request(&url, &resource_type, frame, initiator)
                });
                self.send(&DesignPageMessage::Net { tab_id, id, allow });
            }
            DesignPageEvent::Headers { tab_id, id, url, headers, .. } => {
                let headers = self.rewritten_headers(&tab_id, &url, headers);
                self.send(&DesignPageMessage::Headers { tab_id, id, headers });
            }
            DesignPageEvent::Fetch { tab_id, id, url, method } => self.read_file(tab_id, id, url, method),
            DesignPageEvent::Commit { tab_id, url, status } => self.committed(&tab_id, &url, status),
            DesignPageEvent::Failed { tab_id, url, code } => {
                let put_back = self.put_back(&tab_id, &url, code);
                if !put_back && (-1_000..0).contains(&code) && !NOT_LOAD_FAILURES.contains(&code) {
                    self.load_failed(&tab_id, &url, AppFrameLoadFailure::Network { code });
                }
            }
            DesignPageEvent::Load { tab_id } => self.window.notify(PageNotice::Load { tab_id }),
            DesignPageEvent::Message { tab_id, origin, data } => {
                self.window.notify(PageNotice::Message { tab_id, origin, data });
            }
            DesignPageEvent::Console { tab_id, message, error, line, source } => {
                self.console(&tab_id, &message);
                if error
                    && let Some(record) = lock(&self.window.pages).records.get_mut(&tab_id)
                    && let Some(faults) = &mut record.faults
                {
                    let entry =
                        DesignConsoleEntry { message, level: "error".to_owned(), line_number: line, source_id: source };
                    collect_design_console_entry(&mut faults.console, entry);
                }
            }
            DesignPageEvent::Blocked { tab_id, url, navigation, frames } => {
                let frame = lock(&self.window.pages).frame(&tab_id, &frames, &self.next_id);
                let Some(frame) = frame else { return };
                if navigation {
                    self.may_navigate(&url, &frame, false);
                } else if let Some(network) = self.network.get() {
                    let target = Url::parse(&url).map_or_else(|_| "unknown".to_owned(), |u| u.scheme().to_owned());
                    let frame = app_frame_ref(frame, Some(MAIN_FRAME_ID));
                    network.registry.report_blocked(Some(frame.as_ref()), &target);
                }
            }
            DesignPageEvent::Gone { tab_id } => self.window.notify(PageNotice::Gone { tab_id }),
        }
    }

    /// `will-frame-navigate` and `will-redirect`.
    fn may_navigate(&self, url: &str, frame: &Arc<FrameSnapshot>, redirect: bool) -> bool {
        let registry = self.network.get().map(|n| &n.registry);
        let own_ports = self.own_ports();
        let context = GuardContext {
            design_live: self.live.load(Ordering::Acquire),
            registry,
            v1: &self.v1,
            renderer_origin: RENDERER_ORIGIN,
            own_ports: &own_ports,
        };
        // Only the host page can give a frame with no document yet its first address.
        let first = frame.url.is_empty() && frame.parent.as_ref().is_some_and(|p| p.id == MAIN_FRAME_ID);
        let id = frame.id;
        let frame: Arc<dyn NamedFrameRef> = app_frame_ref(Arc::clone(frame) as Arc<dyn FrameLike>, Some(MAIN_FRAME_ID));
        let (allow, blocked, refused) = if redirect {
            let verdict = decide_redirect(url, false, Some(frame.as_ref()), &context);
            (verdict.action == RedirectAction::Proceed, verdict.blocked, verdict.refused_url)
        } else {
            let verdict = decide_frame_navigation(
                &GuardNavigation {
                    url,
                    is_main_frame: false,
                    frame: Some(frame.as_ref()),
                    initiator: if first { AdmitInitiator::MainFrame } else { AdmitInitiator::Other },
                },
                &context,
            );
            (verdict.allow, verdict.blocked, verdict.refused_url)
        };
        if !allow && let Some(registry) = registry {
            if let Some(blocked) = blocked {
                registry.report_blocked(Some(frame.as_ref()), &blocked);
            }
            if let Some(url) = refused {
                registry.emit_for(id, FrameEventPayload::NavigationRefused { url });
            }
        }
        allow
    }

    /// `webRequest.onBeforeRequest`.
    fn may_request(
        &self,
        url: &str,
        resource_type: &str,
        frame: Arc<FrameSnapshot>,
        initiator_origin: Option<String>,
    ) -> bool {
        let listener = self.session.before.read().unwrap_or_else(PoisonError::into_inner).clone();
        listener.is_some_and(|decide| {
            !decide(&BeforeRequestDetails {
                url: url.to_owned(),
                resource_type: resource_type.to_owned(),
                frame: Some(frame),
                initiator_origin,
                web_contents_id: Some(WINDOW_ID),
            })
            .cancel
        })
    }

    /// `webRequest.onHeadersReceived` for a frame's document.
    fn rewritten_headers(
        &self,
        tab_id: &str,
        url: &str,
        headers: Vec<(String, String)>,
    ) -> Option<Vec<(String, String)>> {
        let listener = self.session.headers.read().unwrap_or_else(PoisonError::into_inner).clone()?;
        let frame = {
            let pages = lock(&self.window.pages);
            let record = pages.records.get(tab_id)?;
            Arc::new(FrameSnapshot {
                id: record.node_id,
                origin: origin_of(&record.url, RENDERER_ORIGIN),
                url: record.url.clone(),
                name: record.name.clone(),
                parent: Some(main_frame()),
            })
        };
        let mut details = HeadersReceivedDetails {
            url: url.to_owned(),
            resource_type: "subFrame".to_owned(),
            frame: Some(frame),
            initiator_origin: None,
            web_contents_id: Some(WINDOW_ID),
            response_headers: Default::default(),
        };
        for (name, value) in headers {
            details.response_headers.entry(name).or_default().push(value);
        }
        listener(&details).response_headers.map(|headers| {
            headers
                .into_iter()
                .flat_map(|(name, values)| values.into_iter().map(move |value| (name.clone(), value)))
                .collect()
        })
    }

    fn read_file(self: &Arc<Self>, tab_id: String, id: u64, url: String, method: String) {
        let known = lock(&self.window.pages).records.contains_key(&tab_id);
        let refuse =
            |tab_id| DesignPageMessage::Body { tab_id, id, status: 404, headers: Vec::new(), body: Vec::new() };
        let Some(runtime) = self.runtime.clone().filter(|_| known) else {
            self.send(&refuse(tab_id));
            return;
        };
        let broker = Arc::clone(self);
        runtime.spawn(async move {
            let response = (broker.files)(DesignRequest::with_method(url.clone(), method)).await;
            // `designOfflineMissingFile`: the page's own document never comes this way.
            if response.status >= 400 {
                broker.missing_file(&tab_id, &url);
            }
            let headers = response.headers().iter().map(|(name, value)| (name.clone(), value.clone())).collect();
            broker.send(&DesignPageMessage::Body { tab_id, id, status: response.status, headers, body: response.body });
        });
    }

    fn committed(&self, tab_id: &str, url: &str, status: i64) {
        if let Some(record) = lock(&self.window.pages).records.get_mut(tab_id) {
            url.clone_into(&mut record.url);
        }
        if (400..=599).contains(&status) {
            self.load_failed(tab_id, url, AppFrameLoadFailure::Http { status });
        }
    }

    /// A way out the frame's embedder refused: Chromium shows its blocked page in the frame, so
    /// the refusal is reported as the guard's would be and the canvas puts the frame back.
    fn put_back(&self, tab_id: &str, url: &str, code: i64) -> bool {
        let frame = lock(&self.window.pages).records.get(tab_id).map(|record| {
            Arc::new(FrameSnapshot {
                id: record.node_id,
                url: record.url.clone(),
                origin: origin_of(&record.url, RENDERER_ORIGIN),
                name: record.name.clone(),
                parent: Some(main_frame()),
            })
        });
        let (Some(frame), Some(network), Ok(code)) = (frame, self.network.get(), i32::try_from(code)) else {
            return false;
        };
        let (id, registry, own_ports) = (frame.id, &network.registry, self.own_ports());
        let frame = app_frame_ref(frame, Some(MAIN_FRAME_ID));
        let context = GuardContext {
            design_live: self.live.load(Ordering::Acquire),
            registry: Some(registry),
            v1: &self.v1,
            renderer_origin: RENDERER_ORIGIN,
            own_ports: &own_ports,
        };
        let Some(verdict) = decide_blocked_load(url, code, false, Some(frame.as_ref()), &context) else {
            return false;
        };
        registry.report_blocked(Some(frame.as_ref()), &verdict.blocked);
        if let Some(url) = verdict.refused_url {
            registry.emit_for(id, FrameEventPayload::NavigationRefused { url });
        }
        registry.emit_for(id, FrameEventPayload::NavigationRestore);
        true
    }

    /// `load-failed`, only for the app's own document on the origin the frame was admitted on.
    fn load_failed(&self, tab_id: &str, url: &str, failure: AppFrameLoadFailure) {
        if !self.live.load(Ordering::Acquire) {
            return;
        }
        let Some(node_id) = lock(&self.window.pages).records.get(tab_id).map(|r| r.node_id) else { return };
        let Some(registry) = self.network.get().map(|n| &n.registry) else { return };
        let frame = app_frame_ref(
            Arc::new(FrameSnapshot {
                id: node_id,
                url: url.to_owned(),
                origin: origin_of(url, RENDERER_ORIGIN),
                name: String::new(),
                parent: Some(main_frame()),
            }),
            Some(MAIN_FRAME_ID),
        );
        let origin = Url::parse(url).map(|u| u.origin().ascii_serialization()).unwrap_or_default();
        if registry.is_app_frame(node_id) && registry.admitted_origin(Some(frame.as_ref())) == Some(origin) {
            registry.emit_for(node_id, FrameEventPayload::LoadFailed(failure));
        }
    }

    /// `main-window-console.ts`: a dialog the sandbox suppressed.
    fn console(&self, tab_id: &str, message: &str) {
        let Some((key, dialog)) = suppressed_dialog(message) else { return };
        let now = SystemClock::new().now_ms();
        let node_id = {
            let mut pages = lock(&self.window.pages);
            let Some(record) = pages.records.get_mut(tab_id) else { return };
            if record.dialogs.get(key).is_some_and(|last| now - last < DIALOG_EVERY_MS) {
                return;
            }
            record.dialogs.insert(key, now);
            record.node_id
        };
        if let Some(network) = self.network.get() {
            network.registry.emit_for(node_id, FrameEventPayload::DialogSuppressed { dialog });
        }
    }
}

/// `dialogKind(message)`: Chromium's words for a dialog the sandbox ignored.
fn suppressed_dialog(message: &str) -> Option<(&'static str, AppFrameDialogKind)> {
    if let Some((call, reason)) = message.strip_prefix("Ignored call to '").and_then(|rest| rest.split_once("()'. ")) {
        if !reason.starts_with("The document is sandboxed") {
            return None;
        }
        return match call {
            "alert" => Some(("alert", AppFrameDialogKind::Alert)),
            "confirm" => Some(("confirm", AppFrameDialogKind::Confirm)),
            "prompt" => Some(("prompt", AppFrameDialogKind::Prompt)),
            "print" => Some(("print", AppFrameDialogKind::Print)),
            _ => None,
        };
    }
    let line = message.strip_prefix("Blocked ")?.lines().next()?;
    let (_, reason) = line.split_once("beforeunload")?;
    reason.contains("sandboxed").then_some(("beforeunload", AppFrameDialogKind::Beforeunload))
}
