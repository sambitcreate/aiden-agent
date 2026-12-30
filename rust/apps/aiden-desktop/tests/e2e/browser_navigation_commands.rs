//! port-of: tests/e2e/browser-lifecycle.spec.ts
//!
//! The navigate command's lifecycle and native crash recovery through the desktop app, against
//! the bundled CEF engine (`SidecarBrowserEngine::with_binary`, ephemeral profile) and loopback
//! pages this file serves.
//!
//! - TS's `command(page, { action: "navigate", ... })` is a person's `browser:command`: the app's
//!   queued navigate command (`BrowserService::navigate_command` with the user source, TS
//!   `tab.queue.run(..., "user")`), with the command's `readiness` and `timeoutMs`. The Browser
//!   panel's address bar sends the same command (`BrowserPanelCommand::Navigate`).
//! - TS's physical input (`before-mouse-event` on the guest) is the person's own input in the page.
//!   The windowless CEF engine receives every input event from the app, so here it is a pointer
//!   press on the Browser panel's live page surface, which the panel turns into
//!   `BrowserPanelCommand::Mouse` and the app sends to the page.
//! - TS's `installNativeCrashProbe` wraps `guest.emit`, `reload` and `loadURL`. Here the engine runs
//!   with its test-only control surface (`SidecarBrowserEngine::with_test_hooks`; the desktop app
//!   never starts it, and the engine refuses `test_*` methods without it): `crash()` holds the
//!   tab's `render-process-gone` notification and kills its renderer, `deliver()` emits the held
//!   notification with the guest's state at that moment and reports whether the app scheduled a
//!   recovery, and `fire()` runs the due recovery timers on the app's injected crash clock and
//!   counts the `loadURL` / `reload` calls the engine received meanwhile.
//! - TS's stubbed `guest.loadURL = () => new Promise(() => {})` is the engine's `test_hold_load`
//!   (the next navigate starts no load and never answers; optionally it reports the stub's
//!   synthetic `did-start-navigation`). TS's held command deadline (`setTimeout(…, 12345)`) is
//!   `BrowserService::hold_command_deadline(12345)`.

#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use aiden_browser::engine::{BrowserEngine, NavigateOptions, NavigateReadiness, SidecarBrowserEngine};
use aiden_core::FakeClock;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::BROWSER_VIEWPORT_SLOT_KEY;
use aiden_feature_browser::BrowserHost as _;
use aiden_feature_browser::host::BrowserPanelCommand;
use serde_json::{Value, json};

fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine --release`",
        path.display()
    );
    path
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the loopback server does with one request.
enum Reply {
    /// `200 text/html` with `<title>{0}</title>` (or the given full document).
    Title(String),
    Html(String),
    /// A bodyless status (204, 205, 404) or a redirect.
    Status(u16),
    Redirect(&'static str),
    /// `response.destroy()`: the connection drops with no response.
    Destroy,
    /// Never answered (TS returns without responding); the socket stays open.
    Hang,
    /// Answered with the inner reply once the test releases `key` (`releaseFailure()`).
    Held(&'static str, Box<Reply>),
}

type Route = Box<dyn Fn(&str, u32) -> Reply + Send + Sync>;

#[derive(Default)]
struct ServerState {
    requests: HashMap<String, u32>,
    released: Vec<&'static str>,
    held: Vec<&'static str>,
    hung: Vec<std::net::TcpStream>,
}

/// TS's `createServer(...)`: `route(path, nth request of that path)` decides each reply.
#[derive(Clone)]
struct Server {
    base: String,
    state: Arc<(Mutex<ServerState>, Condvar)>,
}

impl Server {
    fn start(route: impl Fn(&str, u32) -> Reply + Send + Sync + 'static) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let state: Arc<(Mutex<ServerState>, Condvar)> = Arc::default();
        let (shared, route): (_, Arc<Route>) = (Arc::clone(&state), Arc::new(Box::new(route)));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let (shared, route) = (Arc::clone(&shared), Arc::clone(&route));
                std::thread::spawn(move || serve(stream, &shared, &route));
            }
        });
        Self { base: format!("http://127.0.0.1:{port}"), state }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn requests(&self, path: &str) -> u32 {
        lock(&self.state.0).requests.get(path).copied().unwrap_or(0)
    }

    /// Whether a request is waiting on `key` (`Boolean(releaseFailure)`).
    fn holding(&self, key: &str) -> bool {
        lock(&self.state.0).held.contains(&key)
    }

    /// `releaseFailure()` / `finish()`: answer the requests held on `key`, and later ones at once.
    fn release(&self, key: &'static str) {
        lock(&self.state.0).released.push(key);
        self.state.1.notify_all();
    }
}

fn serve(mut stream: std::net::TcpStream, shared: &(Mutex<ServerState>, Condvar), route: &Route) {
    use std::io::{Read, Write};
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).unwrap_or(0);
    let request = String::from_utf8_lossy(&buf[..n]).into_owned();
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let nth = {
        let (state, ready) = shared;
        let mut state = lock(state);
        let count = state.requests.entry(path.clone()).or_default();
        *count += 1;
        let nth = *count;
        ready.notify_all();
        nth
    };
    let mut reply = route(&path, nth);
    if let Reply::Held(key, inner) = reply {
        let (state, ready) = shared;
        let mut guard = lock(state);
        guard.held.push(key);
        while !guard.released.contains(&key) {
            guard = ready.wait(guard).unwrap_or_else(PoisonError::into_inner);
        }
        reply = *inner;
    }
    let head = |status: &str, extra: &str, body: &str| {
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n{extra}\r\n{body}",
            body.len()
        )
    };
    let response = match reply {
        Reply::Title(title) => head("200 OK", "", &format!("<!doctype html><title>{title}</title>")),
        Reply::Html(body) => head("200 OK", "", &body),
        Reply::Status(code) => {
            let reason = match code {
                204 => "No Content",
                205 => "Reset Content",
                _ => "Not Found",
            };
            format!("HTTP/1.1 {code} {reason}\r\nconnection: close\r\ncontent-length: 0\r\n\r\n")
        }
        Reply::Redirect(location) => {
            format!("HTTP/1.1 302 Found\r\nlocation: {location}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
        }
        Reply::Destroy => {
            drop(stream.shutdown(std::net::Shutdown::Both));
            return;
        }
        Reply::Hang => {
            lock(&shared.0).hung.push(stream);
            return;
        }
        Reply::Held(..) => unreachable!("released above"),
    };
    drop(stream.write_all(response.as_bytes()));
}

/// A person's navigate command running on its own thread: its outcome once settled.
type Pending = Arc<Mutex<Option<Result<(), String>>>>;

/// The app with the hooked engine and the injected crash clock (`installNativeCrashProbe`).
struct Fixture {
    app: AppHarness,
    engine: Arc<SidecarBrowserEngine>,
    clock: FakeClock,
    ws: String,
}

impl Fixture {
    fn launch() -> Self {
        let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
        app.finish_lm_studio_onboarding();
        app.resize((1280.0, 800.0));
        let engine =
            Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral().with_test_hooks());
        let clock = FakeClock::new(1_000_000);
        let (installed, timers): (Arc<dyn BrowserEngine>, Arc<dyn aiden_core::Clock>) =
            (engine.clone(), Arc::new(clock.clone()));
        app.h.update(move |s, _| {
            s.services.browser.set_engine_for_tests(installed);
            s.services.browser.set_crash_recovery_clock(timers);
        });
        let ws = app.h.state().active_browser_workspace_id();
        Self { app, engine, clock, ws }
    }

    fn service(&self) -> Arc<aiden_browser::engine::BrowserService> {
        Arc::clone(&self.app.h.state().services.browser)
    }

    fn command(&mut self, input: BrowserPanelCommand) {
        self.app.h.update(move |s, tx| s.on_browser_command(input, tx));
        self.app.pump();
    }

    /// `command(page, { action: "create", url })`, once the page shows `title`.
    fn open(&mut self, url: &str, title: &str) -> String {
        self.command(BrowserPanelCommand::Create { url: Some(url.to_owned()), profile_id: None });
        let tab_id = self.app.h.state().visible_browser_state().active_tab_id.expect("the opened tab");
        let (id, title) = (tab_id.clone(), title.to_owned());
        // The command answers before the engine has the tab's page.
        self.wait("the page opens", |f| !f.app.h.state().services.browser.tab_opening(&id));
        self.wait("the page loads", move |f| {
            let native = f.native(&id);
            f.title(&id) == title && native["loading"] == json!(false) && native["crashed"] == json!(false)
        });
        tab_id
    }

    fn hook(&self, method: &str, params: Value) -> Value {
        self.engine.test_hook(method, params).unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    /// `{ crashed: isCrashed(), loading: isLoadingMainFrame(), live: getOSProcessId() > 0, url }`.
    fn native(&self, tab_id: &str) -> Value {
        self.hook("test_native", json!({ "tabId": tab_id }))
    }

    /// `guest.getTitle()`.
    fn title(&self, tab_id: &str) -> String {
        self.engine.latest_page_update(tab_id).map(|u| u.info.title).unwrap_or_default()
    }

    fn tab(&self, tab_id: &str) -> aiden_browser::types::BrowserTab {
        self.service().get_state(&self.ws).tabs.into_iter().find(|t| t.id == tab_id).expect("the tab")
    }

    /// Fold the engine's events into the app (its browser tick) and pump a frame.
    fn fold(&mut self) {
        let ws = self.ws.clone();
        self.app.h.update(move |s, _| {
            if let Some(state) = s.services.browser.apply_engine_page_updates(&ws) {
                s.accept_browser_snapshot(state);
            }
        });
    }

    fn wait(&mut self, what: &str, pred: impl Fn(&Self) -> bool) {
        let watch = aiden_e2e::Stopwatch::start();
        loop {
            self.fold();
            if pred(self) {
                return;
            }
            assert!(!watch.passed(std::time::Duration::from_secs(20)), "timed out waiting for {what}");
            self.app.pump();
            std::thread::park_timeout(std::time::Duration::from_millis(15));
        }
    }

    /// `command(page, { action: "navigate", tabId, url, readiness, timeoutMs })`, started now.
    fn start_navigate(
        &self,
        tab_id: &str,
        url: &str,
        readiness: NavigateReadiness,
        timeout_ms: Option<u64>,
    ) -> Pending {
        let pending: Pending = Arc::default();
        let (out, service, ws, tab, url) =
            (Arc::clone(&pending), self.service(), self.ws.clone(), tab_id.to_owned(), url.to_owned());
        let started = Arc::new(AtomicBool::new(false));
        let entered = Arc::clone(&started);
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("command runtime");
            let result = runtime.block_on(async {
                let options = NavigateOptions { readiness, timeout_ms, ..NavigateOptions::user() };
                let command = service.navigate_command(&ws, &tab, &url, options);
                entered.store(true, Ordering::SeqCst);
                command.await
            });
            *lock(&out) = Some(result.map(drop));
        });
        while !started.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        pending
    }

    fn settle(&mut self, pending: &Pending) -> Result<(), String> {
        let watched = Arc::clone(pending);
        self.wait("the navigate command settles", move |_| lock(&watched).is_some());
        lock(pending).take().expect("settled")
    }

    /// `await command(page, { action: "navigate", ... })`.
    fn navigate(
        &mut self,
        tab_id: &str,
        url: &str,
        readiness: NavigateReadiness,
        timeout_ms: Option<u64>,
    ) -> Result<(), String> {
        let pending = self.start_navigate(tab_id, url, readiness, timeout_ms);
        self.settle(&pending)
    }

    /// `__nativeCrashProbe.crash()`: hold the tab's `render-process-gone`, crash its renderer
    /// (`forcefullyCrashRenderer`) and wait for the notification to arrive at the hold.
    fn crash(&mut self, tab_id: &str) {
        self.crash_with(tab_id, "kill_renderers", json!({}));
    }

    /// `crash()` through the page's own DevTools agent (`Page.crash`), which crashes only this
    /// tab's renderer even while another tab shares the engine.
    fn crash_page(&mut self, tab_id: &str) {
        self.crash_with(tab_id, "cdp", json!({ "method": "Page.crash" }));
    }

    fn crash_with(&mut self, tab_id: &str, action: &str, params: Value) {
        self.hook("test_hold_nav", json!({ "tabId": tab_id, "kinds": ["gone"] }));
        self.engine.interact(tab_id, action, params).expect("crash the renderer");
        let id = tab_id.to_owned();
        self.wait("the crash notification arrives", move |f| {
            f.hook("test_held_nav", json!({ "tabId": id }))["held"].as_u64() == Some(1)
        });
    }

    /// `__nativeCrashProbe.deliver()`: the guest's state when the held crash is emitted, and the
    /// recovery timers the app scheduled for it.
    fn deliver(&mut self, tab_id: &str) -> Value {
        let native = self.hook("test_release_nav", json!({ "tabId": tab_id }));
        assert_eq!(native["delivered"], json!(1), "one held crash notification");
        // The engine wrote the notification before its reply, so the app has it now.
        self.fold();
        let timers = u32::from(self.service().crash_recovery_scheduled(tab_id));
        json!({ "crashed": native["crashed"], "loading": native["loading"], "timers": timers })
    }

    /// `__nativeCrashProbe.fire()`: run the scheduled recovery timers; the `loadURL` and `reload`
    /// calls the page received while they ran.
    fn fire(&mut self, tab_id: &str) -> u64 {
        let calls = |f: &Self| {
            let counts = f.hook("test_counts", json!({ "tabId": tab_id }));
            counts["navigates"].as_u64().unwrap_or(0) + counts["reloads"].as_u64().unwrap_or(0)
        };
        let before = calls(self);
        self.clock.advance(5_000);
        let ws = self.ws.clone();
        self.app.h.update(move |s, _| {
            if let Some(state) = s.services.browser.run_crash_recovery(&ws) {
                s.accept_browser_snapshot(state);
            }
        });
        calls(self) - before
    }

    fn counts(&self, tab_id: &str) -> Value {
        self.hook("test_counts", json!({ "tabId": tab_id }))
    }

    /// The probe's recorded `did-stop-loading` / `render-process-gone` / `did-fail-load`.
    fn events(&self, tab_id: &str) -> Vec<Value> {
        self.hook("test_nav_log", json!({ "tabId": tab_id }))["events"].as_array().cloned().unwrap_or_default()
    }

    /// `guest.executeJavaScript(code, true)`: a user-gesture evaluation in the page.
    fn page_script(&self, tab_id: &str, code: &str) {
        drop(self.engine.interact(
            tab_id,
            "cdp",
            json!({ "method": "Runtime.evaluate", "params": { "expression": code, "userGesture": true } }),
        ));
    }

    fn close(mut self) {
        let tabs: Vec<String> = self.service().get_state(&self.ws).tabs.into_iter().map(|t| t.id).collect();
        for tab_id in tabs {
            self.command(BrowserPanelCommand::Close { tab_id });
        }
        self.engine.shutdown();
    }
}

fn timed_out(result: &Result<(), String>) -> bool {
    result.as_ref().err().is_some_and(|e| e.contains("Browser action timed out"))
}

fn tab_in(app: &AppHarness, tab_id: &str) -> Option<aiden_browser::types::BrowserTab> {
    let ws = app.h.state().active_browser_workspace_id();
    app.h.state().services.browser.get_state(&ws).tabs.into_iter().find(|t| t.id == tab_id)
}

/// ts: a physical click during the person's pending navigation does not interrupt it
#[test]
fn a_physical_click_during_the_person_s_pending_navigation_does_not_interrupt_it() {
    let server = Server::start(|path, _| {
        if path == "/held" {
            return Reply::Held("held", Box::new(Reply::Title("Navigation finished".to_owned())));
        }
        Reply::Title("Navigation start".to_owned())
    });
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.resize((1280.0, 800.0));
    let engine = Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    let shutdown = Arc::clone(&engine);
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app.click_role("button", "Show Environment");
    let surface = app.role("complementary", "Environment work surface").expect("Environment work surface");
    let browser = app
        .within(&surface.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Browser"))
        .expect("Browser launcher");
    app.h.click_node(&browser);
    app.pump();
    let start = server.url("/start");
    app.h.update(move |s, tx| {
        s.on_browser_command(BrowserPanelCommand::Create { url: Some(start), profile_id: None }, tx);
    });
    app.pump();
    let tab_id = app.h.state().visible_browser_state().active_tab_id.expect("the opened tab");
    app.wait_until("the start page", |a| {
        tab_in(a, &tab_id).is_some_and(|t| t.title == "Navigation start" && !t.loading)
    });
    app.wait_until("the tab is visible", |a| tab_in(a, &tab_id).and_then(|t| t.visible) == Some(true));

    // The person's own navigate, from the Browser panel.
    let (id, held) = (tab_id.clone(), server.url("/held"));
    app.h.update(move |s, tx| s.on_browser_command(BrowserPanelCommand::Navigate { tab_id: id, url: held }, tx));
    app.pump();
    app.wait_until("the held page is requested", |_| server.holding("held"));

    // An unmatched physical click: the pointer's hover, press and release over the live page
    // surface, as the Browser panel hands them to the app (`BrowserPanelCommand::Mouse`). They go
    // through `BrowserService::send_mouse`, whose human-input listener (`interruptForHumanInput`)
    // cancels only agent work. (The old page itself takes no input or DevTools calls while
    // Chromium holds the pending navigation, so the press is observed at the service.)
    let service = Arc::clone(&app.h.state().services.browser);
    let queue = service.action_queue(&tab_id);
    let (epoch, signal) = (queue.epoch(), queue.active_signal().expect("the person's navigation is running"));
    let surface = app
        .h
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(BROWSER_VIEWPORT_SLOT_KEY) && !e.inert)
        .expect("the live page surface");
    let (x, y) = (surface.rect[2] / 2.0, surface.rect[3] / 2.0);
    for kind in ["move", "down", "up"] {
        let (id, kind) = (tab_id.clone(), kind.to_owned());
        app.h.update(move |s, tx| {
            s.on_browser_command(
                BrowserPanelCommand::Mouse {
                    tab_id: id,
                    clicks: i32::from(kind != "move"),
                    kind,
                    x,
                    y,
                    button: 0,
                    mods: 0,
                },
                tx,
            );
        });
        app.pump();
    }
    assert_eq!(queue.epoch(), epoch, "the click did not interrupt the person's navigation");
    assert!(!signal.is_cancelled(), "the person's navigation signal stays live");
    assert_eq!(tab_in(&app, &tab_id).map(|t| t.title).as_deref(), Some("Navigation start"), "still pending");

    server.release("held");
    app.wait_until("the navigation settles", |a| {
        service.action_queue(&tab_id).active_signal().is_none()
            && tab_in(a, &tab_id).is_some_and(|t| t.title == "Navigation finished" && !t.loading)
    });
    // `expect(await navigation).toBe("finished")`: the command resolves with no error.
    assert!(
        !app.try_wait_until(500, &|a| a.h.state().browser.ui.error.is_some()),
        "the person's navigation finished: {:?}",
        app.h.state().browser.ui.error
    );
    let title = app.h.state().services.browser.engine().interact(
        &tab_id,
        "evaluate",
        json!({ "expression": "document.title" }),
    );
    assert_eq!(title.ok().map(|v| v["value"].clone()), Some(json!("Navigation finished")));
    assert_eq!(tab_in(&app, &tab_id).map(|t| t.url), Some(server.url("/held")));

    let id = tab_id.clone();
    app.h.update(move |s, tx| s.on_browser_command(BrowserPanelCommand::Close { tab_id: id }, tx));
    shutdown.shutdown();
}

fn queued_native_crash_after_replacement_navigation(delivery: &str) {
    let stall_resource = Arc::new(AtomicBool::new(true));
    let stall = Arc::clone(&stall_resource);
    let server = Server::start(move |path, nth| match path {
        "/resource" if stall.load(Ordering::SeqCst) => Reply::Hang,
        "/loading" => Reply::Html("<!doctype html><title>Loading document</title><img src=\"/resource\">".to_owned()),
        "/next" if nth == 1 => Reply::Held("next", Box::new(Reply::Title("Next document".to_owned()))),
        "/next" => Reply::Title("Next document".to_owned()),
        _ => Reply::Title("Original document".to_owned()),
    });
    let mut f = Fixture::launch();
    let tab = f.open(&server.url("/start"), "Original document");
    f.crash(&tab);
    f.navigate(&tab, &server.url("/next"), NavigateReadiness::None, None).expect("navigate");
    f.wait("the replacement is requested", |_| server.holding("next"));
    let next = server.url("/next");
    if delivery == "committed" {
        server.release("next");
        f.wait("the replacement commits", |f| {
            let native = f.native(&tab);
            native["url"] == json!(next) && native["loading"] == json!(false) && f.title(&tab) == "Next document"
        });
    }
    let late = f.deliver(&tab);
    assert_eq!(
        (&late["loading"], &late["timers"]),
        (&json!(delivery == "pending"), &json!(0)),
        "Native state at {delivery} delivery: {late}"
    );
    if delivery == "pending" {
        server.release("next");
    }
    f.wait("the replacement shows", |f| f.native(&tab)["url"] == json!(next) && f.title(&tab) == "Next document");
    assert_eq!(f.fire(&tab), 0);
    // Also cover a genuine crash after commit while subresources still load.
    let (current_url, current_title) = if delivery == "committed" {
        (server.url("/loading"), "Loading document")
    } else {
        (next.clone(), "Next document")
    };
    if delivery == "committed" {
        f.navigate(&tab, &current_url, NavigateReadiness::None, None).expect("navigate");
        f.wait("the loading document commits", |f| {
            let native = f.native(&tab);
            native["url"] == json!(current_url) && native["loading"] == json!(true) && f.title(&tab) == current_title
        });
    }
    // A fresh crash of the current document still owns one working retry.
    f.crash(&tab);
    assert_eq!(f.deliver(&tab), json!({ "crashed": true, "loading": false, "timers": 1 }));
    stall_resource.store(false, Ordering::SeqCst);
    assert_eq!(f.fire(&tab), 1);
    f.wait("the current document recovers", |f| {
        let native = f.native(&tab);
        native["crashed"] == json!(false)
            && native["loading"] == json!(false)
            && native["url"] == json!(current_url)
            && f.title(&tab) == current_title
    });
    f.close();
}

/// ts: queued native crash after ${delivery} replacement navigation cannot schedule a stale reload
#[test]
fn queued_native_crash_after_pending_replacement_navigation_cannot_schedule_a_stale_reload() {
    queued_native_crash_after_replacement_navigation("pending");
}

/// ts: queued native crash after ${delivery} replacement navigation cannot schedule a stale reload
#[test]
fn queued_native_crash_after_committed_replacement_navigation_cannot_schedule_a_stale_reload() {
    queued_native_crash_after_replacement_navigation("committed");
}

fn current_native_crash_during_a_held_main_frame_response(boundary: &str) {
    let hold = Arc::new(AtomicBool::new(true));
    let holding = Arc::clone(&hold);
    let server = Server::start(move |path, _| {
        if path == "/held" && holding.load(Ordering::SeqCst) {
            return Reply::Hang;
        }
        Reply::Title("Recovered document".to_owned())
    });
    let mut f = Fixture::launch();
    let tab = f.open(&server.url("/start"), "Recovered document");
    let held = server.url("/held");
    f.navigate(&tab, &held, NavigateReadiness::None, None).expect("navigate");
    f.wait("the held request", |_| server.requests("/held") == 1);
    if boundary == "same-url-replacement" {
        // Cancel the first request with another navigation to the same URL. The old request error
        // cannot abandon the new navigation's target.
        f.navigate(&tab, &held, NavigateReadiness::None, None).expect("navigate");
        f.wait("the second held request", |_| server.requests("/held") == 2);
    }
    if boundary == "global-stop" {
        // Chromium's racy frame-tree stop boundary with a real uncommitted main-frame request and a
        // live renderer: only the global notification's loading snapshot is controlled.
        let native = f.native(&tab);
        assert!(native["crashed"] == json!(false) && native["live"] == json!(true), "a live committed renderer");
        f.hook("test_emit_nav", json!({ "tabId": tab, "kind": "stop", "fields": { "loading": false } }));
    }
    f.crash(&tab);
    let crash = f.deliver(&tab);
    assert_eq!((&crash["crashed"], &crash["timers"]), (&json!(true), &json!(1)), "{crash}");
    let events = f.events(&tab);
    assert!(
        events.iter().any(|e| e["event"] == json!("stop") && e["live"] == json!(false)),
        "native crash event order: {events:?}"
    );

    let crashed = f.tab(&tab);
    assert_eq!(
        (crashed.crashed, crashed.loading, crashed.error.as_deref()),
        (true, false, Some("The page crashed. Restoring it…"))
    );
    hold.store(false, Ordering::SeqCst);
    assert_eq!(f.fire(&tab), 1);
    f.wait("the held target recovers", |f| {
        let native = f.native(&tab);
        native["crashed"] == json!(false)
            && native["loading"] == json!(false)
            && native["url"] == json!(held)
            && f.title(&tab) == "Recovered document"
    });
    assert_eq!(f.native(&tab)["url"], json!(held));
    f.close();
}

/// ts: current native crash during a subsequent held main-frame response still recovers${boundary === "global-stop" ? " after an unrelated global stop" : boundary === "same-url-replacement" ? " after a same-URL replacement" : ""}
#[test]
fn current_native_crash_during_a_subsequent_held_main_frame_response_still_recovers() {
    current_native_crash_during_a_held_main_frame_response("ordinary");
}

/// ts: current native crash during a subsequent held main-frame response still recovers${boundary === "global-stop" ? " after an unrelated global stop" : boundary === "same-url-replacement" ? " after a same-URL replacement" : ""}
#[test]
fn current_native_crash_during_a_subsequent_held_main_frame_response_still_recovers_after_an_unrelated_global_stop() {
    current_native_crash_during_a_held_main_frame_response("global-stop");
}

/// ts: current native crash during a subsequent held main-frame response still recovers${boundary === "global-stop" ? " after an unrelated global stop" : boundary === "same-url-replacement" ? " after a same-URL replacement" : ""}
#[test]
fn current_native_crash_during_a_subsequent_held_main_frame_response_still_recovers_after_a_same_url_replacement() {
    current_native_crash_during_a_held_main_frame_response("same-url-replacement");
}

fn native_crash_preserves_the_correct_recovery_document(scenario: &'static str) {
    let server = Server::start(move |path, _| match path {
        "/replacement" => {
            let fail = if scenario.ends_with("network-error") {
                Reply::Destroy
            } else {
                Reply::Status(if scenario == "current-after-reset" { 205 } else { 204 })
            };
            Reply::Held("failure", Box::new(fail))
        }
        _ => Reply::Title("Original page".to_owned()),
    });
    let mut f = Fixture::launch();
    let original = server.url("/original");
    let tab = f.open(&original, "Original page");
    let later_crash = scenario.starts_with("current-");
    let abandoned_abort = scenario == "queued-before-abort" || scenario == "queued-after-abort";
    if !later_crash {
        f.crash(&tab);
    }
    f.navigate(&tab, &server.url("/replacement"), NavigateReadiness::None, None).expect("navigate");
    f.wait("the replacement is requested", |_| server.holding("failure"));
    if scenario == "current-after-stop" {
        f.command(BrowserPanelCommand::Stop { tab_id: tab.clone() });
    }
    if scenario.starts_with("queued-before-") {
        let delivered = f.deliver(&tab);
        assert_eq!((&delivered["loading"], &delivered["timers"]), (&json!(true), &json!(0)), "{delivered}");
    }
    if abandoned_abort {
        // The 204 can arrive before Chromium launched the renderer that replaces the crashed one,
        // so the process reads as gone; hold that until the navigation ends.
        f.hook("test_force_dead", json!({ "tabId": tab, "dead": true }));
    }
    server.release("failure");
    f.wait("the replacement stops", |f| f.events(&tab).iter().any(|e| e["event"] == json!("stop")));
    f.wait("the page stops loading", |f| f.native(&tab)["loading"] == json!(false));
    f.hook("test_force_dead", json!({ "tabId": tab, "dead": false }));
    // Native terminal navigation recreates a live renderer even when no normal document commits
    // (204), or commits an error page (connection reset).
    f.wait("a live renderer", |f| {
        let native = f.native(&tab);
        native["crashed"] == json!(false) && native["loading"] == json!(false) && native["live"] == json!(true)
    });
    let events = f.events(&tab);
    assert!(
        events
            .iter()
            .any(|e| e["event"] == json!("stop") && e["crashed"] == json!(false) && e["loading"] == json!(false)),
        "{events:?}"
    );
    if later_crash {
        assert_eq!(f.native(&tab)["url"], json!(original));
        f.crash(&tab);
    } else if scenario.ends_with("network-error") {
        assert!(events.iter().any(|e| e["event"] == json!("fail")), "{events:?}");
    }
    if !scenario.starts_with("queued-before-") {
        assert_eq!(
            f.deliver(&tab),
            json!({ "crashed": later_crash, "loading": false, "timers": u32::from(later_crash) })
        );
    }
    assert_eq!(f.fire(&tab), u64::from(later_crash));
    if abandoned_abort {
        // The 204 kept /original, so a later genuine crash restores it rather than retrying the
        // abandoned replacement.
        assert_eq!((server.requests("/original"), server.requests("/replacement")), (1, 1));
        f.crash(&tab);
        assert_eq!(f.deliver(&tab), json!({ "crashed": true, "loading": false, "timers": 1 }));
        assert_eq!(f.fire(&tab), 1);
    }
    if later_crash || abandoned_abort {
        f.wait("a recovery request", |_| server.requests("/original") == 2 || server.requests("/replacement") == 2);
        assert_eq!((server.requests("/original"), server.requests("/replacement")), (2, 1));
        f.wait("the original document returns", |f| {
            let native = f.native(&tab);
            native["crashed"] == json!(false) && native["url"] == json!(original) && f.title(&tab) == "Original page"
        });
    } else {
        assert_eq!(server.requests("/original"), 1);
    }
    f.close();
}

/// ts: native crash ${scenario} preserves the correct recovery document
#[test]
fn native_crash_queued_before_abort_preserves_the_correct_recovery_document() {
    native_crash_preserves_the_correct_recovery_document("queued-before-abort");
}

/// ts: native crash ${scenario} preserves the correct recovery document
#[test]
fn native_crash_queued_before_network_error_preserves_the_correct_recovery_document() {
    native_crash_preserves_the_correct_recovery_document("queued-before-network-error");
}

/// ts: native crash ${scenario} preserves the correct recovery document
#[test]
fn native_crash_queued_after_abort_preserves_the_correct_recovery_document() {
    native_crash_preserves_the_correct_recovery_document("queued-after-abort");
}

/// ts: native crash ${scenario} preserves the correct recovery document
#[test]
fn native_crash_queued_after_network_error_preserves_the_correct_recovery_document() {
    native_crash_preserves_the_correct_recovery_document("queued-after-network-error");
}

/// ts: native crash ${scenario} preserves the correct recovery document
#[test]
fn native_crash_current_after_abort_preserves_the_correct_recovery_document() {
    native_crash_preserves_the_correct_recovery_document("current-after-abort");
}

/// ts: native crash ${scenario} preserves the correct recovery document
#[test]
fn native_crash_current_after_reset_preserves_the_correct_recovery_document() {
    native_crash_preserves_the_correct_recovery_document("current-after-reset");
}

/// ts: native crash ${scenario} preserves the correct recovery document
#[test]
fn native_crash_current_after_stop_preserves_the_correct_recovery_document() {
    native_crash_preserves_the_correct_recovery_document("current-after-stop");
}

fn local_abort_before_request_callbacks_abandons_its_crash_recovery_target(abort: &str) {
    let server = Server::start(|_, _| Reply::Title("Original local-abort document".to_owned()));
    let mut f = Fixture::launch();
    let url = server.url("/original");
    let tab = f.open(&url, "Original local-abort document");
    if abort == "expired-preview" {
        let dir = f.app.workspace_dir().to_path_buf();
        std::fs::write(dir.join("abort-preview.html"), "<!doctype html><title>Expiring preview</title>")
            .expect("write the preview");
        let ws = f.ws.clone();
        let opened = Arc::new(Mutex::new(None));
        let out = Arc::clone(&opened);
        f.app.h.update(move |s, tx| {
            *lock(&out) = Some(s.preview_workspace_file(&ws, "abort-preview.html", None, tx));
        });
        lock(&opened).take().expect("opened").expect("open_file");
        let preview_tab = f.app.h.state().visible_browser_state().active_tab_id.expect("the preview tab");
        assert_ne!(preview_tab, tab);
        let target = f.tab(&preview_tab).url;
        f.command(BrowserPanelCommand::Close { tab_id: preview_tab });
        // Drive the real local preview-admission failure before any request exists.
        f.hook(
            "test_emit_nav",
            json!({ "tabId": tab, "kind": "start", "fields": { "url": target, "renderer": false } }),
        );
        f.fold();
        let error = f.tab(&tab).error.unwrap_or_default();
        assert!(error.contains("preview expired"), "{error}");
    } else {
        // Hold native request admission at the documented pre-request boundary. The real command
        // deadline and local stop run without a request-error callback to clean up for them.
        f.hook("test_hold_load", json!({ "tabId": tab, "emitStart": true }));
        let result = f.navigate(&tab, &format!("{url}/abandoned"), NavigateReadiness::Load, Some(25));
        assert!(timed_out(&result), "{result:?}");
    }
    f.crash(&tab);
    let crash = f.deliver(&tab);
    assert_eq!((&crash["crashed"], &crash["timers"]), (&json!(true), &json!(1)), "{crash}");
    assert_eq!(f.fire(&tab), 1);
    f.wait("the original document returns", |f| {
        let native = f.native(&tab);
        native["crashed"] == json!(false) && native["loading"] == json!(false) && native["url"] == json!(url)
    });
    assert!(server.requests("/original") >= 2);
    f.close();
}

/// ts: local ${abort} before request callbacks abandons its crash recovery target
#[test]
fn local_timeout_before_request_callbacks_abandons_its_crash_recovery_target() {
    local_abort_before_request_callbacks_abandons_its_crash_recovery_target("timeout");
}

/// ts: local ${abort} before request callbacks abandons its crash recovery target
#[test]
fn local_expired_preview_before_request_callbacks_abandons_its_crash_recovery_target() {
    local_abort_before_request_callbacks_abandons_its_crash_recovery_target("expired-preview");
}

fn delayed_command_start_cannot_stop_a_newer_navigation(replacement: &str) {
    let server = Server::start(|path, nth| match path {
        "/held" if nth == 1 => Reply::Hang,
        "/held" => Reply::Title("Recovered newer target".to_owned()),
        _ => Reply::Title("Original document".to_owned()),
    });
    let mut f = Fixture::launch();
    let tab = f.open(&server.url("/original"), "Original document");
    let target = server.url("/held");
    let deadline = f.service().hold_command_deadline(12_345);
    // The command has no native start yet: its `loadURL` is held. A later independent native load
    // starts first, while the original command's deadline remains pending.
    f.hook("test_hold_load", json!({ "tabId": tab, "emitStart": false }));
    let same_url = replacement.starts_with("same-URL");
    let older_url = if same_url { target.clone() } else { server.url("/older") };
    let older = f.start_navigate(&tab, &older_url, NavigateReadiness::Load, Some(12_345));
    f.wait("the command's load is held", |f| f.hook("test_held_loads", json!({ "tabId": tab }))["held"] == json!(1));
    if replacement == "same-URL user" {
        f.navigate(&tab, &target, NavigateReadiness::None, None).expect("the newer navigate");
        f.wait("the newer request", |_| server.requests("/held") == 1);
    } else {
        let script = if replacement == "same-URL popup" {
            format!(
                "(() => {{ const a = document.createElement('a'); a.href = {}; a.target = '_blank'; document.body.append(a); a.click(); }})()",
                json!(target)
            )
        } else {
            format!("location.assign({})", json!(target))
        };
        f.page_script(&tab, &script);
        f.wait("the newer request", |_| server.requests("/held") == 1);
        f.wait("the command's deadline is armed", |_| deadline.armed());
        deadline.expire();
    }
    let result = f.settle(&older);
    if replacement == "same-URL user" {
        assert!(result.as_ref().err().is_some_and(|e| e.contains("interrupted")), "{result:?}");
    } else {
        assert!(timed_out(&result), "{result:?}");
    }
    assert_eq!(server.requests("/held"), 1);
    assert_eq!(f.counts(&tab)["stops"], json!(0), "the older command stops nothing");
    if replacement != "same-URL popup" {
        assert_eq!(f.native(&tab)["loading"], json!(true));
        f.crash(&tab);
        let crash = f.deliver(&tab);
        assert_eq!((&crash["crashed"], &crash["timers"]), (&json!(true), &json!(1)), "{crash}");
        assert_eq!(f.fire(&tab), 1);
        f.wait("the newer target recovers", |f| f.title(&tab) == "Recovered newer target");
        assert_eq!(server.requests("/held"), 2);
    } else {
        // The popup loads /held in its own tab; the original tab keeps its document, and its crash
        // restores that document, never the newer target.
        f.crash_page(&tab);
        let crash = f.deliver(&tab);
        assert_eq!((&crash["crashed"], &crash["timers"]), (&json!(true), &json!(1)), "{crash}");
        assert_eq!(f.fire(&tab), 1);
        f.wait("the original document recovers", |f| {
            f.native(&tab)["crashed"] == json!(false) && f.title(&tab) == "Original document"
        });
        assert_eq!(server.requests("/held"), 1);
    }
    f.close();
}

/// ts: delayed command start cannot stop a newer ${replacement} navigation
#[test]
fn delayed_command_start_cannot_stop_a_newer_different_url_renderer_navigation() {
    delayed_command_start_cannot_stop_a_newer_navigation("different-URL renderer");
}

/// ts: delayed command start cannot stop a newer ${replacement} navigation
#[test]
fn delayed_command_start_cannot_stop_a_newer_same_url_renderer_navigation() {
    delayed_command_start_cannot_stop_a_newer_navigation("same-URL renderer");
}

/// ts: delayed command start cannot stop a newer ${replacement} navigation
#[test]
fn delayed_command_start_cannot_stop_a_newer_same_url_popup_navigation() {
    delayed_command_start_cannot_stop_a_newer_navigation("same-URL popup");
}

/// ts: delayed command start cannot stop a newer ${replacement} navigation
#[test]
fn delayed_command_start_cannot_stop_a_newer_same_url_user_navigation() {
    delayed_command_start_cannot_stop_a_newer_navigation("same-URL user");
}

fn owned_native_navigation_timeout_still_stops_and_retires_its_target(navigation: &str) {
    let server = Server::start(|path, _| match path {
        "/redirect" => Reply::Redirect("/held"),
        "/held" => Reply::Hang,
        "/original" => Reply::Title("Original owned-timeout document".to_owned()),
        _ => Reply::Status(404),
    });
    let mut f = Fixture::launch();
    let original = server.url("/original");
    let tab = f.open(&original, "Original owned-timeout document");
    let deadline = f.service().hold_command_deadline(12_345);
    if navigation == "beforeunload" {
        f.page_script(
            &tab,
            "addEventListener('beforeunload', () => { const end = Date.now() + 100; while (Date.now() < end) {} })",
        );
    }
    let before = f.counts(&tab);
    let path = if navigation == "redirect" { "/redirect" } else { "/held" };
    let expired = f.start_navigate(&tab, &server.url(path), NavigateReadiness::Load, Some(12_345));
    f.wait("the held request", |_| server.requests("/held") == 1);
    if navigation == "direct" {
        // A rejected renderer intent never replaces the active native load.
        let prevented = f.hook("test_will_navigate", json!({ "tabId": tab, "url": "file:///blocked-navigation" }));
        assert_eq!(prevented["prevented"], json!(true));
    }
    f.wait("the command's deadline is armed", |_| deadline.armed());
    deadline.expire();
    let result = f.settle(&expired);
    assert!(timed_out(&result), "{result:?}");
    let after = f.counts(&tab);
    let delta = |key: &str| after[key].as_u64().unwrap_or(0) - before[key].as_u64().unwrap_or(0);
    assert_eq!((delta("startsInsideCall"), delta("startsAfterCall"), delta("stops")), (0, 1, 1), "{before} -> {after}");
    assert_eq!(server.requests("/held"), 1);
    f.wait("the stopped load ends", |f| f.native(&tab)["loading"] == json!(false));
    f.crash(&tab);
    let crash = f.deliver(&tab);
    assert_eq!((&crash["crashed"], &crash["timers"]), (&json!(true), &json!(1)), "{crash}");
    assert_eq!(f.fire(&tab), 1);
    f.wait("the original document returns", |f| {
        let native = f.native(&tab);
        native["crashed"] == json!(false) && native["loading"] == json!(false) && native["url"] == json!(original)
    });
    assert_eq!(server.requests("/original"), 2);
    assert_eq!(server.requests("/held"), 1);
    f.close();
}

/// ts: owned ${navigation} native navigation timeout still stops and retires its target
#[test]
fn owned_direct_native_navigation_timeout_still_stops_and_retires_its_target() {
    owned_native_navigation_timeout_still_stops_and_retires_its_target("direct");
}

/// ts: owned ${navigation} native navigation timeout still stops and retires its target
#[test]
fn owned_redirect_native_navigation_timeout_still_stops_and_retires_its_target() {
    owned_native_navigation_timeout_still_stops_and_retires_its_target("redirect");
}

/// ts: owned ${navigation} native navigation timeout still stops and retires its target
#[test]
fn owned_beforeunload_native_navigation_timeout_still_stops_and_retires_its_target() {
    owned_native_navigation_timeout_still_stops_and_retires_its_target("beforeunload");
}
