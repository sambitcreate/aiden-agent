//! App and board pages loaded where nobody sees them: a component card's picture while its frame
//! is not live (`renderComponentSnapshot`), and what `design_inspect` reads (`app-inspect.ts`).

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_browser::engine::BrowserEngine;
use aiden_core::{Clock as _, SystemClock};
use aiden_design_canvas::app_frames::app_export_core::{
    APP_EXPORT_DARK_SCRIPT, APP_EXPORT_SETTLE_SCRIPT, APP_EXPORT_TIMEOUT_MS, AppExportViewport, AppExportWindowOptions,
    COMPONENT_SNAPSHOT_MAX_BYTES, COMPONENT_SNAPSHOT_QUIET_MS, COMPONENT_SNAPSHOT_READY_SCRIPT,
    COMPONENT_SNAPSHOT_SETTLE_CAP_MS, COMPONENT_SNAPSHOT_TIMEOUT_MS, ExportBluetoothEvent, ExportContents,
    ExportNavigationEvent, ExportRegistry, ExportWindowOpenAction, SnapshotNativeImage, SnapshotPngError,
    SnapshotResizeOptions, SnapshotSize, encode_bounded_snapshot_png,
};
use aiden_design_canvas::app_frames::app_inspect::{AppInspectWindow, CaptureRect};
use aiden_design_canvas::canvas_store::store::BoxFuture;
use aiden_design_canvas::components::component_snapshot_queue::{
    ComponentSnapshotRenderFailure, ComponentSnapshotRenderRequest, ComponentSnapshotRenderResult,
};
use base64::Engine as _;
use serde_json::json;

use super::export_render::{AppPageRequest, ExportPage, encode_png, open_app_page};
use super::page_broker::DesignPageBroker;

struct DrawnPage(image::RgbaImage);

impl SnapshotNativeImage for DrawnPage {
    fn is_empty(&self) -> bool {
        self.0.width() == 0 || self.0.height() == 0
    }
    fn get_size(&self) -> SnapshotSize {
        SnapshotSize { width: self.0.width(), height: self.0.height() }
    }
    fn resize(&self, options: SnapshotResizeOptions) -> Arc<dyn SnapshotNativeImage> {
        let filter = image::imageops::FilterType::Lanczos3;
        Arc::new(Self(image::imageops::resize(&self.0, options.width, options.height, filter)))
    }
    fn to_png(&self) -> Vec<u8> {
        encode_png(&self.0).unwrap_or_default()
    }
}

/// `renderComponentSnapshot`: one card at its own size, in the appearance Aiden shows. Blocks; run
/// it off the async workers. `stopped` ends it early.
pub fn render_component_snapshot(
    engine: Arc<dyn BrowserEngine>,
    broker: &Arc<DesignPageBroker>,
    req: &ComponentSnapshotRenderRequest,
    stopped: Arc<AtomicBool>,
) -> ComponentSnapshotRenderResult {
    let clock = SystemClock::new();
    let started = clock.monotonic();
    let timeout = Duration::from_millis(COMPONENT_SNAPSHOT_TIMEOUT_MS);
    let drawn = draw_component(engine, broker, req, timeout, stopped);
    let reason = match drawn {
        Ok(Some(picture)) => {
            match encode_bounded_snapshot_png(Arc::new(DrawnPage(picture)), COMPONENT_SNAPSHOT_MAX_BYTES) {
                Ok(encoded) => {
                    let data = base64::engine::general_purpose::STANDARD.encode(&encoded.png);
                    return ComponentSnapshotRenderResult::Ok {
                        data_url: format!("data:image/png;base64,{data}"),
                        width: i64::from(encoded.width),
                        height: i64::from(encoded.height),
                        bytes: encoded.bytes,
                    };
                }
                Err(SnapshotPngError::TooLarge) => ComponentSnapshotRenderFailure::TooLarge,
                Err(SnapshotPngError::Empty) => ComponentSnapshotRenderFailure::Empty,
            }
        }
        Ok(None) => ComponentSnapshotRenderFailure::Empty,
        Err(_) if clock.monotonic().saturating_sub(started) >= timeout => ComponentSnapshotRenderFailure::Timeout,
        Err(_) => ComponentSnapshotRenderFailure::Failed,
    };
    ComponentSnapshotRenderResult::Err { reason }
}

/// The card's pixels, or `None` when it has not mounted (or drew its error).
fn draw_component(
    engine: Arc<dyn BrowserEngine>,
    broker: &Arc<DesignPageBroker>,
    req: &ComponentSnapshotRenderRequest,
    timeout: Duration,
    stopped: Arc<AtomicBool>,
) -> Result<Option<image::RgbaImage>, String> {
    let viewport = AppExportViewport { width: req.width, height: req.height };
    let opened =
        AppPageRequest { url: &req.url, origin: &req.origin, viewport, scheme: &req.app_scheme, timeout, stopped };
    let page = open_app_page(engine, broker, opened)?;
    page.wait_app(&req.origin, 0, 0)?;
    if req.color_scheme.as_deref() == Some("dark") {
        page.evaluate(APP_EXPORT_DARK_SCRIPT)?;
    }
    page.wait_app(&req.origin, COMPONENT_SNAPSHOT_QUIET_MS, COMPONENT_SNAPSHOT_SETTLE_CAP_MS)?;
    page.run(APP_EXPORT_SETTLE_SCRIPT)?;
    if page.evaluate(COMPONENT_SNAPSHOT_READY_SCRIPT)? != json!(true) {
        return Ok(None);
    }
    page.draw(req.width, req.height).map(Some)
}

/// The page policy of the live pages (`DesignPageBroker`) already holds these pages to their origin,
/// refuses their windows, permissions and device choosers, and never zooms them.
struct BrokerGuarded;

impl ExportContents for BrokerGuarded {
    fn on_did_navigate(&self, _listener: Arc<dyn Fn() + Send + Sync>) {}
    fn on_will_navigate(&self, _listener: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>) {}
    fn on_will_redirect(&self, _listener: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>) {}
    fn on_will_frame_navigate(&self, _listener: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>) {}
    fn on_select_bluetooth_device(&self, _listener: Arc<dyn Fn(&mut ExportBluetoothEvent) + Send + Sync>) {}
    fn set_zoom_factor(&self, _factor: f64) {}
    fn set_window_open_handler(&self, _handler: Arc<dyn Fn() -> ExportWindowOpenAction + Send + Sync>) {}
    fn set_webrtc_ip_handling_policy(&self, _policy: &'static str) {}
}

/// The hidden page `design_inspect` loads a frame's route in.
pub struct InspectPage {
    id: i64,
    engine: Arc<dyn BrowserEngine>,
    broker: Arc<DesignPageBroker>,
    viewport: AppExportViewport,
    page: Arc<Mutex<Option<Arc<ExportPage>>>>,
    stopped: Arc<AtomicBool>,
}

impl InspectPage {
    pub fn new(
        engine: Arc<dyn BrowserEngine>,
        broker: Arc<DesignPageBroker>,
        options: &AppExportWindowOptions,
    ) -> Self {
        static NEXT_ID: AtomicI64 = AtomicI64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            engine,
            broker,
            viewport: AppExportViewport { width: options.width, height: options.height },
            page: Arc::default(),
            stopped: Arc::default(),
        }
    }

    /// Runs `job` on the loaded page, off the async workers.
    fn on_page<T: Send + 'static>(
        &self,
        job: impl FnOnce(&ExportPage) -> Result<T, String> + Send + 'static,
    ) -> BoxFuture<'static, Result<T, String>> {
        let page = self.page.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Box::pin(async move {
            let page = page.ok_or("The page did not load.")?;
            tokio::task::spawn_blocking(move || job(&page)).await.map_err(|e| e.to_string())?
        })
    }
}

impl AppInspectWindow for InspectPage {
    fn contents_id(&self) -> i64 {
        self.id
    }

    fn export_contents(&self) -> Arc<dyn ExportContents> {
        Arc::new(BrokerGuarded)
    }

    fn load_url(&self, url: String) -> BoxFuture<'static, Result<(), String>> {
        let (engine, broker, viewport) = (Arc::clone(&self.engine), Arc::clone(&self.broker), self.viewport);
        let (slot, stopped) = (Arc::clone(&self.page), Arc::clone(&self.stopped));
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let origin = url::Url::parse(&url).map_err(|e| e.to_string())?.origin().ascii_serialization();
                let timeout = Duration::from_millis(APP_EXPORT_TIMEOUT_MS);
                let opened = AppPageRequest {
                    url: &url,
                    origin: &origin,
                    viewport,
                    scheme: "light",
                    timeout,
                    stopped: Arc::clone(&stopped),
                };
                let page = Arc::new(open_app_page(engine, &broker, opened)?);
                page.wait_app(&origin, 0, 0)?;
                let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
                if stopped.load(Ordering::Acquire) {
                    return Err("The page was closed.".to_owned());
                }
                *slot = Some(page);
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?
        })
    }

    fn execute_javascript(
        &self,
        code: String,
        _user_gesture: bool,
    ) -> BoxFuture<'static, Result<aiden_json::Value, String>> {
        self.on_page(move |page| {
            let answer = page.run(&code)?;
            aiden_json::parse(&answer.to_string()).map_err(|e| e.to_string())
        })
    }

    fn capture_page(
        &self,
        rect: CaptureRect,
        _stay_hidden: bool,
    ) -> Option<BoxFuture<'static, Result<Arc<dyn SnapshotNativeImage>, String>>> {
        Some(self.on_page(move |page| {
            let drawn = page.draw(rect.width, rect.height)?;
            Ok(Arc::new(DrawnPage(drawn)) as Arc<dyn SnapshotNativeImage>)
        }))
    }

    fn get_content_size(&self) -> Option<(i64, i64)> {
        Some((self.viewport.width, self.viewport.height))
    }

    fn is_destroyed(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn destroy(&self) {
        self.stopped.store(true, Ordering::Release);
        let page = self.page.lock().unwrap_or_else(PoisonError::into_inner).take();
        // Closing the page waits on the engine's process.
        if let (Some(page), Ok(runtime)) = (page, tokio::runtime::Handle::try_current()) {
            runtime.spawn_blocking(move || drop(page));
        }
    }
}

/// The one page `design_inspect` has open, for its quiet-network wait.
pub struct InspectRequests(pub Arc<Mutex<Option<Arc<InspectPage>>>>);

impl ExportRegistry for InspectRequests {
    fn add_export_contents(&self, _web_contents_id: i64) -> Box<dyn FnOnce() + Send> {
        let open = Arc::clone(&self.0);
        Box::new(move || drop(open.lock().unwrap_or_else(PoisonError::into_inner).take()))
    }

    fn last_export_request(&self, web_contents_id: i64) -> Option<i64> {
        let open = self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()?;
        let page = open.page.lock().unwrap_or_else(PoisonError::into_inner).clone()?;
        (open.id == web_contents_id).then(|| page.last_request_ms())?
    }
}
