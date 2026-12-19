//! port-of: main/services/design-canvas/app-frames/app-export-core.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::app_frames::app_export_core::{
    APP_EXPORT_DARK_SCRIPT, APP_EXPORT_QUIET_MS, APP_EXPORT_SETTLE_CAP_MS, APP_EXPORT_SETTLE_SCRIPT, AppExportError,
    AppExportPixels, AppExportRegOptions, AppExportViewport, COMPONENT_SNAPSHOT_MAX_BYTES,
    COMPONENT_SNAPSHOT_READY_SCRIPT, ExportBluetoothEvent, ExportContents, ExportNavigationEvent, ExportRegistry,
    ExportWindowOpenAction, QuietNetworkOptions, QuietNetworkOutcome, SnapshotNativeImage, SnapshotPngError,
    SnapshotResizeOptions, SnapshotSize, abortable_sleep, app_export_pixels, app_export_window_options,
    encode_bounded_snapshot_png, guard_app_export_contents, wait_for_quiet_network, with_app_export_registration,
};
use aiden_design_canvas::app_frames::app_frame_registry::{AppFrameRegistry, AppFrameRegistryOptions};
use aiden_design_canvas::app_frames::support::{
    AbortController, AbortSignal, NoopTimerHandle, TimerHandle, TimerScheduler, validate_js_expression,
};
use serde_json::json;

use crate::js_dom::JsPage;

type NavListener = Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>;
type BluetoothListener = Arc<dyn Fn(&mut ExportBluetoothEvent) + Send + Sync>;

#[derive(Default)]
struct FakeExportContents {
    zoom_factors: Mutex<Vec<f64>>,
    webrtc_policy: Mutex<Option<&'static str>>,
    window_open_handler: Mutex<Option<Arc<dyn Fn() -> ExportWindowOpenAction + Send + Sync>>>,
    did_navigate: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
    will_navigate: Mutex<Vec<NavListener>>,
    will_redirect: Mutex<Vec<NavListener>>,
    will_frame_navigate: Mutex<Vec<NavListener>>,
    bluetooth: Mutex<Vec<BluetoothListener>>,
}

impl ExportContents for FakeExportContents {
    fn on_did_navigate(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.did_navigate.lock().unwrap().push(listener);
    }
    fn on_will_navigate(&self, listener: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>) {
        self.will_navigate.lock().unwrap().push(listener);
    }
    fn on_will_redirect(&self, listener: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>) {
        self.will_redirect.lock().unwrap().push(listener);
    }
    fn on_will_frame_navigate(&self, listener: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>) {
        self.will_frame_navigate.lock().unwrap().push(listener);
    }
    fn on_select_bluetooth_device(&self, listener: Arc<dyn Fn(&mut ExportBluetoothEvent) + Send + Sync>) {
        self.bluetooth.lock().unwrap().push(listener);
    }
    fn set_zoom_factor(&self, factor: f64) {
        self.zoom_factors.lock().unwrap().push(factor);
    }
    fn set_window_open_handler(&self, handler: Arc<dyn Fn() -> ExportWindowOpenAction + Send + Sync>) {
        *self.window_open_handler.lock().unwrap() = Some(handler);
    }
    fn set_webrtc_ip_handling_policy(&self, policy: &'static str) {
        *self.webrtc_policy.lock().unwrap() = Some(policy);
    }
}

struct FakeImage {
    width: u32,
    height: u32,
    bytes_per_pixel: f64,
    encode_calls: Arc<AtomicUsize>,
    min_bytes: usize,
}

impl FakeImage {
    fn new(width: u32, height: u32, bytes_per_pixel: f64, min_bytes: usize) -> Arc<Self> {
        Arc::new(Self { width, height, bytes_per_pixel, encode_calls: Arc::new(AtomicUsize::new(0)), min_bytes })
    }
}

impl SnapshotNativeImage for FakeImage {
    fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    fn get_size(&self) -> SnapshotSize {
        SnapshotSize { width: self.width, height: self.height }
    }

    fn resize(&self, options: SnapshotResizeOptions) -> Arc<dyn SnapshotNativeImage> {
        Arc::new(Self {
            width: options.width,
            height: options.height,
            bytes_per_pixel: self.bytes_per_pixel,
            encode_calls: Arc::clone(&self.encode_calls),
            min_bytes: self.min_bytes,
        })
    }

    fn to_png(&self) -> Vec<u8> {
        self.encode_calls.fetch_add(1, Ordering::SeqCst);
        let len = ((f64::from(self.width) * f64::from(self.height) * self.bytes_per_pixel).round() as usize)
            .max(self.min_bytes);
        vec![0x89; len]
    }
}

struct TriggerScheduler {
    cbs: Mutex<Vec<Box<dyn FnOnce() + Send + 'static>>>,
}

impl TriggerScheduler {
    fn new() -> Arc<Self> {
        Arc::new(Self { cbs: Mutex::new(Vec::new()) })
    }

    fn fire_all(&self) {
        let list = std::mem::take(&mut *self.cbs.lock().unwrap());
        for cb in list {
            cb();
        }
    }
}

impl TimerScheduler for TriggerScheduler {
    fn schedule(&self, callback: Box<dyn FnOnce() + Send + 'static>, _ms: u64) -> Box<dyn TimerHandle> {
        self.cbs.lock().unwrap().push(callback);
        Box::new(NoopTimerHandle)
    }
}

/// ts: the export window is hidden, sandboxed, dialog-free, preload-free, at zoom 1, on the default session
#[test]
fn export_window_options_hardened_on_default_session() {
    let opts = app_export_window_options(AppExportViewport { width: 1280, height: 800 });
    assert!(!opts.show);
    assert_eq!(opts.width, 1280);
    assert_eq!(opts.height, 800);
    assert!(opts.use_content_size);
    assert!(opts.paint_when_initially_hidden);
    assert!(opts.enable_larger_than_screen);
    assert!(opts.skip_taskbar);
    assert!(!opts.focusable);
    assert_eq!(opts.preload, None);
    assert_eq!(opts.session, None);
    assert_eq!(opts.partition, None);
    assert!(opts.web_preferences.sandbox);
    assert!(opts.web_preferences.context_isolation);
    assert!(!opts.web_preferences.node_integration);
    assert!(!opts.web_preferences.background_throttling);
    assert!(!opts.web_preferences.spellcheck);
    assert!(opts.web_preferences.disable_dialogs);
    assert_eq!(opts.web_preferences.zoom_factor, 1.0);
}

/// ts: a PNG is the viewport's width by the page's height, at 1×, never shorter than the viewport
#[test]
fn export_pixels_matches_viewport_width_and_clamped_page_height() {
    let vp = AppExportViewport { width: 1280, height: 800 };
    assert_eq!(app_export_pixels(vp, 500.0, 4000), AppExportPixels { width: 1280, height: 800 });
    assert_eq!(app_export_pixels(vp, 1200.2, 4000), AppExportPixels { width: 1280, height: 1201 });
    assert_eq!(app_export_pixels(vp, 9000.0, 4000), AppExportPixels { width: 1280, height: 4000 });
    assert_eq!(app_export_pixels(vp, f64::NAN, 4000), AppExportPixels { width: 1280, height: 800 });
}

/// ts: the export window sets zoom 1 on each commit, opens nothing and goes nowhere but its app
#[test]
fn guard_export_contents_sets_zoom_and_restricts_navigation() {
    let contents = Arc::new(FakeExportContents::default());
    let guard = guard_app_export_contents(contents.clone(), "http://127.0.0.1:4173");

    assert_eq!(*contents.webrtc_policy.lock().unwrap(), Some("disable_non_proxied_udp"));
    let open_res = (contents.window_open_handler.lock().unwrap().as_ref().unwrap())();
    assert_eq!(open_res, ExportWindowOpenAction::Deny);

    for l in contents.did_navigate.lock().unwrap().iter() {
        l();
    }
    assert_eq!(*contents.zoom_factors.lock().unwrap(), vec![1.0]);

    // will-navigate always prevented
    let mut wn = ExportNavigationEvent::new("http://127.0.0.1:4173/other", true);
    for l in contents.will_navigate.lock().unwrap().iter() {
        l(&mut wn);
    }
    assert!(wn.prevented);

    // will-redirect: same-origin main frame allowed, cross-origin or subframe prevented
    let mut r_ok = ExportNavigationEvent::new("http://127.0.0.1:4173/login", true);
    let mut r_ext = ExportNavigationEvent::new("https://evil.example/", true);
    let mut r_sub = ExportNavigationEvent::new("http://127.0.0.1:4173/frame", false);
    for l in contents.will_redirect.lock().unwrap().iter() {
        l(&mut r_ok);
        l(&mut r_ext);
        l(&mut r_sub);
    }
    assert!(!r_ok.prevented);
    assert!(r_ext.prevented);
    assert!(r_sub.prevented);

    // will-frame-navigate: first main-frame load on app origin allowed; after mark_loaded, prevented
    let mut f1 = ExportNavigationEvent::new("http://127.0.0.1:4173/", true);
    for l in contents.will_frame_navigate.lock().unwrap().iter() {
        l(&mut f1);
    }
    assert!(!f1.prevented);
    guard.mark_loaded();
    let mut f2 = ExportNavigationEvent::new("http://127.0.0.1:4173/next", true);
    for l in contents.will_frame_navigate.lock().unwrap().iter() {
        l(&mut f2);
    }
    assert!(f2.prevented);
}

/// ts: the export window answers a Bluetooth chooser with no device, so Electron never picks the first one
#[test]
fn guard_export_contents_cancels_bluetooth_chooser() {
    let contents = Arc::new(FakeExportContents::default());
    let _guard = guard_app_export_contents(contents.clone(), "http://127.0.0.1:4173");
    let mut ev = ExportBluetoothEvent::default();
    for l in contents.bluetooth.lock().unwrap().iter() {
        l(&mut ev);
    }
    assert!(ev.prevented);
    assert_eq!(ev.chosen_device.as_deref(), Some(""));
}

/// ts: the export window is registered for the render's life and unregistered on success, failure and timeout
#[tokio::test]
async fn export_registration_lifecycle_success_failure_timeout() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));

    // Missing registry refuses
    let no_reg = with_app_export_registration::<(), _>(
        None,
        10,
        |_sig| Box::pin(async { Ok(()) }),
        AppExportRegOptions::default(),
    )
    .await;
    assert_eq!(no_reg, Err(AppExportError::NoRegistry));

    // Success unregisters
    let reg_c = Arc::clone(&reg);
    let ok = with_app_export_registration(
        Some(reg.as_ref() as &dyn ExportRegistry),
        10,
        move |_sig| {
            Box::pin(async move {
                assert!(reg_c.is_export_contents(10));
                Ok(42)
            })
        },
        AppExportRegOptions::default(),
    )
    .await;
    assert_eq!(ok, Ok(42));
    assert!(!reg.is_export_contents(10));

    // Failure unregisters
    let err = with_app_export_registration::<(), _>(
        Some(reg.as_ref() as &dyn ExportRegistry),
        11,
        |_sig| Box::pin(async { Err(AppExportError::Other("boom".to_owned())) }),
        AppExportRegOptions::default(),
    )
    .await;
    assert_eq!(err, Err(AppExportError::Other("boom".to_owned())));
    assert!(!reg.is_export_contents(11));

    // Timeout unregisters
    let sched = TriggerScheduler::new();
    let sched_fire = Arc::clone(&sched);
    let reg_t = Arc::clone(&reg);
    let timed = with_app_export_registration::<(), _>(
        Some(reg.as_ref() as &dyn ExportRegistry),
        12,
        move |_sig| {
            Box::pin(async move {
                assert!(reg_t.is_export_contents(12));
                sched_fire.fire_all();
                std::future::pending::<Result<(), AppExportError>>().await
            })
        },
        AppExportRegOptions { timeout_ms: 100, schedule: sched, signal: None },
    )
    .await;
    assert_eq!(timed, Err(AppExportError::Timeout));
    assert!(!reg.is_export_contents(12));
}

/// ts: the app has settled after 500 ms with no request started, or at the 15 s cap
#[tokio::test]
async fn quiet_network_settles_at_500ms_or_15s_cap() {
    // Quiet case: request at t=100, quiet at t=600
    let now = Arc::new(Mutex::new(0i64));
    let last_req = Arc::new(Mutex::new(Some(100i64)));
    let now_c = Arc::clone(&now);
    let now_s = Arc::clone(&now);
    let last_c = Arc::clone(&last_req);
    let res = wait_for_quiet_network(QuietNetworkOptions {
        last_request_at: Box::new(move || *last_c.lock().unwrap()),
        now: Box::new(move || *now_c.lock().unwrap()),
        sleep: Box::new(move |ms, _sig| {
            *now_s.lock().unwrap() += ms as i64;
            Box::pin(async {})
        }),
        started_at: Some(0),
        quiet_ms: APP_EXPORT_QUIET_MS,
        cap_ms: APP_EXPORT_SETTLE_CAP_MS,
        signal: None,
    })
    .await;
    assert_eq!(res, Ok(QuietNetworkOutcome::Quiet));
    assert_eq!(*now.lock().unwrap(), 600);

    // Cap case: constant requests every tick -> hits 15 000 ms cap
    let now2 = Arc::new(Mutex::new(0i64));
    let now2_c = Arc::clone(&now2);
    let now2_l = Arc::clone(&now2);
    let now2_s = Arc::clone(&now2);
    let res2 = wait_for_quiet_network(QuietNetworkOptions {
        last_request_at: Box::new(move || Some(*now2_l.lock().unwrap())),
        now: Box::new(move || *now2_c.lock().unwrap()),
        sleep: Box::new(move |ms, _sig| {
            *now2_s.lock().unwrap() += ms as i64;
            Box::pin(async {})
        }),
        started_at: Some(0),
        quiet_ms: APP_EXPORT_QUIET_MS,
        cap_ms: APP_EXPORT_SETTLE_CAP_MS,
        signal: None,
    })
    .await;
    assert_eq!(res2, Ok(QuietNetworkOutcome::Cap));
    assert_eq!(*now2.lock().unwrap(), APP_EXPORT_SETTLE_CAP_MS as i64);
}

/// ts: the dark script sets the same three things the bridge's Dark switch does
#[test]
fn dark_script_sets_color_scheme_data_theme_and_dark_class() {
    assert!(validate_js_expression(APP_EXPORT_DARK_SCRIPT).is_ok());
    assert!(validate_js_expression(APP_EXPORT_SETTLE_SCRIPT).is_ok());
    let page = JsPage::new("<!doctype html><html><body></body></html>", "http://127.0.0.1:4173/");
    page.eval_void(APP_EXPORT_DARK_SCRIPT);
    assert_eq!(page.eval_json("document.documentElement.style.colorScheme"), json!("dark"));
    assert_eq!(page.eval_json("document.documentElement.getAttribute('data-theme')"), json!("dark"));
    assert_eq!(page.eval_json("document.documentElement.classList.contains('dark')"), json!(true));
}

/// ts: 4a: withAppExportRegistration and waitForQuietNetwork stop on an aborted signal, with the caller's AbortError
#[tokio::test]
async fn registration_and_quiet_network_stop_on_abort() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let ctrl = AbortController::new();
    let ctrl_c = ctrl.clone();
    let res = with_app_export_registration::<(), _>(
        Some(reg.as_ref() as &dyn ExportRegistry),
        20,
        move |inner| {
            Box::pin(async move {
                ctrl_c.abort();
                inner.cancelled().await;
                std::future::pending::<Result<(), AppExportError>>().await
            })
        },
        AppExportRegOptions { signal: Some(ctrl.signal()), ..AppExportRegOptions::default() },
    )
    .await;
    assert!(matches!(res, Err(AppExportError::Aborted(_))));
    assert!(!reg.is_export_contents(20));

    let ctrl2 = AbortController::new();
    ctrl2.abort();
    let q = wait_for_quiet_network(QuietNetworkOptions {
        last_request_at: Box::new(|| None),
        now: Box::new(|| 0),
        sleep: Box::new(|_ms, _sig| Box::pin(async {})),
        started_at: Some(0),
        quiet_ms: 500,
        cap_ms: 15_000,
        signal: Some(ctrl2.signal()),
    })
    .await;
    assert!(matches!(q, Err(AppExportError::Aborted(_))));
}

/// ts: 4a: after a timeout the work sees its signal aborted, rejects with AppExportTimeout, and its late rejection raises no unhandledRejection
#[tokio::test]
async fn timeout_aborts_inner_signal_and_returns_timeout() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let sched = TriggerScheduler::new();
    let sched_c = Arc::clone(&sched);
    let inner_sig_holder: Arc<Mutex<Option<AbortSignal>>> = Arc::new(Mutex::new(None));
    let holder_c = Arc::clone(&inner_sig_holder);
    let res = with_app_export_registration::<(), _>(
        Some(reg.as_ref() as &dyn ExportRegistry),
        21,
        move |inner| {
            *holder_c.lock().unwrap() = Some(inner);
            Box::pin(async move {
                sched_c.fire_all();
                std::future::pending::<Result<(), AppExportError>>().await
            })
        },
        AppExportRegOptions { timeout_ms: 10, schedule: sched, signal: None },
    )
    .await;
    assert_eq!(res, Err(AppExportError::Timeout));
    assert!(inner_sig_holder.lock().unwrap().as_ref().unwrap().is_aborted());
}

/// ts: 4a: an already-aborted signal refuses before registering
#[tokio::test]
async fn already_aborted_signal_refuses_before_registering() {
    struct CountingReg(AtomicUsize);
    impl ExportRegistry for CountingReg {
        fn add_export_contents(&self, _id: i64) -> Box<dyn FnOnce() + Send> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::new(|| {})
        }
        fn last_export_request(&self, _id: i64) -> Option<i64> {
            None
        }
    }
    let reg = CountingReg(AtomicUsize::new(0));
    let ctrl = AbortController::new();
    ctrl.abort();
    let res = with_app_export_registration::<(), _>(
        Some(&reg),
        22,
        |_sig| Box::pin(async { Ok(()) }),
        AppExportRegOptions { signal: Some(ctrl.signal()), ..AppExportRegOptions::default() },
    )
    .await;
    assert!(matches!(res, Err(AppExportError::Aborted(_))));
    assert_eq!(reg.0.load(Ordering::SeqCst), 0, "must not register when already aborted");
}

/// ts: 4a: ten calls sharing one signal leave no abort listeners on it, and a call with no signal works as before
#[tokio::test]
async fn ten_calls_sharing_signal_leave_no_listeners() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let ctrl = AbortController::new();
    let sig = ctrl.signal();
    for i in 0..10 {
        let ok = with_app_export_registration(
            Some(reg.as_ref() as &dyn ExportRegistry),
            100 + i,
            |_inner| Box::pin(async move { Ok(i) }),
            AppExportRegOptions { signal: Some(sig.clone()), ..AppExportRegOptions::default() },
        )
        .await;
        assert_eq!(ok, Ok(i));
    }
    assert_eq!(sig.listener_count(), 0);

    let no_sig = with_app_export_registration(
        Some(reg.as_ref() as &dyn ExportRegistry),
        200,
        |_inner| Box::pin(async { Ok("ok") }),
        AppExportRegOptions::default(),
    )
    .await;
    assert_eq!(no_sig, Ok("ok"));
}

/// ts: 4a: an abort mid-sleep clears the sleep's timer at once
#[tokio::test]
async fn abort_mid_sleep_returns_immediately() {
    let ctrl = AbortController::new();
    let sig = ctrl.signal();
    let ctrl_c = ctrl.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        ctrl_c.abort();
    });
    let start = tokio::time::Instant::now();
    abortable_sleep(60_000, Some(&sig)).await;
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
}

/// ts: 6c: encodeBoundedSnapshotPng passes through images within 512 KiB untouched
#[test]
fn encode_bounded_snapshot_png_passes_through_under_cap() {
    let img = FakeImage::new(800, 600, 0.5, 1024);
    let res = encode_bounded_snapshot_png(img, COMPONENT_SNAPSHOT_MAX_BYTES).unwrap();
    assert!(!res.downscaled);
    assert_eq!(res.width, 800);
    assert_eq!(res.height, 600);
    assert!(res.bytes <= COMPONENT_SNAPSHOT_MAX_BYTES);
}

/// ts: 6c: encodeBoundedSnapshotPng downscales oversized captures preserving aspect ratio until under 512 KiB
#[test]
fn encode_bounded_snapshot_png_downscales_preserving_aspect_ratio() {
    let img = FakeImage::new(1600, 800, 1.0, 0); // 1.28 MB initially (> 512 KiB)
    let res = encode_bounded_snapshot_png(img, COMPONENT_SNAPSHOT_MAX_BYTES).unwrap();
    assert!(res.downscaled);
    assert!(res.bytes <= COMPONENT_SNAPSHOT_MAX_BYTES);
    let ratio = f64::from(res.width) / f64::from(res.height);
    assert!((ratio - 2.0).abs() < 0.05, "aspect ratio preserved: {ratio}");
}

/// ts: 6c: encodeBoundedSnapshotPng returns too-large when PNG cannot fit cap, and empty for empty images
#[test]
fn encode_bounded_snapshot_png_too_large_and_empty() {
    let empty = FakeImage::new(0, 0, 1.0, 0);
    assert_eq!(encode_bounded_snapshot_png(empty, COMPONENT_SNAPSHOT_MAX_BYTES), Err(SnapshotPngError::Empty));

    let stubborn = FakeImage::new(400, 400, 1.0, COMPONENT_SNAPSHOT_MAX_BYTES + 100);
    assert_eq!(encode_bounded_snapshot_png(stubborn, COMPONENT_SNAPSHOT_MAX_BYTES), Err(SnapshotPngError::TooLarge));
}

/// ts: 6c: encodeBoundedSnapshotPng pre-scales 4000x4000 captures before encoding so at most 2 PNG encodes run (Main m2)
#[test]
fn encode_bounded_snapshot_png_prescales_4000x4000_within_2_encodes() {
    let img = FakeImage::new(4000, 4000, 0.2, 0);
    let counter = Arc::clone(&img.encode_calls);
    let res = encode_bounded_snapshot_png(img, COMPONENT_SNAPSHOT_MAX_BYTES).unwrap();
    assert!(res.downscaled);
    assert!(res.bytes <= COMPONENT_SNAPSHOT_MAX_BYTES);
    assert!(counter.load(Ordering::SeqCst) <= 2, "at most 2 PNG encodes ran");
}

/// ts: 6c: COMPONENT_SNAPSHOT_READY_SCRIPT rejects blank root and error boundary renders, and accepts text-only cards (Main m3)
#[test]
fn component_snapshot_ready_script_rejects_blank_and_error_accepts_text() {
    assert!(validate_js_expression(COMPONENT_SNAPSHOT_READY_SCRIPT).is_ok());
    let blank = JsPage::new(r#"<div id="aiden-card-root">   </div>"#, "http://127.0.0.1:5200/");
    assert_eq!(blank.eval_json(COMPONENT_SNAPSHOT_READY_SCRIPT), json!(false));

    let err_attr = JsPage::new(
        r#"<div id="aiden-card-root"><div data-aiden-card-error="1">Crash</div></div>"#,
        "http://127.0.0.1:5200/",
    );
    assert_eq!(err_attr.eval_json(COMPONENT_SNAPSHOT_READY_SCRIPT), json!(false));

    let err_global = JsPage::new(r#"<div id="aiden-card-root"><span>Ok</span></div>"#, "http://127.0.0.1:5200/");
    err_global.eval_void("window.__aidenLastCardError = { message: 'boom' };");
    assert_eq!(err_global.eval_json(COMPONENT_SNAPSHOT_READY_SCRIPT), json!(false));

    let text_only = JsPage::new(r#"<div id="aiden-card-root">Hello Card</div>"#, "http://127.0.0.1:5200/");
    assert_eq!(text_only.eval_json(COMPONENT_SNAPSHOT_READY_SCRIPT), json!(true));
}
