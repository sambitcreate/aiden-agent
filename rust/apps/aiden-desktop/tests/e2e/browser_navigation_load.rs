//! Rust-only (the TS cases are unit tests of `loadBrowserUrl` in
//! `main/services/browser/navigation-load.test.ts`, ported in aiden-browser's parity suite): the
//! app's navigate command settles on the page's own load, decided by `BrowserLoadTracker` from the
//! bundled CEF engine's navigation events (`did-start-navigation`, `did-navigate`,
//! `did-navigate-in-page`, `did-fail-load`, `did-finish-load`, `did-stop-loading`), as
//! `service.ts` awaits `loadBrowserUrl(wc, url)`. Loopback pages only.

#![cfg(target_os = "macos")]

use std::io::{Read, Write};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_browser::engine::{BrowserEngine, NavigateOptions, NavigateReadiness, SidecarBrowserEngine};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::BrowserHost as _;
use aiden_feature_browser::host::BrowserPanelCommand;

fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(path.is_file(), "the real browser engine is missing at {}", path.display());
    path
}

/// `/a` and `/b` answer at once; `/slow` never answers (the socket stays open).
fn serve() -> (u16, Arc<Mutex<Vec<std::net::TcpStream>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let hung: Arc<Mutex<Vec<std::net::TcpStream>>> = Arc::default();
    let keep = Arc::clone(&hung);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
            let title = match path.as_str() {
                "/a" => "Page A",
                "/b" => "Page B",
                "/slow" => {
                    keep.lock().unwrap_or_else(PoisonError::into_inner).push(stream);
                    continue;
                }
                _ => "Other",
            };
            let body = format!("<!doctype html><title>{title}</title><p id=\"part\">{title}</p>");
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            drop(stream.write_all(response.as_bytes()));
        }
    });
    (port, hung)
}

struct Fixture {
    app: AppHarness,
    engine: Arc<SidecarBrowserEngine>,
    ws: String,
}

impl Fixture {
    fn launch() -> Self {
        let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
        app.finish_lm_studio_onboarding();
        app.resize((1280.0, 800.0));
        let engine = Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
        let installed: Arc<dyn BrowserEngine> = engine.clone();
        app.h.update(move |s, _| s.services.browser.set_engine_for_tests(installed));
        let ws = app.h.state().active_browser_workspace_id();
        Self { app, engine, ws }
    }

    fn service(&self) -> Arc<aiden_browser::engine::BrowserService> {
        Arc::clone(&self.app.h.state().services.browser)
    }

    fn title(&self, tab_id: &str) -> String {
        self.engine.latest_page_update(tab_id).map(|u| u.info.title).unwrap_or_default()
    }

    fn url(&self, tab_id: &str) -> String {
        self.engine.latest_page_update(tab_id).map(|u| u.info.url).unwrap_or_default()
    }

    fn wait(&mut self, what: &str, pred: impl Fn(&Self) -> bool) {
        let watch = aiden_e2e::Stopwatch::start();
        loop {
            let ws = self.ws.clone();
            self.app.h.update(move |s, _| {
                if let Some(state) = s.services.browser.apply_engine_page_updates(&ws) {
                    s.accept_browser_snapshot(state);
                }
            });
            if pred(self) {
                return;
            }
            assert!(!watch.passed(std::time::Duration::from_secs(20)), "timed out waiting for {what}");
            self.app.pump();
            std::thread::park_timeout(std::time::Duration::from_millis(15));
        }
    }

    /// The person's address-bar command opens `url` in a new tab; returns it once titled `title`.
    fn open(&mut self, url: &str, title: &str) -> String {
        self.app.h.update({
            let url = url.to_owned();
            move |s, tx| s.on_browser_command(BrowserPanelCommand::Create { url: Some(url), profile_id: None }, tx)
        });
        self.app.pump();
        let tab_id = self.app.h.state().visible_browser_state().active_tab_id.expect("the opened tab");
        let (id, title) = (tab_id.clone(), title.to_owned());
        self.wait("the page loads", move |f| f.title(&id) == title);
        tab_id
    }

    /// `await command(page, { action: "navigate", tabId, url, readiness })` (a person's command).
    fn navigate(&mut self, tab_id: &str, url: &str, readiness: NavigateReadiness) -> Result<(), String> {
        let out: Arc<Mutex<Option<Result<(), String>>>> = Arc::default();
        let (done, service, ws, tab, url) =
            (Arc::clone(&out), self.service(), self.ws.clone(), tab_id.to_owned(), url.to_owned());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
            let options = NavigateOptions { readiness, ..NavigateOptions::user() };
            let result = runtime.block_on(service.navigate_command(&ws, &tab, &url, options));
            *done.lock().unwrap_or_else(PoisonError::into_inner) = Some(result.map(drop));
        });
        let watched = Arc::clone(&out);
        self.wait("the navigate command settles", move |_| {
            watched.lock().unwrap_or_else(PoisonError::into_inner).is_some()
        });
        out.lock().unwrap_or_else(PoisonError::into_inner).take().expect("settled")
    }
}

/// A load that fails answers the command with Electron's own `loadURL` rejection text, built from
/// the engine's `did-fail-load` (`ERR_CONNECTION_REFUSED (-102) loading '<url>'`).
#[test]
fn a_failed_load_answers_the_navigate_command_with_its_load_error() {
    let (port, _hung) = serve();
    // A closed port outside the OS's ephemeral range (49152+) and the app's fixed ranges (41390+):
    // a freed ephemeral port can go to a parallel test's `bind(0)` server before this navigation.
    let closed = (38_000..39_000)
        .find(|port| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .expect("a free loopback port below the ephemeral range");
    let mut f = Fixture::launch();
    let tab = f.open(&format!("http://127.0.0.1:{port}/a"), "Page A");
    let target = format!("http://127.0.0.1:{closed}/");
    let error = f.navigate(&tab, &target, NavigateReadiness::Load).expect_err("the load fails");
    assert_eq!(error, format!("ERR_CONNECTION_REFUSED (-102) loading '{target}'"));
}

/// A fragment navigation is a same-document navigation: it settles on `did-navigate-in-page`.
#[test]
fn a_same_document_navigation_settles_on_its_in_page_navigation() {
    let (port, _hung) = serve();
    let mut f = Fixture::launch();
    let page = format!("http://127.0.0.1:{port}/a");
    let tab = f.open(&page, "Page A");
    f.navigate(&tab, &format!("{page}#part"), NavigateReadiness::Load).expect("the in-page navigation settles");
    let id = tab.clone();
    f.wait("the address shows the fragment", move |f| f.url(&id).ends_with("#part"));
    assert_eq!(f.title(&tab), "Page A", "the document stays");
}

/// A navigation that replaces a page still loading settles on its own page: the replaced page's
/// abort (`ERR_ABORTED`) and finish belong to that page, not to this load.
#[test]
fn a_navigation_replacing_a_loading_page_settles_on_its_own_load() {
    let (port, hung) = serve();
    let mut f = Fixture::launch();
    let tab = f.open(&format!("http://127.0.0.1:{port}/a"), "Page A");
    f.navigate(&tab, &format!("http://127.0.0.1:{port}/slow"), NavigateReadiness::None)
        .expect("a readiness-none navigate answers once started");
    let pending = Arc::clone(&hung);
    f.wait("the slow page is requested", move |_| !pending.lock().unwrap_or_else(PoisonError::into_inner).is_empty());
    f.navigate(&tab, &format!("http://127.0.0.1:{port}/b"), NavigateReadiness::Load)
        .expect("the replacing load settles on its own page");
    let id = tab.clone();
    f.wait("the new page shows", move |f| f.title(&id) == "Page B");
}
