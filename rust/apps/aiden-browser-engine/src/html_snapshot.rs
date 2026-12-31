//! One-shot offline HTML visual snapshot worker (`aiden-browser-engine --html-snapshot`),
//! mirroring `main/services/visual-snapshot-main.ts`:
//!
//! 1. Reads one `HtmlSnapshotRequest` JSON line from stdin.
//! 2. Boots CEF in an ephemeral throwaway profile with strict offline request blocking
//!    (only `data:`, `about:`, and `blob:` loads are allowed; every network request is canceled).
//!    Says `{"browserUp":true}` when it is up, if the request asks for that.
//! 3. Loads the host page hosting `<iframe sandbox="allow-scripts">` on `#f6f7f9`
//!    with `padding` around `columnWidth`, listening for the guest bridge's `aiden:generative-ui:resize` messages.
//! 4. Waits for the guest height to settle (400 ms quiet window, matching `SETTLE_MS`), resizes
//!    the offscreen viewport to `(columnWidth + 2*padding, height + 2*padding)`, waits for two
//!    animation frames + fresh CEF `on_paint`, encodes PNG, and prints
//!    `{"pngBase64", "width", "height", "errors"}`.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use cef::{
    BrowserSettings, CefString, ImplBrowser, ImplBrowserHost, ImplDictionaryValue, ImplPreferenceManager, ImplValue,
    PaintElementType, RequestContextSettings, WindowInfo,
};
use serde_json::{Value, json};

use crate::cef_runtime::CefRuntime;
use crate::handlers::{
    EventSink, PaintedFrame, SidecarTabClient, TabCdpObserver, TabDialogHandler, TabDisplayHandler, TabDownloadHandler,
    TabFindHandler, TabLifeSpanHandler, TabLoadHandler, TabMeta, TabPermissionHandler, TabRenderHandler,
    TabRequestHandler, ViewRectState, bgra_to_png,
};
use crate::page_reach::PageReach;
use crate::profile::Profile;
use crate::protocol::HtmlSnapshotRequest;

const CANVAS: &str = "#f6f7f9";
/// `MIN_INLINE_VISUAL_HEIGHT` (`renderer/shared/generative-ui-bridge.ts`).
const MIN_INLINE_VISUAL_HEIGHT: u32 = 64;
/// `MAX_INLINE_VISUAL_HEIGHT`.
const MAX_INLINE_VISUAL_HEIGHT: u32 = 1600;
/// `GENERATIVE_UI_RESIZE_MESSAGE`: what the guest bridge posts with its body height.
const RESIZE_MESSAGE: &str = "aiden:generative-ui:resize";
const SETTLE_MS: u64 = 400;
/// A preview reports at most this many distinct errors, each cut to 300 characters.
const MAX_PREVIEW_ERRORS: usize = 8;
const MAX_PREVIEW_ERROR_CHARS: usize = 300;
/// `HOST_PAGE_CSP`: `GENERATIVE_UI_GUEST_CSP` (`renderer/shared/generative-ui.ts`) with
/// `frame-src 'none'` swapped for the one srcdoc frame, since a srcdoc document inherits this
/// page's policy on top of its own.
const HOST_PAGE_CSP: &str = "default-src 'none'; script-src 'unsafe-inline' aiden-genui://chart.js aiden-genui://plotly.js aiden-genui://katex.js; style-src 'unsafe-inline' aiden-genui://katex.css aiden-genui://aiden-ui.css; img-src data: blob:; font-src data:; connect-src 'none'; frame-src about:srcdoc; object-src 'none'; base-uri 'none'; form-action 'none'; worker-src 'none'; media-src data:; webrtc 'block'";

/// The page around the guest. The guest's document is set once this has loaded: Chromium opens no
/// address longer than 2 MB, and a visual with its chart library inlined is longer.
fn build_host_page(width: u32, padding: u32) -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="{HOST_PAGE_CSP}"><style>
html,body{{margin:0;background:{CANVAS};}}
body{{padding:{padding}px;}}
iframe{{border:0;display:block;width:{width}px;height:{MIN_INLINE_VISUAL_HEIGHT}px;}}
</style></head><body><iframe sandbox="allow-scripts"></iframe><script>
window.__snap = {{ height: 0, changedAt: 0 }};
addEventListener("message", (event) => {{
  const data = event.data;
  if (!data || data.type !== "{RESIZE_MESSAGE}" || typeof data.height !== "number") return;
  const height = Math.max({MIN_INLINE_VISUAL_HEIGHT}, Math.min({MAX_INLINE_VISUAL_HEIGHT}, Math.ceil(data.height)));
  document.querySelector("iframe").style.height = height + "px";
  window.__snap = {{ height, changedAt: Date.now() }};
}});
</script></body></html>"#
    )
}

fn set_int_pref(ctx: &cef::RequestContext, name: &str, value: i32) {
    let key = CefString::from(name);
    if ctx.has_preference(Some(&key)) == 0 {
        return;
    }
    let Some(mut val) = cef::value_create() else { return };
    val.set_int(value);
    // `CefString::default()` maps to NULL, which CEF's `SetPreference` rejects.
    let mut err = CefString::from(" ");
    if ctx.set_preference(Some(&key), Some(&mut val), Some(&mut err)) == 0 {
        eprintln!("html-snapshot: set_preference({name}) failed: {err}");
    }
}

fn set_bool_pref(ctx: &cef::RequestContext, name: &str, value: bool) {
    let key = CefString::from(name);
    if ctx.has_preference(Some(&key)) == 0 {
        return;
    }
    let Some(mut val) = cef::value_create() else { return };
    val.set_bool(i32::from(value));
    let mut err = CefString::from(" ");
    if ctx.set_preference(Some(&key), Some(&mut val), Some(&mut err)) == 0 {
        eprintln!("html-snapshot: set_preference({name}) failed: {err}");
    }
}

fn pump_once() {
    cef::do_message_loop_work();
    #[cfg(target_os = "macos")]
    crate::mac_app::pump_run_loop(0.004);
    #[cfg(not(target_os = "macos"))]
    std::thread::sleep(Duration::from_millis(4));
}

pub fn run_html_snapshot() -> i32 {
    let stdin = std::io::stdin();
    let mut line = String::new();
    if stdin.lock().read_line(&mut line).is_err() || line.trim().is_empty() {
        writeln!(std::io::stdout(), r#"{{"error":"empty html snapshot request"}}"#).ok();
        return 1;
    }
    let req: HtmlSnapshotRequest = match serde_json::from_str(line.trim()) {
        Ok(r) => r,
        Err(err) => {
            writeln!(std::io::stdout(), "{}", json!({ "error": format!("invalid request: {err}") })).ok();
            return 1;
        }
    };

    let (pump_tx, _pump_rx) = std::sync::mpsc::channel::<i64>();
    let profile = Profile::open(true);
    let downloads_dir = profile.root.join("downloads");
    let cef = CefRuntime::initialize(profile, pump_tx);
    let mut stdout = std::io::stdout();
    if req.announce_browser {
        // The host's time limit for the visual starts here, as ours does.
        writeln!(stdout, r#"{{"browserUp":true}}"#).ok();
        stdout.flush().ok();
    }

    let result = capture_once(&req, downloads_dir);

    let out = match result {
        Ok(Snapshot { png, width, height, errors }) => json!({
            "pngBase64": base64::engine::general_purpose::STANDARD.encode(png),
            "width": width,
            "height": height,
            "errors": errors,
        }),
        Err(err) => json!({ "error": err }),
    };
    writeln!(stdout, "{out}").ok();
    stdout.flush().ok();
    // Only now: it takes seconds on a busy computer, and the host's time limit runs until the answer.
    drop(cef);
    0
}

/// One drawn visual and what its own page reported while it drew.
struct Snapshot {
    png: Vec<u8>,
    width: u32,
    height: u32,
    errors: Vec<String>,
}

/// The distinct errors the sandboxed guest logged, oldest first: a preview tells the model what its
/// own page reported, never what this module's host page did (it is the only `data:` document).
fn guest_errors(console: &[Value]) -> Vec<String> {
    let text = |entry: &Value, key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut errors: Vec<String> = Vec::new();
    for entry in console {
        if !text(entry, "level").contains("LOGSEVERITY_ERROR") || text(entry, "source").starts_with("data:") {
            continue;
        }
        let message: String = text(entry, "message").chars().take(MAX_PREVIEW_ERROR_CHARS).collect();
        if errors.len() < MAX_PREVIEW_ERRORS && !errors.contains(&message) {
            errors.push(message);
        }
    }
    errors
}

fn capture_once(req: &HtmlSnapshotRequest, downloads_dir: std::path::PathBuf) -> Result<Snapshot, String> {
    let deadline = Instant::now() + Duration::from_millis(req.timeout_ms.max(500));
    let full_width = req.column_width + req.padding * 2;
    let view_state = Arc::new(Mutex::new(ViewRectState { width_pt: full_width as f32, height_pt: 400.0, scale: 1.0 }));
    let last_frame: Arc<Mutex<Option<PaintedFrame>>> = Arc::new(Mutex::new(None));
    let meta = Arc::new(Mutex::new(TabMeta::default()));
    let cdp_replies: Arc<Mutex<HashMap<i32, Result<Value, String>>>> = Arc::new(Mutex::new(HashMap::new()));
    let (ev_tx, _ev_rx) = std::sync::mpsc::channel::<String>();
    let sink = EventSink::new(ev_tx);

    let render = TabRenderHandler::new(
        "html-snapshot".to_owned(),
        Arc::clone(&view_state),
        Arc::clone(&last_frame),
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicBool::new(false)),
        sink.clone(),
    );
    let display = TabDisplayHandler::new("html-snapshot".to_owned(), Arc::clone(&meta), sink.clone());
    let load = TabLoadHandler::new("html-snapshot".to_owned(), Arc::clone(&meta), sink.clone());
    let request = TabRequestHandler::new(
        "html-snapshot".to_owned(),
        PageReach::offline(),
        Arc::clone(&meta),
        sink.clone(),
        String::new(),
        crate::preview_headers::PreviewGrants::default(),
        None,
    );
    let permission = TabPermissionHandler::new();
    let jsdialog = TabDialogHandler::new();
    let life_span = TabLifeSpanHandler::new("html-snapshot".to_owned(), None, None);
    let download = TabDownloadHandler::new(
        "html-snapshot".to_owned(),
        downloads_dir,
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(AtomicU64::new(0)),
        sink.clone(),
    );
    let find =
        TabFindHandler::new("html-snapshot".to_owned(), Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)), sink);
    let mut client =
        SidecarTabClient::new(render, display, load, request, permission, jsdialog, life_span, download, find, None);

    let host_html = build_host_page(req.column_width, req.padding);
    let data_url =
        format!("data:text/html;charset=utf-8;base64,{}", base64::engine::general_purpose::STANDARD.encode(host_html));

    let mut win_info = WindowInfo::default().set_as_windowless(Default::default());
    win_info.shared_texture_enabled = 0;
    let settings = BrowserSettings { windowless_frame_rate: 60, background_color: 0xFFF6_F7F9, ..Default::default() };
    let extra = cef::dictionary_value_create().inspect(|d| {
        d.set_bool(Some(&CefString::from("aiden.print_gated")), 1);
    });
    let ctx_settings = RequestContextSettings { persist_session_cookies: 0, ..Default::default() };
    let mut req_ctx = cef::request_context_create_context(Some(&ctx_settings), None);
    // No speculative connections: Chromium otherwise preconnects to a URL a guest only tries to
    // navigate to, even though the navigation itself is refused below.
    if let Some(ctx) = req_ctx.as_ref() {
        set_int_pref(ctx, "net.network_prediction_options", 2);
        set_bool_pref(ctx, "dns_prefetching.enabled", false);
    }

    let browser = cef::browser_host_create_browser_sync(
        Some(&win_info),
        Some(&mut client),
        Some(&CefString::from(data_url.as_str())),
        Some(&settings),
        extra.clone().as_mut(),
        req_ctx.as_mut(),
    )
    .ok_or_else(|| "CEF failed to create snapshot browser".to_owned())?;
    let host = browser.host().ok_or_else(|| "snapshot browser has no host".to_owned())?;
    let mut observer =
        TabCdpObserver::new(Arc::clone(&cdp_replies), crate::handlers::SharedFrameTracking::default(), None, None);
    let _reg = host.add_dev_tools_message_observer(Some(&mut observer));
    host.was_resized();

    let next_id = AtomicI32::new(1);
    let eval = |expr: &str, await_promise: bool, until: Instant| -> Option<Value> {
        let id = next_id.fetch_add(1, Ordering::Relaxed);
        let msg = json!({
            "id": id,
            "method": "Runtime.evaluate",
            "params": { "expression": expr, "returnByValue": true, "awaitPromise": await_promise }
        })
        .to_string();
        if host.send_dev_tools_message(Some(msg.as_bytes())) != 1 {
            return None;
        }
        while Instant::now() < until {
            pump_once();
            if let Some(res) = cdp_replies.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                return res.ok().and_then(|v| v.pointer("/result/value").cloned());
            }
        }
        None
    };

    let open = format!(
        "window.__snap ? (document.querySelector('iframe').srcdoc = {}, true) : false",
        Value::from(req.guest_html.as_str())
    );
    let step = |ms: u64| deadline.min(Instant::now() + Duration::from_millis(ms));
    let mut opened = false;
    while !opened && Instant::now() < deadline {
        pump_once();
        opened = eval("Boolean(window.__snap)", false, step(250)) == Some(Value::Bool(true))
            && eval(&open, false, step(5_000)) == Some(Value::Bool(true));
    }

    // Wait for guest iframe to report its height via `aiden:visual:resize` and settle for SETTLE_MS.
    let mut settled_height: Option<u32> = None;
    while Instant::now() < deadline {
        pump_once();
        if let Some(snap) = eval(
            "window.__snap ? { height: window.__snap.height, age: Date.now() - window.__snap.changedAt } : null",
            false,
            deadline.min(Instant::now() + Duration::from_millis(250)),
        ) {
            let h = snap.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
            let age = snap.get("age").and_then(Value::as_u64).unwrap_or(0);
            if h > 0 && age >= SETTLE_MS {
                settled_height = Some(h.clamp(MIN_INLINE_VISUAL_HEIGHT, MAX_INLINE_VISUAL_HEIGHT));
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }

    let Some(height) = settled_height else {
        host.close_browser(1);
        for _ in 0..10 {
            pump_once();
        }
        return Err("HTML visual snapshot timed out before layout settled".to_owned());
    };

    let full_height = height + req.padding * 2;
    {
        let mut vs = view_state.lock().unwrap_or_else(|e| e.into_inner());
        vs.width_pt = full_width as f32;
        vs.height_pt = full_height as f32;
    }
    *last_frame.lock().unwrap_or_else(|e| e.into_inner()) = None;
    host.was_resized();
    let _ = eval(
        "new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))",
        true,
        deadline.min(Instant::now() + Duration::from_secs(2)),
    );
    host.invalidate(PaintElementType::default());

    let mut captured: Option<PaintedFrame> = None;
    let paint_deadline = deadline.min(Instant::now() + Duration::from_secs(2));
    while Instant::now() < paint_deadline {
        pump_once();
        if let Some(f) = last_frame.lock().unwrap_or_else(|e| e.into_inner()).clone()
            && f.width == full_width
            && f.height == full_height
        {
            captured = Some(f);
            break;
        }
    }

    host.close_browser(1);
    for _ in 0..10 {
        pump_once();
    }

    let frame = captured.ok_or_else(|| "CEF did not produce a painted snapshot frame".to_owned())?;
    let png = bgra_to_png(frame.width, frame.height, &frame.bgra)?;
    let errors = guest_errors(&meta.lock().unwrap_or_else(|e| e.into_inner()).console.entries());
    Ok(Snapshot { png, width: frame.width, height: frame.height, errors })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(level: &str, source: &str, message: &str) -> Value {
        json!({ "level": format!("LogSeverity({level})"), "source": source, "message": message, "line": 1 })
    }

    #[test]
    fn a_preview_reports_only_the_guests_own_errors_once_each() {
        let mut console = vec![
            entry("LOGSEVERITY_ERROR", "data:text/html;base64,AA", "the host page"),
            entry("LOGSEVERITY_INFO", "about:srcdoc", "a note"),
            entry("LOGSEVERITY_ERROR", "about:srcdoc", "Uncaught ReferenceError: x is not defined"),
            entry("LOGSEVERITY_ERROR", "about:srcdoc", "Uncaught ReferenceError: x is not defined"),
            entry("LOGSEVERITY_ERROR", "about:srcdoc", &"y".repeat(400)),
        ];
        assert_eq!(guest_errors(&console), ["Uncaught ReferenceError: x is not defined".to_owned(), "y".repeat(300)]);
        console.extend((0..20).map(|n| entry("LOGSEVERITY_ERROR", "about:srcdoc", &format!("error {n}"))));
        assert_eq!(guest_errors(&console).len(), MAX_PREVIEW_ERRORS);
    }
}
