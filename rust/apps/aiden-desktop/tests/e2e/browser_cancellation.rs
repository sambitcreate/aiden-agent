//! port-of: tests/e2e/browser-cancellation.spec.ts
//!
//! Agent and person page actions through the desktop app against the bundled CEF engine
//! (`SidecarBrowserEngine::with_binary`, ephemeral profile) and loopback or blank pages.
//!
//! - TS's `browser:command` IPC from the renderer is a person's (`source: "user"`) command:
//!   `BrowserService::run_user_page_action` here. The agent's commands run through the app's own
//!   browser tools (`turns/tools.rs` → `DesktopBrowserToolPort`).
//! - TS patches `guest.debugger.sendCommand` to hold the first `Input.dispatch*Event` down event
//!   and count the up events. Here an [`InputProbe`] engine in front of the same sidecar holds the
//!   first dispatched down event (`send_mouse("down")` / `send_key("down")`) and counts the up
//!   events the action dispatches.
//! - TS's physical input (`guest.sendInputEvent`) is the person's input in the page: the Browser
//!   panel's `BrowserPanelCommand::Key` / `Mouse`, which the app handles on its UI thread through
//!   `BrowserService::send_key` / `send_mouse`. The probe tells the two apart by thread: the
//!   person's input arrives on the app's UI thread, an action's dispatch never does. That thread
//!   is the Rust form of Electron's debugger source marker (`_modifiers & 1 << 23`), which the
//!   "matching physical input" case pins: a person's event is unmarked (it came from the UI
//!   thread) and the mandatory cleanup up event is the action's own dispatch.
//! - TS holds `guest.capturePage` for Picture in Picture's first capture. Rust's preview reads the
//!   tab's newest painted frame (`latest_frame`) inside its feed step; the probe holds the first
//!   such read made by the preview (while the preview's session is locked by that step), and the
//!   preview window is closed (`PipSession::dispose`, what the window's close handler runs) from
//!   another thread while the read is held.

#![cfg(target_os = "macos")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread::ThreadId;
use std::time::Duration;

use aiden_browser::engine::{
    BrowserEngine, BrowserEngineError, BrowserService, EngineFrame, EnginePageInfo, EnginePageUpdate, EngineScheduling,
    SidecarBrowserEngine, UserAction,
};
use aiden_browser::types::{
    BrowserAgentAccessOverride, BrowserAppearance, BrowserImage, BrowserSnapshot, BrowserTab, BrowserViewport,
};
use aiden_desktop::browser_pip::PipSession;
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options};
use aiden_fake_provider::{ScriptedCall, ToolScenario};
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand};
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

/// TS's `createServer`: every request gets `body`.
fn serve(body: &'static str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                drop(stream.read(&mut buf));
                drop(stream.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                ));
            });
        }
    });
    format!("http://127.0.0.1:{port}/")
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Mouse,
    Key,
}

/// TS `HeldInput`: whether the first down was delivered (or reached dispatch), the up count, and
/// the page's input events in order (`(source, type)`, source `person` or `dispatch`).
#[derive(Default)]
struct HeldInput {
    kind: Option<Kind>,
    /// Hold before forwarding the down (the "arriving before the CDP echo" form) instead of after.
    before: bool,
    down_delivered: bool,
    released: bool,
    releases: u32,
    events: Vec<(&'static str, String)>,
}

/// TS `HeldCapture`.
#[derive(Default)]
struct HeldCapture {
    captured: bool,
    calls: u64,
    destroy_requested: bool,
}

/// A wrapper in front of the real sidecar: holds the first dispatched down event or the preview's
/// first frame read, and runs a page script just before a dispatched mouse press (TS's patched
/// `debugger.sendCommand` / `capturePage`).
struct InputProbe {
    inner: Arc<SidecarBrowserEngine>,
    ui_thread: OnceLock<ThreadId>,
    input: Mutex<HeldInput>,
    input_cv: Condvar,
    /// `__browserRestoreHitRace`: show `#cover` right before each dispatched mouse press.
    cover_on_press: AtomicBool,
    pip: OnceLock<Arc<Mutex<PipSession>>>,
    capture: Mutex<HeldCapture>,
    capture_cv: Condvar,
}

impl InputProbe {
    fn new(inner: Arc<SidecarBrowserEngine>) -> Self {
        Self {
            inner,
            ui_thread: OnceLock::new(),
            input: Mutex::default(),
            input_cv: Condvar::new(),
            cover_on_press: AtomicBool::new(false),
            pip: OnceLock::new(),
            capture: Mutex::default(),
            capture_cv: Condvar::new(),
        }
    }

    fn is_from_person(&self) -> bool {
        self.ui_thread.get() == Some(&std::thread::current().id())
    }

    /// `holdFirstInputDown(app, guestId, kind)`.
    fn hold(&self, kind: Kind, before: bool) {
        *lock(&self.input) = HeldInput { kind: Some(kind), before, ..HeldInput::default() };
    }

    /// `state.release()`.
    fn release(&self) {
        lock(&self.input).released = true;
        self.input_cv.notify_all();
    }

    fn down_delivered(&self) -> bool {
        lock(&self.input).down_delivered
    }

    fn releases(&self) -> u32 {
        lock(&self.input).releases
    }

    fn events(&self) -> Vec<(&'static str, String)> {
        lock(&self.input).events.clone()
    }

    /// One input event reaching the page. Returns after the event was forwarded (and, for the
    /// first held down, after the test released it).
    fn input(
        &self,
        kind: Kind,
        event: &str,
        forward: impl FnOnce() -> Result<(), BrowserEngineError>,
    ) -> Result<(), BrowserEngineError> {
        let person = self.is_from_person();
        let source = if person { "person" } else { "dispatch" };
        let (down, up) = ("down", "up");
        let held_kind = lock(&self.input).kind;
        if person || held_kind != Some(kind) {
            lock(&self.input).events.push((source, event.to_owned()));
            return forward();
        }
        let wait = |state: &Mutex<HeldInput>| {
            let mut guard = lock(state);
            while !guard.released {
                let (next, timeout) =
                    self.input_cv.wait_timeout(guard, Duration::from_secs(30)).unwrap_or_else(PoisonError::into_inner);
                guard = next;
                if timeout.timed_out() {
                    break;
                }
            }
        };
        let first_down = {
            let mut state = lock(&self.input);
            state.events.push((source, event.to_owned()));
            let first = event == down && !state.down_delivered;
            if first {
                state.down_delivered = true;
            }
            first
        };
        let before = lock(&self.input).before;
        if before {
            if first_down {
                wait(&self.input);
            }
            if event == up {
                lock(&self.input).releases += 1;
            }
            return forward();
        }
        let value = forward();
        if event == up {
            lock(&self.input).releases += 1;
        }
        if first_down {
            wait(&self.input);
        }
        value
    }
}

type EngineResult<T> = Result<T, BrowserEngineError>;

impl BrowserEngine for InputProbe {
    fn is_running(&self) -> bool {
        self.inner.is_running()
    }
    fn availability(&self) -> EngineResult<()> {
        self.inner.availability()
    }
    fn create_page(
        &self,
        action: UserAction,
        workspace_id: &str,
        tab_id: &str,
        profile_id: &str,
        url: Option<&str>,
    ) -> EngineResult<EnginePageInfo> {
        self.inner.create_page(action, workspace_id, tab_id, profile_id, url)
    }
    fn navigate(&self, tab_id: &str, url: &str) -> EngineResult<EnginePageInfo> {
        self.inner.navigate(tab_id, url)
    }
    fn reload(&self, tab_id: &str, ignore_cache: bool) -> EngineResult<EnginePageInfo> {
        self.inner.reload(tab_id, ignore_cache)
    }
    fn go_back(&self, tab_id: &str) -> EngineResult<EnginePageInfo> {
        self.inner.go_back(tab_id)
    }
    fn go_forward(&self, tab_id: &str) -> EngineResult<EnginePageInfo> {
        self.inner.go_forward(tab_id)
    }
    fn close_page(&self, tab_id: &str) -> EngineResult<()> {
        self.inner.close_page(tab_id)
    }
    fn set_page_state(
        &self,
        tab_id: &str,
        viewport: Option<&BrowserViewport>,
        zoom: Option<f64>,
        appearance: Option<BrowserAppearance>,
        muted: Option<bool>,
    ) -> EngineResult<()> {
        self.inner.set_page_state(tab_id, viewport, zoom, appearance, muted)
    }
    fn snapshot(&self, tab_id: &str, tab: &BrowserTab, include_image: bool) -> EngineResult<BrowserSnapshot> {
        self.inner.snapshot(tab_id, tab, include_image)
    }
    fn interact(&self, tab_id: &str, action: &str, args: Value) -> EngineResult<Value> {
        self.inner.interact(tab_id, action, args)
    }
    fn stop_load(&self, tab_id: &str) -> EngineResult<()> {
        self.inner.stop_load(tab_id)
    }
    fn resize(&self, tab_id: &str, width: f32, height: f32, scale: f32) -> EngineResult<()> {
        self.inner.resize(tab_id, width, height, scale)
    }
    fn send_mouse(
        &self,
        tab_id: &str,
        kind: &str,
        x: f32,
        y: f32,
        button: &str,
        modifiers: u32,
        click_count: i32,
    ) -> EngineResult<()> {
        if kind == "down" && !self.is_from_person() && self.cover_on_press.load(Ordering::SeqCst) {
            self.inner.interact(
                tab_id,
                "evaluate",
                json!({ "expression": "document.querySelector('#cover').style.display='block'" }),
            )?;
        }
        if kind == "move" {
            return self.inner.send_mouse(tab_id, kind, x, y, button, modifiers, click_count);
        }
        self.input(Kind::Mouse, kind, || self.inner.send_mouse(tab_id, kind, x, y, button, modifiers, click_count))
    }
    fn send_wheel(&self, tab_id: &str, x: f32, y: f32, dx: i32, dy: i32, modifiers: u32) -> EngineResult<()> {
        self.inner.send_wheel(tab_id, x, y, dx, dy, modifiers)
    }
    fn send_key(&self, tab_id: &str, kind: &str, key: &str, text: Option<&str>, modifiers: u32) -> EngineResult<()> {
        let event = if kind == "up" { "up" } else { "down" };
        self.input(Kind::Key, event, || self.inner.send_key(tab_id, kind, key, text, modifiers))
    }
    fn screenshot(&self, tab_id: &str) -> EngineResult<BrowserImage> {
        self.inner.screenshot(tab_id)
    }
    fn latest_frame(&self, tab_id: &str) -> Option<EngineFrame> {
        let frame = self.inner.latest_frame(tab_id);
        // A read made inside the preview's own feed step (its session is locked by that step).
        let in_preview = self.pip.get().is_some_and(|session| session.try_lock().is_err());
        if !in_preview {
            return frame;
        }
        let mut capture = lock(&self.capture);
        capture.calls += 1;
        if frame.is_some() && !capture.captured {
            capture.captured = true;
            self.capture_cv.notify_all();
            // `await held`: until the preview window is being destroyed.
            while !capture.destroy_requested {
                let (next, timeout) = self
                    .capture_cv
                    .wait_timeout(capture, Duration::from_secs(10))
                    .unwrap_or_else(PoisonError::into_inner);
                capture = next;
                if timeout.timed_out() {
                    break;
                }
            }
        }
        frame
    }
    fn latest_page_update(&self, tab_id: &str) -> Option<EnginePageUpdate> {
        self.inner.latest_page_update(tab_id)
    }
    fn set_tab_scheduling(
        &self,
        tab_id: &str,
        visible: Option<bool>,
        background_throttling: Option<bool>,
    ) -> EngineResult<()> {
        self.inner.set_tab_scheduling(tab_id, visible, background_throttling)
    }
    fn tab_scheduling(&self, tab_id: &str) -> EngineResult<EngineScheduling> {
        self.inner.tab_scheduling(tab_id)
    }
    fn shutdown(&self) {
        self.inner.shutdown();
    }
}

fn call(name: &str, args: aiden_json::Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: args.as_object().cloned().unwrap_or_default() }
}

struct Fixture {
    app: AppHarness,
    probe: Arc<InputProbe>,
}

/// A person's `browser:command` running on its own thread: its outcome once settled.
type Pending = Arc<Mutex<Option<Result<Value, String>>>>;

impl Fixture {
    fn launch() -> Self {
        let mut app = AppHarness::launch(
            Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full"),
        );
        app.finish_lm_studio_onboarding();
        let probe = Arc::new(InputProbe::new(Arc::new(
            SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
        )));
        let installed: Arc<dyn BrowserEngine> = probe.clone();
        let ui = Arc::clone(&probe);
        app.h.update(move |s, _| {
            ui.ui_thread.get_or_init(|| std::thread::current().id());
            s.services.browser.set_engine_for_tests(installed);
            s.services.browser.set_agent_access(E2E_WORKSPACE_ID, BrowserAgentAccessOverride::Allow);
        });
        Self { app, probe }
    }

    fn service(&self) -> Arc<BrowserService> {
        Arc::clone(&self.app.h.state().services.browser)
    }

    /// `command(page, { action: "create", url })`; with no URL, `blankGuestId` waits for the
    /// native about:blank document.
    fn create(&mut self, url: Option<&str>) -> String {
        let tab = self
            .service()
            .create_tab(UserAction::explicit(), E2E_WORKSPACE_ID, url, None, None, true)
            .expect("create the tab")
            .tab_id
            .expect("tab id");
        let id = tab.clone();
        self.app.wait_until("the tab's document commits", move |a| {
            let service = &a.h.state().services.browser;
            drop(service.apply_engine_page_updates(E2E_WORKSPACE_ID));
            service.get_state(E2E_WORKSPACE_ID).tabs.iter().any(|t| t.id == id && !t.loading && !t.url.is_empty())
        });
        tab
    }

    /// A person's page command (`browser:command` with `source: "user"`), started now.
    fn start_user(&self, tab_id: &str, action: &str, params: Value) -> Pending {
        let pending: Pending = Arc::default();
        let (out, service, tab, action) = (Arc::clone(&pending), self.service(), tab_id.to_owned(), action.to_owned());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("command runtime");
            let result = runtime.block_on(service.run_user_page_action(E2E_WORKSPACE_ID, &tab, &action, params));
            *lock(&out) = Some(result);
        });
        pending
    }

    /// `await command(page, ...)` for a person's page command.
    fn user(&mut self, tab_id: &str, action: &str, params: Value) -> Result<Value, String> {
        let pending = self.start_user(tab_id, action, params);
        self.settle(&pending)
    }

    fn settle(&mut self, pending: &Pending) -> Result<Value, String> {
        let watched = Arc::clone(pending);
        self.app.wait_until("the browser command settles", move |_| lock(&watched).is_some());
        lock(pending).take().expect("settled")
    }

    fn evaluate(&mut self, tab_id: &str, expression: &str) -> Value {
        self.user(tab_id, "evaluate", json!({ "expression": expression }))
            .expect("evaluate")
            .get("value")
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// The page read directly in the engine (TS `guest.executeJavaScript`), bypassing the queue.
    fn guest(&self, tab_id: &str, expression: &str) -> Value {
        self.service()
            .engine()
            .interact(tab_id, "evaluate", json!({ "expression": expression }))
            .expect("read the guest")
            .get("value")
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// The person's own input in the page (`guest.sendInputEvent`), through the Browser panel.
    fn physical(&mut self, command: BrowserPanelCommand) {
        self.app.h.update(move |s, tx| s.on_browser_command(command, tx));
    }

    fn close(&mut self, tab_id: &str) {
        self.probe.release();
        let tab = tab_id.to_owned();
        self.app.h.update(move |s, tx| s.on_browser_command(BrowserPanelCommand::Close { tab_id: tab }, tx));
    }
}

fn key(kind: &str, key: &str) -> BrowserPanelCommand {
    BrowserPanelCommand::Key {
        tab_id: String::new(),
        kind: kind.to_owned(),
        key: key.to_owned(),
        text: String::new(),
        mods: 0,
        repeat: false,
    }
}

fn with_tab(command: BrowserPanelCommand, tab_id: &str) -> BrowserPanelCommand {
    match command {
        BrowserPanelCommand::Key { kind, key, text, mods, repeat, .. } => {
            BrowserPanelCommand::Key { tab_id: tab_id.to_owned(), kind, key, text, mods, repeat }
        }
        BrowserPanelCommand::Mouse { kind, x, y, button, clicks, mods, .. } => {
            BrowserPanelCommand::Mouse { tab_id: tab_id.to_owned(), kind, x, y, button, clicks, mods }
        }
        other => other,
    }
}

fn interrupted(text: &str) -> bool {
    text.to_lowercase().contains("interrupted")
}

/// ts: semantic clicks cannot hit an overlay introduced by hover or just before dispatch
#[test]
fn semantic_clicks_cannot_hit_an_overlay_introduced_by_hover_or_just_before_dispatch() {
    let url = serve(
        "<!doctype html><title>Browser click race</title>\n      <style>button{position:fixed;left:100px;top:100px;width:200px;height:60px}#cover{display:none;z-index:2}</style>\n      <button id=\"save\" onpointerenter=\"window.hovers=(window.hovers||0)+1;document.querySelector('#cover').style.display='block'\" onclick=\"window.saved=(window.saved||0)+1\">Save</button>\n      <button id=\"cover\" onclick=\"window.covered=(window.covered||0)+1\">Other action</button>",
    );
    let mut f = Fixture::launch();
    let tab = f.create(None);
    f.service().navigate_tab(E2E_WORKSPACE_ID, &tab, &url).expect("navigate");
    let loaded = tab.clone();
    let expected_url = url.clone();
    f.app.wait_until("the race page loads", move |a| {
        let service = &a.h.state().services.browser;
        drop(service.apply_engine_page_updates(E2E_WORKSPACE_ID));
        service
            .get_state(E2E_WORKSPACE_ID)
            .tabs
            .iter()
            .any(|t| t.id == loaded && t.url == expected_url && t.title == "Browser click race" && !t.loading)
    });
    let values = "({saved:window.saved||0,covered:window.covered||0,hovers:window.hovers||0})";
    let first = f.user(&tab, "click", json!({ "selector": "#save", "timeoutMs": 1000 }));
    let error = first.expect_err("the hover overlay covers the target");
    assert!(["covers", "covered", "moved"].iter().any(|word| error.contains(word)), "{error}");
    assert_eq!(f.evaluate(&tab, values), json!({ "saved": 0, "covered": 0, "hovers": 1 }));

    // A second race happens after the preliminary hit-test. Only interception of the trusted
    // down/click events prevents dispatch into this new overlay.
    f.evaluate(
        &tab,
        "document.querySelector('#save').onpointerenter=null;document.querySelector('#cover').style.display='none'",
    );
    f.probe.cover_on_press.store(true, Ordering::SeqCst);
    let raced = f.user(&tab, "click", json!({ "selector": "#save", "timeoutMs": 1000 }));
    let error = raced.expect_err("the overlay shown before dispatch catches the press");
    assert!(error.contains("covered"), "{error}");
    assert_eq!(f.evaluate(&tab, values), json!({ "saved": 0, "covered": 0, "hovers": 1 }));
    f.probe.cover_on_press.store(false, Ordering::SeqCst);
    f.evaluate(&tab, "document.querySelector('#cover').style.display='none'");
    f.user(&tab, "click", json!({ "selector": "#save", "timeoutMs": 1000 })).expect("a clear click lands");
    assert_eq!(f.evaluate(&tab, values), json!({ "saved": 1, "covered": 0, "hovers": 1 }));
    if f.app.role("button", "Close environment panel").is_some() {
        f.app.click_button("Close environment panel");
    }
    let prompt = "Browser cursor cleanup scenario: click Save on the shared tab.";
    let scenario = f
        .app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                call("browser", aiden_json::json!({})),
                call("browser_click", aiden_json::json!({ "selector": "#save" })),
            ],
            final_text: "The browser cursor action is complete.".to_owned(),
        })
        .expect("enqueue the cursor scenario");
    f.app.send_with_button(prompt);
    f.app.wait_for_reply("The browser cursor action is complete.");
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert!(state.completed);
    // Read the guest directly: another browser service action could otherwise mask a leaked
    // cursor by running its own completion cleanup.
    assert_eq!(
        f.guest(
            &tab,
            "({saved:window.saved||0,cursors:document.querySelectorAll('[data-aiden-browser-cursor]').length})"
        ),
        json!({ "saved": 2, "cursors": 0 })
    );
    f.close(&tab);
}

/// `browser ${takeover === "input" ? "physical input preserves the person's action and" :
/// "access revocation"} releases ${kind} input when the down response is pending`.
fn releases_input_when_the_down_response_is_pending(kind: Kind, takeover_by_input: bool) {
    let mut f = Fixture::launch();
    let tab = f.create(None);
    f.probe.hold(kind, false);
    let pending = match kind {
        Kind::Mouse => f.start_user(&tab, "click", json!({ "x": 20, "y": 20 })),
        Kind::Key => f.start_user(&tab, "press", json!({ "key": "a" })),
    };
    let probe = Arc::clone(&f.probe);
    f.app.wait_until("the down event is delivered", move |_| probe.down_delivered());
    if takeover_by_input {
        // The person's unrelated input must preserve the action they started.
        f.physical(with_tab(key("up", "Escape"), &tab));
        f.probe.release();
    } else if kind == Kind::Mouse {
        f.physical(BrowserPanelCommand::SetWorkspaceAgentAccess(BrowserAgentAccessOverride::Off));
    } else {
        f.app.h.update(|s, _| {
            s.services.browser.set_agent_access(E2E_WORKSPACE_ID, BrowserAgentAccessOverride::Inherit);
        });
        f.physical(BrowserPanelCommand::SetDefaultAgentAccess(false));
    }
    let outcome = f.settle(&pending);
    if takeover_by_input {
        assert_eq!(outcome.map(|_| ""), Ok(""));
    } else {
        let error = outcome.expect_err("revoking access interrupts the command");
        assert!(interrupted(&error), "{error}");
    }
    assert_eq!(f.probe.releases(), 1);
    f.close(&tab);
}

/// ts: browser ${takeover === "input" ? "physical input preserves the person's action and" : "access revocation"} releases ${kind} input when the down response is pending
#[test]
fn browser_takeover_releases_input_when_the_down_response_is_pending() {
    for kind in [Kind::Mouse, Kind::Key] {
        for takeover_by_input in [true, false] {
            releases_input_when_the_down_response_is_pending(kind, takeover_by_input);
        }
    }
}

/// ts: physical input cancels the agent's browser action and releases its held key
#[test]
fn physical_input_cancels_the_agent_s_browser_action_and_releases_its_held_key() {
    let mut f = Fixture::launch();
    let tab = f.create(None);
    f.probe.hold(Kind::Key, false);
    let prompt = "Browser cancellation scenario: press a key in my page.";
    let scenario = f
        .app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                call("browser", aiden_json::json!({})),
                call("browser_press", aiden_json::json!({ "key": "a" })),
            ],
            final_text: "Browser cancellation scenario finished.".to_owned(),
        })
        .expect("enqueue the cancellation scenario");
    f.app.send_with_button(prompt);
    let probe = Arc::clone(&f.probe);
    f.app.wait_until("the agent's key down is delivered", move |_| probe.down_delivered());
    // The person presses a key in the page while the agent's key is down.
    f.physical(with_tab(key("up", "Escape"), &tab));
    f.probe.release();
    f.app.wait_for_reply("Browser cancellation scenario finished.");
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert_eq!(state.issued_tool_names, ["browser", "browser_press"]);
    let result = state.results.get(1).map(|(_, content)| aiden_json::to_string(content)).unwrap_or_default();
    assert!(interrupted(&result), "{result}");
    assert_eq!(f.probe.releases(), 1);
    f.close(&tab);
}

/// `matching physical ${kind} input arriving before the CDP echo preserves the person's action`.
fn matching_physical_input_preserves_the_person_s_action(kind: Kind) {
    let mut f = Fixture::launch();
    let tab = f.create(None);
    f.probe.hold(kind, true);
    let pending = match kind {
        Kind::Mouse => f.start_user(&tab, "click", json!({ "x": 20, "y": 20 })),
        Kind::Key => f.start_user(&tab, "press", json!({ "key": "a" })),
    };
    let probe = Arc::clone(&f.probe);
    f.app.wait_until("the down event reaches dispatch", move |_| probe.down_delivered());
    // Physical keys are the person's own events; a matching first event never cancels a
    // user-sourced action.
    match kind {
        Kind::Mouse => f.physical(BrowserPanelCommand::Mouse {
            tab_id: tab.clone(),
            kind: "down".to_owned(),
            x: 20.0,
            y: 20.0,
            button: 0,
            clicks: 1,
            mods: 0,
        }),
        Kind::Key => f.physical(BrowserPanelCommand::Key {
            tab_id: tab.clone(),
            kind: "down".to_owned(),
            key: "a".to_owned(),
            text: "a".to_owned(),
            mods: 0,
            repeat: false,
        }),
    }
    f.probe.release();
    let outcome = f.settle(&pending);
    let events = f.probe.events();
    assert_eq!(outcome.map(|_| ""), Ok(""), "{events:?}");
    if kind == Kind::Key {
        // The person's keyDown is unmarked (it came from the person), while the mandatory
        // cleanup keyUp is the action's own dispatch.
        assert_eq!(events.iter().find(|(_, event)| event == "down").map(|(source, _)| *source), Some("dispatch"));
        assert!(events.iter().any(|(source, event)| *source == "person" && event == "down"), "{events:?}");
        assert!(events.iter().any(|(source, event)| *source == "dispatch" && event == "up"), "{events:?}");
    } else {
        assert!(events.iter().any(|(source, event)| *source == "person" && event == "down"), "{events:?}");
    }
    assert_eq!(f.probe.releases(), 1);
    f.close(&tab);
}

/// ts: matching physical ${kind} input arriving before the CDP echo preserves the person's action
#[test]
fn matching_physical_input_arriving_before_the_cdp_echo_preserves_the_person_s_action() {
    for kind in [Kind::Mouse, Kind::Key] {
        matching_physical_input_preserves_the_person_s_action(kind);
    }
}

/// ts: closing Picture in Picture during its first capture does not resume capture or leave stale state
#[test]
fn closing_picture_in_picture_during_its_first_capture_does_not_resume_capture_or_leave_stale_state() {
    let mut f = Fixture::launch();
    let tab = f.create(None);
    let opened = tab.clone();
    f.physical(BrowserPanelCommand::PictureInPicture { tab_id: opened, enabled: true });
    let session = f.app.h.state().browser_pips.session(&tab).expect("the preview window's feed");
    assert!(f.probe.pip.set(Arc::clone(&session)).is_ok());
    // The window is destroyed while its first capture is held, then the capture is released.
    let (probe, closing) = (Arc::clone(&f.probe), Arc::clone(&session));
    let closer = std::thread::spawn(move || {
        let mut capture = lock(&probe.capture);
        while !capture.captured {
            let (next, timeout) =
                probe.capture_cv.wait_timeout(capture, Duration::from_secs(30)).unwrap_or_else(PoisonError::into_inner);
            capture = next;
            if timeout.timed_out() {
                return false;
            }
        }
        capture.destroy_requested = true;
        drop(capture);
        probe.capture_cv.notify_all();
        lock(&closing).dispose();
        true
    });
    let watched = Arc::clone(&f.probe);
    f.app.wait_until("the preview's first capture", move |_| lock(&watched.capture).captured);
    let pip_tab = tab.clone();
    f.app.wait_until("the preview settles closed", move |a| {
        a.h.state().browser_pips.session(&pip_tab).is_none()
            && a.h
                .state()
                .services
                .browser
                .get_state(E2E_WORKSPACE_ID)
                .tabs
                .iter()
                .any(|t| t.id == pip_tab && t.picture_in_picture == Some(false))
    });
    assert!(closer.join().expect("the closing thread"), "the first capture was never taken");
    // The in-flight capture may retry a cold blank frame before it settles. Once settled, a
    // closed preview must never resume its 250 ms capture loop.
    let settled_captures = lock(&f.probe.capture).calls;
    assert!(!f.app.try_wait_until(600, &|_| false), "waits the full 600 ms");
    assert_eq!(lock(&f.probe.capture).calls, settled_captures);
    let state = f.service().get_state(E2E_WORKSPACE_ID);
    assert_eq!(state.tabs.iter().find(|t| t.id == tab).and_then(|t| t.picture_in_picture), Some(false));
    assert!(f.app.h.state().browser_pips.is_empty(), "no Browser Picture in Picture window is left");
    f.close(&tab);
}
