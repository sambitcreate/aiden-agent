//! Pictures of design frames and of the canvas (`frame-render.ts`, `capturePage`).
//!
//! [`render_artifact_frame`] draws a visual frame's page in an offline engine page of its own: a
//! PNG at twice its CSS pixels, or a PDF on the frame's paper. [`render_app_frame`] draws the running
//! app behind the same containment as its live frame. [`capture_canvas`] draws the canvas
//! the window shows offscreen. Both give real pixels or an error, never a stand-in picture.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Cursor;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::design::page_broker::{DesignPageBroker, PageFaults};
use aiden_browser::design_page::{DesignPage, DesignPageKind};
use aiden_browser::engine::BrowserEngine;
use aiden_core::{Clock as _, SystemClock};
use aiden_design_canvas::app_frames::app_export_core::{
    APP_EXPORT_DARK_SCRIPT, APP_EXPORT_DEVICE_SCALE, APP_EXPORT_QUIET_MS, APP_EXPORT_SETTLE_CAP_MS,
    APP_EXPORT_SETTLE_SCRIPT, APP_EXPORT_TIMEOUT_MS, AppExportViewport, app_export_pixels,
};
use aiden_design_canvas::app_frames::app_frame_registry::ExpectPlacementOutcome;
use aiden_design_canvas::canvas_tools::handlers::{AppRenderRequest, CaptureImage, CaptureRect, ExportRenderRequest};
use aiden_design_core::app_frame::{APP_FRAME_SANDBOX, app_frame_allow, app_frame_name};
use aiden_design_core::frame_export::{
    DESIGN_EXPORT_MAX_HEIGHT, DESIGN_EXPORT_PNG_SCALE, DesignPdfPageSize, design_pdf_layout,
};
use aiden_design_core::schema::{DesignCanvas, DesignPaper, DesignPrintMode};
use aiden_feature_design_mode::canvas_shell::design_canvas_state::DesignCanvasShell;
use aiden_feature_design_mode::canvas_shell::design_canvas_view::{HasDesignCanvasShell, design_canvas_view_with};
use aiden_feature_design_mode::canvas_shell::ipc::{
    DesignCanvasIpc, DesignCanvasSaveOptions, DesignCanvasSaveReply, IpcDispatch,
};
use aiden_ui::{Motion, Pal, Type};
use base64::Engine as _;
use rune::{Cx, El};
use serde_json::{Value, json};

const START_HEIGHT: i64 = 800;
const RENDER_TIMEOUT: Duration = Duration::from_secs(20);
/// Waits for fonts and two frames, so what is captured is what a person would see.
const SETTLE_SCRIPT: &str = "new Promise((resolve) => {
  const settle = () => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(resolve, 300)));
  if (document.fonts && document.fonts.ready) document.fonts.ready.then(settle, settle); else settle();
})";
const HEIGHT_SCRIPT: &str = "Math.ceil(Math.max(document.documentElement ? document.documentElement.scrollHeight : 0, document.body ? document.body.scrollHeight : 0))";
/// The most of a page drawn at once, in CSS pixels; a longer page is drawn in pieces.
const TILE_HEIGHT: i64 = 2000;
/// The most pictures taken of one piece ([`drawn_picture`]).
const MAX_SHOTS: usize = 6;
/// The element the canvas draws its frames in.
const PANE_KEY: &str = "design-canvas-pane";

/// Closes the export's page however the drawing ends.
pub(super) struct ExportPage {
    engine: Arc<dyn BrowserEngine>,
    /// Who answers the page's `aiden-design:` requests.
    broker: Option<Arc<DesignPageBroker>>,
    tab_id: String,
    /// The frame scripts run in: the page itself, or the `<iframe>` inside it.
    frame: Option<u64>,
    settle: &'static str,
    /// Device pixels to a CSS pixel.
    scale: i64,
    clock: SystemClock,
    /// On the clock's monotonic time.
    deadline: Duration,
    /// Set when nobody waits for the page any more; its next call fails.
    pub(super) stopped: Arc<AtomicBool>,
}

impl Drop for ExportPage {
    fn drop(&mut self) {
        if let Some(broker) = &self.broker {
            broker.close(&self.tab_id);
        }
        drop(self.engine.close_page(&self.tab_id));
    }
}

impl ExportPage {
    fn new(engine: Arc<dyn BrowserEngine>, broker: Option<Arc<DesignPageBroker>>) -> Self {
        let tab_id = format!("design-export-{}", crate::design::runtime::new_uuid());
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + RENDER_TIMEOUT;
        let (frame, settle, scale) = (None, SETTLE_SCRIPT, DESIGN_EXPORT_PNG_SCALE);
        let stopped = Arc::new(AtomicBool::new(false));
        Self { engine, broker, tab_id, frame, settle, scale, clock, deadline, stopped }
    }

    /// Waits for the opened document and everything it loads.
    #[allow(clippy::disallowed_methods, reason = "waits on the engine's process, off the UI thread")]
    fn wait_loaded(&self, protocol: &str) -> Result<(), String> {
        let loaded = format!("location.protocol === '{protocol}' && document.readyState === 'complete'");
        while self.evaluate(&loaded)? != json!(true) {
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    /// `loadURL`, then `waitForQuietNetwork`: the app's document is complete, and it has started no
    /// request for `quiet_ms` (or never stops asking, up to `cap_ms`).
    #[allow(clippy::disallowed_methods, reason = "waits on the engine's process, off the UI thread")]
    pub(super) fn wait_app(&self, origin: &str, quiet_ms: u64, cap_ms: u64) -> Result<(), String> {
        let started_ms = self.clock.now_ms();
        let state = "({ href: location.href, origin: location.origin, ready: document.readyState === 'complete' })";
        loop {
            // Between two documents the frame has nowhere to run a script; only the deadline ends that.
            let late = self.clock.monotonic() >= self.deadline;
            let at = self.evaluate(state).or_else(|error| if late { Err(error) } else { Ok(Value::Null) })?;
            if at["href"].as_str().is_some_and(|href| href.starts_with("chrome-error:")) {
                return Err("The app did not load.".to_owned());
            }
            let now = self.clock.now_ms();
            let quiet = now - self.last_request_ms().unwrap_or(started_ms) >= quiet_ms as i64;
            let capped = now - started_ms >= cap_ms as i64;
            if at["origin"] == json!(origin) && at["ready"] == json!(true) && (quiet || capped) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// When the page last started a request, on the system clock.
    pub(super) fn last_request_ms(&self) -> Option<i64> {
        self.broker.as_ref()?.last_request_ms(&self.tab_id)
    }

    fn call(&self, action: &str, params: Value) -> Result<Value, String> {
        if self.stopped.load(Ordering::Acquire) {
            return Err("The page was closed.".to_owned());
        }
        if self.clock.monotonic() >= self.deadline {
            return Err("The page took too long to draw.".to_owned());
        }
        self.engine.interact(&self.tab_id, action, params).map_err(|e| e.to_string())
    }

    fn cdp(&self, method: &str, params: Value) -> Result<Value, String> {
        self.call("cdp", json!({ "method": method, "params": params }))
    }

    pub(super) fn evaluate(&self, expression: &str) -> Result<Value, String> {
        let mut params = json!({ "expression": expression });
        if let Some(frame) = self.frame {
            params["frame"] = json!(frame);
        }
        let reply = self.call("evaluate", params)?;
        Ok(reply.get("value").cloned().unwrap_or(Value::Null))
    }

    /// `executeJavaScript` for a script that waits: the engine answers nothing else during an
    /// evaluate, the page's own requests included, so the script is started and then asked for.
    #[allow(clippy::disallowed_methods, reason = "waits on the engine's process, off the UI thread")]
    pub(super) fn run(&self, expression: &str) -> Result<Value, String> {
        let key = json!(format!("aiden-{}", crate::design::runtime::new_uuid()));
        self.evaluate(&format!(
            "(() => {{ const run = {{ done: false }}; \
             Object.defineProperty(window, {key}, {{ value: run, configurable: true }}); \
             const end = (result) => Object.assign(run, result, {{ done: true }}); \
             Promise.resolve().then(() => ({expression})) \
             .then((value) => end({{ value }}), (error) => end({{ error: String(error) }})); return true; }})()"
        ))?;
        let ask = format!(
            "(() => {{ const run = window[{key}]; if (!run) return {{ error: 'The page went away.' }}; \
             if (!run.done) return null; delete window[{key}]; return run; }})()"
        );
        loop {
            let run = self.evaluate(&ask)?;
            if let Some(error) = run["error"].as_str() {
                return Err(error.to_owned());
            }
            if !run.is_null() {
                return Ok(run["value"].clone());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Lays the page out at `width` by `height` CSS pixels, in a view tall enough to draw `shown` of
    /// them, at `scale` device pixels each.
    fn lay_out(&self, width: i64, height: i64, shown: i64) -> Result<(), String> {
        // The engine draws no more than its own view, whatever size the metrics below claim.
        let scale = self.scale;
        self.engine.resize(&self.tab_id, width as f32, shown as f32, scale as f32).map_err(|e| e.to_string())?;
        let metrics = json!({ "width": width, "height": height, "deviceScaleFactor": scale, "mobile": false });
        self.cdp("Emulation.setDeviceMetricsOverride", metrics)?;
        self.run(self.settle).map(drop)
    }

    /// How tall the page is at `width` (`measureHeight`).
    pub(super) fn height_at(&self, width: i64) -> Result<i64, String> {
        self.lay_out(width, START_HEIGHT, START_HEIGHT)?;
        let measured = self.evaluate(HEIGHT_SCRIPT)?.as_f64().filter(|h| h.is_finite()).map(|h| h.ceil() as i64);
        Ok(measured.unwrap_or(START_HEIGHT).clamp(1, DESIGN_EXPORT_MAX_HEIGHT))
    }

    /// A JPEG (base64) of `shown` CSS pixels of the page from `top` down, at `zoom` times their size.
    pub(super) fn jpeg(&self, width: i64, top: i64, shown: i64, zoom: f64) -> Result<String, String> {
        self.lay_out(width, (top + shown).min(DESIGN_EXPORT_MAX_HEIGHT), shown)?;
        let clip = json!({ "x": 0, "y": top, "width": width, "height": shown, "scale": zoom });
        let ask = json!({ "format": "jpeg", "quality": 80, "clip": clip, "fromSurface": true });
        self.shoot(&ask)
    }

    /// A picture of the page (base64) as `ask` says.
    fn shoot(&self, ask: &Value) -> Result<String, String> {
        drawn_picture(|| {
            let shot = self.cdp("Page.captureScreenshot", ask.clone())?;
            Ok(shot.get("data").and_then(Value::as_str).ok_or("The page could not be drawn.")?.to_owned())
        })
    }

    /// Draws at one device pixel to a CSS pixel from now on.
    pub(super) fn at_design_scale(mut self) -> Self {
        self.scale = 1;
        self
    }

    /// What went wrong on the page so far.
    pub(super) fn faults(&self) -> PageFaults {
        self.broker.as_ref().map(|broker| broker.faults(&self.tab_id)).unwrap_or_default()
    }

    /// The page at `width` by `height`, from the top down.
    pub(super) fn draw(&self, width: i64, height: i64) -> Result<image::RgbaImage, String> {
        let device = |css: i64| u32::try_from(css * self.scale).map_err(|e| e.to_string());
        let mut whole = image::RgbaImage::new(device(width)?, device(height)?);
        let mut top = 0;
        while top < height {
            let shown = TILE_HEIGHT.min(height - top);
            self.lay_out(width, height, shown)?;
            let clip = json!({ "x": 0, "y": top, "width": width, "height": shown, "scale": 1 });
            let shot = self.shoot(&json!({ "format": "png", "clip": clip, "fromSurface": true }))?;
            let tile = image::load_from_memory(&base64_bytes(&shot)?).map_err(|e| e.to_string())?.to_rgba8();
            if tile.dimensions() != (device(width)?, device(shown)?) {
                return Err("The page could not be drawn at its size.".to_owned());
            }
            image::imageops::replace(&mut whole, &tile, 0, i64::from(device(top)?));
            top += shown;
        }
        Ok(whole)
    }
}

/// The first picture after the view moved can have white rows where the page was not drawn yet, so a picture counts
/// once the next one is the same. A page that never stands still gives its last one.
fn drawn_picture(mut take: impl FnMut() -> Result<String, String>) -> Result<String, String> {
    let mut last = take()?;
    for _ in 1..MAX_SHOTS {
        let next = take()?;
        if next == last {
            break;
        }
        last = next;
    }
    Ok(last)
}

fn base64_field(reply: &Value) -> Result<Vec<u8>, String> {
    base64_bytes(reply.get("data").and_then(Value::as_str).ok_or("The page could not be drawn.")?)
}

fn base64_bytes(data: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())
}

/// `renderDesignFrame` for a page held in a `data:` address (a visual frame). Blocks; run it off
/// the async workers.
pub fn render_artifact_frame(engine: Arc<dyn BrowserEngine>, req: &ExportRenderRequest) -> Result<Vec<u8>, String> {
    let html = req
        .url
        .strip_prefix("data:text/html;base64,")
        .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or("This frame's page cannot be drawn outside the canvas.")?;
    let width = req.width.clamp(16, 4096);
    let page = ExportPage::new(engine, None);
    // The page is written into a blank one: with its libraries inlined it can be longer than
    // the longest address Chromium opens.
    page.engine
        .create_offline_page(&page.tab_id, "data:text/html,<!doctype html>", width as f32, START_HEIGHT as f32)
        .map_err(|e| e.to_string())?;
    page.wait_loaded("data:")?;
    page.evaluate(&format!(
        "new Promise((resolve) => {{ document.open(); \
         addEventListener('load', () => resolve(true), {{ once: true }}); \
         document.write({}); document.close(); }})",
        Value::String(html)
    ))?;
    draw(&page, width, req)
}

/// `renderDesignFrame` for a design file's page. It keeps its own `aiden-design:` address, so its
/// styles, scripts and pictures load as they do on the canvas, and nothing else does. Blocks; run
/// it off the async workers.
pub fn render_file_frame(
    engine: Arc<dyn BrowserEngine>,
    broker: &Arc<DesignPageBroker>,
    req: &ExportRenderRequest,
) -> Result<Vec<u8>, String> {
    let width = req.width.clamp(16, 4096);
    let page = open_file_page(engine, broker, &req.url, width, Arc::default())?;
    draw(&page, width, req)
}

/// Opens a design file's page at `width`, where nobody sees it, and waits for what it loads.
/// Blocks; run it off the async workers. Setting `stopped` ends it early.
pub(super) fn open_file_page(
    engine: Arc<dyn BrowserEngine>,
    broker: &Arc<DesignPageBroker>,
    url: &str,
    width: i64,
    stopped: Arc<AtomicBool>,
) -> Result<ExportPage, String> {
    let document = broker.read_document(url)?;
    broker.serve_if_idle(&engine);
    let mut page = ExportPage::new(engine, Some(Arc::clone(broker)));
    page.stopped = stopped;
    broker.open(&page.tab_id, &page.tab_id);
    broker.watch_faults(&page.tab_id);
    let opened = DesignPage {
        tab_id: page.tab_id.clone(),
        kind: DesignPageKind::File,
        title: String::new(),
        src: url.to_owned(),
        name: page.tab_id.clone(),
        sandbox: String::new(),
        allow: String::new(),
        referrer_policy: "no-referrer".to_owned(),
        color_scheme: "light".to_owned(),
        width: width as f32,
        height: START_HEIGHT as f32,
        scale: 1.0,
        secret: format!("{}{}", crate::design::runtime::new_uuid(), crate::design::runtime::new_uuid()),
        bridge: None,
        own_ports: broker.own_ports().into_iter().collect(),
        document: Some(document),
    };
    page.engine.create_design_page(&opened).map_err(|e| e.to_string())?;
    page.wait_loaded("aiden-design:")?;
    Ok(page)
}

/// What [`open_app_page`] opens.
pub(super) struct AppPageRequest<'a> {
    pub url: &'a str,
    pub origin: &'a str,
    pub viewport: AppExportViewport,
    /// What the page reads as `prefers-color-scheme`.
    pub scheme: &'a str,
    pub timeout: Duration,
    /// Closes the page early when set.
    pub stopped: Arc<AtomicBool>,
}

/// Opens an app or board page nobody sees. It is an admitted live frame of its own in the live
/// pages' session, so it has their cookies and the same limits on what it reaches. Its scripts run
/// in the app's document. Blocks; run it off the async workers.
pub(super) fn open_app_page(
    engine: Arc<dyn BrowserEngine>,
    broker: &Arc<DesignPageBroker>,
    req: AppPageRequest<'_>,
) -> Result<ExportPage, String> {
    let registry = broker.registry().ok_or("App pages cannot run here.")?;
    broker.serve_if_idle(&engine);
    let mut page = ExportPage::new(engine, Some(Arc::clone(broker)));
    (page.frame, page.settle, page.scale) = (Some(1), APP_EXPORT_SETTLE_SCRIPT, APP_EXPORT_DEVICE_SCALE);
    page.deadline = page.clock.monotonic() + req.timeout;
    page.stopped = req.stopped;
    let token = crate::design::runtime::new_uuid();
    let name = app_frame_name(&page.tab_id, &token).map_err(|_| "The app could not be drawn.")?;
    if registry.expect_placement(&page.tab_id, &token, req.origin) != ExpectPlacementOutcome::Ok {
        return Err("Too many app pages are open.".to_owned());
    }
    broker.open(&page.tab_id, &name);
    let opened = DesignPage {
        tab_id: page.tab_id.clone(),
        kind: DesignPageKind::App,
        title: String::new(),
        src: req.url.to_owned(),
        name,
        sandbox: APP_FRAME_SANDBOX.to_owned(),
        allow: app_frame_allow(),
        referrer_policy: "no-referrer".to_owned(),
        color_scheme: req.scheme.to_owned(),
        width: req.viewport.width as f32,
        height: req.viewport.height as f32,
        scale: APP_EXPORT_DEVICE_SCALE as f32,
        secret: format!("{}{}", crate::design::runtime::new_uuid(), crate::design::runtime::new_uuid()),
        bridge: None,
        own_ports: broker.own_ports().into_iter().collect(),
        document: None,
    };
    page.engine.create_design_page(&opened).map_err(|e| e.to_string())?;
    Ok(page)
}

/// `renderAppFrame`: the running app at its frame's viewport, as tall as its page, at one device
/// pixel to a CSS pixel. Blocks; run it off the async workers.
pub fn render_app_frame(
    engine: Arc<dyn BrowserEngine>,
    broker: &Arc<DesignPageBroker>,
    req: &AppRenderRequest,
) -> Result<Vec<u8>, String> {
    let viewport = AppExportViewport { width: req.width.clamp(16, 4096), height: req.height.clamp(16, 4096) };
    let opened = AppPageRequest {
        url: &req.url,
        origin: &req.origin,
        viewport,
        scheme: "light",
        timeout: Duration::from_millis(APP_EXPORT_TIMEOUT_MS),
        stopped: Arc::default(),
    };
    let mut page = open_app_page(engine, broker, opened)?;
    page.wait_app(&req.origin, APP_EXPORT_QUIET_MS, APP_EXPORT_SETTLE_CAP_MS)?;
    if req.color_scheme.as_deref() == Some("dark") {
        page.evaluate(APP_EXPORT_DARK_SCRIPT)?;
    }
    page.run(page.settle)?;
    let measured = page.evaluate(HEIGHT_SCRIPT)?.as_f64().unwrap_or(f64::NAN);
    let pixels = app_export_pixels(viewport, measured, DESIGN_EXPORT_MAX_HEIGHT);
    if req.format == "pdf" {
        // Paper shows the whole page, not the part of it the frame around it would.
        page.frame = None;
        page.evaluate(&format!(
            "document.head.insertAdjacentHTML('beforeend', \
             '<style>html,body{{height:auto;overflow:visible}}iframe{{height:{}px}}</style>')",
            pixels.height
        ))?;
        let paper = ExportRenderRequest {
            url: req.url.clone(),
            width: viewport.width,
            format: req.format.clone(),
            paper: None,
            print_mode: None,
        };
        return print_pdf(&page, &paper);
    }
    encode_png(&page.draw(pixels.width, pixels.height)?)
}

/// Draws the loaded page as the picture or the paper `req` asks for.
fn draw(page: &ExportPage, width: i64, req: &ExportRenderRequest) -> Result<Vec<u8>, String> {
    if req.format == "pdf" {
        page.run(page.settle)?;
        return print_pdf(page, req);
    }
    let height = page.height_at(width)?;
    encode_png(&page.draw(width, height)?)
}

fn print_pdf(page: &ExportPage, req: &ExportRenderRequest) -> Result<Vec<u8>, String> {
    let paper: Option<DesignPaper> = req.paper.as_ref().and_then(|p| serde_json::from_value(json!(p)).ok());
    let mode: Option<DesignPrintMode> = req.print_mode.as_ref().and_then(|m| serde_json::from_value(json!(m)).ok());
    let layout = design_pdf_layout(paper, mode, req.width as f64);
    let (paper_width, paper_height) = match layout.page_size {
        DesignPdfPageSize::Letter => (8.5, 11.0),
        DesignPdfPageSize::A4 => (8.27, 11.7),
    };
    let reply = page.cdp(
        "Page.printToPDF",
        json!({
            "printBackground": true,
            "scale": layout.scale,
            "paperWidth": paper_width,
            "paperHeight": paper_height,
            "marginTop": layout.margin_inches,
            "marginBottom": layout.margin_inches,
            "marginLeft": layout.margin_inches,
            "marginRight": layout.margin_inches,
        }),
    )?;
    let pdf = base64_field(&reply)?;
    if pdf.starts_with(b"%PDF-") { Ok(pdf) } else { Err("The page could not be drawn.".to_owned()) }
}

pub(super) fn encode_png(pixels: &image::RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    pixels.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out)
}

fn capture_image(pixels: &image::RgbaImage) -> Result<CaptureImage, String> {
    let data = base64::engine::general_purpose::STANDARD.encode(encode_png(pixels)?);
    let (width, height) = pixels.dimensions();
    Ok(CaptureImage { width, height, empty: false, data_url: format!("data:image/png;base64,{data}") })
}

/// `NativeImage.resize({ quality: "best" })`; a picture that cannot be read comes back empty.
pub fn resize_capture(image: &CaptureImage, width: u32, height: u32) -> CaptureImage {
    let resized = image
        .data_url
        .strip_prefix("data:image/png;base64,")
        .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
        .and_then(|png| image::load_from_memory(&png).ok())
        .map(|picture| picture.resize_exact(width, height, image::imageops::FilterType::Lanczos3).to_rgba8())
        .and_then(|pixels| capture_image(&pixels).ok());
    resized.unwrap_or(CaptureImage { width: 0, height: 0, empty: true, data_url: String::new() })
}

/// Holds the canvas' place while [`capture_canvas`] draws it. It never reads or saves anything.
struct NoCanvasIpc;

impl DesignCanvasIpc for NoCanvasIpc {
    fn get(&mut self, _req_id: u64, _chat_id: &str) -> IpcDispatch<Result<DesignCanvas, String>> {
        IpcDispatch::Pending
    }
    fn save(
        &mut self,
        _req_id: u64,
        _chat_id: &str,
        _doc: &DesignCanvas,
        _base_revision: u64,
        _options: &DesignCanvasSaveOptions,
    ) -> IpcDispatch<DesignCanvasSaveReply> {
        IpcDispatch::Pending
    }
}

struct CaptureHost {
    shell: Option<DesignCanvasShell>,
    spare: DesignCanvasShell,
    back: Rc<RefCell<Option<DesignCanvasShell>>>,
    pal: Pal,
    ty: Type,
    motion: Motion,
}

impl Drop for CaptureHost {
    fn drop(&mut self) {
        *self.back.borrow_mut() = self.shell.take();
    }
}

impl HasDesignCanvasShell for CaptureHost {
    fn shell(&self) -> &DesignCanvasShell {
        self.shell.as_ref().unwrap_or(&self.spare)
    }
    fn shell_mut(&mut self) -> &mut DesignCanvasShell {
        self.shell.as_mut().unwrap_or(&mut self.spare)
    }
    fn hides_chrome(&self) -> bool {
        true
    }
}

fn capture_view(host: &CaptureHost, _cx: &mut Cx<CaptureHost>) -> El {
    design_canvas_view_with(host, &host.pal, &host.ty, &host.motion)
}

fn spare_shell() -> DesignCanvasShell {
    DesignCanvasShell::new("", "", false, Rc::new(RefCell::new(NoCanvasIpc)), BTreeMap::new())
}

/// Draws `rect` of the canvas `shell` shows (in canvas points) offscreen, at `scale` device pixels
/// to a point, without its toolbars, pins and panels.
pub fn capture_canvas(
    shell: &mut DesignCanvasShell,
    rect: CaptureRect,
    look: (Pal, Type, Motion),
    dark: bool,
    scale: f32,
) -> Result<CaptureImage, String> {
    let gpu = rune::render::Gpu::try_new(rune::render::Gpu::instance(), None).map_err(|e| e.to_string())?;
    let view = (shell.view_size.0.max(1.0) as f32, shell.view_size.1.max(1.0) as f32);
    let back = Rc::new(RefCell::new(None));
    let host = CaptureHost {
        shell: Some(std::mem::replace(shell, spare_shell())),
        spare: spare_shell(),
        back: Rc::clone(&back),
        pal: look.0,
        ty: look.1,
        motion: look.2,
    };
    let mut rt = rune::Runtime::new(host, capture_view, view, rune::Env::new(dark, scale));
    rt.set_system_reduced_motion(true);
    rt.frame(0.0);
    let pane = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == PANE_KEY || k.ends_with(&format!("/{PANE_KEY}"))))
        .map(|e| e.rect);
    let drawn = pane.map(|pane| {
        let mut renderer = rune::render::Renderer::new(&gpu.device, rune::render::OFFSCREEN_FORMAT);
        let (pw, ph) = ((view.0 * scale).round().max(1.0) as u32, (view.1 * scale).round().max(1.0) as u32);
        let target = rune::render::Offscreen::new(&gpu.device, pw, ph);
        renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
        (pane, image::RgbaImage::from_raw(pw, ph, target.read(&gpu.device)))
    });
    drop(rt);
    if let Some(kept) = back.borrow_mut().take() {
        *shell = kept;
    }
    let (pane, pixels) = drawn.ok_or("The canvas is not shown.")?;
    let pixels = pixels.ok_or("The canvas could not be read.")?;
    let px = |points: f32| (points * scale).round().max(0.0) as u32;
    let (x, y) = (px(pane[0] + rect.x as f32), px(pane[1] + rect.y as f32));
    let (w, h) = (px(rect.width as f32), px(rect.height as f32));
    let (w, h) = (w.min(pixels.width().saturating_sub(x)), h.min(pixels.height().saturating_sub(y)));
    if w == 0 || h == 0 {
        return Err("The area is not on the canvas.".to_owned());
    }
    capture_image(&image::imageops::crop_imm(&pixels, x, y, w, h).to_image())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// rust-only: a tall export had a white band when its piece was taken before the page had drawn it
    #[test]
    fn a_piece_taken_before_the_page_drew_it_is_taken_again() {
        let mut shots = ["half white", "whole", "whole", "never asked for"].into_iter();
        assert_eq!(drawn_picture(|| Ok(shots.next().expect("a shot").to_owned())).as_deref(), Ok("whole"));
        assert_eq!(shots.next(), Some("never asked for"));

        let mut frame = 0;
        let moving = drawn_picture(|| {
            frame += 1;
            Ok(format!("frame {frame}"))
        });
        assert_eq!(moving, Ok(format!("frame {MAX_SHOTS}")), "an animation still ends");
        assert_eq!(drawn_picture(|| Err("closed".to_owned())), Err("closed".to_owned()));
    }
}
