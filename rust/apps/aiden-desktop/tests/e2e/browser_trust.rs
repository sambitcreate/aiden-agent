//! port-of: tests/e2e/browser-trust.spec.ts
//!
//! The crop and fill cases, through the desktop app's `BrowserService` and its agent command
//! path (`DesktopBrowserToolPort`: `evaluate`, `viewport`) against the bundled CEF engine
//! (`SidecarBrowserEngine::with_binary`) and a loopback page. TS's `browser:command` IPC
//! `screenshot` with `bounds` is `BrowserService::capture_screenshot_region`, and `zoom` is
//! `BrowserService::set_zoom`. TS patches `guest.debugger.sendCommand` so the isolated-world
//! `Runtime.evaluate` viewport read returns a malformed width; here a wrapper engine in front of the
//! same sidecar rewrites that read's `{width,height}` result the same way (JSON has no NaN or
//! Infinity, so those two arrive as `null`, which is what a non-finite CDP number serializes to).
//! The other cases of this file are excluded per case in the ledger with their reasons.

#![cfg(target_os = "macos")]

use std::sync::{Arc, Mutex};

use aiden_browser::engine::{
    BrowserEngine, BrowserEngineError, BrowserService, EngineFrame, EnginePageInfo, EnginePageUpdate, EngineScheduling,
    SidecarBrowserEngine, UserAction,
};
use aiden_browser::tools::{BrowserAbortSignal, BrowserToolPort};
use aiden_browser::types::{
    BrowserAppearance, BrowserBounds, BrowserImage, BrowserSnapshot, BrowserTab, BrowserViewport, BrowserViewportMode,
};
use aiden_desktop::browser_tool_port::DesktopBrowserToolPort;
use aiden_e2e::{AppHarness, Options};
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
            let mut buf = [0u8; 2048];
            drop(stream.read(&mut buf));
            drop(stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            ));
        }
    });
    format!("http://127.0.0.1:{port}/")
}

/// A wrapper in front of the real sidecar whose isolated-world viewport reads (`{width,height}`
/// results) can be rewritten: TS's patched `Runtime.evaluate`.
struct HostileViewportRead {
    inner: Arc<SidecarBrowserEngine>,
    width: Mutex<Option<Value>>,
}

type EngineResult<T> = Result<T, BrowserEngineError>;

impl BrowserEngine for HostileViewportRead {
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
        let mut result = self.inner.interact(tab_id, action, args)?;
        let width = self.width.lock().expect("width").clone();
        if action == "evaluate"
            && let Some(width) = width
            && let Some(measured) = result.get_mut("value").and_then(Value::as_object_mut)
        {
            let mut keys: Vec<&String> = measured.keys().collect();
            keys.sort();
            if keys == ["height", "width"] {
                measured.insert("width".to_owned(), width);
                measured.insert("height".to_owned(), json!(480));
            }
        }
        Ok(result)
    }
    fn stop_load(&self, tab_id: &str) -> EngineResult<()> {
        self.inner.stop_load(tab_id)
    }
    fn resize(&self, tab_id: &str, width: f32, height: f32, scale: f32) -> EngineResult<()> {
        self.inner.resize(tab_id, width, height, scale)
    }
    fn screenshot(&self, tab_id: &str) -> EngineResult<BrowserImage> {
        self.inner.screenshot(tab_id)
    }
    fn latest_frame(&self, tab_id: &str) -> Option<EngineFrame> {
        self.inner.latest_frame(tab_id)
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
}

struct Fixture {
    app: AppHarness,
    ws: String,
    engine: Arc<SidecarBrowserEngine>,
    port: Arc<DesktopBrowserToolPort>,
    runtime: tokio::runtime::Runtime,
}

impl Fixture {
    fn launch() -> Self {
        let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
        app.finish_lm_studio_onboarding();
        let engine = Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
        let installed: Arc<dyn BrowserEngine> = engine.clone();
        app.h.update(move |s, _| s.services.browser.set_engine_for_tests(installed));
        let ws = app.h.state().active_browser_workspace_id();
        let service = Arc::clone(&app.h.state().services.browser);
        service.set_agent_access(&ws, aiden_browser::types::BrowserAgentAccessOverride::Allow);
        let port = Arc::new(DesktopBrowserToolPort::new(service, None, ws.clone(), "trust-chat".to_owned()));
        let runtime =
            tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
        Self { app, ws, engine, port, runtime }
    }

    fn service(&self) -> Arc<BrowserService> {
        Arc::clone(&self.app.h.state().services.browser)
    }

    fn create(&self, url: &str, show: bool) -> String {
        self.service()
            .create_tab(UserAction::explicit(), &self.ws, Some(url), None, None, show)
            .expect("open the page")
            .tab_id
            .expect("tab id")
    }

    /// `command(page, { action, tabId, ... })` on the agent command path.
    fn command(&self, command: Value) -> Result<aiden_browser::tools::BrowserToolCommandResult, String> {
        let signal = BrowserAbortSignal::new();
        self.runtime.block_on(self.port.command(command, &signal, "trust-call"))
    }

    fn evaluate(&self, tab_id: &str, expression: &str) -> Value {
        self.command(json!({ "action": "evaluate", "tabId": tab_id, "expression": expression }))
            .expect("evaluate")
            .value
            .unwrap_or(Value::Null)
    }

    fn fill(&self, tab_id: &str) -> BrowserViewport {
        let filled = self
            .command(json!({ "action": "viewport", "tabId": tab_id, "viewport": { "mode": "fill", "width": 640, "height": 480 } }))
            .expect("fill viewport");
        filled.state.tabs.into_iter().find(|t| t.id == tab_id).expect("the tab").viewport
    }

    fn crop(&self, tab_id: &str, x: f64, y: f64, width: f64, height: f64) -> Result<BrowserImage, String> {
        self.service()
            .capture_screenshot_region(&self.ws, tab_id, BrowserBounds { x, y, width, height })
            .map_err(|e| e.to_string())
    }

    /// `page.waitForLoadState`-style: the page finished loading in the engine.
    fn wait_loaded(&mut self, tab_id: &str) {
        let (ws, tab) = (self.ws.clone(), tab_id.to_owned());
        self.app.wait_until("the page loads", move |a| {
            let service = &a.h.state().services.browser;
            drop(service.apply_engine_page_updates(&ws));
            service.get_state(&ws).tabs.iter().any(|t| t.id == tab && !t.loading && !t.url.is_empty())
        });
    }
}

fn size_of(value: &Value) -> (u64, u64) {
    (value["width"].as_u64().unwrap_or(0), value["height"].as_u64().unwrap_or(0))
}

/// Every pixel of a PNG is opaque lime.
fn all_lime(image: &BrowserImage) -> bool {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(&image.data).expect("base64");
    let rgba = image::load_from_memory(&bytes).expect("png").to_rgba8();
    !rgba.is_empty() && rgba.pixels().all(|p| p.0 == [0, 255, 0, 255])
}

/// ts: fill dimensions and region crops ignore hostile page viewport globals
#[test]
fn fill_dimensions_and_region_crops_ignore_hostile_page_viewport_globals() {
    let url = serve(
        "<!doctype html><style>html,body{margin:0;background:red}#target{position:fixed;left:20px;top:20px;width:60px;height:40px;background:lime}</style><div id=target></div>",
    );
    let mut f = Fixture::launch();
    let tab = f.create(&url, true);
    f.wait_loaded(&tab);
    // The shown page settles at its slot size before any crop (TS waits for the native slot).
    let mut last = (0, 0);
    let settled = (0..100).any(|_| {
        f.app.pump();
        let now = size_of(&f.evaluate(&tab, "({width:innerWidth,height:innerHeight})"));
        let stable = now == last && now.0 > 80 && now.1 > 60;
        last = now;
        stable
    });
    assert!(settled, "the page settles at a usable size: {last:?}");

    let control = f.crop(&tab, 20.0, 20.0, 60.0, 40.0).expect("control crop");
    assert_eq!((control.width, control.height), (60, 40));
    assert!(all_lime(&control), "the control crop is the lime target");
    let actual_viewport = f.evaluate(&tab, "({width:innerWidth,height:innerHeight})");
    for value in ["0", "NaN", "Infinity", "1e100", "-1", "320", "2400"] {
        f.evaluate(
            &tab,
            &format!(
                "Object.defineProperties(window,{{innerWidth:{{configurable:true,value:{value}}},innerHeight:{{configurable:true,value:{value}}}}});void 0;"
            ),
        );
        let viewport = f.fill(&tab);
        assert_eq!(json!({ "width": viewport.width, "height": viewport.height }), actual_viewport, "{value}");
        let crop = f.crop(&tab, 20.0, 20.0, 60.0, 40.0).expect("crop");
        assert_eq!((crop.width, crop.height), (60, 40), "{value}");
        assert_eq!(crop.data, control.data, "{value}");
    }

    // Even a malformed renderer/CDP reading must not reach native crop math.
    let hostile = Arc::new(HostileViewportRead { inner: Arc::clone(&f.engine), width: Mutex::new(None) });
    let installed: Arc<dyn BrowserEngine> = hostile.clone();
    f.service().set_engine_for_tests(installed);
    let widths = [json!(0), json!(f64::NAN), json!(f64::INFINITY), json!(1e100), json!(-1), json!("640"), json!(1.5)];
    for width in widths {
        *hostile.width.lock().expect("width") = Some(width.clone());
        let viewport = f.fill(&tab);
        assert_eq!((viewport.width, viewport.height), (640, 480), "{width}");
        let error = f.crop(&tab, 20.0, 20.0, 60.0, 40.0).expect_err("an unmeasurable viewport refuses the crop");
        assert!(error.contains("viewport cannot be measured safely"), "{width}: {error}");
        *hostile.width.lock().expect("width") = None;
    }
    let real: Arc<dyn BrowserEngine> = f.engine.clone();
    f.service().set_engine_for_tests(real);
    f.engine.shutdown();
}

/// ts: zoomed fill sizes outside responsive presets retain correct bounded crops
#[test]
fn zoomed_fill_sizes_outside_responsive_presets_retain_correct_bounded_crops() {
    let mut f = Fixture::launch();
    let tab = f.create("about:blank", false);
    f.wait_loaded(&tab);
    f.evaluate(&tab, "document.body.style.background='lime';void 0;");
    f.service().set_zoom(&f.ws, &tab, 0.25);
    let actual = f.evaluate(&tab, "({width:innerWidth,height:innerHeight})");
    let (width, height) = size_of(&actual);
    assert!(width > 3840, "{actual}");
    let viewport = f.fill(&tab);
    assert_eq!(json!({ "width": viewport.width, "height": viewport.height }), actual);
    assert_eq!(viewport.mode, BrowserViewportMode::Fill);
    let crop = f.crop(&tab, 20.0, 20.0, 60.0, 40.0).expect("crop");
    assert_eq!((crop.width, crop.height), (15, 10));
    let edge = f.crop(&tab, width as f64 - 20.0, height as f64 - 20.0, 40.0, 40.0).expect("edge crop");
    assert_eq!((edge.width, edge.height), (5, 5));
    let outside = f.crop(&tab, width as f64 + 20.0, 20.0, 40.0, 40.0).expect_err("outside the viewport");
    assert!(outside.contains("outside the browser viewport"), "{outside}");
    f.engine.shutdown();
}
