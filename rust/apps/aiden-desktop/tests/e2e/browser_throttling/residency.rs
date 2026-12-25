//! Rust-only: a browser tab nobody looks at freezes and then hibernates in the real CEF engine,
//! typed text keeps its page open, and showing a hibernated tab opens its address again.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use aiden_browser::engine::{BrowserService, UserAction};
use aiden_browser::residency::{ResidencyBlocker, TabResidency};
use aiden_core::FakeClock;
use aiden_e2e::{AppHarness, Options};

use super::bundled_browser_engine;

/// A page that asks for `/beat` as long as its script runs, and has a field to type in. Its icon
/// is sent unless `icon_held`, which leaves the request open.
struct Page {
    port: u16,
    loads: Arc<AtomicU64>,
    beats: Arc<AtomicU64>,
    icons: Arc<AtomicU64>,
    icon_held: Arc<AtomicBool>,
}

impl Page {
    fn serve() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let page = Self {
            port,
            loads: Arc::default(),
            beats: Arc::default(),
            icons: Arc::default(),
            icon_held: Arc::default(),
        };
        let (loads, beats, icons) = (Arc::clone(&page.loads), Arc::clone(&page.beats), Arc::clone(&page.icons));
        let icon_held = Arc::clone(&page.icon_held);
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let mut held = Vec::new();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 2048];
                let read = stream.read(&mut buf).unwrap_or_default();
                let request = String::from_utf8_lossy(&buf[..read]);
                if request.starts_with("GET /icon.png") {
                    if icon_held.load(Ordering::SeqCst) {
                        held.push(stream);
                        icons.fetch_add(1, Ordering::SeqCst);
                        continue;
                    }
                    let icon = crate::browser_favicon::png();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        icon.len()
                    );
                    drop(stream.write_all(&[head.into_bytes(), icon].concat()));
                    continue;
                }
                if request.starts_with("GET /beat") {
                    beats.fetch_add(1, Ordering::SeqCst);
                } else if request.starts_with("GET /article") {
                    loads.fetch_add(1, Ordering::SeqCst);
                }
                let body = "<!doctype html><title>Residency fixture</title><link rel=icon href=/icon.png><input autofocus>\
                    <script>setInterval(() => fetch('/beat', { cache: 'no-store' }), 100)</script>";
                drop(stream.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                ));
            }
        });
        page
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/article", self.port)
    }

    /// Whether the page's timer runs, watched for `ms`.
    fn beats_within(&self, ms: u64) -> bool {
        // A request already under way still lands.
        aiden_e2e::pause(Duration::from_millis(300));
        let before = self.beats.load(Ordering::SeqCst);
        let watch = aiden_e2e::Stopwatch::start();
        while !watch.passed(Duration::from_millis(ms)) {
            if self.beats.load(Ordering::SeqCst) > before {
                return true;
            }
            aiden_e2e::pause(Duration::from_millis(20));
        }
        false
    }
}

struct Fixture {
    service: Arc<BrowserService>,
    ws: String,
    clock: FakeClock,
    app: AppHarness,
}

impl Fixture {
    fn launch() -> Self {
        let mut app = AppHarness::launch(
            Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"),
        );
        app.finish_lm_studio_onboarding();
        let engine =
            Arc::new(aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
        app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
        let ws = app.h.state().active_browser_workspace_id();
        let service = Arc::clone(&app.h.state().services.browser);
        let clock = FakeClock::new(0);
        service.set_residency_clock(Arc::new(clock.clone()));
        Self { service, ws, clock, app }
    }

    fn open_hidden(&self, url: &str) -> String {
        let opened = self.service.create_tab(UserAction::explicit(), &self.ws, Some(url), None, None, false);
        let tab = opened.expect("open the loopback page").tab_id.expect("tab id");
        self.sweep();
        tab
    }

    fn sweep(&self) {
        drop(self.service.apply_engine_page_updates(&self.ws));
        for step in self.service.sweep_tabs(&[]).steps {
            self.service.take_tab_step(&step);
        }
    }

    /// Sweep every ten seconds of `minutes`.
    fn idle(&self, minutes: u64) {
        for _ in 0..minutes * 6 {
            self.clock.advance(10_000);
            self.sweep();
        }
    }

    fn state(&self, tab: &str) -> TabResidency {
        self.service.tab_residency(tab)
    }

    /// Runs the app for `ms`, with the tabs as the service has them now.
    fn run_app(&mut self, ms: u64) {
        let state = self.service.get_state(&self.ws);
        self.app.h.update(|app, _| app.accept_browser_snapshot(state));
        let watch = aiden_e2e::Stopwatch::start();
        while !watch.passed(Duration::from_millis(ms)) {
            self.app.pump();
            aiden_e2e::pause(Duration::from_millis(20));
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn an_idle_tab_stops_running_then_closes_and_comes_back_when_shown() {
    let page = Page::serve();
    let f = Fixture::launch();
    let tab = f.open_hidden(&page.url());
    // A hidden page's timers are throttled to about one a second, but they run.
    assert!(page.beats_within(5_000), "a hidden tab still runs");
    f.idle(3);
    let blockers = f.service.tab_residency_blockers(&tab);
    assert!(matches!(f.state(&tab), TabResidency::Frozen { .. }), "{:?} {blockers:?}", f.state(&tab));
    assert!(!page.beats_within(3_000), "a frozen page runs no script");

    // A command reaches a frozen page: the engine sets it running first.
    f.service.capture_screenshot(&tab).expect("capture the frozen tab");
    assert!(page.beats_within(5_000), "the page runs again");

    f.idle(17);
    let blockers = f.service.tab_residency_blockers(&tab);
    assert!(f.state(&tab).is_hibernated(), "{:?} {blockers:?}", f.state(&tab));
    assert!(!page.beats_within(2_000));
    assert!(f.service.tab_scheduling(&tab).is_err(), "the engine has no such page any more");
    let kept = f.service.get_state(&f.ws).tabs.into_iter().find(|t| t.id == tab).expect("the tab stays");
    assert_eq!((kept.url, kept.title.as_str()), (page.url(), "Residency fixture"));

    let loads = page.loads.load(Ordering::SeqCst);
    f.service.present_tab(&f.ws, &tab, true, None, None);
    f.sweep();
    assert_eq!(f.state(&tab), TabResidency::Active);
    assert!(page.beats_within(10_000), "the page is back");
    assert_eq!(page.loads.load(Ordering::SeqCst), loads + 1);
    let engine = f.service.tab_scheduling(&tab).expect("engine scheduling");
    assert_eq!((engine.hidden, engine.frozen), (false, false));
    let shown = aiden_e2e::Stopwatch::start();
    while f.service.latest_frame(&tab).is_none() {
        assert!(!shown.passed(Duration::from_secs(10)), "a page that is back paints");
        aiden_e2e::pause(Duration::from_millis(20));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn typed_text_keeps_a_frozen_page_open() {
    let page = Page::serve();
    let f = Fixture::launch();
    let tab = f.open_hidden(&page.url());
    f.service.send_key(&tab, "down", "a", Some("a"), 0).expect("type into the page");
    f.idle(40);
    assert!(matches!(f.state(&tab), TabResidency::Frozen { .. }), "{:?}", f.state(&tab));
    assert_eq!(f.service.tab_residency_blockers(&tab), [ResidencyBlocker::TypedText]);
}

#[cfg(target_os = "macos")]
#[test]
fn an_icon_that_never_came_does_not_wake_its_hibernated_tab() {
    let page = Page::serve();
    page.icon_held.store(true, Ordering::SeqCst);
    let mut f = Fixture::launch();
    let tab = f.open_hidden(&page.url());
    let icon = format!("http://127.0.0.1:{}/icon.png", page.port);
    f.run_app(2_000);
    assert!(page.icons.load(Ordering::SeqCst) > 0, "the icon is being loaded");
    f.idle(20);
    assert!(f.state(&tab).is_hibernated(), "{:?} {:?}", f.state(&tab), f.service.tab_residency_blockers(&tab));

    // The app's request ended with the page, and it may ask again after half a second.
    f.run_app(3_000);
    assert!(f.state(&tab).is_hibernated(), "{:?}", f.state(&tab));
    assert_eq!(page.loads.load(Ordering::SeqCst), 1, "the page was not opened again");
    assert!(!f.app.state().browser.favicons.failed(&icon), "nor does the icon count as failed");

    page.icon_held.store(false, Ordering::SeqCst);
    f.service.present_tab(&f.ws, &tab, true, None, None);
    f.sweep();
    f.run_app(3_000);
    assert_eq!(page.loads.load(Ordering::SeqCst), 2);
    assert!(f.app.state().browser.favicons.image(&icon).is_some(), "the page that is back brings its icon");
}

/// A page runs again for any request that reaches into it, and nobody would freeze it anew.
#[cfg(target_os = "macos")]
#[test]
fn a_frozen_tab_stays_frozen_and_loads_its_icon_when_it_is_shown() {
    let page = Page::serve();
    let mut f = Fixture::launch();
    let tab = f.open_hidden(&page.url());
    let icon = format!("http://127.0.0.1:{}/icon.png", page.port);
    f.idle(3);
    assert!(matches!(f.state(&tab), TabResidency::Frozen { .. }), "{:?}", f.state(&tab));
    f.run_app(1_000);
    let named = f.service.get_state(&f.ws).tabs.into_iter().find(|t| t.id == tab).and_then(|t| t.favicon);
    assert_eq!(named.as_ref(), Some(&icon), "the page named its icon before it froze");
    assert!(!page.beats_within(3_000), "the page still runs no script");
    assert!(f.app.state().browser.favicons.image(&icon).is_none());

    f.service.present_tab(&f.ws, &tab, true, None, None);
    // The sweep that sees it again is at most a second away.
    f.clock.advance(1_000);
    f.sweep();
    f.run_app(3_000);
    assert!(f.app.state().browser.favicons.image(&icon).is_some(), "the shown tab loads its icon");
}
