//! Element Grab's in-page runtime, driven through the browser engine
//! (`main/services/browser/service.ts` `startGrab` / `grabCall` / `runGrabLoop` / `stopGrab` /
//! `captureGrabThumbnail`).
//!
//! The runtime is TS's own bundle (`grab-runtime.generated.ts`, extracted byte-for-byte to
//! `assets/grab-runtime.js`). It installs in Grab's isolated world (the engine's
//! `evaluate {world}` = Electron's `executeJavaScriptInIsolatedWorld(BROWSER_GRAB_WORLD_ID)`), so
//! the page can neither see nor forge `__aidenGrab*`; the framework inspector runs in the page's
//! own world and answers over DOM events.
//!
//! The engine runs one RPC at a time, so a call that awaits the person's click would block the
//! input that makes it. `__aidenGrabNext()` is therefore started once and its result parked in the
//! isolated world, and [`poll_grab`] reads it without waiting.

use std::collections::HashSet;
use std::sync::Arc;

use aiden_shared::browser_element_grab::{GrabbedElementAccent, GrabbedElementBoundingBox, GrabbedElementThumbnail};
use serde_json::{Value, json};

use crate::credential_fields::{CdpPort, SensitiveFieldBoxes, sensitive_field_boxes};
use crate::engine::{BrowserEngine, BrowserEngineError};
use crate::grab_thumbnail::{
    GRAB_THUMBNAIL_PADDING_CSS, GrabCaptureRect, GrabThumbnailCaptureSources, capture_masked_grab_thumbnail,
    compute_grab_crop_plan, finalize_grab_thumbnail,
};
use crate::grab_world::{
    GrabAccent, GrabStartOptions, browser_grab_inspector_script, browser_grab_runtime_script, browser_grab_start_script,
};
use crate::policies::CssRect;

/// `browserGrabRuntimeSource`: the bundled in-page runtime.
pub const BROWSER_GRAB_RUNTIME_SOURCE: &str = include_str!("../assets/grab-runtime.js");

/// The isolated world Grab's runtime lives in (`BROWSER_GRAB_WORLD_ID`, by name for the engine).
pub const BROWSER_GRAB_WORLD: &str = "aiden-grab";

/// Starts `__aidenGrabNext()` once and parks its result in the isolated world; each call returns
/// the parked payload, or `{state:"waiting"}`.
const POLL_SCRIPT: &str = r#"(() => {
  const g = globalThis;
  if (typeof g.__aidenGrabNext !== "function") return { state: "gone" };
  const box = g.__aidenGrabPoll || (g.__aidenGrabPoll = { pending: false, results: [] });
  if (box.results.length > 0) return { state: "payload", payload: box.results.shift() };
  if (!box.pending) {
    box.pending = true;
    Promise.resolve(g.__aidenGrabNext()).then(
      (payload) => { box.pending = false; box.results.push(payload); },
      () => { box.pending = false; box.results.push({ cancelled: true }); },
    );
  }
  return { state: "waiting" };
})()"#;

/// One evaluation in the page's main world (`world: None`) or a named isolated world.
pub fn grab_eval(
    engine: &dyn BrowserEngine,
    tab_id: &str,
    expression: &str,
    world: Option<&str>,
) -> Result<Value, BrowserEngineError> {
    let mut params = json!({ "expression": expression });
    if let (Some(world), Some(object)) = (world, params.as_object_mut()) {
        object.insert("world".to_owned(), Value::String(world.to_owned()));
    }
    let reply = engine.interact(tab_id, "evaluate", params)?;
    Ok(reply.get("value").cloned().unwrap_or(Value::Null))
}

/// `startGrab`'s three calls: the runtime in Grab's world, this session's framework inspector in
/// the page's world (best effort: Grab works on the DOM without it), then `__aidenGrabStart`.
pub fn start_grab_runtime(
    engine: &dyn BrowserEngine,
    tab_id: &str,
    accent: &GrabbedElementAccent,
    inspector_channel: &str,
) -> Result<(), BrowserEngineError> {
    grab_eval(engine, tab_id, &browser_grab_runtime_script(BROWSER_GRAB_RUNTIME_SOURCE), Some(BROWSER_GRAB_WORLD))?;
    // Component names and sources come from the page's own world; they are page-controlled hints.
    drop(grab_eval(
        engine,
        tab_id,
        &browser_grab_inspector_script(BROWSER_GRAB_RUNTIME_SOURCE, inspector_channel),
        None,
    ));
    let options = GrabStartOptions {
        accent: GrabAccent { bg: accent.bg.clone(), fg: accent.fg.clone() },
        inspector_channel: inspector_channel.to_owned(),
    };
    let started = grab_eval(engine, tab_id, &browser_grab_start_script(&options), Some(BROWSER_GRAB_WORLD))?;
    if started != Value::Bool(true) {
        return Err(BrowserEngineError::CommandFailed("Element Grab could not start on this page.".to_owned()));
    }
    // A fresh session starts with no parked payload from an earlier one.
    grab_eval(engine, tab_id, "delete globalThis.__aidenGrabPoll; true", Some(BROWSER_GRAB_WORLD))?;
    Ok(())
}

/// What one [`poll_grab`] found.
#[derive(Debug, Clone, PartialEq)]
pub enum GrabPoll {
    /// No click yet.
    Waiting,
    /// The person grabbed an element: the raw, untrusted payload.
    Payload(Value),
    /// The session ended in the page (Escape, Shift+Cmd+G, or `__aidenGrabStop`).
    Cancelled,
    /// The runtime is gone: the document navigated away.
    Gone,
}

/// Reads a parked `__aidenGrabNext()` result without waiting for one.
pub fn poll_grab(engine: &dyn BrowserEngine, tab_id: &str) -> Result<GrabPoll, BrowserEngineError> {
    let reply = grab_eval(engine, tab_id, POLL_SCRIPT, Some(BROWSER_GRAB_WORLD))?;
    match reply.get("state").and_then(Value::as_str) {
        Some("payload") => {
            let payload = reply.get("payload").cloned().unwrap_or(Value::Null);
            // `!raw || typeof raw !== "object" || raw.cancelled === true` ends the session.
            if !payload.is_object() || payload.get("cancelled") == Some(&Value::Bool(true)) {
                Ok(GrabPoll::Cancelled)
            } else {
                Ok(GrabPoll::Payload(payload))
            }
        }
        Some("waiting") => Ok(GrabPoll::Waiting),
        _ => Ok(GrabPoll::Gone),
    }
}

/// `__aidenGrabResume()`: takes clicks again after a Shift-click grab.
pub fn resume_grab(engine: &dyn BrowserEngine, tab_id: &str) -> Result<(), BrowserEngineError> {
    grab_eval(engine, tab_id, "globalThis.__aidenGrabResume?.()", Some(BROWSER_GRAB_WORLD)).map(drop)
}

/// `__aidenGrabStop()`: ends the session in the page (any pending wait resolves as cancelled).
pub fn stop_grab(engine: &dyn BrowserEngine, tab_id: &str) -> Result<(), BrowserEngineError> {
    grab_eval(engine, tab_id, "globalThis.__aidenGrabStop?.()", Some(BROWSER_GRAB_WORLD)).map(drop)
}

/// The tab's CDP port through the engine (`cdpPort(tab)`): `interact "cdp" {method, params}`.
struct EngineCdpPort {
    engine: Arc<dyn BrowserEngine>,
    tab_id: String,
}

#[async_trait::async_trait]
impl CdpPort for EngineCdpPort {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.engine
            .interact(&self.tab_id, "cdp", json!({ "method": method, "params": params }))
            .map_err(|e| e.to_string())
    }
}

struct EngineThumbnailSources {
    engine: Arc<dyn BrowserEngine>,
    tab_id: String,
    viewport: (u32, u32),
    page_rects: Vec<CssRect>,
    fence_prefix: String,
    crop: GrabCaptureRect,
    dev_tools_open: bool,
}

#[async_trait::async_trait]
impl GrabThumbnailCaptureSources<image::RgbaImage> for EngineThumbnailSources {
    fn page_rects(&self) -> &[CssRect] {
        &self.page_rects
    }

    fn dev_tools_open(&self) -> bool {
        self.dev_tools_open
    }

    async fn scan(&self) -> Result<SensitiveFieldBoxes, String> {
        let port = EngineCdpPort { engine: Arc::clone(&self.engine), tab_id: self.tab_id.clone() };
        sensitive_field_boxes(&port, f64::from(self.viewport.0), f64::from(self.viewport.1), &HashSet::new()).await
    }

    async fn fence(&self) -> Result<String, String> {
        let measured = grab_eval(
            self.engine.as_ref(),
            &self.tab_id,
            "[Math.round(innerWidth),Math.round(innerHeight),globalThis.visualViewport?visualViewport.scale:1,scrollX,scrollY]",
            None,
        )
        .map_err(|e| e.to_string())?;
        // The crop and the field boxes are mapped through the viewport at scale 1: a page resized
        // or pinch-zoomed since the grab would put them in the wrong place.
        let ok = measured.as_array().is_some_and(|m| {
            m.first().and_then(Value::as_f64) == Some(f64::from(self.viewport.0))
                && m.get(1).and_then(Value::as_f64) == Some(f64::from(self.viewport.1))
                && m.get(2).and_then(Value::as_f64) == Some(1.0)
        });
        if !ok {
            return Err("The page's viewport changed since the grab.".to_owned());
        }
        Ok(format!("{}:{measured}", self.fence_prefix))
    }

    async fn capture(&self) -> Result<image::RgbaImage, String> {
        let shot = self.engine.screenshot(&self.tab_id).map_err(|e| e.to_string())?;
        let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, shot.data.as_bytes())
            .map_err(|e| e.to_string())?;
        let full = image::load_from_memory(&bytes).map_err(|e| e.to_string())?.to_rgba8();
        let c = self.crop;
        if c.x + c.width > full.width() || c.y + c.height > full.height() {
            return Err("The capture is smaller than the page.".to_owned());
        }
        Ok(image::imageops::crop_imm(&full, c.x, c.y, c.width, c.height).to_image())
    }
}

/// Runs a future whose awaits never pend (every port here answers synchronously).
fn block_on_ready<F: std::future::Future>(future: F) -> Option<F::Output> {
    let mut future = std::pin::pin!(future);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    for _ in 0..1_000 {
        if let std::task::Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return Some(out);
        }
    }
    None
}

/// NOTE O-browser12: `captureGrabThumbnail` with the tab's presented viewport and zoom, as TS
/// reads them after its measurement: the page bounds exclude responsive letterboxing
/// (`browserPageCaptureBounds`) and the CSS viewport the capture represents is
/// `browserCaptureCssViewport` (a fill page's CSS size is its native size over the guest zoom).
/// `None` when the viewport cannot be measured safely.
#[allow(clippy::too_many_arguments)]
pub fn capture_presented_grab_thumbnail(
    engine: &Arc<dyn BrowserEngine>,
    tab_id: &str,
    bounding_box: &GrabbedElementBoundingBox,
    measured_viewport: Option<(u32, u32)>,
    page_rects: &[CssRect],
    fence_prefix: &str,
    presented: &crate::types::BrowserViewport,
    zoom: f64,
) -> Option<GrabbedElementThumbnail> {
    let measured = match measured_viewport {
        Some((width, height)) => serde_json::json!({ "width": width, "height": height }),
        None => {
            grab_eval(engine.as_ref(), tab_id, "({width:Math.round(innerWidth),height:Math.round(innerHeight)})", None)
                .ok()?
        }
    };
    let shot = engine.screenshot(tab_id).ok()?;
    let page =
        crate::core_helpers::browser_page_capture_bounds(f64::from(shot.width), f64::from(shot.height), presented);
    let (width, height) =
        crate::core_helpers::browser_capture_css_viewport(page.width, page.height, presented.mode, zoom, &measured)?;
    let viewport = (width.round() as u32, height.round() as u32);
    let page_bounds = GrabCaptureRect { x: 0, y: 0, width: page.width as u32, height: page.height as u32 };
    let plan = compute_grab_crop_plan(
        bounding_box,
        f64::from(viewport.0),
        f64::from(viewport.1),
        page_bounds,
        GRAB_THUMBNAIL_PADDING_CSS,
    )?;
    let sources = EngineThumbnailSources {
        engine: Arc::clone(engine),
        tab_id: tab_id.to_owned(),
        viewport,
        page_rects: page_rects.to_vec(),
        fence_prefix: fence_prefix.to_owned(),
        crop: plan.capture_rect,
        dev_tools_open: engine.dev_tools_open(tab_id).unwrap_or(false),
    };
    let (image, masks) = block_on_ready(capture_masked_grab_thumbnail(&sources))??;
    finalize_grab_thumbnail(image, &masks, plan.css_crop)
}

/// `captureGrabThumbnail`: a masked crop of the grabbed element, or `None` whenever the
/// credential scan, the viewport fence or the capture cannot be trusted (fail closed).
pub fn capture_grab_thumbnail(
    engine: &Arc<dyn BrowserEngine>,
    tab_id: &str,
    bounding_box: &GrabbedElementBoundingBox,
    measured_viewport: Option<(u32, u32)>,
    page_rects: &[CssRect],
    fence_prefix: &str,
) -> Option<GrabbedElementThumbnail> {
    let viewport = match measured_viewport {
        Some(v) => v,
        None => {
            let measured = grab_eval(
                engine.as_ref(),
                tab_id,
                "({width:Math.round(innerWidth),height:Math.round(innerHeight)})",
                None,
            )
            .ok()?;
            let m = crate::core_helpers::browser_measured_viewport(&measured)?;
            (m.width, m.height)
        }
    };
    // The engine paints the page at the CSS viewport (scale 1), so the capture is the viewport.
    let shot = engine.screenshot(tab_id).ok()?;
    let page_bounds = GrabCaptureRect { x: 0, y: 0, width: shot.width, height: shot.height };
    let plan = compute_grab_crop_plan(
        bounding_box,
        f64::from(viewport.0),
        f64::from(viewport.1),
        page_bounds,
        GRAB_THUMBNAIL_PADDING_CSS,
    )?;
    let sources = EngineThumbnailSources {
        engine: Arc::clone(engine),
        tab_id: tab_id.to_owned(),
        viewport,
        page_rects: page_rects.to_vec(),
        fence_prefix: fence_prefix.to_owned(),
        crop: plan.capture_rect,
        // `wc.isDevToolsOpened()`: DevTools can read the page, so the capture is skipped.
        dev_tools_open: engine.dev_tools_open(tab_id).unwrap_or(false),
    };
    let (image, masks) = block_on_ready(capture_masked_grab_thumbnail(&sources))??;
    finalize_grab_thumbnail(image, &masks, plan.css_crop)
}
