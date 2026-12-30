//! port-of: tests/generative-ui/containment.spec.ts
//!
//! The TS spec runs each guest document in Playwright's Chromium. Here every case runs in the real
//! CEF engine (`SidecarBrowserEngine::with_binary`, ephemeral profile) against loopback pages the
//! test serves; `page.frameLocator(...)` is the engine's `frames` list plus `evaluate` in that
//! frame, and clicks and key presses are real input events at the element's page position.

#![cfg(target_os = "macos")]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine, UserAction};
use aiden_genui_core::generative_ui::{
    GENERATIVE_UI_ESCAPE_MESSAGE, GENERATIVE_UI_GUEST_CSP, GENERATIVE_UI_IFRAME_SANDBOX,
    GENERATIVE_UI_PARENT_FRAME_SRC, generative_ui_draft_csp,
};
use aiden_genui_core::html::{
    GenerativeUiThemeTokens, GenerativeUiWrapOptions, generative_ui_draft_document_head, generative_ui_export_document,
    wrap_generative_ui_html,
};
use indexmap::IndexMap;
use serde_json::{Value, json};

pub(crate) const TAB: &str = "genui-containment";

pub(crate) fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine --release`",
        path.display()
    );
    path
}

/// One reply of the loopback site.
pub(crate) struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
    /// Leave the connection open after the body (a streaming draft).
    keep_open: bool,
}

impl Reply {
    pub(crate) fn html(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type", "text/html; charset=utf-8".to_owned())],
            body: body.into().into_bytes(),
            keep_open: false,
        }
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn bytes(content_type: &str, body: Vec<u8>) -> Self {
        Self { status: 200, headers: vec![("content-type", content_type.to_owned())], body, keep_open: false }
    }
    fn html_with_csp(body: impl Into<String>, csp: &str) -> Self {
        let mut reply = Self::html(body);
        reply.headers.push(("content-security-policy", csp.to_owned()));
        reply
    }
    fn status(status: u16) -> Self {
        Self { status, headers: Vec::new(), body: Vec::new(), keep_open: false }
    }
}

type Handler = Arc<dyn Fn(&str, &str) -> Reply + Send + Sync>;

/// `listen(onRequest)`: an HTTP server on 127.0.0.1 answering every request through `handler`
/// (`(path, host header)`).
pub(crate) struct Site {
    pub(crate) origin: String,
    open: Arc<Mutex<Vec<TcpStream>>>,
}

impl Site {
    pub(crate) fn listen(handler: impl Fn(&str, &str) -> Reply + Send + Sync + 'static) -> Self {
        let handler: Handler = Arc::new(handler);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let open = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::clone(&open);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let handler = Arc::clone(&handler);
                let held = Arc::clone(&held);
                std::thread::spawn(move || serve_one(stream, &handler, &held));
            }
        });
        Self { origin: format!("http://127.0.0.1:{port}"), open }
    }

    /// `openDraft.end()`: close every connection left open.
    fn end_open(&self) {
        for stream in self.open.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            drop(stream.shutdown(std::net::Shutdown::Both));
        }
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.end_open();
    }
}

fn serve_one(mut stream: TcpStream, handler: &Handler, held: &Mutex<Vec<TcpStream>>) {
    // Accepted sockets inherit the listener's mode on macOS; read the request blocking.
    drop(stream.set_nonblocking(false));
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => request.extend_from_slice(&buf[..n]),
        }
    }
    let text = String::from_utf8_lossy(&request).into_owned();
    let path = text.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let host = text
        .lines()
        .find_map(|line| line.strip_prefix("Host: ").or_else(|| line.strip_prefix("host: ")))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let reply = handler(&path, &host);
    let reason = match reply.status {
        200 => "OK",
        204 => "No Content",
        _ => "Not Found",
    };
    let mut head = format!("HTTP/1.1 {} {reason}\r\n", reply.status);
    for (name, value) in &reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if reply.keep_open {
        head.push_str("Connection: close\r\n\r\n");
    } else {
        head.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n", reply.body.len()));
    }
    drop(stream.write_all(head.as_bytes()));
    drop(stream.write_all(&reply.body));
    drop(stream.flush());
    if reply.keep_open {
        held.lock().unwrap_or_else(|e| e.into_inner()).push(stream);
    }
}

/// Playwright's `page` over one engine tab. Pages of this file run one at a time (Playwright's
/// one worker per spec file): the bridge cases race page timers against polling.
pub(crate) struct Page {
    pub(crate) engine: SidecarBrowserEngine,
    _turn: std::sync::MutexGuard<'static, ()>,
}

static ONE_PAGE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// `expect.poll` / auto-retrying assertions: Playwright's default 5 s timeout.
const EXPECT_TIMEOUT_MS: u64 = 5_000;

impl Page {
    /// A page whose tab the caller opens itself (the engine starts with its first tab).
    pub(crate) fn unopened() -> Self {
        let turn = ONE_PAGE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        Self { engine: SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(), _turn: turn }
    }

    /// [`Self::unopened`] whose engine answers the `test_*` hooks.
    #[cfg(target_os = "macos")]
    pub(crate) fn with_test_hooks() -> Self {
        let turn = ONE_PAGE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let engine = SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral().with_test_hooks();
        Self { engine, _turn: turn }
    }

    pub(crate) fn new() -> Self {
        let turn = ONE_PAGE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let engine = SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral();
        engine
            .create_page(UserAction::explicit(), "genui-containment", TAB, "default", Some("about:blank"))
            .expect("open a page in the real engine");
        engine.resize(TAB, 1280.0, 720.0, 1.0).expect("size the page");
        Self { engine, _turn: turn }
    }

    /// `page.setViewportSize`.
    pub(crate) fn set_viewport_size(&self, width: f32, height: f32) {
        self.engine.resize(TAB, width, height, 1.0).expect("resize the page");
        self.poll(
            "the viewport size",
            || self.eval("[innerWidth, innerHeight]"),
            |v| v[0].as_f64() == Some(f64::from(width)) && v[1].as_f64() == Some(f64::from(height)),
        );
    }

    /// `page.goto(url, { waitUntil })`: `"commit"` waits for the new document only.
    fn goto(&self, url: &str, wait_until: &str) {
        self.engine.navigate(TAB, url).expect("navigate");
        let expected = url.to_owned();
        let state = match wait_until {
            "commit" => None,
            "domcontentloaded" => Some(["interactive", "complete"].as_slice()),
            _ => Some(["complete"].as_slice()),
        };
        self.poll(
            &format!("{url} to load"),
            || self.eval_or_null("[location.href, document.readyState]"),
            |v| {
                let href = v[0].as_str().unwrap_or_default();
                (href == expected || href == format!("{expected}/"))
                    && state.is_none_or(|states| states.contains(&v[1].as_str().unwrap_or_default()))
            },
        );
    }

    /// `page.url()`.
    fn url(&self) -> String {
        self.eval("location.href").as_str().unwrap_or_default().to_owned()
    }

    pub(crate) fn eval_or_null(&self, expression: &str) -> Value {
        self.engine
            .interact(TAB, "evaluate", json!({ "expression": expression }))
            .ok()
            .and_then(|v| v.get("value").cloned())
            .unwrap_or(Value::Null)
    }

    /// `page.evaluate(expression)` in the main frame.
    pub(crate) fn eval(&self, expression: &str) -> Value {
        self.engine
            .interact(TAB, "evaluate", json!({ "expression": expression }))
            .expect("evaluate in the page")
            .get("value")
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// `page.frames()`.
    pub(crate) fn frames(&self) -> Vec<Value> {
        self.engine
            .interact(TAB, "frames", json!({}))
            .ok()
            .and_then(|v| v.get("frames").and_then(Value::as_array).cloned())
            .unwrap_or_default()
    }

    /// `frame.evaluate(expression)` in `page.frames()[index]`; `None` while that frame (or its
    /// script context) is not there yet.
    pub(crate) fn eval_in_frame(&self, index: usize, expression: &str) -> Option<Value> {
        self.engine
            .interact(TAB, "evaluate", json!({ "expression": expression, "frame": index }))
            .ok()
            .and_then(|v| v.get("value").cloned())
    }

    /// `page.frameLocator(iframe)`: the guest is the page's only child frame, `frames()[1]`.
    pub(crate) fn guest(&self, expression: &str) -> Value {
        let mut out = Value::Null;
        self.poll(
            "the guest frame",
            || {
                out = self.eval_in_frame(1, expression).map_or(Value::Null, |v| json!({ "v": v }));
                out.clone()
            },
            |v| !v.is_null(),
        );
        out["v"].clone()
    }

    /// Re-evaluates `read` until `check` passes or the expect timeout ends (`expect.poll`).
    pub(crate) fn poll(&self, what: &str, mut read: impl FnMut() -> Value, check: impl Fn(&Value) -> bool) -> Value {
        use aiden_core::Clock as _;
        let clock = aiden_core::SystemClock::new();
        let deadline = std::time::Duration::from_millis(EXPECT_TIMEOUT_MS);
        loop {
            let value = read();
            if check(&value) {
                return value;
            }
            assert!(clock.monotonic() < deadline, "timed out waiting for {what}; last value {value}");
            std::thread::park_timeout(std::time::Duration::from_millis(50));
        }
    }

    /// Polls the guest frame's `expression` until it equals `expected`.
    fn expect_guest(&self, what: &str, expression: &str, expected: Value) {
        self.poll(what, || self.eval_in_frame(1, expression).unwrap_or(Value::Null), |v| *v == expected);
    }

    /// Polls the page's `expression` until it equals `expected`.
    fn expect_page(&self, what: &str, expression: &str, expected: Value) {
        self.poll(what, || self.eval_or_null(expression), |v| *v == expected);
    }

    /// A real primary click at a page point.
    pub(crate) fn click_at(&self, x: f32, y: f32) {
        self.engine.send_mouse(TAB, "move", x, y, "primary", 0, 1).expect("move");
        self.engine.send_mouse(TAB, "down", x, y, "primary", 0, 1).expect("press");
        self.engine.send_mouse(TAB, "up", x, y, "primary", 0, 1).expect("release");
    }

    /// Playwright's "stable" actionability check before a click: the box `rect` (an expression
    /// for a `DOMRect`, in the page or the guest frame) is the same across two animation frames.
    /// Chromium routes input by the hit-test data of the last frame it drew, so a click sent
    /// while the layout is still moving (a popover lifting the guest into the top layer) lands
    /// on the old geometry.
    fn wait_stable(&self, what: &str, rect: &str, in_guest: bool) {
        let script = format!(
            "(async () => {{ const read = () => {{ const r = {rect}; return r ? [r.left, r.top, r.width, r.height].join(',') : null; }}; \
             const before = read(); await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))); \
             return before !== null && before === read(); }})()"
        );
        self.poll(
            &format!("{what} to be stable"),
            || {
                if in_guest {
                    self.eval_in_frame(1, &script).unwrap_or(Value::Null)
                } else {
                    self.eval_or_null(&script)
                }
            },
            |v| *v == json!(true),
        );
    }

    /// `page.locator(selector).click()`.
    fn click(&self, selector: &str) {
        let element = format!("document.querySelector({})?.getBoundingClientRect()", js(selector));
        self.wait_stable(selector, &element, false);
        let rect = self.eval(&format!(
            "(() => {{ const r = document.querySelector({}).getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; }})()",
            serde_json::to_string(selector).expect("selector")
        ));
        self.click_at(rect[0].as_f64().unwrap_or_default() as f32, rect[1].as_f64().unwrap_or_default() as f32);
    }

    /// `page.frameLocator(iframe).locator(selector).click()`: the element's centre inside the
    /// guest, offset by the iframe's content box on the page.
    pub(crate) fn click_in_guest(&self, iframe: &str, selector: &str) {
        let host = format!("document.querySelector({})?.getBoundingClientRect()", js(iframe));
        self.wait_stable(iframe, &host, false);
        let inner = format!("document.querySelector({})?.getBoundingClientRect()", js(selector));
        self.wait_stable(selector, &inner, true);
        let frame = self.eval(&format!(
            "(() => {{ const f = document.querySelector({}); const r = f.getBoundingClientRect(); const s = getComputedStyle(f); \
             return [r.left + f.clientLeft + parseFloat(s.paddingLeft), r.top + f.clientTop + parseFloat(s.paddingTop)]; }})()",
            serde_json::to_string(iframe).expect("iframe")
        ));
        let inner = self.guest(&format!(
            "(() => {{ const r = document.querySelector({}).getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; }})()",
            serde_json::to_string(selector).expect("selector")
        ));
        let at = |v: &Value, i: usize| v[i].as_f64().unwrap_or_default() as f32;
        self.click_at(at(&frame, 0) + at(&inner, 0), at(&frame, 1) + at(&inner, 1));
    }

    /// `page.keyboard.press(key)`.
    fn press(&self, key: &str) {
        self.engine.send_key(TAB, "down", key, None, 0).expect("key down");
        self.engine.send_key(TAB, "up", key, None, 0).expect("key up");
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

fn js(value: &str) -> String {
    serde_json::to_string(value).expect("json string")
}

/// The `data-probe` the guest of the first case writes.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Probe {
    fetch_outcome: String,
    parent_document: String,
    #[allow(dead_code, reason = "read by the TS type, not asserted")]
    pub(crate) origin: String,
    connect_src_violation: bool,
}

/// ts: sandboxed unique-origin guest cannot fetch the network or read parent DOM
#[test]
fn sandboxed_unique_origin_guest_cannot_fetch_the_network_or_read_parent_dom() {
    assert_eq!(GENERATIVE_UI_IFRAME_SANDBOX, "allow-scripts");
    assert!(!GENERATIVE_UI_IFRAME_SANDBOX.contains("allow-same-origin"));
    assert_eq!(GENERATIVE_UI_PARENT_FRAME_SRC, "'self' aiden-genui:");

    // Parent and guest share one HTTP origin so a missing unique-origin sandbox
    // would make window.parent.document readable. That is the containment proof.
    let site = Site::listen(|path, _| {
        if path == "/artifact" {
            return Reply::html_with_csp(
                r#"<!DOCTYPE html><html><body data-probe="pending"><script>
        window.__probe = (async () => {
          const connectSrcSeen = new Promise((resolve) => {
            document.addEventListener("securitypolicyviolation", (event) => {
              if (event.effectiveDirective === "connect-src") resolve(true);
            });
          });
          let fetchOutcome = "ran";
          try {
            await fetch("https://example.com/");
            fetchOutcome = "completed";
          } catch (error) {
            fetchOutcome = "threw:" + (error instanceof Error ? error.name : "error");
          }
          let parentDocument = "readable";
          try {
            void window.parent.document.title;
          } catch {
            parentDocument = "denied";
          }
          const connectSrcViolation = await Promise.race([
            connectSrcSeen,
            new Promise((resolve) => setTimeout(() => resolve(false), 1000)),
          ]);
          const result = {
            fetchOutcome,
            parentDocument,
            origin: String(self.origin),
            connectSrcViolation,
          };
          document.body.setAttribute("data-probe", JSON.stringify(result));
          return result;
        })();
      </script></body></html>"#,
                GENERATIVE_UI_GUEST_CSP,
            );
        }
        if path != "/" {
            return Reply::status(404);
        }
        Reply::html_with_csp(
            format!(
                r#"<!DOCTYPE html><html><body>
      <iframe
        id="guest"
        title="artifact"
        sandbox="{GENERATIVE_UI_IFRAME_SANDBOX}"
        src="/artifact"
        referrerpolicy="no-referrer"
      ></iframe>
    </body></html>"#
            ),
            "default-src 'self'; script-src 'self'; frame-src 'self';",
        )
    });
    let page = Page::new();
    page.goto(&format!("{}/", site.origin), "domcontentloaded");
    let encoded = page.poll(
        "the probe result",
        || page.eval_in_frame(1, "document.body.getAttribute('data-probe')").unwrap_or(Value::Null),
        |v| v.as_str().is_some_and(|s| s != "pending"),
    );
    let encoded = encoded.as_str().unwrap_or_default();
    assert!(!encoded.is_empty());
    let probe: Probe = serde_json::from_str(encoded).expect("probe json");
    assert_eq!(probe.parent_document, "denied");
    assert!(probe.fetch_outcome.starts_with("threw:"), "{}", probe.fetch_outcome);
    assert!(probe.connect_src_violation);
}

/// ts: srcdoc in a privileged parent CSP does not run guest scripts
#[test]
fn srcdoc_in_a_privileged_parent_csp_does_not_run_guest_scripts() {
    let site = Site::listen(|_, _| {
        Reply::html_with_csp(
            format!(
                r#"<!DOCTYPE html><html><body>
      <iframe
        id="inherited"
        sandbox="{GENERATIVE_UI_IFRAME_SANDBOX}"
        srcdoc="<body data-marker='idle'><script>document.body.setAttribute('data-ran','1')</script></body>"
      ></iframe>
    </body></html>"#
            ),
            "default-src 'self'; script-src 'self'; frame-src 'self';",
        )
    });
    let page = Page::new();
    page.goto(&format!("{}/", site.origin), "domcontentloaded");
    page.expect_guest("data-marker", "document.body.getAttribute('data-marker')", json!("idle"));
    assert_ne!(page.guest("document.body.getAttribute('data-ran')"), json!("1"));
}

/// ts: parent frame-src does not load arbitrary https frames
#[test]
fn parent_frame_src_does_not_load_arbitrary_https_frames() {
    let site = Site::listen(|path, _| {
        if path == "/listener.js" {
            return Reply {
                status: 200,
                headers: vec![("content-type", "application/javascript; charset=utf-8".to_owned())],
                body: r#"window.__csp = [];
document.addEventListener("securitypolicyviolation", (event) => {
  window.__csp.push(event.effectiveDirective + " " + event.blockedURI);
});"#
                    .into(),
                keep_open: false,
            };
        }
        Reply::html_with_csp(
            r#"<!DOCTYPE html><html><head><script src="/listener.js"></script></head><body>
      <iframe id="remote" src="https://example.com/"></iframe>
    </body></html>"#,
            "default-src 'self'; script-src 'self'; frame-src 'self' aiden-genui:;",
        )
    });
    let page = Page::new();
    page.goto(&format!("{}/", site.origin), "domcontentloaded");
    page.poll(
        "no example.com frame",
        || {
            json!(
                page.frames().iter().any(|f| f["url"].as_str().unwrap_or_default().starts_with("https://example.com"))
            )
        },
        |v| *v == json!(false),
    );
    page.expect_page(
        "a frame-src violation",
        "window.__csp?.some((entry) => /frame-src/u.test(entry)) ?? false",
        json!(true),
    );
}

/// ts: standalone export stays interactive without allowing guest navigation
#[test]
fn standalone_export_stays_interactive_without_allowing_guest_navigation() {
    let navigation_requests = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&navigation_requests);
    let site = Site::listen(move |path, host| {
        if path.starts_with("/escaped") {
            counted.fetch_add(1, Ordering::SeqCst);
            return Reply::status(204);
        }
        if path != "/export" {
            return Reply::status(404);
        }
        let target = format!("http://{host}/escaped?artifact=secret");
        let libraries: IndexMap<String, String> = [
            ("chart.js", "window.Chart = {};"),
            ("plotly.js", "window.Plotly = {};"),
            ("katex.js", "window.katex = {};"),
            ("katex.css", "body { min-height: 100%; }"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let exported = generative_ui_export_document(
            &format!(
                r#"<button id="counter" type="button">0</button><script>
        document.getElementById("counter").addEventListener("click", (event) => {{
          event.currentTarget.textContent = String(Number(event.currentTarget.textContent) + 1);
          window.location.href = {target};
        }});
        try {{ window.top.location.href = {target}; }} catch {{}}
      </script>"#,
                target = js(&target)
            ),
            "Contained export",
            &libraries,
            None,
        )
        .expect("export document");
        Reply::html(exported)
    });
    let page = Page::new();
    page.goto(&format!("{}/export", site.origin), "domcontentloaded");
    page.expect_guest("the counter", "document.querySelector('#counter')?.textContent ?? null", json!("0"));
    page.click_in_guest("iframe", "#counter");
    let export_url = format!("{}/export", site.origin);
    page.poll("the page url", || json!(page.url()), |v| *v == json!(export_url));
    page.poll("navigation requests", || json!(navigation_requests.load(Ordering::SeqCst)), |v| *v == json!(0));
}

/// ts: a top-layer artifact escapes transcript stacking and preserves its browsing context
#[test]
fn a_top_layer_artifact_escapes_transcript_stacking_and_preserves_its_browsing_context() {
    let content = format!(
        r#"<!DOCTYPE html><html><head><style>
    #scroll {{ isolation: isolate; position: relative; z-index: 0; mask-image: linear-gradient(black, transparent); }}
    #host {{ width: 320px; height: 180px; border: 0; padding: 0; }}
    #host:not(:popover-open) {{ display: block !important; position: static; inset: auto; margin: 0; }}
    #host:popover-open {{ inset: 12px; width: auto; height: auto; margin: 0; }}
    #artifact {{ width: 100%; height: 100%; border: 0; }}
    #cover {{ display: none; position: fixed; inset: 0; z-index: 9999; background: white; }}
    body[data-expanded] #cover {{ display: block; }}
  </style></head><body>
    <button id="opener" type="button">Expand</button>
    <div id="scroll"><section id="host" popover="auto"><iframe id="artifact" sandbox="allow-scripts" srcdoc="<button id='counter' type='button'>0</button><script>document.getElementById('counter').onclick = (event) => event.currentTarget.textContent = String(Number(event.currentTarget.textContent) + 1); document.addEventListener('keydown', (event) => {{ if (event.key === 'Escape') parent.postMessage('{GENERATIVE_UI_ESCAPE_MESSAGE}', '*'); }}, true)</script>"></iframe></section></div>
    <div id="cover"></div>
    <script>
      const host = document.querySelector('#host');
      const opener = document.querySelector('#opener');
      const artifact = document.querySelector('#artifact');
      opener.onclick = () => {{ document.body.dataset.expanded = 'true'; host.showPopover(); }};
      window.addEventListener('message', (event) => {{
        if (event.source === artifact.contentWindow && event.data === {escape}) host.hidePopover();
      }});
      host.addEventListener('toggle', () => {{
        if (!host.matches(':popover-open')) {{
          delete document.body.dataset.expanded;
          opener.focus();
        }}
      }});
    </script>
  </body></html>"#,
        escape = js(GENERATIVE_UI_ESCAPE_MESSAGE)
    );
    // `page.setContent(html)`: served once from loopback.
    let site = Site::listen(move |_, _| Reply::html(content.clone()));
    let page = Page::new();
    page.set_viewport_size(640.0, 500.0);
    page.goto(&format!("{}/", site.origin), "load");
    let counter = "document.querySelector('#counter')?.textContent ?? null";
    let host_position = "getComputedStyle(document.querySelector('#host')).position";
    page.expect_page("static host", host_position, json!("static"));
    // `counter.evaluate((button) => button.click())`.
    page.guest("document.querySelector('#counter').click()");
    page.expect_guest("counter 1", counter, json!("1"));

    page.click("#opener");
    page.expect_page("fixed host", host_position, json!("fixed"));
    page.expect_page("one iframe", "document.querySelectorAll('iframe').length", json!(1));
    page.expect_guest("counter kept", counter, json!("1"));
    // `toBeVisible`: a non-empty box and not hidden.
    page.expect_guest(
        "visible counter",
        "(() => { const b = document.querySelector('#counter'); const r = b.getBoundingClientRect(); return r.width > 0 && r.height > 0 && getComputedStyle(b).visibility !== 'hidden'; })()",
        json!(true),
    );
    page.click_in_guest("#artifact", "#counter");
    page.expect_guest("counter 2", counter, json!("2"));
    assert_eq!(page.eval("document.elementFromPoint(320, 250)?.id"), json!("artifact"));
    let bounds = page.eval(
        "(() => { const r = document.querySelector('#host').getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height }; })()",
    );
    assert!(!bounds.is_null());
    let num = |k: &str| bounds[k].as_f64().unwrap_or_default();
    assert!(num("x") >= 0.0);
    assert!(num("y") >= 0.0);
    assert!(num("x") + num("width") <= 640.0);
    assert!(num("y") + num("height") <= 500.0);

    page.press("Escape");
    page.expect_page("popover closed", "document.querySelector('#host').matches(':popover-open')", json!(false));
    page.expect_page("one iframe after", "document.querySelectorAll('iframe').length", json!(1));
    page.expect_guest("counter after", counter, json!("2"));
    page.expect_page("static host after", host_position, json!("static"));
    page.expect_page("opener focused", "document.activeElement?.id ?? null", json!("opener"));
}

/// `ofType(messages, type)`.
fn of_type(messages: &Value, kind: &str) -> Vec<Value> {
    messages
        .as_array()
        .map(|all| all.iter().filter(|m| m.get("type").and_then(Value::as_str) == Some(kind)).cloned().collect())
        .unwrap_or_default()
}

/// The parent page of `loadWrappedGuest`: records every message the guest posts.
fn recording_parent(src: &str) -> String {
    format!(
        r#"<!DOCTYPE html><html><body>
      <script>window.__msgs = []; window.addEventListener("message", (e) => window.__msgs.push(e.data));</script>
      <iframe id="artifact" sandbox="{GENERATIVE_UI_IFRAME_SANDBOX}" src="{src}" style="width:600px;height:300px"></iframe>
    </body></html>"#
    )
}

/// `loadWrappedGuest(page, html, options)`: a parent page embedding the main-wrapped guest
/// exactly as the app does (unique-origin sandbox, guest CSP).
fn load_wrapped_guest(page: &Page, html: &str, theme: Option<&GenerativeUiThemeTokens>, inline: bool) -> Site {
    let guest = wrap_generative_ui_html(
        html,
        "Bridge probe",
        theme,
        &GenerativeUiWrapOptions { inline, ..GenerativeUiWrapOptions::default() },
    )
    .expect("wrap the guest");
    let site = Site::listen(move |path, _| {
        if path == "/guest" {
            return Reply::html_with_csp(guest.clone(), GENERATIVE_UI_GUEST_CSP);
        }
        Reply::html(recording_parent("/guest"))
    });
    page.goto(&site.origin, "load");
    site
}

fn messages(page: &Page) -> Value {
    page.eval_or_null("window.__msgs ?? []")
}

fn last_height(page: &Page) -> Value {
    let resizes = of_type(&messages(page), "aiden:generative-ui:resize");
    json!(resizes.last().and_then(|m| m["height"].as_f64()).unwrap_or(0.0))
}

/// ts: draft preview renders partial markup without running model scripts
#[test]
fn draft_preview_renders_partial_markup_without_running_model_scripts() {
    let nonce = "Zm9vYmFyYmF6cXV4MTIzNA==";
    let draft = format!(
        r#"{}<p id="x">ok</p><script>parent.postMessage("ran", "*")</script><div style="height:400px">"#,
        generative_ui_draft_document_head("Draft", None, nonce).expect("draft head")
    );
    let csp = generative_ui_draft_csp(nonce);
    let site = Site::listen(move |path, _| {
        if path == "/draft" {
            // Leave the document open, as a streaming draft is.
            let mut reply = Reply::html_with_csp(draft.clone(), &csp);
            reply.keep_open = true;
            return reply;
        }
        Reply::html(recording_parent("/draft"))
    });
    let page = Page::new();
    page.goto(&site.origin, "commit");
    page.expect_guest("the partial markup", "document.querySelector('#x')?.textContent ?? null", json!("ok"));
    page.poll("one ready", || json!(of_type(&messages(&page), "aiden:generative-ui:ready").len()), |v| *v == json!(1));
    page.poll(
        "a resize",
        || json!(of_type(&messages(&page), "aiden:generative-ui:resize").len()),
        |v| v.as_u64().is_some_and(|n| n > 0),
    );
    assert!(!messages(&page).as_array().is_some_and(|all| all.contains(&json!("ran"))));
    site.end_open();
}

/// ts: bridge reports content height to the parent
#[test]
fn bridge_reports_content_height_to_the_parent() {
    let page = Page::new();
    let _site = load_wrapped_guest(&page, r#"<div style="height:640px">tall</div>"#, None, true);
    page.poll("a height of at least 640", || last_height(&page), |v| v.as_f64().is_some_and(|h| h >= 640.0));
}

/// ts: bridge height follows content down as well as up, independent of the frame viewport
#[test]
fn bridge_height_follows_content_down_as_well_as_up_independent_of_the_frame_viewport() {
    let page = Page::new();
    let _site = load_wrapped_guest(
        &page,
        r#"<h1>Title</h1><div id="box" style="height:600px"></div><script>setTimeout(() => { document.getElementById("box").style.height = "40px"; }, 300)</script>"#,
        None,
        true,
    );
    page.poll("at least 600", || last_height(&page), |v| v.as_f64().is_some_and(|h| h >= 600.0));
    // The frame in this harness is 300px tall; the content is now ~40px + heading.
    page.poll("under 160", || last_height(&page), |v| v.as_f64().is_some_and(|h| h < 160.0));
    page.poll("over 40", || last_height(&page), |v| v.as_f64().is_some_and(|h| h > 40.0));
}

fn bridge_height_includes(html: &str, minimum: f64) {
    let page = Page::new();
    let _site = load_wrapped_guest(&page, html, None, true);
    page.poll(&format!("at least {minimum}"), || last_height(&page), |v| v.as_f64().is_some_and(|h| h >= minimum));
}

/// ts: bridge height includes ${label}
/// (`label`: an absolutely positioned diagram)
#[test]
fn bridge_height_includes_an_absolutely_positioned_diagram() {
    bridge_height_includes(r#"<div style="position:absolute;top:0;left:0;width:200px;height:500px"></div>"#, 500.0);
}

/// ts: bridge height includes ${label}
/// (`label`: an absolute child inside a relative box)
#[test]
fn bridge_height_includes_an_absolute_child_inside_a_relative_box() {
    bridge_height_includes(
        r#"<div style="position:relative;height:45px"><div style="position:absolute;top:30px;height:500px;width:10px"></div></div>"#,
        530.0,
    );
}

/// ts: bridge height includes ${label}
/// (`label`: a fixed-height box that overflows)
#[test]
fn bridge_height_includes_a_fixed_height_box_that_overflows() {
    bridge_height_includes(r#"<div style="height:50px"><div style="height:500px"></div></div>"#, 500.0);
}

/// ts: wrapped documents keep the browser's 16px rem in inline and standalone modes
#[test]
fn wrapped_documents_keep_the_browsers_16px_rem_in_inline_and_standalone_modes() {
    let page = Page::new();
    for inline in [true, false] {
        let doc = wrap_generative_ui_html(
            r#"<p id="p" style="width:10rem">x</p>"#,
            "Rem",
            None,
            &GenerativeUiWrapOptions { inline, ..GenerativeUiWrapOptions::default() },
        )
        .expect("wrap");
        let site = Site::listen(move |_, _| Reply::html(doc.clone()));
        page.goto(&site.origin, "load");
        assert_eq!(page.eval("getComputedStyle(document.documentElement).fontSize"), json!("16px"));
        assert_eq!(page.eval("document.querySelector('#p').getBoundingClientRect().width"), json!(160));
    }
}

/// ts: a legacy four-color dark theme paints body text in its foreground in inline and standalone modes
#[test]
fn a_legacy_four_color_dark_theme_paints_body_text_in_its_foreground_in_inline_and_standalone_modes() {
    // `{ colorScheme, canvas, foreground, secondary, accent }` with no `vars`.
    let dark_legacy_theme = GenerativeUiThemeTokens {
        color_scheme: "dark".to_owned(),
        canvas: "#101010".to_owned(),
        foreground: "#fafafa".to_owned(),
        secondary: "#a0a0a0".to_owned(),
        accent: "#3399ff".to_owned(),
        vars: IndexMap::new(),
    };
    let page = Page::new();
    for inline in [true, false] {
        let _site = load_wrapped_guest(&page, "<p>Pricing</p>", Some(&dark_legacy_theme), inline);
        let color = page.guest("getComputedStyle(document.querySelector('p')).color");
        assert_eq!(color, json!("rgb(250, 250, 250)"), "{}", if inline { "inline" } else { "standalone" });
    }
}

/// ts: sendPrompt posts a typed prompt message and nothing else
#[test]
fn send_prompt_posts_a_typed_prompt_message_and_nothing_else() {
    let page = Page::new();
    let _site =
        load_wrapped_guest(&page, r#"<button id="b" onclick="aiden.sendPrompt('Drill in')">go</button>"#, None, true);
    page.click_in_guest("#artifact", "#b");
    page.poll(
        "one prompt",
        || json!(of_type(&messages(&page), "aiden:generative-ui:prompt")),
        |v| *v == json!([{ "type": "aiden:generative-ui:prompt", "text": "Drill in" }]),
    );
}

/// ts: theme messages from the parent update guest variables without reloading
#[test]
fn theme_messages_from_the_parent_update_guest_variables_without_reloading() {
    let page = Page::new();
    let _site = load_wrapped_guest(
        &page,
        "<p id=p>x</p><script>window.__loaded = (window.__loaded || 0) + 1</script>",
        None,
        true,
    );
    page.expect_guest("the paragraph", "document.querySelector('#p')?.textContent ?? null", json!("x"));
    page.eval(
        r##"(() => {
      const iframe = document.querySelector("iframe");
      iframe.contentWindow.postMessage(
        { type: "aiden:generative-ui:theme", colorScheme: "dark", vars: { "--accent": "#ff0000", "--bad": "x;}" } },
        "*",
      );
    })()"##,
    );
    page.expect_guest(
        "the new accent",
        "getComputedStyle(document.documentElement).getPropertyValue('--accent').trim()",
        json!("#ff0000"),
    );
    assert_eq!(page.guest("getComputedStyle(document.documentElement).getPropertyValue('--bad').trim()"), json!(""));
    assert_eq!(page.guest("document.documentElement.dataset.colorScheme"), json!("dark"));
    assert_eq!(page.guest("window.__loaded"), json!(1));
}

fn chart_source() -> String {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/generative-ui/chart.umd.min.js");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// ts: a still-image document draws charts at their final values at once
#[test]
fn a_still_image_document_draws_charts_at_their_final_values_at_once() {
    let chart_source = chart_source();
    let guest = r#"<div style="height:240px"><canvas id="c"></canvas></div><script>
    const chart = new Chart(document.getElementById("c"), {
      type: "bar",
      data: { labels: ["Q1"], datasets: [{ label: "Sales", data: [3] }] },
      options: { responsive: true, maintainAspectRatio: false },
    });
    const bar = chart.getDatasetMeta(0).data[0];
    window.__atFinal = Math.abs(bar.getProps(["y"]).y - bar.getProps(["y"], true).y) < 0.5;
  </script>"#;
    let document_for = |still_image: bool| {
        wrap_generative_ui_html(
            guest,
            "Chart still",
            None,
            &GenerativeUiWrapOptions { inline: true, still_image, ..GenerativeUiWrapOptions::default() },
        )
        .expect("wrap")
        .replacen(
            r#"<script src="aiden-genui://chart.js"></script>"#,
            &format!("<script>\n{chart_source}\n</script>"),
            1,
        )
    };
    let body = Arc::new(Mutex::new(String::new()));
    let served = Arc::clone(&body);
    let site = Site::listen(move |_, _| Reply::html(served.lock().unwrap_or_else(|e| e.into_inner()).clone()));
    let page = Page::new();
    let at_final = |still_image: bool| {
        *body.lock().unwrap_or_else(|e| e.into_inner()) = document_for(still_image);
        page.goto(&site.origin, "load");
        page.eval("window.__atFinal")
    };
    // An ordinary visual animates its bars in; a snapshot must not catch them mid-way.
    assert_eq!(at_final(false), json!(false));
    assert_eq!(at_final(true), json!(true));
}

/// ts: theme messages recolor chart datasets that were colored from aiden.series()
#[test]
fn theme_messages_recolor_chart_datasets_that_were_colored_from_aiden_series() {
    // The real vendored Chart.js, inlined by the standalone export the app uses for libraries.
    let libraries: IndexMap<String, String> = [
        ("chart.js", chart_source()),
        ("plotly.js", "window.Plotly = {};".to_owned()),
        ("katex.js", "window.katex = {};".to_owned()),
        ("katex.css", "body { min-height: 100%; }".to_owned()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    let exported = generative_ui_export_document(
        r##"<div style="height:240px"><canvas id="c"></canvas></div><script>
      window.__chart = new Chart(document.getElementById("c"), {
        type: "bar",
        data: {
          labels: ["Q1"],
          datasets: [
            { label: "palette", data: [3], backgroundColor: aiden.series()[0] },
            { label: "custom", data: [5], backgroundColor: "#123456" },
          ],
        },
        options: { animation: false, responsive: true, maintainAspectRatio: false },
      });
    </script>"##,
        "Chart recolor",
        &libraries,
        None,
    )
    .expect("export");
    let site = Site::listen(move |_, _| Reply::html(exported.clone()));
    let page = Page::new();
    page.goto(&site.origin, "domcontentloaded");
    let series_one = "aiden.series()[0]";
    let dataset_colors = "window.__chart.data.datasets.map((dataset) => dataset.backgroundColor)";
    let initial = page.poll(
        "the chart",
        || page.eval_in_frame(1, &format!("window.__chart ? {series_one} : null")).unwrap_or(Value::Null),
        |v| !v.is_null(),
    );
    assert_ne!(initial, json!("#83d8ff"));
    assert_eq!(page.guest(dataset_colors), json!([initial, "#123456"]));
    page.eval(
        r##"(() => {
      const iframe = document.querySelector("iframe");
      iframe.contentWindow.postMessage(
        { type: "aiden:generative-ui:theme", colorScheme: "light", vars: { "--chart-1": "#83d8ff" } },
        "*",
      );
    })()"##,
    );
    page.expect_guest("the new series", series_one, json!("#83d8ff"));
    page.expect_guest("the recolored datasets", dataset_colors, json!(["#83d8ff", "#123456"]));
}

fn a_guest_that_declares_its_own_top_level_aiden(declaration: &str) {
    // Design Studio pages and older artifacts never saw the bridge; their own
    // names must not break the whole script.
    let page = Page::new();
    let _site = load_wrapped_guest(
        &page,
        &format!(
            r#"<p id="out">pending</p><script>{declaration} document.getElementById("out").textContent = "ran";</script>"#
        ),
        None,
        true,
    );
    page.expect_guest("the guest ran", "document.getElementById('out')?.textContent ?? null", json!("ran"));
}

/// ts: a guest that declares its own top-level aiden (${declaration}) still runs
/// (`declaration`: `const aiden = 1;`)
#[test]
fn a_guest_that_declares_its_own_top_level_aiden_const() {
    a_guest_that_declares_its_own_top_level_aiden("const aiden = 1;");
}

/// ts: a guest that declares its own top-level aiden (${declaration}) still runs
/// (`declaration`: `let aiden = 1;`)
#[test]
fn a_guest_that_declares_its_own_top_level_aiden_let() {
    a_guest_that_declares_its_own_top_level_aiden("let aiden = 1;");
}

/// ts: a guest that declares its own top-level aiden (${declaration}) still runs
/// (`declaration`: `function aiden() {}`)
#[test]
fn a_guest_that_declares_its_own_top_level_aiden_function() {
    a_guest_that_declares_its_own_top_level_aiden("function aiden() {}");
}
