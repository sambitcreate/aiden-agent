//! Hidden export/inspect window policies, quiet-network wait, and bounded PNG snapshot encoding
//! (`main/services/design-canvas/app-frames/app-export-core.ts`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;
use url::Url;

use crate::app_frames::app_frame_registry::AppFrameRegistry;
use crate::app_frames::support::{
    AbortController, AbortSignal, BoxFuture, TimerHandle, TimerScheduler, TokioTimerScheduler,
};

/// `capturePage` stays at 1× under device emulation, so PNGs are 1×.
pub const APP_EXPORT_DEVICE_SCALE: i64 = 1;
/// The app has started no request for this long: it has settled.
pub const APP_EXPORT_QUIET_MS: u64 = 500;
/// A cold compile gets this long to settle before the frame is drawn anyway.
pub const APP_EXPORT_SETTLE_CAP_MS: u64 = 15_000;
/// The whole render gives up after this long.
pub const APP_EXPORT_TIMEOUT_MS: u64 = 30_000;

/// Maximum encoded PNG size for an offscreen component snapshot (512 KiB).
pub const COMPONENT_SNAPSHOT_MAX_BYTES: usize = 512 * 1024;
/// Per-card offscreen capture timeout.
pub const COMPONENT_SNAPSHOT_TIMEOUT_MS: u64 = 15_000;
/// Quiet-network window for a component card offscreen capture.
pub const COMPONENT_SNAPSHOT_QUIET_MS: u64 = 250;
/// Upper bound on waiting for a component card's network to go quiet.
pub const COMPONENT_SNAPSHOT_SETTLE_CAP_MS: u64 = 8_000;
/// Maximum iterative `NativeImage.resize` steps to fit within 512 KiB.
pub const COMPONENT_SNAPSHOT_MAX_DOWNSCALE_STEPS: usize = 6;
/// Minimum side length in pixels below which iterative downscaling stops.
pub const COMPONENT_SNAPSHOT_MIN_SIDE: u32 = 32;
/// Pre-encode pixel budget (~2 MP, e.g. 1920×1080).
pub const COMPONENT_SNAPSHOT_MAX_PIXELS: u64 = 2_073_600;

/// Viewport dimensions for an export/inspect window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppExportViewport {
    /// Width in CSS pixels.
    pub width: i64,
    /// Height in CSS pixels.
    pub height: i64,
}

/// Web preferences for the hidden export window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppExportWebPreferences {
    /// Always `true`.
    pub sandbox: bool,
    /// Always `true`.
    pub context_isolation: bool,
    /// Always `false`.
    pub node_integration: bool,
    /// Always `false`.
    pub background_throttling: bool,
    /// Always `false`.
    pub spellcheck: bool,
    /// Always `true`.
    pub disable_dialogs: bool,
    /// Always `1.0`.
    pub zoom_factor: f64,
}

/// Hidden `BrowserWindow` options (`appExportWindowOptions`). No `session` or `partition` -> default session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppExportWindowOptions {
    /// Always `false`.
    pub show: bool,
    /// Viewport width.
    pub width: i64,
    /// Viewport height.
    pub height: i64,
    /// Always `true`.
    pub use_content_size: bool,
    /// Always `true`.
    pub paint_when_initially_hidden: bool,
    /// Always `true`.
    pub enable_larger_than_screen: bool,
    /// Always `true`.
    pub skip_taskbar: bool,
    /// Always `false`.
    pub focusable: bool,
    /// No preload script (`None`).
    pub preload: Option<&'static str>,
    /// No custom session (`None`).
    pub session: Option<&'static str>,
    /// No custom partition (`None`).
    pub partition: Option<&'static str>,
    /// Hardened webPreferences.
    pub web_preferences: AppExportWebPreferences,
}

/// Build the hidden export window options for `viewport`.
pub fn app_export_window_options(viewport: AppExportViewport) -> AppExportWindowOptions {
    AppExportWindowOptions {
        show: false,
        width: viewport.width,
        height: viewport.height,
        use_content_size: true,
        paint_when_initially_hidden: true,
        enable_larger_than_screen: true,
        skip_taskbar: true,
        focusable: false,
        preload: None,
        session: None,
        partition: None,
        web_preferences: AppExportWebPreferences {
            sandbox: true,
            context_isolation: true,
            node_integration: false,
            background_throttling: false,
            spellcheck: false,
            disable_dialogs: true,
            zoom_factor: 1.0,
        },
    }
}

/// Output pixel size for an export PNG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppExportPixels {
    /// Pixel width.
    pub width: i64,
    /// Pixel height.
    pub height: i64,
}

/// The PNG's pixels: the viewport's width, the page's height (at least the viewport's), capped at `max_height`, at 1×.
pub fn app_export_pixels(viewport: AppExportViewport, page_height: f64, max_height: i64) -> AppExportPixels {
    let height = if page_height.is_finite() { page_height.ceil() as i64 } else { viewport.height };
    AppExportPixels {
        width: viewport.width * APP_EXPORT_DEVICE_SCALE,
        height: max_height.min(viewport.height.max(height)) * APP_EXPORT_DEVICE_SCALE,
    }
}

/// Navigation event details delivered to [`guard_app_export_contents`].
#[derive(Debug)]
pub struct ExportNavigationEvent {
    /// Target URL.
    pub url: String,
    /// Whether this navigation targets the main frame.
    pub is_main_frame: bool,
    /// Set to `true` when `preventDefault()` is called.
    pub prevented: bool,
}

impl ExportNavigationEvent {
    /// Construct a new navigation event with `prevented = false`.
    pub fn new(url: impl Into<String>, is_main_frame: bool) -> Self {
        Self { url: url.into(), is_main_frame, prevented: false }
    }

    /// Prevent the navigation.
    pub fn prevent_default(&mut self) {
        self.prevented = true;
    }
}

/// Bluetooth device selection event delivered to [`guard_app_export_contents`].
#[derive(Debug, Default)]
pub struct ExportBluetoothEvent {
    /// Whether `preventDefault()` was called.
    pub prevented: bool,
    /// Device id passed to callback (`Some("")` when cancelled).
    pub chosen_device: Option<String>,
}

/// Window open action returned by the window-open handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportWindowOpenAction {
    /// Deny all popup / new-window requests.
    Deny,
}

/// Minimal `WebContents` interface guarded by [`guard_app_export_contents`].
pub trait ExportContents: Send + Sync {
    /// Register `did-navigate` listener.
    fn on_did_navigate(&self, listener: Arc<dyn Fn() + Send + Sync>);
    /// Register `will-navigate` listener.
    fn on_will_navigate(&self, listener: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>);
    /// Register `will-redirect` listener.
    fn on_will_redirect(&self, listener: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>);
    /// Register `will-frame-navigate` listener.
    fn on_will_frame_navigate(&self, listener: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>);
    /// Register `select-bluetooth-device` listener.
    fn on_select_bluetooth_device(&self, listener: Arc<dyn Fn(&mut ExportBluetoothEvent) + Send + Sync>);
    /// Set zoom factor.
    fn set_zoom_factor(&self, factor: f64);
    /// Set window-open handler.
    fn set_window_open_handler(&self, handler: Arc<dyn Fn() -> ExportWindowOpenAction + Send + Sync>);
    /// Set WebRTC IP handling policy.
    fn set_webrtc_ip_handling_policy(&self, policy: &'static str);
}

/// Handle returned by [`guard_app_export_contents`] to lock subsequent main-frame loads once loaded.
pub struct ExportContentsGuard {
    loaded: Arc<AtomicBool>,
}

impl ExportContentsGuard {
    /// Mark the initial main-frame load as complete.
    pub fn mark_loaded(&self) {
        self.loaded.store(true, Ordering::SeqCst);
    }
}

fn origin_of(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    Some(parsed.origin().ascii_serialization())
}

/// Install the export window's security, zoom, redirect, Bluetooth, and frame-navigation guards.
pub fn guard_app_export_contents(
    contents: Arc<dyn ExportContents>,
    app_origin: impl Into<String>,
) -> ExportContentsGuard {
    let app_origin = app_origin.into();
    let loaded = Arc::new(AtomicBool::new(false));
    contents.set_webrtc_ip_handling_policy("disable_non_proxied_udp");
    contents.set_window_open_handler(Arc::new(|| ExportWindowOpenAction::Deny));
    contents.on_select_bluetooth_device(Arc::new(|event| {
        event.prevented = true;
        event.chosen_device = Some(String::new());
    }));
    {
        let c = Arc::clone(&contents);
        contents.on_did_navigate(Arc::new(move || c.set_zoom_factor(1.0)));
    }
    contents.on_will_navigate(Arc::new(|details| details.prevent_default()));
    {
        let origin = app_origin.clone();
        contents.on_will_redirect(Arc::new(move |details| {
            if !details.is_main_frame || origin_of(&details.url).as_deref() != Some(origin.as_str()) {
                details.prevent_default();
            }
        }));
    }
    {
        let loaded_flag = Arc::clone(&loaded);
        let origin = app_origin;
        contents.on_will_frame_navigate(Arc::new(move |details| {
            if loaded_flag.load(Ordering::SeqCst)
                || !details.is_main_frame
                || origin_of(&details.url).as_deref() != Some(origin.as_str())
            {
                details.prevent_default();
            }
        }));
    }
    ExportContentsGuard { loaded }
}

/// Errors returned by [`with_app_export_registration`] and [`wait_for_quiet_network`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppExportError {
    /// The render's own time limit ran out (`AppExportTimeout`).
    Timeout,
    /// Caller's `AbortSignal` fired (`AbortError`).
    Aborted(String),
    /// Network policy / export registry is not installed.
    NoRegistry,
    /// Underlying work error.
    Other(String),
}

impl std::fmt::Display for AppExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout => write!(f, "The app took too long to draw."),
            Self::Aborted(msg) => write!(f, "{msg}"),
            Self::NoRegistry => {
                write!(f, "Live app frames can't be drawn before the network policy is installed.")
            }
            Self::Other(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for AppExportError {}

impl AppExportError {
    /// Build an `AbortError` from an [`AbortSignal`].
    pub fn from_abort(_signal: &AbortSignal) -> Self {
        Self::Aborted("The operation was aborted.".to_owned())
    }

    /// Whether this error is an `AppExportTimeout`.
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout)
    }

    /// Whether this error is an `AbortError`.
    pub fn is_aborted(&self) -> bool {
        matches!(self, Self::Aborted(_))
    }
}

/// A sleep that ends early, with its timer cleared, when `signal` aborts.
pub async fn abortable_sleep(ms: u64, signal: Option<&AbortSignal>) {
    if let Some(sig) = signal {
        if sig.is_aborted() {
            return;
        }
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(ms)) => {}
            () = sig.cancelled() => {}
        }
    } else {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
}

/// Minimal export-contents registry needed by [`with_app_export_registration`] and `app_inspect`.
pub trait ExportRegistry: Send + Sync {
    /// Register `web_contents_id` as an export window; returns an unregister callback.
    fn add_export_contents(&self, web_contents_id: i64) -> Box<dyn FnOnce() + Send>;
    /// Last recorded network request timestamp for `web_contents_id`.
    fn last_export_request(&self, web_contents_id: i64) -> Option<i64>;
}

impl ExportRegistry for AppFrameRegistry {
    fn add_export_contents(&self, web_contents_id: i64) -> Box<dyn FnOnce() + Send> {
        AppFrameRegistry::add_export_contents(self, web_contents_id)
    }

    fn last_export_request(&self, web_contents_id: i64) -> Option<i64> {
        AppFrameRegistry::last_export_request(self, web_contents_id)
    }
}

/// Options for [`with_app_export_registration`].
pub struct AppExportRegOptions {
    /// Timeout in milliseconds (defaults to [`APP_EXPORT_TIMEOUT_MS`]).
    pub timeout_ms: u64,
    /// Timer scheduler (defaults to [`TokioTimerScheduler`]).
    pub schedule: Arc<dyn TimerScheduler>,
    /// Optional caller abort signal.
    pub signal: Option<AbortSignal>,
}

impl Default for AppExportRegOptions {
    fn default() -> Self {
        Self { timeout_ms: APP_EXPORT_TIMEOUT_MS, schedule: Arc::new(TokioTimerScheduler), signal: None }
    }
}

/// Run `work` with `contents_id` registered as an export window, cleaning up on success, error, timeout, and abort.
pub async fn with_app_export_registration<T, F>(
    registry: Option<&dyn ExportRegistry>,
    contents_id: i64,
    work: F,
    options: AppExportRegOptions,
) -> Result<T, AppExportError>
where
    F: FnOnce(AbortSignal) -> BoxFuture<'static, Result<T, AppExportError>>,
{
    let Some(reg) = registry else {
        return Err(AppExportError::NoRegistry);
    };
    if let Some(ref caller) = options.signal
        && caller.is_aborted()
    {
        return Err(AppExportError::from_abort(caller));
    }

    let inner = AbortController::new();
    let remove = reg.add_export_contents(contents_id);

    let (stop_tx, stop_rx) = oneshot::channel::<AppExportError>();
    let stop_tx = Arc::new(Mutex::new(Some(stop_tx)));

    let timer: Box<dyn TimerHandle> = {
        let stop_tx = Arc::clone(&stop_tx);
        let inner_clone = inner.clone();
        options.schedule.schedule(
            Box::new(move || {
                if let Some(tx) = stop_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    drop(tx.send(AppExportError::Timeout));
                }
                inner_clone.abort();
            }),
            options.timeout_ms,
        )
    };

    let caller_guard = options.signal.as_ref().map(|caller| {
        let stop_tx = Arc::clone(&stop_tx);
        let inner_clone = inner.clone();
        let caller_clone = caller.clone();
        caller.on_abort(Arc::new(move || {
            let err = AppExportError::from_abort(&caller_clone);
            if let Some(tx) = stop_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                drop(tx.send(err));
            }
            inner_clone.abort();
        }))
    });

    let work_fut = work(inner.signal());
    let outcome = tokio::select! {
        biased;
        err_res = stop_rx => {
            match err_res {
                Ok(err) => Err(err),
                Err(_) => Err(AppExportError::Timeout),
            }
        }
        res = work_fut => res,
    };

    timer.cancel();
    drop(caller_guard);
    inner.abort();
    remove();
    outcome
}

/// Outcome of [`wait_for_quiet_network`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuietNetworkOutcome {
    /// Network went quiet for at least `quiet_ms`.
    Quiet,
    /// `cap_ms` elapsed since `started_at`.
    Cap,
}

/// Options for [`wait_for_quiet_network`].
pub struct QuietNetworkOptions<'a> {
    /// Read the most recent request timestamp (ms).
    pub last_request_at: Box<dyn FnMut() -> Option<i64> + Send + 'a>,
    /// Current clock timestamp (ms).
    pub now: Box<dyn FnMut() -> i64 + Send + 'a>,
    /// Sleep implementation `(ms, signal) -> Future<()>`.
    pub sleep: Box<dyn FnMut(u64, Option<AbortSignal>) -> BoxFuture<'static, ()> + Send + 'a>,
    /// Start timestamp (defaults to `now()`).
    pub started_at: Option<i64>,
    /// Quiet window in ms (defaults to [`APP_EXPORT_QUIET_MS`]).
    pub quiet_ms: u64,
    /// Upper cap in ms (defaults to [`APP_EXPORT_SETTLE_CAP_MS`]).
    pub cap_ms: u64,
    /// Optional abort signal.
    pub signal: Option<AbortSignal>,
}

/// Wait until no request has started for `quiet_ms` or `cap_ms` has passed since `started_at`.
pub async fn wait_for_quiet_network(
    mut options: QuietNetworkOptions<'_>,
) -> Result<QuietNetworkOutcome, AppExportError> {
    let started_at = options.started_at.unwrap_or_else(|| (options.now)());
    let quiet_i64 = options.quiet_ms as i64;
    let cap_i64 = options.cap_ms as i64;
    loop {
        if let Some(ref sig) = options.signal
            && sig.is_aborted()
        {
            return Err(AppExportError::from_abort(sig));
        }
        let now = (options.now)();
        let last = started_at.max((options.last_request_at)().unwrap_or(started_at));
        if now.saturating_sub(last) >= quiet_i64 {
            return Ok(QuietNetworkOutcome::Quiet);
        }
        if now.saturating_sub(started_at) >= cap_i64 {
            return Ok(QuietNetworkOutcome::Cap);
        }
        let until_quiet = quiet_i64.saturating_sub(now.saturating_sub(last));
        let until_cap = cap_i64.saturating_sub(now.saturating_sub(started_at));
        let step = until_quiet.min(until_cap).max(1) as u64;
        (options.sleep)(step, options.signal.clone()).await;
    }
}

/// Waits for fonts and two frames so captures match what a person sees.
pub const APP_EXPORT_SETTLE_SCRIPT: &str = r##"new Promise((resolve) => {
  const settle = () => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(resolve, 100)));
  if (document.fonts && document.fonts.ready) document.fonts.ready.then(settle, settle); else settle();
})"##;

/// Applies the three dark-mode flags to `document.documentElement`.
pub const APP_EXPORT_DARK_SCRIPT: &str = r##"(() => {
  const root = document.documentElement;
  if (!root) return;
  root.style.colorScheme = "dark";
  root.setAttribute("data-theme", "dark");
  root.classList.add("dark");
})()"##;

/// Verifies a component card mounted non-empty DOM/text inside `#aiden-card-root` without an error boundary.
pub const COMPONENT_SNAPSHOT_READY_SCRIPT: &str = r##"(() => { const r = document.querySelector("#aiden-card-root"); return Boolean(r && (r.firstElementChild || r.textContent?.trim())) && !window.__aidenLastCardError && !document.querySelector("[data-aiden-card-error]"); })()"##;

/// Pixel dimensions of a [`SnapshotNativeImage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotSize {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// Resize options for [`SnapshotNativeImage::resize`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotResizeOptions {
    /// Target width in pixels.
    pub width: u32,
    /// Target height in pixels.
    pub height: u32,
    /// Optional quality hint (`"good" | "better" | "best"`).
    pub quality: Option<&'static str>,
}

/// Structural subset of Electron's `NativeImage` needed by [`encode_bounded_snapshot_png`].
pub trait SnapshotNativeImage: Send + Sync {
    /// Whether the image is empty (0×0 or invalid).
    fn is_empty(&self) -> bool;
    /// Pixel dimensions of the image.
    fn get_size(&self) -> SnapshotSize;
    /// Return a resized copy of the image.
    fn resize(&self, options: SnapshotResizeOptions) -> Arc<dyn SnapshotNativeImage>;
    /// Encode the image as PNG bytes.
    fn to_png(&self) -> Vec<u8>;
}

/// Failure reason from [`encode_bounded_snapshot_png`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotPngError {
    /// Image was empty.
    Empty,
    /// Encoded PNG still exceeded `max_bytes` after all downscale steps.
    TooLarge,
}

/// Output of [`encode_bounded_snapshot_png`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedSnapshotPng {
    /// Encoded PNG bytes.
    pub png: Vec<u8>,
    /// Final width in pixels.
    pub width: u32,
    /// Final height in pixels.
    pub height: u32,
    /// Byte length of `png`.
    pub bytes: usize,
    /// Whether any pre-scale or iterative downscale occurred.
    pub downscaled: bool,
}

/// Encode `image` as a PNG within `max_bytes` (default 512 KiB), pre-scaling over 2 MP and downscaling up to 6 steps.
pub fn encode_bounded_snapshot_png(
    image: Arc<dyn SnapshotNativeImage>,
    max_bytes: usize,
) -> Result<EncodedSnapshotPng, SnapshotPngError> {
    if image.is_empty() {
        return Err(SnapshotPngError::Empty);
    }
    let mut current = image;
    let mut size = current.get_size();
    let mut downscaled = false;

    let pixels = u64::from(size.width) * u64::from(size.height);
    if pixels > COMPONENT_SNAPSHOT_MAX_PIXELS {
        let ratio = (COMPONENT_SNAPSHOT_MAX_PIXELS as f64 / pixels as f64).sqrt();
        let next_w = ((f64::from(size.width) * ratio).round() as u32).max(COMPONENT_SNAPSHOT_MIN_SIDE);
        let next_h = ((f64::from(size.height) * ratio).round() as u32).max(COMPONENT_SNAPSHOT_MIN_SIDE);
        if next_w < size.width || next_h < size.height {
            current = current.resize(SnapshotResizeOptions { width: next_w, height: next_h, quality: Some("good") });
            size = current.get_size();
            downscaled = true;
        }
    }

    let mut png = current.to_png();
    for _step in 0..COMPONENT_SNAPSHOT_MAX_DOWNSCALE_STEPS {
        if png.len() <= max_bytes {
            break;
        }
        if size.width <= COMPONENT_SNAPSHOT_MIN_SIDE || size.height <= COMPONENT_SNAPSHOT_MIN_SIDE {
            break;
        }
        let ratio = ((max_bytes as f64 / png.len() as f64).sqrt() * 0.85).clamp(0.25, 0.85);
        let next_w = ((f64::from(size.width) * ratio).round() as u32).max(1);
        let next_h = ((f64::from(size.height) * ratio).round() as u32).max(1);
        if next_w >= size.width && next_h >= size.height {
            break;
        }
        current = current.resize(SnapshotResizeOptions { width: next_w, height: next_h, quality: Some("good") });
        png = current.to_png();
        size = current.get_size();
        downscaled = true;
    }

    if png.len() > max_bytes {
        return Err(SnapshotPngError::TooLarge);
    }
    let bytes = png.len();
    Ok(EncodedSnapshotPng { png, width: size.width, height: size.height, bytes, downscaled })
}
