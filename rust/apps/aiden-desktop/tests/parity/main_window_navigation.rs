//! port-of: main/windows/main-window-navigation.test.ts
//!
//! The frames of the design canvas. Electron hears them on the main window; here each live frame
//! is an engine page whose requests, commits and failures the design page broker answers, so the
//! cases drive the real broker and its registry through the engine's event channel.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aiden_browser::design_page::{DesignPageEvent, DesignPageFrame, DesignPageHandler, DesignPageMessage};
use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::types::{BrowserSnapshot, BrowserTab};
use aiden_design_canvas::app_frames::app_frame_guard::{GuardContext, GuardNavigation, decide_frame_navigation};
use aiden_design_canvas::app_frames::app_frame_ref::{FrameLike, app_frame_ref};
use aiden_design_canvas::app_frames::app_frame_registry::AdmitInitiator;
use aiden_design_canvas::app_frames::support::DesignFrameNavigationGuard;
use aiden_design_canvas::canvas_store::protocol::DesignResponse;
use aiden_design_core::app_frame_events::{AppFrameLoadFailure, DesignAppFrameEvent};
use aiden_desktop::design::page_broker::{DesignPageBroker, PageBrokerDeps, PageNotice};

const ORIGIN: &str = "http://127.0.0.1:5173";
const TOKEN: &str = "abcdefghijklmnop";
const ERR_BLOCKED_BY_CSP: i64 = -30;

type EngineResult<T> = Result<T, BrowserEngineError>;

/// The engine side of the pages: keeps the broker's handler and its answers.
#[derive(Default)]
struct PagesEngine {
    handler: Mutex<Option<DesignPageHandler>>,
    answers: Mutex<Vec<(u64, bool)>>,
}

fn no_tabs<T>() -> EngineResult<T> {
    Err(BrowserEngineError::CommandFailed("design pages only".to_owned()))
}

impl BrowserEngine for PagesEngine {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(&self, _: UserAction, _: &str, _: &str, _: &str, _: Option<&str>) -> EngineResult<EnginePageInfo> {
        no_tabs()
    }
    fn navigate(&self, _: &str, _: &str) -> EngineResult<EnginePageInfo> {
        no_tabs()
    }
    fn reload(&self, _: &str, _: bool) -> EngineResult<EnginePageInfo> {
        no_tabs()
    }
    fn go_back(&self, _: &str) -> EngineResult<EnginePageInfo> {
        no_tabs()
    }
    fn go_forward(&self, _: &str) -> EngineResult<EnginePageInfo> {
        no_tabs()
    }
    fn close_page(&self, _: &str) -> EngineResult<()> {
        Ok(())
    }
    fn snapshot(&self, _: &str, _: &BrowserTab, _: bool) -> EngineResult<BrowserSnapshot> {
        no_tabs()
    }
    fn interact(&self, _: &str, _: &str, _: serde_json::Value) -> EngineResult<serde_json::Value> {
        no_tabs()
    }
    fn set_design_page_handler(&self, handler: Option<DesignPageHandler>) {
        *self.handler.lock().unwrap() = handler;
    }
    fn design_page_message(&self, message: &DesignPageMessage) -> EngineResult<()> {
        if let DesignPageMessage::Net { id, allow, .. } = message {
            self.answers.lock().unwrap().push((*id, *allow));
        }
        Ok(())
    }
}

struct Window {
    engine: Arc<PagesEngine>,
    broker: Arc<DesignPageBroker>,
    hear: DesignPageHandler,
    next: AtomicU64,
    events: Mutex<Vec<DesignAppFrameEvent>>,
    _runtime: tokio::runtime::Runtime,
}

impl Window {
    fn new(design_live: bool) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let broker = DesignPageBroker::new(PageBrokerDeps {
            live: Arc::new(AtomicBool::new(design_live)),
            is_app_origin: Arc::new(|origin| origin == ORIGIN),
            app_for_origin: Arc::new(|_| None),
            files: Arc::new(|_| {
                Box::pin(async { DesignResponse::new(404, "Not Found", Default::default(), Vec::new()) })
            }),
            runtime: Some(runtime.handle().clone()),
        });
        let engine = Arc::new(PagesEngine::default());
        let served: Arc<dyn BrowserEngine> = Arc::clone(&engine) as Arc<dyn BrowserEngine>;
        broker.serve(&served, None);
        let hear = engine.handler.lock().unwrap().clone().expect("the broker listens");
        Self { engine, broker, hear, next: AtomicU64::new(1), events: Mutex::default(), _runtime: runtime }
    }

    /// Whether a navigation of the frame chain `urls` (innermost first, without the host page) to
    /// `url` was refused.
    fn refused(&self, tab: &str, urls: &[&str], url: &str, redirect: bool) -> bool {
        !self.answer(tab, urls, url, redirect).expect("the request is answered")
    }

    /// What the window answered that navigation, if it answered.
    fn answer(&self, tab: &str, urls: &[&str], url: &str, redirect: bool) -> Option<bool> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        (self.hear)(DesignPageEvent::Net {
            tab_id: tab.to_owned(),
            id,
            url: url.to_owned(),
            resource_type: "subFrame".to_owned(),
            initiator: None,
            frames: chain(urls),
            navigation: true,
            redirect,
        });
        let answers = self.engine.answers.lock().unwrap();
        answers.iter().find(|(answered, _)| *answered == id).map(|(_, allow)| *allow)
    }

    /// A navigation the engine refuses itself (nothing but HTTP reaches the network).
    fn engine_refused(&self, tab: &str, urls: &[&str], url: &str) {
        (self.hear)(DesignPageEvent::Blocked {
            tab_id: tab.to_owned(),
            url: url.to_owned(),
            navigation: true,
            frames: chain(urls),
        });
    }

    fn fail_load(&self, tab: &str, url: &str, code: i64) {
        (self.hear)(DesignPageEvent::Failed { tab_id: tab.to_owned(), url: url.to_owned(), code });
    }

    fn committed(&self, tab: &str, url: &str, status: i64) {
        (self.hear)(DesignPageEvent::Commit { tab_id: tab.to_owned(), url: url.to_owned(), status });
    }

    /// The canvas mounts the frame `f<id>` for the app on [`ORIGIN`].
    fn place(&self, id: u32) -> String {
        let (tab, frame) = (format!("tab{id}"), format!("f{id}"));
        self.broker.registry().expect("the policy is installed").expect_placement(&frame, TOKEN, ORIGIN);
        self.broker.open(&tab, &format!("aiden-app:{frame}:{TOKEN}"));
        tab
    }

    fn place_and_admit(&self) -> String {
        let tab = self.place(10);
        assert!(!self.refused(&tab, &[""], &format!("{ORIGIN}/pricing"), false), "admitted");
        self.committed(&tab, &format!("{ORIGIN}/pricing"), 200);
        tab
    }

    fn events(&self) -> Vec<DesignAppFrameEvent> {
        let mut events = self.events.lock().unwrap();
        events.extend(self.broker.take_notices().into_iter().filter_map(|notice| match notice {
            PageNotice::AppFrame(event) => Some(event),
            _ => None,
        }));
        events.clone()
    }

    /// The latest count of refusals, once it is `count` (counts are sent together, a moment later).
    #[allow(clippy::disallowed_methods, reason = "the page broker batches its counts on a real timer thread")]
    fn blocked(&self, count: i64) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let last = self.events().into_iter().rev().find_map(|event| match event {
                DesignAppFrameEvent::Blocked { count, hosts, .. } => Some((count, hosts)),
                _ => None,
            });
            match last {
                Some((seen, hosts)) if seen == count => return hosts,
                _ => assert!(Instant::now() < deadline, "{count} refusals counted, not {last:?}"),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Proves nothing was counted or sent for `tab` so far: the next refusal is the first one.
    fn was_quiet(&self, tab: &str) {
        assert_eq!(self.events(), []);
        self.fail_load(tab, "https://first.example/", ERR_BLOCKED_BY_CSP);
        assert_eq!(self.blocked(1), ["first.example"]);
    }

    fn refused_urls(&self) -> Vec<String> {
        let refused = |event| match event {
            DesignAppFrameEvent::NavigationRefused { frame_id, mount_token, url } => {
                assert_eq!((frame_id.as_str(), mount_token.as_str()), ("f10", TOKEN));
                Some(url)
            }
            _ => None,
        };
        self.events().into_iter().filter_map(refused).collect()
    }

    fn restores(&self) -> usize {
        let restore = DesignAppFrameEvent::NavigationRestore { frame_id: "f10".into(), mount_token: TOKEN.into() };
        self.events().iter().filter(|event| **event == restore).count()
    }

    fn load_failures(&self) -> Vec<AppFrameLoadFailure> {
        let failed = |event| match event {
            DesignAppFrameEvent::LoadFailed { frame_id, mount_token, failure } => {
                assert_eq!((frame_id.as_str(), mount_token.as_str()), ("f10", TOKEN));
                Some(failure)
            }
            _ => None,
        };
        self.events().into_iter().filter_map(failed).collect()
    }
}

fn chain(urls: &[&str]) -> Vec<DesignPageFrame> {
    let mut frames: Vec<_> = urls
        .iter()
        .enumerate()
        .map(|(depth, url)| DesignPageFrame { id: format!("frame-{depth}"), url: (*url).to_owned(), main: false })
        .collect();
    frames.push(DesignPageFrame { id: "host".to_owned(), url: "https://host.invalid/".to_owned(), main: true });
    frames
}

/// A frame for the rules the broker never asks about: its own origin is fixed, and the engine
/// keeps a file page on its host before any request is made.
struct Frame {
    id: i64,
    url: String,
    parent: Option<Arc<Frame>>,
}

impl FrameLike for Frame {
    fn frame_tree_node_id(&self) -> Result<i64, String> {
        Ok(self.id)
    }
    fn parent(&self) -> Result<Option<Arc<dyn FrameLike>>, String> {
        Ok(self.parent.clone().map(|parent| parent as Arc<dyn FrameLike>))
    }
    fn url(&self) -> Result<String, String> {
        Ok(self.url.clone())
    }
    fn origin(&self) -> Result<String, String> {
        Ok("null".to_owned())
    }
    fn name(&self) -> Result<String, String> {
        Ok(String::new())
    }
    fn detached(&self) -> Result<bool, String> {
        Ok(false)
    }
}

/// With live frames off, whether frame `id` at `from` may go to `url`.
fn v1_allows(v1: &DesignFrameNavigationGuard, renderer_origin: &str, id: i64, from: &str, url: &str) -> bool {
    let main = Arc::new(Frame { id: 1, url: "file:///app/main-window.html".to_owned(), parent: None });
    let frame = app_frame_ref(Arc::new(Frame { id, url: from.to_owned(), parent: Some(main) }), Some(1));
    let own_ports = HashSet::from([9222, 9229, 7777]);
    let context = GuardContext { design_live: false, registry: None, v1, renderer_origin, own_ports: &own_ports };
    let navigation = GuardNavigation {
        url,
        is_main_frame: false,
        frame: Some(frame.as_ref()),
        initiator: AdmitInitiator::MainFrame,
    };
    decide_frame_navigation(&navigation, &context).allow
}

/// ts: flag off: the v1 design guard keeps a design frame on its host (G24)
#[test]
fn flag_off_the_v1_guard_keeps_a_design_frame_on_its_host() {
    let v1 = DesignFrameNavigationGuard::new();
    let page = "aiden-design://grant-a/design/a.html";
    assert!(v1_allows(&v1, "file://", 30, "about:blank", page));
    assert!(!v1_allows(&v1, "file://", 30, page, "aiden-design://grant-b/design/b.html"));
    assert!(v1_allows(&v1, "file://", 30, page, "aiden-design://grant-a/design/c.html"));
}

/// ts: flag off: loopback is refused for every subframe but the renderer's own origin (G9–G12, G14, G21)
#[test]
fn flag_off_loopback_is_refused_for_every_subframe_but_the_renderers_own_origin() {
    let s = Window::new(false);
    let opened = |tab: &str, name: &str| s.broker.open(tab, name);
    opened("child", "");
    assert!(s.refused("child", &[""], "http://127.0.0.1:5173/", false), "a direct child");
    opened("genui", "");
    assert!(s.refused("genui", &["aiden-genui://preview/x"], "http://127.0.0.1:8080/", false), "a genui frame");
    opened("file", "");
    let file = "aiden-design://grant/design/a.html";
    assert!(s.refused("file", &[file], &format!("{ORIGIN}/"), false), "a file frame");
    assert!(s.refused("file", &[], "http://127.0.0.1:5173/", false), "no frame");
    opened("named", &format!("aiden-app:f43:{TOKEN}"));
    assert!(s.refused("named", &[""], "http://localhost:5173/", false), "a named frame");

    let v1 = DesignFrameNavigationGuard::new();
    let dev = "http://127.0.0.1:4143";
    assert!(!v1_allows(&v1, dev, 40, "about:blank", "http://127.0.0.1:5173/"));
    assert!(v1_allows(&v1, dev, 44, "about:blank", &format!("{dev}/visual-viewer.html")), "the renderer's own origin");
}

/// ts: flag on: a subframe redirect never calls openExternal (S1, G1, G2)
#[test]
fn flag_on_a_subframe_redirect_is_refused_and_only_offered() {
    let s = Window::new(true);
    let app = s.place_and_admit();
    let at = format!("{ORIGIN}/pricing");
    assert!(!s.refused(&app, &[&at], &format!("{ORIGIN}/login"), true), "loopback → loopback proceeds");
    assert!(s.refused(&app, &[&at], "https://example.com/", true));
    // The broker has nothing to open a browser with: the page only ever offers the address.
    assert_eq!(s.refused_urls(), ["https://example.com/"]);
    assert_eq!(s.blocked(1), ["example.com"]);
    assert!(s.refused(&app, &[], "https://example.com/", true), "no frame: refused");
    s.broker.open("genui", "");
    assert!(s.refused("genui", &["aiden-genui://x"], "https://example.com/", true));
    assert_eq!(s.refused_urls().len(), 1);
}

/// ts: flag on: an app frame's link out is prevented and sends one navigation-refused (G4)
#[test]
fn flag_on_an_app_frames_link_out_is_refused_once() {
    let s = Window::new(true);
    let app = s.place_and_admit();
    assert!(s.refused(&app, &[&format!("{ORIGIN}/pricing")], "https://example.com/x", false));
    assert_eq!(s.refused_urls(), ["https://example.com/x"]);
}

/// ts: flag on: mailto:, vscode: and slack: from an app frame are refused and never opened (G23)
#[test]
fn flag_on_external_schemes_are_refused_and_never_offered() {
    let s = Window::new(true);
    let app = s.place_and_admit();
    let at = format!("{ORIGIN}/pricing");
    for url in ["mailto:x", "vscode://x", "slack://x"] {
        assert!(s.refused(&app, &[&at], url, false), "{url}");
        // The engine refuses these before they become a request, and reports them.
        s.engine_refused(&app, &[&at], url);
    }
    assert_eq!(s.blocked(6).len(), 3);
    assert!(s.refused_urls().is_empty());
}

/// ts: flag on: an app frame's CSP-blocked way out is refused like a redirect, counted, and the frame is put back (S1, D1)
#[test]
fn flag_on_a_blocked_way_out_is_counted_and_the_frame_put_back() {
    let s = Window::new(true);
    let app = s.place_and_admit();
    s.fail_load(&app, "https://example.com/", ERR_BLOCKED_BY_CSP);
    s.fail_load(&app, "mailto:x@example.com", ERR_BLOCKED_BY_CSP);
    assert_eq!(s.refused_urls(), ["https://example.com/"], "Open in browser is offered for the web target only");
    assert_eq!(s.blocked(2), ["example.com", "mailto"]);
    assert_eq!(s.restores(), 2);
}

/// ts: flag on: other load failures, other frames and the flag off leave a failed load alone
#[test]
fn flag_on_other_failures_and_other_frames_are_left_alone() {
    let s = Window::new(true);
    let app = s.place_and_admit();
    s.fail_load(&app, "https://example.com/", -3);
    s.broker.open("unplaced", "");
    s.committed("unplaced", &format!("{ORIGIN}/"), 200);
    s.fail_load("unplaced", "https://example.com/", ERR_BLOCKED_BY_CSP);
    s.fail_load("unknown", "https://example.com/", ERR_BLOCKED_BY_CSP);
    s.was_quiet(&app);

    let off = Window::new(false);
    off.broker.open("tab10", "");
    off.committed("tab10", &format!("{ORIGIN}/"), 200);
    off.fail_load("tab10", "https://example.com/", ERR_BLOCKED_BY_CSP);
    assert_eq!(off.events(), []);
}

/// ts: flag on: an app frame's own data:, blob: or [::1] page, which the window's frame-src refuses, is counted with no toast and put back
#[test]
fn flag_on_an_app_frames_own_data_blob_or_ipv6_page_is_counted_and_put_back() {
    let s = Window::new(true);
    let app = s.place_and_admit();
    s.fail_load(&app, "data:text/html,<p>preview</p>", ERR_BLOCKED_BY_CSP);
    s.fail_load(&app, &format!("blob:{ORIGIN}/5b1c-preview"), ERR_BLOCKED_BY_CSP);
    s.fail_load(&app, "http://[::1]:4000/", ERR_BLOCKED_BY_CSP);
    s.blocked(3);
    assert_eq!(s.restores(), 3);
    assert!(s.refused_urls().is_empty(), "no Open in browser for these");

    // A loopback page that refuses framing isn't a way out. (The engine reports no failure of a
    // frame inside the app: those answer to the app's own policy.)
    let quiet = Window::new(true);
    let app = quiet.place_and_admit();
    quiet.fail_load(&app, "http://127.0.0.1:4000/", ERR_BLOCKED_BY_CSP);
    quiet.fail_load(&app, "about:blank", ERR_BLOCKED_BY_CSP);
    quiet.was_quiet(&app);
}

/// ts: flag on: a placed frame is admitted only on its expected origin and initiator (G7, G8, G15)
#[test]
fn flag_on_a_placed_frame_is_admitted_only_on_its_origin_and_initiator() {
    let s = Window::new(true);
    let address = format!("{ORIGIN}/");
    let wrong_origin = s.place(20);
    assert!(s.refused(&wrong_origin, &[""], "http://127.0.0.1:4321/", false));
    // Only the canvas gives a frame its first address; one that already has a document moves itself.
    let moved = s.place(21);
    assert!(s.refused(&moved, &["about:blank"], &address, false));
    let placed = s.place(22);
    assert!(!s.refused(&placed, &[""], &address, false));
    assert!(!s.refused(&placed, &[&address], &format!("{ORIGIN}/next"), false), "it is an app frame now");
}

/// ts: flag on: before the registry is installed, a loopback subframe is refused (G22)
#[test]
fn flag_on_a_frame_nobody_placed_is_refused() {
    let s = Window::new(true);
    s.broker.open("tab20", &format!("aiden-app:f20:{TOKEN}"));
    assert!(s.refused("tab20", &[""], &format!("{ORIGIN}/"), false), "named, but not expected");

    let v1 = DesignFrameNavigationGuard::new();
    let own_ports = HashSet::new();
    let main = Arc::new(Frame { id: 1, url: "file:///app/main-window.html".to_owned(), parent: None });
    let frame = app_frame_ref(Arc::new(Frame { id: 20, url: String::new(), parent: Some(main) }), Some(1));
    let context =
        GuardContext { design_live: true, registry: None, v1: &v1, renderer_origin: "file://", own_ports: &own_ports };
    let navigation = GuardNavigation {
        url: "http://127.0.0.1:5173/",
        is_main_frame: false,
        frame: Some(frame.as_ref()),
        initiator: AdmitInitiator::MainFrame,
    };
    assert!(!decide_frame_navigation(&navigation, &context).allow, "no registry");
}

/// ts: flag on: a second window gets the same handlers, and the registry decides only for the bound window
#[test]
fn flag_on_each_window_decides_only_for_its_own_frames() {
    let (a, b) = (Window::new(true), Window::new(true));
    let in_a = a.place(20);
    a.broker.dispose();
    // A closed window lets go of its engine: it hears nothing more and admits nothing.
    assert!(a.engine.handler.lock().unwrap().is_none(), "the closed window stopped listening");
    assert_ne!(a.answer(&in_a, &[""], &format!("{ORIGIN}/"), false), Some(true), "a closed window admits nothing");
    assert!(b.refused(&in_a, &[""], &format!("{ORIGIN}/"), false), "another window's frame is not its own");
    let in_b = b.place(21);
    assert!(!b.refused(&in_b, &[""], &format!("{ORIGIN}/"), false), "an app frame in B is admitted");
    b.broker.open("tab22", "");
    assert!(b.refused("tab22", &["aiden-genui://preview/x"], &format!("{ORIGIN}/"), false), "a genui frame in B");
}

/// ts: flag on: a registered app frame's failed load with -102 emits load-failed network -102
#[test]
fn flag_on_a_refused_connection_is_a_failed_load() {
    let s = Window::new(true);
    let app = s.place_and_admit();
    s.fail_load(&app, &format!("{ORIGIN}/pricing"), -102);
    assert_eq!(s.load_failures(), [AppFrameLoadFailure::Network { code: -102 }]);
    assert_eq!(s.events().len(), 1);
    s.fail_load(&app, "https://first.example/", ERR_BLOCKED_BY_CSP);
    assert_eq!(s.blocked(1), ["first.example"], "the failed load was not counted as a refusal");
}

/// ts: flag on: -27, -30, about:blank and another loopback page emit nothing; the existing quiet case is unchanged
#[test]
fn flag_on_blocked_responses_and_other_pages_are_no_failed_load() {
    let s = Window::new(true);
    let app = s.place_and_admit();
    s.fail_load(&app, &format!("{ORIGIN}/pricing"), -27);
    s.fail_load(&app, &format!("{ORIGIN}/pricing"), ERR_BLOCKED_BY_CSP);
    for url in ["about:blank", "data:text/html,x", "http://127.0.0.1:4000/", "http://localhost:5173/"] {
        s.fail_load(&app, url, -102);
    }
    assert!(s.load_failures().is_empty());
    s.was_quiet(&app);
}

/// ts: flag on: -3 (aborted) emits nothing, and the frame-src blocked page still emits navigation-restore, not load-failed
#[test]
fn flag_on_an_aborted_load_is_quiet_and_a_blocked_page_is_put_back() {
    let s = Window::new(true);
    let app = s.place_and_admit();
    s.fail_load(&app, &format!("{ORIGIN}/pricing"), -3);
    assert_eq!(s.events(), []);
    s.fail_load(&app, "https://example.com/", ERR_BLOCKED_BY_CSP);
    assert!(s.load_failures().is_empty());
    assert_eq!(s.restores(), 1);
}

/// ts: flag on: a 500 response on a registered frame emits load-failed http 500, and a 200 or 304 doesn't
#[test]
fn flag_on_an_error_status_is_a_failed_load() {
    let s = Window::new(true);
    let app = s.place_and_admit();
    s.committed(&app, &format!("{ORIGIN}/pricing"), 200);
    s.committed(&app, &format!("{ORIGIN}/pricing"), 304);
    assert!(s.load_failures().is_empty());
    s.committed(&app, &format!("{ORIGIN}/broken-500"), 500);
    s.committed(&app, &format!("{ORIGIN}/missing"), 404);
    let failures = [AppFrameLoadFailure::Http { status: 500 }, AppFrameLoadFailure::Http { status: 404 }];
    assert_eq!(s.load_failures(), failures);
    // Not a status a document answers with, or another origin's document: nothing.
    s.committed(&app, &format!("{ORIGIN}/odd"), 600);
    s.committed(&app, "http://127.0.0.1:4000/", 500);
    assert_eq!(s.load_failures(), failures);
}

/// ts: flag on: a frame nested inside an app frame, or a frame that isn't registered, emits nothing
#[test]
fn flag_on_nested_and_unregistered_frames_have_no_failed_load() {
    let s = Window::new(true);
    let app = s.place_and_admit();
    // The engine reports commits and failures of the canvas's own frame only, so a nested one shows
    // up as its requests; they never make it an app frame.
    let (inner, outer) = (format!("{ORIGIN}/inner"), format!("{ORIGIN}/pricing"));
    s.refused(&app, &[&inner, &outer], &format!("{ORIGIN}/inner/next"), false);
    s.broker.open("stray", "");
    s.committed("stray", &format!("{ORIGIN}/"), 500);
    s.fail_load("stray", &format!("{ORIGIN}/"), -102);
    s.fail_load("unknown", &format!("{ORIGIN}/"), -102);
    s.committed("unknown", &format!("{ORIGIN}/"), 500);
    assert!(s.load_failures().is_empty());
}

/// ts: flag off: a failed load or an error response emits nothing
#[test]
fn flag_off_a_failed_load_emits_nothing() {
    let off = Window::new(false);
    off.broker.open("tab10", &format!("aiden-app:f10:{TOKEN}"));
    off.committed("tab10", &format!("{ORIGIN}/"), 200);
    off.fail_load("tab10", &format!("{ORIGIN}/"), -102);
    off.committed("tab10", &format!("{ORIGIN}/"), 500);
    assert_eq!(off.events(), []);
}

/// A page that posts without a pause loses its own oldest messages, and nothing else.
#[test]
fn a_page_that_floods_takes_no_event_from_the_other_pages() {
    let window = Window::new(true);
    let say = |event| (window.hear)(event);
    say(DesignPageEvent::Load { tab_id: "calm".to_owned() });
    say(DesignPageEvent::Load { tab_id: "loud".to_owned() });
    for sent in 0..10_000 {
        say(DesignPageEvent::Message {
            tab_id: "loud".to_owned(),
            origin: ORIGIN.to_owned(),
            data: serde_json::json!(sent),
        });
    }
    say(DesignPageEvent::Gone { tab_id: "calm".to_owned() });

    let mut heard = Vec::new();
    let mut messages = Vec::new();
    for notice in window.broker.take_notices() {
        match notice {
            PageNotice::Load { tab_id } => heard.push(format!("load {tab_id}")),
            PageNotice::Gone { tab_id } => heard.push(format!("gone {tab_id}")),
            PageNotice::Message { data, .. } => messages.push(data.as_i64().unwrap()),
            PageNotice::AppFrame(event) => panic!("unexpected {event:?}"),
        }
    }
    assert_eq!(heard, ["load calm", "load loud", "gone calm"]);
    assert!(messages.len() < 10_000, "the flood is bounded");
    assert_eq!(messages.last(), Some(&9_999), "the newest ones are kept");
}
