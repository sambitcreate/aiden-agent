//! `design_inspect` & `design_system draft` runtime: workspace slot queue, hidden export window lifecycle,
//! probe execution, picture capture, and source resolution
//! (`main/services/design-canvas/app-frames/app-inspect.ts`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use aiden_core::{Clock, SystemClock};
use aiden_design_core::app_frame::APP_DEFAULT_VIEWPORT;
use aiden_design_core::app_routes::is_concrete_route;
use aiden_design_core::app_scan_messages::parse_app_tokens_reply;
use aiden_design_core::component_frame::component_card_path;
use aiden_design_core::design_tokens::{AppCssVar, DesignMdTokenWire};
use aiden_design_core::schema::{DesignColorScheme, DesignFrame, DesignFrameKind};
use aiden_json::Value;
use base64::Engine as _;
use tokio::sync::{Notify, oneshot};

use crate::app_frames::app_export_core::{
    APP_EXPORT_DARK_SCRIPT, APP_EXPORT_QUIET_MS, APP_EXPORT_SETTLE_CAP_MS, APP_EXPORT_SETTLE_SCRIPT, AppExportError,
    AppExportRegOptions, AppExportViewport, AppExportWindowOptions, COMPONENT_SNAPSHOT_MAX_BYTES,
    COMPONENT_SNAPSHOT_READY_SCRIPT, ExportContents, ExportRegistry, QuietNetworkOptions, SnapshotNativeImage,
    SnapshotResizeOptions, abortable_sleep, app_export_window_options, encode_bounded_snapshot_png,
    guard_app_export_contents, wait_for_quiet_network, with_app_export_registration,
};
use crate::app_frames::app_inspect_core::{
    AppInspectLimits, AppInspectPicture, AppInspectPictureError, AppInspectProbeError, AppInspectResult,
    AppInspectTarget, InspectedElementEntry, PixelSize, app_inspect_probe_script, app_inspect_token_set,
    inspect_picture_layout, parse_app_inspect_probe,
};
use crate::app_frames::element_source::{ElementSourceRequest, ResolvedElementSource, resolve_element_source};
use crate::app_frames::running_app_origin::{RunningAppServers, running_app_origin, running_board_origin};
use crate::app_frames::sheet_walk_source::APP_SHEET_WALK_SOURCE;
use crate::app_frames::support::{
    AbortController, AbortSignal, BoxFuture, TimerHandle, TimerScheduler, TokioTimerScheduler,
};
use crate::app_frames::tokens_core_source::TOKENS_CORE_SOURCE;
use crate::canvas_store::zoom_gate::{DesignZoomGate, ZoomGateAbortSignal, shared_design_zoom_gate};

/// The longest a call waits for its workspace's slot before answering `busy`.
pub const APP_INSPECT_WAIT_MS: u64 = 30_000;

/// One deadline over the whole draft token probe: slot wait, load, and script.
pub const APP_DRAFT_TOKENS_DEADLINE_MS: u64 = 10_000;

/// Error returned by [`acquire_app_inspect_slot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppInspectSlotError {
    /// Another inspect held the workspace slot past `wait_ms`.
    Busy,
    /// Caller's `AbortSignal` fired while waiting.
    Aborted,
}

impl std::fmt::Display for AppInspectSlotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => write!(f, "Another inspect is still running. Try again in a moment."),
            Self::Aborted => write!(f, "The operation was aborted."),
        }
    }
}

impl std::error::Error for AppInspectSlotError {}

/// Release handle for an acquired workspace inspect slot.
pub struct AppInspectSlotGuard {
    release_fn: Option<Box<dyn FnOnce() + Send>>,
}

impl AppInspectSlotGuard {
    /// Release the workspace slot explicitly.
    pub fn release(mut self) {
        if let Some(f) = self.release_fn.take() {
            f();
        }
    }
}

impl Drop for AppInspectSlotGuard {
    fn drop(&mut self) {
        if let Some(f) = self.release_fn.take() {
            f();
        }
    }
}

struct TurnSignal {
    done: AtomicBool,
    notify: Notify,
}

impl TurnSignal {
    fn new(done: bool) -> Arc<Self> {
        Arc::new(Self { done: AtomicBool::new(done), notify: Notify::new() })
    }

    fn complete(&self) {
        if !self.done.swap(true, Ordering::SeqCst) {
            self.notify.notify_waiters();
        }
    }

    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            if self.done.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
}

struct WorkspaceQueue {
    tail: Arc<TurnSignal>,
    calls: usize,
}

static WORKSPACE_QUEUES: LazyLock<Mutex<HashMap<String, WorkspaceQueue>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Number of workspaces that currently have a call running or waiting.
pub fn app_inspect_queued_workspaces() -> usize {
    WORKSPACE_QUEUES.lock().unwrap_or_else(|e| e.into_inner()).len()
}

struct PendingSlotGuard {
    previous: Arc<TurnSignal>,
    release: Option<Box<dyn FnOnce() + Send>>,
}

impl PendingSlotGuard {
    fn take_release(&mut self) -> Option<Box<dyn FnOnce() + Send>> {
        self.release.take()
    }
}

impl Drop for PendingSlotGuard {
    fn drop(&mut self) {
        let Some(release) = self.release.take() else {
            return;
        };
        if self.previous.done.load(Ordering::SeqCst) {
            release();
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let previous = Arc::clone(&self.previous);
            handle.spawn(async move {
                previous.wait().await;
                release();
            });
        } else {
            release();
        }
    }
}

struct CancelTimerOnDrop(Option<Box<dyn TimerHandle>>);

impl CancelTimerOnDrop {
    fn cancel(&mut self) {
        if let Some(timer) = self.0.take() {
            timer.cancel();
        }
    }
}

impl Drop for CancelTimerOnDrop {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Acquire the per-workspace one-at-a-time inspect slot, abortably and with a wait timeout.
pub async fn acquire_app_inspect_slot(
    workspace_id: &str,
    signal: Option<&AbortSignal>,
    schedule: Option<Arc<dyn TimerScheduler>>,
    wait_ms: Option<u64>,
) -> Result<AppInspectSlotGuard, AppInspectSlotError> {
    if signal.is_some_and(AbortSignal::is_aborted) {
        return Err(AppInspectSlotError::Aborted);
    }

    let mine = TurnSignal::new(false);
    let previous = {
        let mut map = WORKSPACE_QUEUES.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map
            .entry(workspace_id.to_owned())
            .or_insert_with(|| WorkspaceQueue { tail: TurnSignal::new(true), calls: 0 });
        entry.calls += 1;
        let prev = Arc::clone(&entry.tail);
        entry.tail = Arc::clone(&mine);
        prev
    };

    let ws_id = workspace_id.to_owned();
    let released = Arc::new(AtomicBool::new(false));
    let release_fn: Box<dyn FnOnce() + Send> = {
        let mine = Arc::clone(&mine);
        let released = Arc::clone(&released);
        Box::new(move || {
            if released.swap(true, Ordering::SeqCst) {
                return;
            }
            mine.complete();
            let mut map = WORKSPACE_QUEUES.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = map.get_mut(&ws_id) {
                entry.calls = entry.calls.saturating_sub(1);
                if entry.calls == 0 {
                    map.remove(&ws_id);
                }
            }
        })
    };

    // Constructed before any `.await` so dropping this future mid-wait never wedges the workspace queue.
    let mut pending_guard = PendingSlotGuard { previous: Arc::clone(&previous), release: Some(release_fn) };

    // Fast path: previous turn is already complete.
    if previous.done.load(Ordering::SeqCst) {
        return Ok(AppInspectSlotGuard { release_fn: pending_guard.take_release() });
    }

    let scheduler = schedule.unwrap_or_else(|| Arc::new(TokioTimerScheduler));
    let (fail_tx, fail_rx) = oneshot::channel::<AppInspectSlotError>();
    let fail_tx = Arc::new(Mutex::new(Some(fail_tx)));

    let mut timer = CancelTimerOnDrop(Some({
        let fail_tx = Arc::clone(&fail_tx);
        scheduler.schedule(
            Box::new(move || {
                if let Some(tx) = fail_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    drop(tx.send(AppInspectSlotError::Busy));
                }
            }),
            wait_ms.unwrap_or(APP_INSPECT_WAIT_MS),
        )
    }));

    let abort_guard = signal.map(|sig| {
        let fail_tx = Arc::clone(&fail_tx);
        sig.on_abort(Arc::new(move || {
            if let Some(tx) = fail_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                drop(tx.send(AppInspectSlotError::Aborted));
            }
        }))
    });

    let result = tokio::select! {
        biased;
        err_res = fail_rx => {
            Err(err_res.unwrap_or(AppInspectSlotError::Busy))
        }
        () = previous.wait() => {
            Ok(())
        }
    };

    timer.cancel();
    drop(abort_guard);

    match result {
        Ok(()) => Ok(AppInspectSlotGuard { release_fn: pending_guard.take_release() }),
        Err(err) => {
            drop(pending_guard);
            Err(err)
        }
    }
}

/// Capture rectangle passed to `capturePage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureRect {
    /// X offset in CSS px.
    pub x: i64,
    /// Y offset in CSS px.
    pub y: i64,
    /// Width in CSS px.
    pub width: i64,
    /// Height in CSS px.
    pub height: i64,
}

/// Minimal hidden Electron `BrowserWindow` abstraction for `design_inspect` and draft token probes.
pub trait AppInspectWindow: Send + Sync {
    /// Unique `webContents.id`.
    fn contents_id(&self) -> i64;
    /// Guardable `ExportContents` handle.
    fn export_contents(&self) -> Arc<dyn ExportContents>;
    /// Load a URL into the hidden window.
    fn load_url(&self, url: String) -> BoxFuture<'static, Result<(), String>>;
    /// Execute JavaScript in the hidden window (`user_gesture` is always `false`).
    fn execute_javascript(&self, code: String, user_gesture: bool) -> BoxFuture<'static, Result<Value, String>>;
    /// Optional `capturePage` hook.
    fn capture_page(
        &self,
        _rect: CaptureRect,
        _stay_hidden: bool,
    ) -> Option<BoxFuture<'static, Result<Arc<dyn SnapshotNativeImage>, String>>> {
        None
    }
    /// Optional post-load `setContentSize(width, height)`.
    fn set_content_size(&self, _width: i64, _height: i64) {}
    /// Optional `getContentSize() -> [width, height]`.
    fn get_content_size(&self) -> Option<(i64, i64)> {
        None
    }
    /// Whether the window has already been destroyed.
    fn is_destroyed(&self) -> bool;
    /// Destroy the hidden window.
    fn destroy(&self);
}

/// Window factory and timing overrides for [`inspect_app_frame`] and [`run_design_inspect`].
#[derive(Clone)]
pub struct AppInspectWindowDeps {
    /// Window creator callback.
    pub create_window: Arc<dyn Fn(AppExportWindowOptions) -> Arc<dyn AppInspectWindow> + Send + Sync>,
    /// Optional zoom gate (`1.0` scale serialization).
    pub zoom_gate: Option<Arc<DesignZoomGate>>,
    /// Load timeout cap (defaults to 30 s).
    pub timeout_ms: Option<u64>,
    /// Quiet-network duration (defaults to 500 ms).
    pub quiet_ms: Option<u64>,
    /// Timer scheduler for the load cap.
    pub schedule: Option<Arc<dyn TimerScheduler>>,
    /// Delay between empty `capturePage` retries (defaults to 150 ms).
    pub picture_retry_delay_ms: Option<u64>,
    /// Maximum PNG byte budget (defaults to 512 KiB).
    pub picture_max_bytes: Option<usize>,
    /// Clock for quiet-network timestamps (defaults to [`SystemClock`]).
    pub clock: Option<Arc<dyn Clock>>,
}

/// Request parameters for loading a live app route in a hidden window.
#[derive(Debug, Clone)]
pub struct AppLoadRequest {
    /// Full URL (`origin + path`).
    pub url: String,
    /// App origin.
    pub origin: String,
    /// Viewport width in CSS px.
    pub width: i64,
    /// Viewport height in CSS px.
    pub height: i64,
    /// Optional color scheme (`dark` / `light`).
    pub color_scheme: Option<DesignColorScheme>,
}

/// Request parameters for [`inspect_app_frame`].
#[derive(Debug, Clone)]
pub struct AppInspectFrameRequest {
    /// Route load parameters.
    pub load: AppLoadRequest,
    /// Target selector or point.
    pub target: AppInspectTarget,
    /// Maximum matched elements (`1..=5`).
    pub limit: usize,
}

type ShouldCaptureFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;

struct LoadAndInspectOptions {
    script: Option<String>,
    picture: bool,
    component_card: bool,
    should_capture_picture: Option<ShouldCaptureFn>,
}

struct LoadedInspectOutcome {
    text: String,
    picture: Option<AppInspectPicture>,
    picture_error: Option<AppInspectPictureError>,
}

async fn capture_inspect_picture(
    window: &Arc<dyn AppInspectWindow>,
    viewport: PixelSize,
    inner: &AbortSignal,
    deps: &AppInspectWindowDeps,
) -> Result<(Option<AppInspectPicture>, Option<AppInspectPictureError>), AppExportError> {
    let retry_delay_ms = deps.picture_retry_delay_ms.unwrap_or(150);
    let content_size = if !window.is_destroyed() {
        window.get_content_size().filter(|(w, h)| *w > 0 && *h > 0).map(|(w, h)| PixelSize { width: w, height: h })
    } else {
        None
    };

    let mut image: Option<Arc<dyn SnapshotNativeImage>> = None;
    for attempt in 0..3 {
        if inner.is_aborted() {
            return Err(AppExportError::from_abort(inner));
        }
        let Some(fut) =
            window.capture_page(CaptureRect { x: 0, y: 0, width: viewport.width, height: viewport.height }, true)
        else {
            return Ok((None, Some(AppInspectPictureError::Failed)));
        };
        let shot = match fut.await {
            Ok(img) => img,
            Err(_) => {
                if inner.is_aborted() {
                    return Err(AppExportError::from_abort(inner));
                }
                return Ok((None, Some(AppInspectPictureError::Failed)));
            }
        };
        if inner.is_aborted() {
            return Err(AppExportError::from_abort(inner));
        }
        let sz = if shot.is_empty() {
            crate::app_frames::app_export_core::SnapshotSize { width: 0, height: 0 }
        } else {
            shot.get_size()
        };
        if !shot.is_empty() && sz.width > 0 && sz.height > 0 {
            image = Some(shot);
            break;
        }
        if attempt < 2 {
            abortable_sleep(retry_delay_ms, Some(inner)).await;
        }
    }

    let Some(mut img) = image else {
        return Ok((None, Some(AppInspectPictureError::Empty)));
    };
    let got = img.get_size();
    let got_px = PixelSize { width: i64::from(got.width), height: i64::from(got.height) };
    let layout = inspect_picture_layout(got_px, viewport, None, content_size);
    if layout.target.width != got_px.width || layout.target.height != got_px.height {
        img = img.resize(SnapshotResizeOptions {
            width: layout.target.width.max(1) as u32,
            height: layout.target.height.max(1) as u32,
            quality: Some("best"),
        });
    }
    let max_bytes = deps.picture_max_bytes.unwrap_or(COMPONENT_SNAPSHOT_MAX_BYTES);
    match encode_bounded_snapshot_png(img, max_bytes) {
        Ok(encoded) => Ok((
            Some(AppInspectPicture {
                data: base64::engine::general_purpose::STANDARD.encode(&encoded.png),
                mime_type: "image/png",
                width: i64::from(encoded.width),
                height: i64::from(encoded.height),
                covered: layout.covered,
                unmappable: layout.unmappable,
            }),
            None,
        )),
        Err(crate::app_frames::app_export_core::SnapshotPngError::Empty) => {
            Ok((None, Some(AppInspectPictureError::Empty)))
        }
        Err(crate::app_frames::app_export_core::SnapshotPngError::TooLarge) => {
            Ok((None, Some(AppInspectPictureError::TooLarge)))
        }
    }
}

async fn load_app_route_and_inspect(
    request: &AppLoadRequest,
    options: LoadAndInspectOptions,
    registry: Option<Arc<dyn ExportRegistry>>,
    signal: Option<&AbortSignal>,
    deps: &AppInspectWindowDeps,
) -> Result<LoadedInspectOutcome, AppExportError> {
    let gate = deps.zoom_gate.clone().unwrap_or_else(shared_design_zoom_gate);
    let (zg_signal, _zg_abort_bridge) = match signal {
        Some(sig) => {
            if sig.is_aborted() {
                return Err(AppExportError::from_abort(sig));
            }
            let zg_sig = ZoomGateAbortSignal::new();
            let zg_sig_cb = zg_sig.clone();
            let bridge = sig.on_abort(Arc::new(move || zg_sig_cb.abort()));
            (Some(zg_sig), Some(bridge))
        }
        None => (None, None),
    };
    let _lease = gate.enter(1.0, zg_signal).await.map_err(|_| {
        if let Some(sig) = signal
            && sig.is_aborted()
        {
            AppExportError::from_abort(sig)
        } else {
            AppExportError::Aborted("The operation was aborted.".to_owned())
        }
    })?;
    drop(_zg_abort_bridge);

    let win_opts = app_export_window_options(AppExportViewport { width: request.width, height: request.height });
    let window = (deps.create_window)(win_opts);
    let contents_id = window.contents_id();
    let guard = guard_app_export_contents(window.export_contents(), request.origin.clone());

    let reg_clone = registry.clone();
    let clock: Arc<dyn Clock> = deps.clock.clone().unwrap_or_else(|| Arc::new(SystemClock::new()));
    let reg_opts = AppExportRegOptions {
        timeout_ms: deps.timeout_ms.unwrap_or(AppInspectLimits::TIMEOUT_MS),
        schedule: deps.schedule.clone().unwrap_or_else(|| Arc::new(TokioTimerScheduler)),
        signal: signal.cloned(),
    };

    let url = request.url.clone();
    let width = request.width;
    let height = request.height;
    let color_scheme = request.color_scheme;
    let script = options.script;
    let want_picture = options.picture;
    let component_card = options.component_card;
    let should_capture: Option<ShouldCaptureFn> = options.should_capture_picture;
    let deps_clone = deps.clone();
    let win_for_work = Arc::clone(&window);

    let outcome = with_app_export_registration(
        registry.as_deref(),
        contents_id,
        move |inner| {
            Box::pin(async move {
                let win_abort = Arc::clone(&win_for_work);
                if inner.is_aborted() {
                    if !win_abort.is_destroyed() {
                        win_abort.destroy();
                    }
                    return Err(AppExportError::from_abort(&inner));
                }
                let abort_guard = inner.on_abort(Arc::new(move || {
                    if !win_abort.is_destroyed() {
                        win_abort.destroy();
                    }
                }));

                let work_res = async {
                    let started_at = clock.now_ms();
                    win_for_work.load_url(url).await.map_err(AppExportError::Other)?;
                    guard.mark_loaded();
                    if inner.is_aborted() {
                        return Err(AppExportError::from_abort(&inner));
                    }
                    if color_scheme == Some(DesignColorScheme::Dark) {
                        win_for_work
                            .execute_javascript(APP_EXPORT_DARK_SCRIPT.to_owned(), false)
                            .await
                            .map_err(AppExportError::Other)?;
                    }
                    if !win_for_work.is_destroyed() {
                        win_for_work.set_content_size(width, height);
                    }
                    let reg_for_quiet = reg_clone.clone();
                    let clock_for_quiet = Arc::clone(&clock);
                    wait_for_quiet_network(QuietNetworkOptions {
                        last_request_at: Box::new(move || {
                            reg_for_quiet.as_ref().and_then(|r| r.last_export_request(contents_id))
                        }),
                        now: Box::new(move || clock_for_quiet.now_ms()),
                        sleep: Box::new(|ms, sig| Box::pin(async move { abortable_sleep(ms, sig.as_ref()).await })),
                        started_at: Some(started_at),
                        quiet_ms: deps_clone.quiet_ms.unwrap_or(APP_EXPORT_QUIET_MS),
                        cap_ms: APP_EXPORT_SETTLE_CAP_MS,
                        signal: Some(inner.clone()),
                    })
                    .await?;
                    win_for_work
                        .execute_javascript(APP_EXPORT_SETTLE_SCRIPT.to_owned(), false)
                        .await
                        .map_err(AppExportError::Other)?;
                    if inner.is_aborted() {
                        return Err(AppExportError::from_abort(&inner));
                    }
                    let mut text = String::new();
                    if let Some(code) = script {
                        let raw = win_for_work.execute_javascript(code, false).await.map_err(AppExportError::Other)?;
                        if let Some(s) = raw.as_str() {
                            text = s.to_owned();
                        }
                    }
                    if !want_picture {
                        return Ok(LoadedInspectOutcome { text, picture: None, picture_error: None });
                    }
                    if let Some(ref pred) = should_capture
                        && !pred(&text)
                    {
                        return Ok(LoadedInspectOutcome { text, picture: None, picture_error: None });
                    }
                    if component_card {
                        if inner.is_aborted() {
                            return Err(AppExportError::from_abort(&inner));
                        }
                        let mounted = win_for_work
                            .execute_javascript(COMPONENT_SNAPSHOT_READY_SCRIPT.to_owned(), false)
                            .await
                            .map_err(AppExportError::Other)?;
                        if inner.is_aborted() {
                            return Err(AppExportError::from_abort(&inner));
                        }
                        let is_mounted = matches!(mounted, Value::Bool(true));
                        if !is_mounted {
                            return Ok(LoadedInspectOutcome {
                                text,
                                picture: None,
                                picture_error: Some(AppInspectPictureError::NotMounted),
                            });
                        }
                    }
                    let (picture, picture_error) =
                        capture_inspect_picture(&win_for_work, PixelSize { width, height }, &inner, &deps_clone)
                            .await?;
                    Ok(LoadedInspectOutcome { text, picture, picture_error })
                }
                .await;

                drop(abort_guard);
                work_res
            })
        },
        reg_opts,
    )
    .await;

    if !window.is_destroyed() {
        window.destroy();
    }
    outcome
}

/// Load a live app route in a hidden export window and run the inspect probe script.
pub async fn inspect_app_frame(
    request: &AppInspectFrameRequest,
    registry: Option<Arc<dyn ExportRegistry>>,
    signal: Option<&AbortSignal>,
    deps: &AppInspectWindowDeps,
) -> Result<String, AppExportError> {
    let script = app_inspect_probe_script(&request.target, request.limit, AppInspectLimits::RESULT_BYTES);
    let loaded = load_app_route_and_inspect(
        &request.load,
        LoadAndInspectOptions {
            script: Some(script),
            picture: false,
            component_card: false,
            should_capture_picture: None,
        },
        registry,
        signal,
        deps,
    )
    .await?;
    Ok(loaded.text)
}

/// Non-abort domain errors returned by [`run_design_inspect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignInspectError {
    /// Target app or board server is not running.
    AppNotRunning,
    /// Another inspect held the workspace slot past 30 s.
    Busy,
    /// Hidden window timed out before settling.
    NotSettled,
    /// Selector threw in `querySelectorAll`.
    InvalidSelector,
    /// Page had no `body` or failed to load.
    NoPage,
    /// Probe payload failed validation or exceeded 64 KiB.
    Unreadable,
    /// Picture-only request failed to produce a screenshot.
    PictureFailed,
}

impl DesignInspectError {
    /// Wire error string matching TS (`"app-not-running"`, `"busy"`, etc.).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AppNotRunning => "app-not-running",
            Self::Busy => "busy",
            Self::NotSettled => "not-settled",
            Self::InvalidSelector => "invalid-selector",
            Self::NoPage => "no-page",
            Self::Unreadable => "unreadable",
            Self::PictureFailed => "picture-failed",
        }
    }
}

/// Outcome of [`run_design_inspect`].
#[expect(clippy::large_enum_variant, reason = "successful inspect outcome is the primary return value")]
#[derive(Debug, Clone, PartialEq)]
pub enum DesignInspectOutcome {
    /// Successful inspect result.
    Ok(AppInspectResult),
    /// Structured non-abort error.
    Err(DesignInspectError),
    /// Caller's `AbortSignal` fired (propagated as an abort error).
    Aborted,
}

/// Optional async resolver override for [`run_design_inspect`].
pub type ResolveSourceFn =
    Arc<dyn Fn(String, ElementSourceRequest) -> BoxFuture<'static, Option<ResolvedElementSource>> + Send + Sync>;

/// Optional `DESIGN.md` token reader for [`run_design_inspect`].
pub type DesignMdTokensFn = Arc<
    dyn Fn(String, String, Option<AbortSignal>) -> BoxFuture<'static, Option<Vec<DesignMdTokenWire>>> + Send + Sync,
>;

/// Optional SW clear-settled hook on servers.
pub type ClearSettledFn = Arc<dyn Fn(String) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// Input to [`run_design_inspect`].
pub struct RunDesignInspectInput {
    /// Workspace identifier.
    pub workspace_id: String,
    /// Workspace filesystem root.
    pub workspace_root: String,
    /// Target canvas frame.
    pub frame: DesignFrame,
    /// Optional selector or point target (`None` valid when `picture == true`).
    pub target: Option<AppInspectTarget>,
    /// Maximum matched elements (`1..=5`).
    pub limit: usize,
    /// Whether to capture a 1× viewport screenshot.
    pub picture: bool,
    /// Optional caller abort signal.
    pub signal: Option<AbortSignal>,
}

/// Dependencies for [`run_design_inspect`].
pub struct RunDesignInspectDeps {
    /// Running app/board servers snapshot.
    pub servers: RunningAppServers,
    /// Optional `clearSettled(origin)` hook.
    pub clear_settled: Option<ClearSettledFn>,
    /// Export contents registry lookup.
    pub registry: Arc<dyn Fn() -> Option<Arc<dyn ExportRegistry>> + Send + Sync>,
    /// Hidden window dependencies.
    pub inspect_window: AppInspectWindowDeps,
    /// Optional override for element source resolution (defaults to [`resolve_element_source`]).
    pub resolve_source: Option<ResolveSourceFn>,
    /// Optional `DESIGN.md` token reader.
    pub design_md_tokens: Option<DesignMdTokensFn>,
    /// Optional slot scheduler/wait override (for deterministic busy tests).
    pub slot_schedule: Option<Arc<dyn TimerScheduler>>,
    /// Optional slot wait timeout override.
    pub slot_wait_ms: Option<u64>,
}

/// Run `design_inspect` end-to-end: running check -> workspace slot -> fresh hidden load -> probe + picture -> source resolution.
pub async fn run_design_inspect(input: RunDesignInspectInput, deps: RunDesignInspectDeps) -> DesignInspectOutcome {
    if input.target.is_none() && !input.picture {
        return DesignInspectOutcome::Err(DesignInspectError::Unreadable);
    }
    let is_app = input.frame.kind == DesignFrameKind::App && input.frame.app_root.is_some();
    let is_component = input.frame.kind == DesignFrameKind::Component
        && input.frame.app_root.is_some()
        && input.frame.component_file.is_some()
        && input.frame.export_name.is_some();
    if !is_app && !is_component {
        return DesignInspectOutcome::Err(DesignInspectError::AppNotRunning);
    }
    let Some(app_root) = input.frame.app_root.clone() else {
        return DesignInspectOutcome::Err(DesignInspectError::AppNotRunning);
    };
    let frame_path = if is_component {
        let (Some(file), Some(export)) = (input.frame.component_file.as_deref(), input.frame.export_name.as_deref())
        else {
            return DesignInspectOutcome::Err(DesignInspectError::AppNotRunning);
        };
        component_card_path(file, export)
    } else {
        input.frame.route.clone().unwrap_or_else(|| "/".to_owned())
    };

    let resolve_origin = || {
        let servers = &deps.servers;
        let ws = input.workspace_id.as_str();
        let root = app_root.as_str();
        async move {
            if is_component {
                running_board_origin(servers.boards.as_ref(), ws, root).await
            } else {
                running_app_origin(servers, ws, root).await
            }
        }
    };

    if resolve_origin().await.is_none() {
        return DesignInspectOutcome::Err(DesignInspectError::AppNotRunning);
    }

    let _slot = match acquire_app_inspect_slot(
        &input.workspace_id,
        input.signal.as_ref(),
        deps.slot_schedule.clone(),
        deps.slot_wait_ms,
    )
    .await
    {
        Ok(guard) => guard,
        Err(AppInspectSlotError::Busy) => {
            return DesignInspectOutcome::Err(DesignInspectError::Busy);
        }
        Err(AppInspectSlotError::Aborted) => return DesignInspectOutcome::Aborted,
    };

    let Some(origin) = resolve_origin().await else {
        return DesignInspectOutcome::Err(DesignInspectError::AppNotRunning);
    };
    if let Some(ref clear) = deps.clear_settled {
        drop(clear(origin.clone()).await);
    }
    if input.signal.as_ref().is_some_and(AbortSignal::is_aborted) {
        return DesignInspectOutcome::Aborted;
    }

    let vp = input.frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT);
    let script =
        input.target.as_ref().map(|t| app_inspect_probe_script(t, input.limit, AppInspectLimits::RESULT_BYTES));
    let should_capture: Option<ShouldCaptureFn> = input
        .target
        .as_ref()
        .map(|_| Arc::new(|text: &str| parse_app_inspect_probe(Some(text)).is_ok()) as ShouldCaptureFn);
    let loaded = match load_app_route_and_inspect(
        &AppLoadRequest {
            url: format!("{origin}{frame_path}"),
            origin,
            width: vp.width,
            height: vp.height,
            color_scheme: input.frame.color_scheme,
        },
        LoadAndInspectOptions {
            script,
            picture: input.picture,
            component_card: is_component,
            should_capture_picture: should_capture,
        },
        (deps.registry)(),
        input.signal.as_ref(),
        &deps.inspect_window,
    )
    .await
    {
        Ok(l) => l,
        Err(err) => {
            if input.signal.as_ref().is_some_and(AbortSignal::is_aborted) || err.is_aborted() {
                return DesignInspectOutcome::Aborted;
            }
            if err.is_timeout() {
                return DesignInspectOutcome::Err(DesignInspectError::NotSettled);
            }
            return DesignInspectOutcome::Err(DesignInspectError::NoPage);
        }
    };

    if input.target.is_none() {
        return match loaded.picture {
            Some(pic) => DesignInspectOutcome::Ok(AppInspectResult {
                matched: 0,
                elements: Vec::new(),
                token_set: None,
                picture: Some(pic),
                picture_error: None,
            }),
            None => DesignInspectOutcome::Err(DesignInspectError::PictureFailed),
        };
    }

    let parsed = match parse_app_inspect_probe(Some(&loaded.text)) {
        Ok(p) => p,
        Err(AppInspectProbeError::InvalidSelector) => {
            return DesignInspectOutcome::Err(DesignInspectError::InvalidSelector);
        }
        Err(AppInspectProbeError::NoPage) => {
            return DesignInspectOutcome::Err(DesignInspectError::NoPage);
        }
        Err(AppInspectProbeError::Unreadable) => {
            return DesignInspectOutcome::Err(DesignInspectError::Unreadable);
        }
    };

    let mut elements = Vec::with_capacity(parsed.elements.len());
    for el in parsed.elements {
        let resolved = if let Some(ref src) = el.source
            && let Some(ref path) = src.path
        {
            let req =
                ElementSourceRequest { app_root: app_root.clone(), path: path.clone(), line: src.line, base: src.base };
            if let Some(ref custom) = deps.resolve_source {
                custom(input.workspace_root.clone(), req).await
            } else {
                resolve_element_source(Path::new(&input.workspace_root), &req, None).await
            }
        } else {
            None
        };
        elements.push(InspectedElementEntry { element: el, resolved });
    }

    let design_md = if parsed.tokens.is_some()
        && let Some(ref reader) = deps.design_md_tokens
    {
        reader(input.workspace_root.clone(), app_root, input.signal.clone()).await
    } else {
        None
    };
    if input.signal.as_ref().is_some_and(AbortSignal::is_aborted) {
        return DesignInspectOutcome::Aborted;
    }

    let token_set = app_inspect_token_set(design_md.as_deref(), parsed.tokens.as_ref());
    DesignInspectOutcome::Ok(AppInspectResult {
        matched: parsed.matched,
        elements,
        token_set,
        picture: loaded.picture,
        picture_error: loaded.picture_error,
    })
}

// ============================================================================
// Phase 5b: `design_system draft` live tokens probe
// ============================================================================

/// Tokens-only probe script for `design_system draft` (`appDraftTokensScript`).
pub fn app_draft_tokens_script(max_bytes: usize) -> String {
    format!(
        r##"(async (window, maxBytes) => {{
  "use strict";
  const tokensCore = ({TOKENS_CORE_SOURCE})(window, {APP_SHEET_WALK_SOURCE});
  const size = (text) => (typeof TextEncoder === "function" ? new TextEncoder().encode(text).length : text.length * 3);
  let tokens = null;
  try {{ tokens = tokensCore.read(); }} catch (error) {{ tokens = null; }}
  if (!tokens || !Array.isArray(tokens.vars)) return JSON.stringify({{ error: "unreadable" }});
  while (tokens.vars.length > 0 && size(JSON.stringify(tokens)) > maxBytes) {{
    tokens.vars.pop();
    tokens.truncated = true;
  }}
  return JSON.stringify(tokens);
}})(window, {max_bytes})"##
    )
}

/// Parsed live tokens returned by [`parse_app_draft_tokens`] and [`read_app_tokens_for_draft`].
#[derive(Debug, Clone, PartialEq)]
pub struct AppDraftTokens {
    /// Sanitized `:root` CSS variables.
    pub vars: Vec<AppCssVar>,
    /// Clamped root font size in px.
    pub root_font_size: f64,
}

/// Parse the draft tokens probe reply through `parse_app_tokens_reply`; invalid or > 64 KiB returns `None`.
pub fn parse_app_draft_tokens(text: Option<&str>) -> Option<AppDraftTokens> {
    let s = text?;
    if s.len() > AppInspectLimits::RESULT_BYTES {
        return None;
    }
    let raw: Value = aiden_json::parse(s).ok()?;
    let obj = raw.as_object()?;
    let mut with_id = obj.clone();
    with_id.insert("requestId".to_owned(), Value::from("design-draft"));
    let reply = parse_app_tokens_reply(&with_id)?;
    Some(AppDraftTokens { vars: reply.vars, root_font_size: reply.root_font_size })
}

/// Routes result for [`read_app_tokens_for_draft`].
#[derive(Debug, Clone)]
pub enum DraftRoutesResult {
    /// Available routes in priority order.
    Routes(Vec<String>),
    /// Routes could not be enumerated.
    Unavailable,
}

fn draft_probe_route(routes: &DraftRoutesResult) -> String {
    let DraftRoutesResult::Routes(list) = routes else {
        return "/".to_owned();
    };
    if list.iter().any(|r| r == "/") {
        return "/".to_owned();
    }
    list.iter().find(|r| is_concrete_route(r)).cloned().unwrap_or_else(|| "/".to_owned())
}

async fn until_aborted<T>(fut: impl std::future::Future<Output = T>, signal: &AbortSignal) -> Result<T, ()> {
    if signal.is_aborted() {
        return Err(());
    }
    tokio::select! {
        biased;
        () = signal.cancelled() => Err(()),
        v = fut => Ok(v),
    }
}

/// Outcome of [`read_app_tokens_for_draft`].
#[derive(Debug, Clone, PartialEq)]
pub enum DraftTokensOutcome {
    /// Tokens read successfully.
    Some(AppDraftTokens),
    /// Unavailable (app not running, busy, load failed, deadline passed, or unparseable).
    None,
    /// Caller's `AbortSignal` fired.
    Aborted,
}

/// Route lister callback for [`read_app_tokens_for_draft`].
pub type DraftListRoutesFn =
    Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<DraftRoutesResult, String>> + Send + Sync>;

/// Dependencies for [`read_app_tokens_for_draft`].
pub struct DraftTokensDeps {
    /// Running app servers snapshot.
    pub servers: RunningAppServers,
    /// Route lister (`apps.routes(workspaceId, appRoot)`).
    pub list_routes: DraftListRoutesFn,
    /// Optional `clearSettled(origin)` hook.
    pub clear_settled: Option<ClearSettledFn>,
    /// Export contents registry lookup.
    pub registry: Arc<dyn Fn() -> Option<Arc<dyn ExportRegistry>> + Send + Sync>,
    /// Hidden window dependencies.
    pub inspect_window: AppInspectWindowDeps,
    /// Optional timer scheduler (for deterministic deadline/slot tests).
    pub schedule: Option<Arc<dyn TimerScheduler>>,
    /// Optional clock (for deterministic remaining-time calculations).
    pub clock: Option<Arc<dyn Clock>>,
}

/// Read the running app's root CSS variables for `design_system draft` under a single 10 s deadline.
pub async fn read_app_tokens_for_draft(
    deps: DraftTokensDeps,
    workspace_id: &str,
    app_root: &str,
    signal: Option<&AbortSignal>,
) -> DraftTokensOutcome {
    if signal.is_some_and(AbortSignal::is_aborted) {
        return DraftTokensOutcome::Aborted;
    }
    let schedule = deps.schedule.clone().unwrap_or_else(|| Arc::new(TokioTimerScheduler));
    let clock: Arc<dyn Clock> = deps.clock.clone().unwrap_or_else(|| Arc::new(SystemClock::new()));
    let started_at = clock.now_ms();
    let left = || {
        let elapsed = clock.now_ms().saturating_sub(started_at).max(0) as u64;
        APP_DRAFT_TOKENS_DEADLINE_MS.saturating_sub(elapsed)
    };

    let deadline = AbortController::new();
    let deadline_timer: Box<dyn TimerHandle> = {
        let dl = deadline.clone();
        schedule.schedule(Box::new(move || dl.abort()), APP_DRAFT_TOKENS_DEADLINE_MS)
    };
    let (probe_signal, _any_guards) = match signal {
        Some(caller) => AbortSignal::any(caller, &deadline.signal()),
        None => (deadline.signal(), Vec::new()),
    };

    let finish = |outcome: DraftTokensOutcome| {
        deadline_timer.cancel();
        outcome
    };
    let quietly = || {
        if signal.is_some_and(AbortSignal::is_aborted) { DraftTokensOutcome::Aborted } else { DraftTokensOutcome::None }
    };

    let Ok(initial_origin) =
        until_aborted(running_app_origin(&deps.servers, workspace_id, app_root), &probe_signal).await
    else {
        return finish(quietly());
    };
    if initial_origin.is_none() {
        return finish(DraftTokensOutcome::None);
    }

    let routes =
        match until_aborted((deps.list_routes)(workspace_id.to_owned(), app_root.to_owned()), &probe_signal).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => DraftRoutesResult::Unavailable,
            Err(()) => return finish(quietly()),
        };

    let _slot =
        match acquire_app_inspect_slot(workspace_id, Some(&probe_signal), Some(Arc::clone(&schedule)), Some(left()))
            .await
        {
            Ok(guard) => guard,
            Err(_) => return finish(quietly()),
        };

    let Ok(origin_opt) = until_aborted(running_app_origin(&deps.servers, workspace_id, app_root), &probe_signal).await
    else {
        return finish(quietly());
    };
    let Some(origin) = origin_opt else {
        return finish(DraftTokensOutcome::None);
    };

    if let Some(ref clear) = deps.clear_settled
        && until_aborted(clear(origin.clone()), &probe_signal).await.is_err()
    {
        return finish(quietly());
    }

    let remaining = left();
    if probe_signal.is_aborted() || remaining == 0 {
        return finish(quietly());
    }

    let mut win_deps = deps.inspect_window.clone();
    win_deps.timeout_ms = Some(remaining.min(win_deps.timeout_ms.unwrap_or(remaining)));
    if deps.schedule.is_some() {
        win_deps.schedule = deps.schedule.clone();
    }

    let route = draft_probe_route(&routes);
    let loaded = match load_app_route_and_inspect(
        &AppLoadRequest {
            url: format!("{origin}{route}"),
            origin,
            width: APP_DEFAULT_VIEWPORT.width,
            height: APP_DEFAULT_VIEWPORT.height,
            color_scheme: None,
        },
        LoadAndInspectOptions {
            script: Some(app_draft_tokens_script(AppInspectLimits::TOKENS_BYTES)),
            picture: false,
            component_card: false,
            should_capture_picture: None,
        },
        (deps.registry)(),
        Some(&probe_signal),
        &win_deps,
    )
    .await
    {
        Ok(l) => l,
        Err(_) => return finish(quietly()),
    };

    match parse_app_draft_tokens(Some(&loaded.text)) {
        Some(tokens) => finish(DraftTokensOutcome::Some(tokens)),
        None => finish(DraftTokensOutcome::None),
    }
}
