//! Inline visuals for chats hosted by `aiden serve` (`packages/cli/src/server-visuals.ts` and
//! `packages/cli/src/extensions/artifacts.ts`).
//!
//! The server has no window to draw a visual in, so an HTML visual is drawn once to a still
//! picture by a Chrome or Chromium already installed at a fixed path, and the picture goes to the
//! phone as the desktop's ordinary visual snapshot (an image attachment on the reply). Without a
//! browser it is not shown, and the tool result says so. A native (`render_ui`) visual is sent as
//! its text rendering, with charts as tables.

use std::collections::HashMap;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::Duration;

use aiden_core::{Clock as _, EnvSnapshot, IdSource as _, RandomIds, SystemClock};
use aiden_fs::{WriteAtomic, write_file_atomic};
use aiden_genui_core::aiden_ui::{
    AIDEN_UI_CATALOG_VERSION, AIDEN_UI_LIMITS, ChatUiVisualV1, CompileAumOptions, FallbackTextOptions, compile_aum,
    parse_chat_ui_visual_v1,
};
use aiden_genui_core::bridge::{GENERATIVE_UI_RESIZE_MESSAGE, MAX_INLINE_VISUAL_HEIGHT, MIN_INLINE_VISUAL_HEIGHT};
use aiden_genui_core::generative_ui::{
    GENERATIVE_UI_EXPORT_CSP, GENERATIVE_UI_HOST_LIBS, GENERATIVE_UI_IFRAME_SANDBOX, HTML_ARTIFACT_MIME_TYPE,
    MAX_HTML_ARTIFACT_BYTES_PER_CHAT, MAX_HTML_ARTIFACTS_PER_CHAT, MAX_HTML_ARTIFACTS_PER_RESPONSE,
};
use aiden_genui_core::html::{
    GenerativeUiThemeTokens, GenerativeUiWrapOptions, generative_ui_export_document, html_artifact_byte_length,
    inline_generative_ui_host_libraries, parse_generative_ui_theme, require_generative_ui_title,
    validate_generative_ui_html, wrap_generative_ui_html,
};
use aiden_genui_core::snapshot_core::{CancelSignal, CapturedImage, CapturedSnapshot, snapshot_attachment};
use aiden_json::{Object, Value};
use aiden_shared::attachment_contract::{MAX_ATTACHMENT_INLINE_BYTES, MAX_ATTACHMENTS_PER_MESSAGE};
use base64::Engine as _;
use indexmap::IndexMap;
use regex::Regex;
use sha2::{Digest as _, Sha256};

// ---------------------------------------------------------------------------
// Finding a browser

/// Fixed macOS browser paths (`SERVER_BROWSER_PATHS.darwin`).
pub const SERVER_BROWSER_PATHS_DARWIN: &[&str] = &[
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
];

/// Fixed Linux browser paths (`SERVER_BROWSER_PATHS.linux`).
pub const SERVER_BROWSER_PATHS_LINUX: &[&str] =
    &["/usr/bin/google-chrome-stable", "/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser"];

/// Filesystem probe for [`find_server_browser`].
pub trait ServerBrowserFs: Send + Sync {
    /// Whether `path` exists and is a regular file.
    fn is_file(&self, path: &str) -> bool;
    /// Whether `path` has execute permission.
    fn is_executable(&self, path: &str) -> bool;
}

/// Real OS filesystem probe (`nodeServerBrowserFs`).
#[derive(Debug, Clone, Copy, Default)]
pub struct OsServerBrowserFs;

impl ServerBrowserFs for OsServerBrowserFs {
    fn is_file(&self, path: &str) -> bool {
        std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
    }

    fn is_executable(&self, path: &str) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::metadata(path).is_ok_and(|meta| (meta.permissions().mode() & 0o111) != 0)
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            false
        }
    }
}

/// Why the server cannot draw HTML visuals, or the browser it would use (`ServerBrowser`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerBrowser {
    /// A regular executable browser at one of the fixed install paths.
    Found(String),
    /// No installed browser on a supported platform.
    None,
    /// The server runs as root, where Chrome would require disabling its sandbox.
    Root,
}

/// Current platform name matching Node's `process.platform`.
pub const fn current_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "other"
    }
}

/// Whether the current process runs as root (`process.getuid?.() === 0`).
pub fn current_is_root() -> bool {
    #[cfg(unix)]
    {
        use aiden_fs::StorageIo as _;
        if aiden_fs::RealStorageIo.uid() == 0 {
            return true;
        }
        // Also catch setuid-root effective uid on Linux without spawning a subprocess.
        #[cfg(target_os = "linux")]
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("Uid:") {
                    if rest.split_whitespace().nth(1) == Some("0") {
                        return true;
                    }
                    break;
                }
            }
        }
        false
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// The first listed browser that is a regular, executable file (`findServerBrowser`).
pub fn find_server_browser(platform: &str, is_root: bool, fs: &dyn ServerBrowserFs) -> ServerBrowser {
    let candidates = match platform {
        "darwin" => SERVER_BROWSER_PATHS_DARWIN,
        "linux" => SERVER_BROWSER_PATHS_LINUX,
        _ => return ServerBrowser::None,
    };
    if is_root {
        return ServerBrowser::Root;
    }
    for &candidate in candidates {
        if fs.is_file(candidate) && fs.is_executable(candidate) {
            return ServerBrowser::Found(candidate.to_owned());
        }
    }
    ServerBrowser::None
}

// ---------------------------------------------------------------------------
// The page that is drawn

const COLUMN_WIDTH: u32 = 720;
const WIDE_WIDTH: u32 = 1024;
const PADDING: u32 = 16;
const CANVAS: &str = "#f6f7f9";
const SETTLE_MS: u64 = 400;
const DEVICE_SCALE: u32 = 2;

/// PNGs above this fall back to JPEG (`SERVER_VISUAL_MAX_PNG_BYTES`).
pub const SERVER_VISUAL_MAX_PNG_BYTES: usize = 2 * 1024 * 1024;
/// A JPEG larger than this is not sent at all (`SERVER_VISUAL_MAX_IMAGE_BYTES`).
pub const SERVER_VISUAL_MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum wall time for rendering one visual (`SERVER_VISUAL_TIMEOUT_MS`).
pub const SERVER_VISUAL_TIMEOUT_MS: u64 = 15_000;
/// Largest single message the browser may send back over the CDP pipe.
const MAX_PIPE_MESSAGE_BYTES: usize = 24 * 1024 * 1024;

static CHART_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\bChart\b").ok());
static PLOTLY_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\bPlotly\b").ok());
static KATEX_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)katex").ok());

/// Host libraries an HTML visual can reach (`referencedLibrary`).
pub fn referenced_library(html: &str, name: &str) -> bool {
    match name {
        "chart.js" => CHART_RE.as_ref().is_some_and(|re| re.is_match(html)),
        "plotly.js" => PLOTLY_RE.as_ref().is_some_and(|re| re.is_match(html)),
        "katex.js" | "katex.css" => KATEX_RE.as_ref().is_some_and(|re| re.is_match(html)),
        "aiden-ui.css" => true,
        _ => false,
    }
}

fn light_theme() -> GenerativeUiThemeTokens {
    let raw = aiden_json::json!({
        "colorScheme": "light",
        "canvas": CANVAS,
        "foreground": "#181817",
        "secondary": "#6b6b68",
        "accent": "#0b7de5",
    });
    parse_generative_ui_theme(Some(&raw))
}

fn escape_attribute(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Reading-column or wide visual width (`serverVisualWidth`).
pub fn server_visual_width(layout: Option<&str>) -> u32 {
    if layout == Some("wide") { WIDE_WIDTH } else { COLUMN_WIDTH }
}

/// The page the browser draws (`serverVisualHostPage`).
pub fn server_visual_host_page<F>(html: &str, title: &str, width: u32, mut library: F) -> Result<String, String>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let mut libraries = IndexMap::new();
    for name in GENERATIVE_UI_HOST_LIBS {
        if referenced_library(html, name) && name != "aiden-ui.css" {
            libraries.insert(name.to_owned(), library(name)?);
        }
    }
    let wrapped = wrap_generative_ui_html(
        html,
        title,
        Some(&light_theme()),
        &GenerativeUiWrapOptions { inline: true, bridge_nonce: None, still_image: true },
    )?;
    let guest = inline_generative_ui_host_libraries(&wrapped, &libraries, |name| referenced_library(html, name))?;
    let host_csp = GENERATIVE_UI_EXPORT_CSP.replacen("frame-src 'none'", "frame-src about:srcdoc", 1);
    let resize_json = serde_json::to_string(GENERATIVE_UI_RESIZE_MESSAGE)
        .unwrap_or_else(|_| format!("\"{GENERATIVE_UI_RESIZE_MESSAGE}\""));
    let srcdoc = escape_attribute(&guest);
    Ok(format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{host_csp}\"><style>\nhtml,body{{margin:0;background:{CANVAS};overflow:hidden;}}\nbody{{padding:{PADDING}px;}}\niframe{{border:0;display:block;width:{width}px;height:{MIN_INLINE_VISUAL_HEIGHT}px;}}\n</style></head><body><iframe sandbox=\"{GENERATIVE_UI_IFRAME_SANDBOX}\" srcdoc=\"{srcdoc}\"></iframe><script>\nwindow.__snap = {{ height: 0, changedAt: 0 }};\naddEventListener(\"message\", (event) => {{\n  const data = event.data;\n  if (!data || data.type !== {resize_json} || typeof data.height !== \"number\") return;\n  const height = Math.max({MIN_INLINE_VISUAL_HEIGHT}, Math.min({MAX_INLINE_VISUAL_HEIGHT}, Math.ceil(data.height)));\n  document.querySelector(\"iframe\").style.height = height + \"px\";\n  window.__snap = {{ height, changedAt: Date.now() }};\n}});\n</script></body></html>"
    ))
}

// ---------------------------------------------------------------------------
// Drawing it

/// Headless browser arguments (`serverBrowserArguments`).
pub fn server_browser_arguments(profile_dir: &str, platform: &str) -> Vec<String> {
    vec![
        "--headless=new".to_owned(),
        "--remote-debugging-pipe".to_owned(),
        format!("--user-data-dir={profile_dir}"),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--disable-background-networking".to_owned(),
        "--disable-background-timer-throttling".to_owned(),
        "--disable-backgrounding-occluded-windows".to_owned(),
        "--disable-renderer-backgrounding".to_owned(),
        "--disable-gpu".to_owned(),
        "--disable-component-update".to_owned(),
        "--disable-sync".to_owned(),
        "--disable-extensions".to_owned(),
        "--disable-default-apps".to_owned(),
        "--disable-breakpad".to_owned(),
        "--disable-crash-reporter".to_owned(),
        "--disable-domain-reliability".to_owned(),
        "--disable-client-side-phishing-detection".to_owned(),
        "--disable-features=Translate,MediaRouter,OptimizationHints,AutofillServerCommunication,CertificateTransparencyComponentUpdater,IsolateSandboxedIframes".to_owned(),
        "--metrics-recording-only".to_owned(),
        "--no-pings".to_owned(),
        "--mute-audio".to_owned(),
        "--hide-scrollbars".to_owned(),
        "--disable-dev-shm-usage".to_owned(),
        "--proxy-server=http://127.0.0.1:9".to_owned(),
        "--proxy-bypass-list=<-loopback>".to_owned(),
        "--host-resolver-rules=MAP * ~NOTFOUND".to_owned(),
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_owned(),
        if platform == "darwin" { "--use-mock-keychain" } else { "--password-store=basic" }.to_owned(),
        "about:blank".to_owned(),
    ]
}

fn browser_environment(profile_dir: &Path) -> Vec<(String, String)> {
    let snapshot = EnvSnapshot::capture_all();
    let mut env = vec![
        ("HOME".to_owned(), profile_dir.to_string_lossy().into_owned()),
        ("TMPDIR".to_owned(), std::env::temp_dir().to_string_lossy().into_owned()),
        ("XDG_CONFIG_HOME".to_owned(), profile_dir.join("config").to_string_lossy().into_owned()),
        ("XDG_CACHE_HOME".to_owned(), profile_dir.join("cache").to_string_lossy().into_owned()),
        ("NO_AT_BRIDGE".to_owned(), "1".to_owned()),
    ];
    for name in ["PATH", "LANG", "LC_ALL", "TZ"] {
        if let Some(value) = snapshot.get(name)
            && !value.is_empty()
        {
            env.push((name.to_owned(), value.to_owned()));
        }
    }
    env
}

fn pause(duration: Duration) {
    let (_keep, idle) = mpsc::channel::<()>();
    let _ignored = idle.recv_timeout(duration);
}

fn create_profile_dir() -> Result<PathBuf, std::io::Error> {
    let root = std::env::temp_dir();
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    for _ in 0..64 {
        let candidate = root.join(format!("aiden-visual-{}", RandomIds.uuid()));
        match builder.create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "Could not allocate visual profile dir"))
}

struct ProfileCleanup(PathBuf);

impl Drop for ProfileCleanup {
    fn drop(&mut self) {
        for attempt in 0..3 {
            if std::fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                return;
            }
            if attempt < 2 {
                pause(Duration::from_millis(50));
            }
        }
    }
}

type CdpWaiter = mpsc::Sender<Result<serde_json::Value, String>>;

/// DevTools protocol client over the browser's NUL-delimited pipe (fd 3 in, fd 4 out).
struct PipeCdp {
    writer: Arc<Mutex<std::process::ChildStdin>>,
    pending: Arc<Mutex<HashMap<u64, CdpWaiter>>>,
    next_id: AtomicU64,
    closed: Arc<Mutex<Option<String>>>,
}

impl PipeCdp {
    fn start(
        stdin: std::process::ChildStdin,
        mut stdout: std::process::ChildStdout,
        on_overflow: Arc<dyn Fn() + Send + Sync>,
    ) -> Arc<Self> {
        let writer = Arc::new(Mutex::new(stdin));
        let pending: Arc<Mutex<HashMap<u64, CdpWaiter>>> = Arc::default();
        let closed: Arc<Mutex<Option<String>>> = Arc::default();
        let client = Arc::new(Self { writer, pending, next_id: AtomicU64::new(1), closed });
        let reader_client = Arc::clone(&client);
        let _thread = std::thread::Builder::new().name("aiden-visual-cdp".to_owned()).spawn(move || {
            let mut chunk = [0u8; 65_536];
            let mut buf = Vec::new();
            loop {
                let n = match stdout.read(&mut chunk) {
                    Ok(0) => {
                        reader_client.close("The browser closed its pipe.");
                        return;
                    }
                    Ok(n) => n,
                    Err(_) => {
                        reader_client.close("The browser closed its pipe.");
                        return;
                    }
                };
                let slice = &chunk[..n];
                let mut start = 0;
                while let Some(rel) = slice[start..].iter().position(|&b| b == 0) {
                    let end = start + rel;
                    buf.extend_from_slice(&slice[start..end]);
                    start = end + 1;
                    let text = String::from_utf8_lossy(&buf);
                    if let Ok(msg) = serde_json::from_str::<serde_json::Value>(&text) {
                        reader_client.handle_message(msg);
                    }
                    buf.clear();
                }
                if start < slice.len() {
                    buf.extend_from_slice(&slice[start..]);
                    if buf.len() > MAX_PIPE_MESSAGE_BYTES {
                        reader_client.close("The browser sent too much.");
                        on_overflow();
                        return;
                    }
                }
            }
        });
        client
    }

    fn handle_message(self: &Arc<Self>, msg: serde_json::Value) {
        if let Some(id) = msg.get("id").and_then(serde_json::Value::as_u64) {
            let waiter = self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&id);
            if let Some(tx) = waiter {
                if let Some(err) = msg.get("error") {
                    let message = err
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("The browser refused a command.");
                    let _ignored = tx.send(Err(message.to_owned()));
                } else {
                    let result = msg.get("result").cloned().unwrap_or_else(|| serde_json::json!({}));
                    let _ignored = tx.send(Ok(result));
                }
            }
            return;
        }
        let Some(method) = msg.get("method").and_then(serde_json::Value::as_str) else {
            return;
        };
        if method == "Fetch.requestPaused" {
            let request_id = msg.get("params").and_then(|p| p.get("requestId")).cloned().unwrap_or_default();
            let session_id = msg.get("sessionId").and_then(serde_json::Value::as_str).map(str::to_owned);
            let _ignored = self.send_no_wait(
                "Fetch.failRequest",
                serde_json::json!({ "requestId": request_id, "errorReason": "BlockedByClient" }),
                session_id.as_deref(),
            );
        } else if method == "Target.attachedToTarget"
            && let Some(child_session) =
                msg.get("params").and_then(|p| p.get("sessionId")).and_then(serde_json::Value::as_str)
        {
            let _ignored = self.send_no_wait(
                "Fetch.enable",
                serde_json::json!({ "patterns": [{ "urlPattern": "*" }] }),
                Some(child_session),
            );
            let _ignored = self.send_no_wait(
                "Target.setAutoAttach",
                serde_json::json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true }),
                Some(child_session),
            );
            let _ignored =
                self.send_no_wait("Runtime.runIfWaitingForDebugger", serde_json::json!({}), Some(child_session));
        }
    }

    fn send_no_wait(&self, method: &str, params: serde_json::Value, session_id: Option<&str>) -> Result<(), String> {
        if let Some(err) = self.closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
            return Err(err);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut payload = serde_json::json!({ "id": id, "method": method, "params": params });
        if let Some(sid) = session_id
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("sessionId".to_owned(), serde_json::Value::String(sid.to_owned()));
        }
        let line = format!("{payload}\0");
        let mut writer = self.writer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        writer.write_all(line.as_bytes()).and_then(|()| writer.flush()).map_err(|_| {
            drop(writer);
            self.close("The browser closed its pipe.");
            "The browser closed its pipe.".to_owned()
        })
    }

    fn call(
        &self,
        method: &str,
        params: serde_json::Value,
        session_id: Option<&str>,
        deadline: Duration,
        clock: &SystemClock,
        cancel: Option<&CancelSignal>,
    ) -> Result<serde_json::Value, String> {
        if cancel.is_some_and(CancelSignal::is_aborted) {
            return Err("Rendering was cancelled.".to_owned());
        }
        if let Some(err) = self.closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
            return Err(err);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(id, tx);
        let mut payload = serde_json::json!({ "id": id, "method": method, "params": params });
        if let Some(sid) = session_id
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("sessionId".to_owned(), serde_json::Value::String(sid.to_owned()));
        }
        let line = format!("{payload}\0");
        {
            let mut writer = self.writer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if writer.write_all(line.as_bytes()).and_then(|()| writer.flush()).is_err() {
                drop(writer);
                self.close("The browser closed its pipe.");
                return Err("The browser closed its pipe.".to_owned());
            }
        }
        loop {
            if cancel.is_some_and(CancelSignal::is_aborted) {
                return Err("Rendering was cancelled.".to_owned());
            }
            let now = clock.monotonic();
            if now >= deadline {
                return Err("Rendering timed out.".to_owned());
            }
            let wait = (deadline - now).min(Duration::from_millis(50));
            match rx.recv_timeout(wait) {
                Ok(res) => return res,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("The browser closed its pipe.".to_owned()),
            }
        }
    }

    fn close(&self, message: &str) {
        let mut closed = self.closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if closed.is_some() {
            return;
        }
        *closed = Some(message.to_owned());
        drop(closed);
        let waiters: Vec<_> =
            self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).drain().map(|(_, tx)| tx).collect();
        for tx in waiters {
            let _ignored = tx.send(Err(message.to_owned()));
        }
    }
}

fn wait_for_exit(child: &mut Child, max_wait: Duration, clock: &SystemClock) {
    let deadline = clock.monotonic() + max_wait;
    while clock.monotonic() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        pause(Duration::from_millis(20));
    }
}

/// Options for [`render_server_visual_image`].
#[derive(Debug, Clone)]
pub struct RenderServerVisualOptions {
    /// Browser binary path from [`find_server_browser`].
    pub browser_path: String,
    /// Host page HTML from [`server_visual_host_page`].
    pub host_page: String,
    /// Visual width in CSS px (`720` or `1024`).
    pub width: u32,
    /// Timeout in milliseconds (defaults to [`SERVER_VISUAL_TIMEOUT_MS`]).
    pub timeout_ms: Option<u64>,
    /// Platform name (defaults to [`current_platform`]).
    pub platform: Option<String>,
    /// Optional cancellation signal.
    pub cancel: Option<CancelSignal>,
}

static RENDER_QUEUE: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// Draws one host page to a PNG (or a JPEG when the PNG is over 2 MiB) (`renderServerVisualImage`).
pub fn render_server_visual_image(options: &RenderServerVisualOptions) -> Option<CapturedImage> {
    let _serial = RENDER_QUEUE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    render_now(options)
}

#[cfg(unix)]
fn render_now(options: &RenderServerVisualOptions) -> Option<CapturedImage> {
    if options.cancel.as_ref().is_some_and(CancelSignal::is_aborted) {
        return None;
    }
    let clock = SystemClock::new();
    let timeout = Duration::from_millis(options.timeout_ms.unwrap_or(SERVER_VISUAL_TIMEOUT_MS));
    let deadline = clock.monotonic() + timeout;
    let platform = options.platform.as_deref().unwrap_or(current_platform());
    let profile_dir = create_profile_dir().ok()?;
    let _cleanup = ProfileCleanup(profile_dir.clone());
    let profile_str = profile_dir.to_string_lossy().into_owned();
    let args = server_browser_arguments(&profile_str, platform);

    // Map child stdin (fd 0) -> fd 3 and child stdout (fd 1) -> fd 4 without unsafe code, then
    // exec the browser directly so the child PID is the browser itself.
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg("exec \"$@\" 3<&0 4>&1 0</dev/null 1>/dev/null")
        .arg("_")
        .arg(&options.browser_path)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .current_dir(&profile_dir)
        .env_clear();
    for (k, v) in browser_environment(&profile_dir) {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().ok()?;
    let stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let child = Arc::new(Mutex::new(child));
    let killed = Arc::new(AtomicBool::new(false));
    let kill_browser: Arc<dyn Fn() + Send + Sync> = {
        let child = Arc::clone(&child);
        let killed = Arc::clone(&killed);
        Arc::new(move || {
            killed.store(true, Ordering::SeqCst);
            let mut guard = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.try_wait().ok().flatten().is_none() {
                let _ignored = guard.kill();
            }
        })
    };
    let cdp = PipeCdp::start(stdin, stdout, Arc::clone(&kill_browser));

    // Watchdog kills the browser at the deadline or on cancellation so a blocked `write_all` on
    // fd 3 receives EPIPE immediately and never holds `RENDER_QUEUE` past the timeout.
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let watchdog = {
        let kill_browser = Arc::clone(&kill_browser);
        let cdp = Arc::clone(&cdp);
        let cancel = options.cancel.clone();
        std::thread::Builder::new().name("aiden-visual-watchdog".to_owned()).spawn(move || {
            let clock = SystemClock::new();
            loop {
                if cancel.as_ref().is_some_and(CancelSignal::is_aborted) {
                    kill_browser();
                    cdp.close("Rendering was cancelled.");
                    return;
                }
                let now = clock.monotonic();
                if now >= deadline {
                    kill_browser();
                    cdp.close("Rendering timed out.");
                    return;
                }
                let slice = (deadline - now).min(Duration::from_millis(25));
                match done_rx.recv_timeout(slice) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        })
    };

    let result = drive_cdp(&cdp, options, deadline, &clock);

    if result.is_ok() && !killed.load(Ordering::SeqCst) {
        let _ignored = cdp.send_no_wait("Browser.close", serde_json::json!({}), None);
        let mut guard = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        wait_for_exit(&mut guard, Duration::from_millis(1_000), &clock);
    }
    let _ignored = done_tx.send(());
    if let Ok(handle) = watchdog {
        let _ignored = handle.join();
    }
    {
        let mut guard = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.try_wait().ok().flatten().is_none() {
            let _ignored = guard.kill();
            wait_for_exit(&mut guard, Duration::from_millis(2_000), &clock);
        }
    }
    cdp.close("Rendering finished.");

    result.ok()
}

#[cfg(not(unix))]
fn render_now(_options: &RenderServerVisualOptions) -> Option<CapturedImage> {
    None
}

fn drive_cdp(
    cdp: &Arc<PipeCdp>,
    options: &RenderServerVisualOptions,
    deadline: Duration,
    clock: &SystemClock,
) -> Result<CapturedImage, String> {
    let cancel = options.cancel.as_ref();
    let target =
        cdp.call("Target.createTarget", serde_json::json!({ "url": "about:blank" }), None, deadline, clock, cancel)?;
    let target_id =
        target.get("targetId").and_then(serde_json::Value::as_str).ok_or_else(|| "missing targetId".to_owned())?;
    let attached = cdp.call(
        "Target.attachToTarget",
        serde_json::json!({ "targetId": target_id, "flatten": true }),
        None,
        deadline,
        clock,
        cancel,
    )?;
    let session_id = attached
        .get("sessionId")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing sessionId".to_owned())?
        .to_owned();
    let sid = Some(session_id.as_str());

    cdp.call("Page.bringToFront", serde_json::json!({}), sid, deadline, clock, cancel)?;
    cdp.call("Fetch.enable", serde_json::json!({ "patterns": [{ "urlPattern": "*" }] }), sid, deadline, clock, cancel)?;
    cdp.call(
        "Target.setAutoAttach",
        serde_json::json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true }),
        sid,
        deadline,
        clock,
        cancel,
    )?;
    cdp.call("Network.enable", serde_json::json!({}), sid, deadline, clock, cancel)?;
    cdp.call(
        "Network.emulateNetworkConditions",
        serde_json::json!({ "offline": true, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1 }),
        sid,
        deadline,
        clock,
        cancel,
    )?;
    cdp.call("Page.enable", serde_json::json!({}), sid, deadline, clock, cancel)?;
    let full_width = options.width + PADDING * 2;
    cdp.call(
        "Emulation.setDeviceMetricsOverride",
        serde_json::json!({
            "width": full_width,
            "height": 400,
            "deviceScaleFactor": DEVICE_SCALE,
            "mobile": false,
        }),
        sid,
        deadline,
        clock,
        cancel,
    )?;
    let tree = cdp.call("Page.getFrameTree", serde_json::json!({}), sid, deadline, clock, cancel)?;
    let frame_id = tree
        .get("frameTree")
        .and_then(|ft| ft.get("frame"))
        .and_then(|f| f.get("id"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing frame id".to_owned())?;
    cdp.call(
        "Page.setDocumentContent",
        serde_json::json!({ "frameId": frame_id, "html": options.host_page }),
        sid,
        deadline,
        clock,
        cancel,
    )?;

    let settle_expr = format!(
        "(window.__snap && typeof window.__snap.height === 'number' && window.__snap.height > 0 && typeof window.__snap.changedAt === 'number' && Date.now() - window.__snap.changedAt >= {SETTLE_MS}) ? window.__snap.height : 0"
    );
    let mut height = 0u32;
    while clock.monotonic() < deadline {
        if cancel.is_some_and(CancelSignal::is_aborted) {
            return Err("Rendering was cancelled.".to_owned());
        }
        let evaluated = cdp.call(
            "Runtime.evaluate",
            serde_json::json!({ "expression": settle_expr, "returnByValue": true }),
            sid,
            deadline,
            clock,
            cancel,
        )?;
        let reported =
            evaluated.get("result").and_then(|r| r.get("value")).and_then(serde_json::Value::as_f64).unwrap_or(0.0);
        if reported > 0.0 {
            height = reported.ceil() as u32;
            break;
        }
        pause(Duration::from_millis(100));
    }
    if height == 0 {
        return Err("Visual did not report a height.".to_owned());
    }
    let full_height = height.min(MAX_INLINE_VISUAL_HEIGHT) + PADDING * 2;
    cdp.call(
        "Emulation.setDeviceMetricsOverride",
        serde_json::json!({
            "width": full_width,
            "height": full_height,
            "deviceScaleFactor": DEVICE_SCALE,
            "mobile": false,
        }),
        sid,
        deadline,
        clock,
        cancel,
    )?;
    cdp.call(
        "Runtime.evaluate",
        serde_json::json!({
            "expression": "new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))",
            "awaitPromise": true,
            "returnByValue": true,
        }),
        sid,
        deadline,
        clock,
        cancel,
    )?;
    let png_res =
        cdp.call("Page.captureScreenshot", serde_json::json!({ "format": "png" }), sid, deadline, clock, cancel)?;
    let png_b64 = png_res.get("data").and_then(serde_json::Value::as_str).unwrap_or("");
    let png = base64::engine::general_purpose::STANDARD.decode(png_b64).unwrap_or_default();
    if !png.is_empty() && png.len() <= SERVER_VISUAL_MAX_PNG_BYTES {
        return Ok(CapturedImage { bytes: png, mime_type: "image/png" });
    }
    let jpeg_res = cdp.call(
        "Page.captureScreenshot",
        serde_json::json!({ "format": "jpeg", "quality": 88 }),
        sid,
        deadline,
        clock,
        cancel,
    )?;
    let jpeg_b64 = jpeg_res.get("data").and_then(serde_json::Value::as_str).unwrap_or("");
    let jpeg = base64::engine::general_purpose::STANDARD.decode(jpeg_b64).unwrap_or_default();
    if !jpeg.is_empty() && jpeg.len() <= SERVER_VISUAL_MAX_IMAGE_BYTES {
        Ok(CapturedImage { bytes: jpeg, mime_type: "image/jpeg" })
    } else {
        Err("Visual image exceeded size limit.".to_owned())
    }
}

// ---------------------------------------------------------------------------
// What Aiden is told

/// Outcome of drawing an HTML visual on the server (`HtmlVisualOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlVisualOutcome {
    /// Rendered to a still picture attached to the reply.
    Image,
    /// No Chrome or Chromium installed at a fixed path.
    NoBrowser,
    /// Server runs as root.
    Root,
    /// Browser failed or timed out.
    Failed,
    /// Reply already carries the maximum picture count or bytes.
    Full,
}

/// The tool result for `render_artifact` (`htmlVisualResultText`).
pub fn html_visual_result_text(title: &str, outcome: HtmlVisualOutcome, path: &str) -> String {
    let name = serde_json::to_string(title).unwrap_or_else(|_| format!("\"{title}\""));
    if outcome == HtmlVisualOutcome::Image {
        return format!(
            "Shown as an image: the person sees a still picture of the visual {name} in the chat. It was drawn once on this server, so nothing in it moves or responds to taps. The HTML is saved at {path}."
        );
    }
    let why = match outcome {
        HtmlVisualOutcome::NoBrowser => "this server has no Chrome or Chromium installed to draw it",
        HtmlVisualOutcome::Root => "this server runs as root, where it does not draw visuals",
        HtmlVisualOutcome::Full => "this reply already carries as many pictures as one message can",
        HtmlVisualOutcome::Failed | HtmlVisualOutcome::Image => "drawing it failed or took too long",
    };
    format!(
        "Not shown: the person cannot see the visual {name}, because {why}. Give the key facts in your reply as text or a Markdown table. The HTML is saved at {path}."
    )
}

/// Outcome of storing a native `render_ui` visual (`UiVisualOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiVisualOutcome {
    /// Stored and shown as plain text on paired clients.
    Text,
    /// Reply or chat visual limit reached.
    Full,
    /// Could not store it.
    Failed,
}

/// The tool result for `render_ui` (`uiVisualResultText`).
pub fn ui_visual_result_text(title: &str, fallback_text: &str, outcome: UiVisualOutcome, repairs: &[String]) -> String {
    let name = serde_json::to_string(title).unwrap_or_else(|_| format!("\"{title}\""));
    let head = if outcome == UiVisualOutcome::Text {
        format!(
            "Shown as text: phones and Macs paired to this server show {name} as the text below, not as a drawn visual (charts appear as rows of values), so nothing in it can be tapped or changed."
        )
    } else {
        let why = if outcome == UiVisualOutcome::Full {
            "this reply or chat already has as many visuals as it can hold"
        } else {
            "Aiden could not store it"
        };
        format!(
            "Not shown: the person cannot see {name}, because {why}. Give the key facts in your reply as text or a Markdown table. Its text would have been:"
        )
    };
    let mut parts = vec![head, String::new(), fallback_text.to_owned()];
    if !repairs.is_empty() {
        parts.push(String::new());
        parts.push("Repairs:".to_owned());
        parts.extend(repairs.iter().cloned());
    }
    parts.join("\n")
}

// ---------------------------------------------------------------------------
// Keeping them with the reply

/// Stored HTML artifact descriptor (`ChatHtmlArtifactV1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatHtmlArtifactV1 {
    /// Always 1.
    pub version: u32,
    /// Always `"html"`.
    pub kind: String,
    /// Content SHA-256 hex.
    pub id: String,
    /// Display title.
    pub title: String,
    /// `"text/html"`.
    pub mime_type: String,
    /// Raw HTML byte length.
    pub size: usize,
    /// Media id (`serverVisualIds`).
    pub media_id: String,
}

impl ChatHtmlArtifactV1 {
    fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("version", Value::Number(f64::from(self.version)));
        o.insert("kind", self.kind.as_str().into());
        o.insert("id", self.id.as_str().into());
        o.insert("title", self.title.as_str().into());
        o.insert("mimeType", self.mime_type.as_str().into());
        o.insert("size", Value::Number(self.size as f64));
        o.insert("mediaId", self.media_id.as_str().into());
        Value::Object(o)
    }
}

/// One collected HTML visual (`CollectedHtml`).
#[derive(Debug, Clone)]
pub struct CollectedHtml {
    /// Raw tool call id.
    pub tool_call_id: String,
    /// Artifact metadata.
    pub artifact: ChatHtmlArtifactV1,
    /// Optional `"wide"` layout.
    pub layout: Option<String>,
    /// Rendered image bytes.
    pub image: CapturedImage,
}

/// One collected native `render_ui` visual (`CollectedUi`).
#[derive(Debug, Clone)]
pub struct CollectedUi {
    /// Raw tool call id.
    pub tool_call_id: String,
    /// Validated visual payload.
    pub visual: ChatUiVisualV1,
}

#[derive(Default)]
struct CollectorState {
    html: Vec<CollectedHtml>,
    ui: Vec<CollectedUi>,
    image_bytes: usize,
}

/// The visuals one turn produced, saved on its reply in the same write (`ServerVisualCollector`).
#[derive(Clone)]
pub struct ServerVisualCollector {
    existing_ui_visuals: usize,
    state: Arc<Mutex<CollectorState>>,
}

impl Default for ServerVisualCollector {
    fn default() -> Self {
        Self::new(0)
    }
}

impl ServerVisualCollector {
    /// Creates an empty collector (`createServerVisualCollector`).
    pub fn new(existing_ui_visuals: usize) -> Self {
        Self { existing_ui_visuals, state: Arc::new(Mutex::new(CollectorState::default())) }
    }

    /// Whether one more picture of `bytes` still fits on the reply.
    pub fn can_hold_image(&self, bytes: usize) -> bool {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.html.len() < MAX_ATTACHMENTS_PER_MESSAGE
            && (state.image_bytes.saturating_add(bytes) as u64) <= MAX_ATTACHMENT_INLINE_BYTES
    }

    /// Adds a rendered HTML visual if it fits.
    pub fn add_html(&self, entry: CollectedHtml) -> bool {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let len = entry.image.bytes.len();
        if state.html.len() >= MAX_ATTACHMENTS_PER_MESSAGE
            || (state.image_bytes.saturating_add(len) as u64) > MAX_ATTACHMENT_INLINE_BYTES
        {
            return false;
        }
        state.image_bytes += len;
        state.html.push(entry);
        true
    }

    /// Whether one more native visual still fits in this response and chat.
    pub fn can_hold_ui(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.ui.len() < AIDEN_UI_LIMITS.per_response
            && self.existing_ui_visuals + state.ui.len() < AIDEN_UI_LIMITS.per_chat
    }

    /// Adds a native visual if it fits.
    pub fn add_ui(&self, entry: CollectedUi) -> bool {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.ui.len() >= AIDEN_UI_LIMITS.per_response
            || self.existing_ui_visuals + state.ui.len() >= AIDEN_UI_LIMITS.per_chat
        {
            return false;
        }
        state.ui.push(entry);
        true
    }

    /// Builds the reply's visual fields (`messageFields`), ready to merge onto a chat message and
    /// project with [`crate::chats::project_chat`].
    pub fn message_fields<F>(&self, chat_id: &str, message_id: &str, public_tool_call_id: F) -> Object
    where
        F: Fn(&str) -> Option<String>,
    {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut fields = Object::new();
        if state.html.is_empty() && state.ui.is_empty() {
            return fields;
        }
        if !state.html.is_empty() {
            let mut html_artifacts = Vec::with_capacity(state.html.len());
            let mut placements = Vec::new();
            let mut attachments = Vec::with_capacity(state.html.len());
            let mut visual_snapshots = Vec::with_capacity(state.html.len());
            for entry in &state.html {
                html_artifacts.push(entry.artifact.to_value());
                let attachment = snapshot_attachment(
                    chat_id,
                    message_id,
                    &CapturedSnapshot {
                        visual_id: entry.artifact.media_id.clone(),
                        title: entry.artifact.title.clone(),
                        bytes: entry.image.bytes.clone(),
                        mime_type: entry.image.mime_type,
                    },
                );
                let mut att = Object::new();
                att.insert("id", attachment.id.as_str().into());
                att.insert("name", attachment.name.as_str().into());
                att.insert("mimeType", attachment.mime_type.as_str().into());
                att.insert("kind", attachment.kind.as_str().into());
                att.insert("size", Value::Number(attachment.size as f64));
                if let Some(data) = &attachment.data {
                    att.insert("data", data.as_str().into());
                }
                attachments.push(Value::Object(att));

                let mut snap = Object::new();
                snap.insert("visualId", entry.artifact.media_id.as_str().into());
                snap.insert("attachmentId", attachment.id.as_str().into());
                visual_snapshots.push(Value::Object(snap));

                if let Some(tool_call_id) = public_tool_call_id(&entry.tool_call_id) {
                    let mut p = Object::new();
                    p.insert("mediaId", entry.artifact.media_id.as_str().into());
                    p.insert("toolCallId", tool_call_id.as_str().into());
                    if let Some(layout) = &entry.layout {
                        p.insert("layout", layout.as_str().into());
                    }
                    placements.push(Value::Object(p));
                }
            }
            fields.insert("htmlArtifacts", Value::Array(html_artifacts));
            fields.insert("htmlArtifactPlacements", Value::Array(placements));
            fields.insert("attachments", Value::Array(attachments));
            fields.insert("visualSnapshots", Value::Array(visual_snapshots));
        }
        if !state.ui.is_empty() {
            let ui_visuals = state
                .ui
                .iter()
                .map(|entry| {
                    let mut visual = entry.visual.clone();
                    if let Some(public_id) = public_tool_call_id(&entry.tool_call_id) {
                        visual.tool_call_id = Some(public_id);
                    }
                    visual.to_aiden_value()
                })
                .collect();
            fields.insert("uiVisuals", Value::Array(ui_visuals));
        }
        fields
    }
}

/// The opaque ids the desktop gives a visual, from the session and its tool call (`serverVisualIds`).
pub fn server_visual_ids(session_id: &str, tool_call_id: &str) -> (String, String) {
    let mut hasher = Sha256::new();
    hasher.update(session_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(tool_call_id.as_bytes());
    let digest = hex_encode(&hasher.finalize());
    let ui_id = format!("ui-{}", &digest[..40]);
    (digest, ui_id)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ignored = write!(&mut out, "{b:02x}");
    }
    out
}

// ---------------------------------------------------------------------------
// Server artifacts tool execution (packages/cli/src/extensions/artifacts.ts)

const LIBRARY_FILES: [(&str, &str); 4] = [
    ("chart.js", "chart.umd.min.js"),
    ("plotly.js", "plotly.min.js"),
    ("katex.js", "katex.min.js"),
    ("katex.css", "katex.min.css"),
];

/// Caches each vendored library's source by resolved path after its first successful read.
/// Failed reads are never cached so the next call retries (`librarySources`).
#[derive(Default)]
pub struct LibrarySourceCache {
    entries: Mutex<HashMap<PathBuf, String>>,
}

impl LibrarySourceCache {
    /// Creates an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads `path` once and caches successful reads.
    pub fn read(&self, path: &Path) -> Result<String, String> {
        if let Some(cached) = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(path).cloned()
        {
            return Ok(cached);
        }
        let source =
            std::fs::read_to_string(path).map_err(|err| format!("Failed to read {}: {err}", path.display()))?;
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(path.to_path_buf(), source.clone());
        Ok(source)
    }
}

static GLOBAL_LIBRARY_CACHE: LazyLock<LibrarySourceCache> = LazyLock::new(LibrarySourceCache::new);

/// Browser finder callback for [`ServerArtifactsTools`].
pub type BrowserFinder = Arc<dyn Fn() -> ServerBrowser + Send + Sync>;
/// Renderer callback for [`ServerArtifactsTools`].
pub type VisualRenderer = Arc<dyn Fn(&RenderServerVisualOptions) -> Option<CapturedImage> + Send + Sync>;

/// Options for [`ServerArtifactsTools`].
pub struct ServerArtifactsOptions {
    /// Directory containing vendored libraries (`generative-ui/`).
    pub library_dir: PathBuf,
    /// Collector for this turn's reply visuals.
    pub visuals: Option<ServerVisualCollector>,
    /// Override for [`find_server_browser`].
    pub find_browser: Option<BrowserFinder>,
    /// Override for [`render_server_visual_image`].
    pub render: Option<VisualRenderer>,
    /// Optional isolated library cache; defaults to the process-wide cache.
    pub library_cache: Option<Arc<LibrarySourceCache>>,
}

/// Output of `render_artifact`.
#[derive(Debug, Clone)]
pub struct RenderArtifactOutput {
    /// Tool result text returned to the model.
    pub text: String,
    /// Saved standalone HTML export path.
    pub path: PathBuf,
    /// Validated title.
    pub title: String,
    /// Whether the visual was attached as a still image.
    pub shown: bool,
}

/// Output of `render_ui`.
#[derive(Debug, Clone)]
pub struct RenderUiOutput {
    /// Tool result text returned to the model.
    pub text: String,
    /// Validated title.
    pub title: String,
    /// Whether the visual was attached as text.
    pub shown: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct InventoryEntry {
    session_id: String,
    path: String,
    bytes: usize,
}

static INVENTORY_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

struct InventoryLeaseGuard(File);

impl Drop for InventoryLeaseGuard {
    fn drop(&mut self) {
        let _ignored = self.0.unlock();
    }
}

fn acquire_inventory_lease(inventory_path: &Path) -> Result<InventoryLeaseGuard, String> {
    if let Some(parent) = inventory_path.parent() {
        let mut builder = DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        builder.create(parent).map_err(|e| e.to_string())?;
    }
    let lock_path = PathBuf::from(format!("{}.lease.lock", inventory_path.display()));
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let file = opts.open(&lock_path).map_err(|e| e.to_string())?;
    match file.try_lock() {
        Ok(()) => Ok(InventoryLeaseGuard(file)),
        Err(std::fs::TryLockError::WouldBlock) => {
            Err(format!("Another Aiden process owns {}.", inventory_path.display()))
        }
        Err(std::fs::TryLockError::Error(err)) => Err(err.to_string()),
    }
}

fn read_inventory(inventory_path: &Path) -> Result<Vec<InventoryEntry>, String> {
    let text = match std::fs::read_to_string(inventory_path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("Cannot read {}: {err}", inventory_path.display())),
    };
    serde_json::from_str(&text).map_err(|err| format!("Cannot read {}: {err}", inventory_path.display()))
}

fn write_exclusive_private_file(path: &Path, content: &str) -> Result<(), String> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts.open(path).map_err(|e| e.to_string())?;
    file.write_all(content.as_bytes()).map_err(|e| e.to_string())
}

/// Server-side `render_artifact` and `render_ui` tools (`createArtifactsExtension`).
pub struct ServerArtifactsTools {
    agent_dir: PathBuf,
    library_dir: PathBuf,
    visuals: Option<ServerVisualCollector>,
    find_browser: BrowserFinder,
    render: VisualRenderer,
    library_cache: Option<Arc<LibrarySourceCache>>,
    response_count: Mutex<usize>,
}

impl ServerArtifactsTools {
    /// Creates the server artifacts tools for `agent_dir`.
    pub fn new(agent_dir: PathBuf, options: ServerArtifactsOptions) -> Self {
        let find_browser = options.find_browser.unwrap_or_else(|| {
            Arc::new(|| find_server_browser(current_platform(), current_is_root(), &OsServerBrowserFs))
        });
        let render = options.render.unwrap_or_else(|| Arc::new(render_server_visual_image));
        Self {
            agent_dir,
            library_dir: options.library_dir,
            visuals: options.visuals,
            find_browser,
            render,
            library_cache: options.library_cache,
            response_count: Mutex::new(0),
        }
    }

    /// Resets the per-response artifact counter (`before_agent_start`).
    pub fn reset_response(&self) {
        *self.response_count.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = 0;
    }

    fn read_library(&self, name: &str) -> Result<String, String> {
        let (_, file) = LIBRARY_FILES
            .iter()
            .find(|(lib, _)| *lib == name)
            .ok_or_else(|| format!("Unknown host visualization library {name}."))?;
        let path = self.library_dir.join(file);
        match &self.library_cache {
            Some(cache) => cache.read(&path),
            None => GLOBAL_LIBRARY_CACHE.read(&path),
        }
    }

    /// Executes `render_artifact`.
    pub fn render_artifact(
        &self,
        session_id: &str,
        tool_call_id: &str,
        title: &str,
        html: &str,
        layout: Option<&str>,
        cancel: Option<CancelSignal>,
    ) -> Result<RenderArtifactOutput, String> {
        {
            let count = *self.response_count.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if count >= MAX_HTML_ARTIFACTS_PER_RESPONSE {
                return Err(format!(
                    "At most {MAX_HTML_ARTIFACTS_PER_RESPONSE} artifacts may be created per response."
                ));
            }
        }
        let title = require_generative_ui_title(title, "render_artifact")?;
        validate_generative_ui_html(html)?;
        let mut libraries = IndexMap::new();
        for (name, _) in LIBRARY_FILES {
            libraries.insert(name.to_owned(), self.read_library(name)?);
        }
        let exported = generative_ui_export_document(html, title, &libraries, None)?;
        let dir = self.agent_dir.join("artifacts");
        {
            let mut builder = DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt as _;
                builder.mode(0o700);
            }
            builder.create(&dir).map_err(|e| e.to_string())?;
        }
        let path = dir.join(format!("{}.html", RandomIds.uuid()));

        let inventory_path = self.agent_dir.join("artifacts.json");
        let saved = {
            let _in_process = INVENTORY_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let _lease = acquire_inventory_lease(&inventory_path)?;
            let mut entries = read_inventory(&inventory_path)?;
            let retained_count = entries.iter().filter(|e| e.session_id == session_id).count();
            let retained_bytes: usize = entries.iter().filter(|e| e.session_id == session_id).map(|e| e.bytes).sum();
            let bytes = html.len();
            if entries.len() >= 2000
                || retained_count >= MAX_HTML_ARTIFACTS_PER_CHAT
                || retained_bytes + bytes > MAX_HTML_ARTIFACT_BYTES_PER_CHAT
            {
                return Err("The stored HTML artifact budget is exhausted.".to_owned());
            }
            write_exclusive_private_file(&path, &exported)?;
            entries.push(InventoryEntry {
                session_id: session_id.to_owned(),
                path: path.to_string_lossy().into_owned(),
                bytes,
            });
            let json = serde_json::to_string_pretty(&entries).map_err(|e| e.to_string()).map(|s| format!("{s}\n"));
            match json {
                Ok(text) => write_file_atomic(
                    &inventory_path,
                    text.as_bytes(),
                    WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() },
                )
                .map_err(|e| e.to_string()),
                Err(err) => Err(err),
            }
        };
        if let Err(err) = saved {
            let _ignored = std::fs::remove_file(&path);
            return Err(err);
        }
        *self.response_count.lock().unwrap_or_else(std::sync::PoisonError::into_inner) += 1;

        let outcome = self.draw_html(session_id, tool_call_id, title, html, layout, cancel)?;
        let path_str = path.to_string_lossy().into_owned();
        Ok(RenderArtifactOutput {
            text: html_visual_result_text(title, outcome, &path_str),
            path,
            title: title.to_owned(),
            shown: outcome == HtmlVisualOutcome::Image,
        })
    }

    fn draw_html(
        &self,
        session_id: &str,
        tool_call_id: &str,
        title: &str,
        html: &str,
        layout: Option<&str>,
        cancel: Option<CancelSignal>,
    ) -> Result<HtmlVisualOutcome, String> {
        let Some(collector) = &self.visuals else {
            return Ok(HtmlVisualOutcome::Failed);
        };
        if !collector.can_hold_image(1) {
            return Ok(HtmlVisualOutcome::Full);
        }
        let browser_path = match (self.find_browser)() {
            ServerBrowser::None => return Ok(HtmlVisualOutcome::NoBrowser),
            ServerBrowser::Root => return Ok(HtmlVisualOutcome::Root),
            ServerBrowser::Found(path) => path,
        };
        let width = server_visual_width(layout);
        let host_page = server_visual_host_page(html, title, width, |name| self.read_library(name))?;
        let image = (self.render)(&RenderServerVisualOptions {
            browser_path,
            host_page,
            width,
            timeout_ms: None,
            platform: None,
            cancel: cancel.clone(),
        });
        if cancel.as_ref().is_some_and(CancelSignal::is_aborted) {
            return Err("Artifact rendering was cancelled.".to_owned());
        }
        let Some(image) = image else {
            return Ok(HtmlVisualOutcome::Failed);
        };
        let id = hex_encode(&Sha256::digest(html.as_bytes()));
        let (media_id, _) = server_visual_ids(session_id, tool_call_id);
        let added = collector.add_html(CollectedHtml {
            tool_call_id: tool_call_id.to_owned(),
            layout: if layout == Some("wide") { Some("wide".to_owned()) } else { None },
            image,
            artifact: ChatHtmlArtifactV1 {
                version: 1,
                kind: "html".to_owned(),
                id,
                title: title.to_owned(),
                mime_type: HTML_ARTIFACT_MIME_TYPE.to_owned(),
                size: html_artifact_byte_length(html),
                media_id,
            },
        });
        Ok(if added { HtmlVisualOutcome::Image } else { HtmlVisualOutcome::Full })
    }

    /// Executes `render_ui`.
    pub fn render_ui(
        &self,
        session_id: &str,
        tool_call_id: &str,
        title: &str,
        markup: &str,
        layout: Option<&str>,
    ) -> Result<RenderUiOutput, String> {
        let title = require_generative_ui_title(title, "render_ui")?;
        let compiled = compile_aum(
            markup,
            CompileAumOptions {
                draft: false,
                artifact_actions: false,
                fallback: FallbackTextOptions { chart_tables: true, plain_tables: true },
            },
        );
        let Some(tree) = compiled.tree else {
            return Err("render_ui produced no visual.".to_owned());
        };
        let repairs: Vec<String> = compiled
            .diagnostics
            .iter()
            .take(12)
            .map(|d| {
                let code =
                    serde_json::to_value(d.code).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
                format!("- {code}: {}", d.message)
            })
            .collect();
        let mut outcome = match &self.visuals {
            Some(collector) if collector.can_hold_ui() => UiVisualOutcome::Failed,
            Some(_) => UiVisualOutcome::Full,
            None => UiVisualOutcome::Failed,
        };
        if let Some(collector) = &self.visuals
            && collector.can_hold_ui()
        {
            let (_, ui_id) = server_visual_ids(session_id, tool_call_id);
            let candidate = ChatUiVisualV1 {
                version: 1,
                kind: "ui".to_owned(),
                id: ui_id,
                tool_call_id: None,
                title: title.to_owned(),
                catalog_version: AIDEN_UI_CATALOG_VERSION,
                tree,
                data_json: compiled.data_json,
                state: compiled.state,
                fallback_text: compiled.fallback_text.clone(),
                layout: if layout == Some("wide") { Some("wide".to_owned()) } else { None },
            };
            if let Some(visual) = parse_chat_ui_visual_v1(&candidate.to_aiden_value()) {
                outcome = if collector.add_ui(CollectedUi { tool_call_id: tool_call_id.to_owned(), visual }) {
                    UiVisualOutcome::Text
                } else {
                    UiVisualOutcome::Full
                };
            }
        }
        Ok(RenderUiOutput {
            text: ui_visual_result_text(title, &compiled.fallback_text, outcome, &repairs),
            title: title.to_owned(),
            shown: outcome == UiVisualOutcome::Text,
        })
    }
}
