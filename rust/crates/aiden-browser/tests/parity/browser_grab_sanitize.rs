//! port-of: main/services/browser/grab-sanitize.test.ts
//!
//! The four in-page runtime tests (`inspectReactElement` x2, `inspectFrameworkElement`,
//! `GrabSteppingState`) and the `inspectReactElement` half of the credential-field test run the
//! TS grab runtime bundle (`assets/grab-runtime.js`) inside the bundled CEF engine on a loopback
//! page the test serves: the framework inspector answers over its DOM-event channel exactly as
//! `FrameworkBridge` asks it, and stepping is driven with real pointer moves, ArrowUp/ArrowDown
//! and shift-clicks (`keepActive`), reading which element each pick targets.

use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_browser::grab_sanitize::{SanitizeGrabOptions, sanitize_raw_grab_payload};
use aiden_browser::grab_source_map::{LocalGrabSourceMapResolver, SourceMapFetchOptions, SourceMapTransport};
use aiden_shared::browser_element_grab::{
    GrabbedElementComponentFrame, GrabbedElementSourceLocation, GrabbedPropValue,
};
use base64::Engine as _;
use indexmap::IndexMap;
use serde_json::json;

type FetchFn = dyn Fn(&str) -> (u16, String) + Send + Sync;

/// The TS `{ fetchImpl, readFileImpl }` deps, counting every call.
#[derive(Clone)]
struct Deps {
    fetch: Arc<FetchFn>,
    fetched_urls: Arc<Mutex<Vec<String>>>,
    read_calls: Arc<Mutex<usize>>,
}

impl Deps {
    fn new(fetch: impl Fn(&str) -> (u16, String) + Send + Sync + 'static) -> Self {
        Self { fetch: Arc::new(fetch), fetched_urls: Arc::default(), read_calls: Arc::default() }
    }
    fn resolver(&self) -> LocalGrabSourceMapResolver {
        LocalGrabSourceMapResolver::new(Arc::new(self.clone()))
    }
    fn fetched(&self) -> Vec<String> {
        self.fetched_urls.lock().unwrap().clone()
    }
}

impl SourceMapTransport for Deps {
    fn fetch_text(&self, url: &str, _options: &SourceMapFetchOptions) -> Option<String> {
        self.fetched_urls.lock().unwrap().push(url.to_owned());
        let (status, body) = (self.fetch)(url);
        (200..300).contains(&status).then_some(body)
    }
    fn read_file(&self, _path: &Path) -> Option<Vec<u8>> {
        *self.read_calls.lock().unwrap() += 1;
        Some(Vec::new())
    }
}

fn options<'a>(page_url: &'a str, id: &'a str, captured_at: u64) -> SanitizeGrabOptions<'a> {
    SanitizeGrabOptions {
        page_url,
        grab_page_url: None,
        page_title: None,
        workspace_root: None,
        zoom_factor: None,
        id: Some(id),
        captured_at: Some(captured_at),
        source_map_resolver: None,
    }
}

fn s(value: &str) -> GrabbedPropValue {
    GrabbedPropValue::String(value.to_owned())
}

/// ts: sanitizeRawGrabPayload enforces authoritative URL/title, strips credentials & unsafe attrs, and falls back cleanly for minified React
#[test]
fn sanitize_raw_grab_payload_enforces_authoritative_url_title_strips_credentials_unsafe_attrs_and_falls_back_cleanly_for_minified_react()
 {
    let deps = Deps::new(|_| (404, "Not Found".to_owned()));
    let resolver = deps.resolver();
    let sanitized = sanitize_raw_grab_payload(
        &json!({
            "framework": "react",
            "keepActive": true,
            "componentStack": [{ "name": "a", "minified": true }],
            "tagName": "button",
            "selector": "main > button.cta-primary",
            "htmlSnippet": "<button class=\"cta-primary\">Token ghp_1234567890123456789012345</button>",
            "textPreview": "Bearer secret_token_value_12345",
            "attributes": {
                "class": "cta-primary",
                "onclick": "evil()",
                "value": "my-password",
                "data-api-key": "secret-val",
            },
            "props": { "secretToken": "hidden", "size": "lg" },
            "boundingBox": { "x": 10, "y": 20, "width": 120, "height": 40 },
            "viewport": { "width": 1280, "height": 720, "devicePixelRatio": 2 },
        }),
        &SanitizeGrabOptions {
            page_title: Some("Dashboard"),
            zoom_factor: Some(1.25),
            source_map_resolver: Some(&resolver),
            ..options("https://alice:hunter2@localhost:3000/dashboard?__aiden_preview=1", "fixed_id_1", 42_000)
        },
    )
    .unwrap();

    assert!(sanitized.keep_active);
    let element = sanitized.element;
    assert_eq!(element.label, "button.cta-primary");
    assert_eq!(element.component_name, None);
    assert_eq!(element.page_url, "https://localhost:3000/dashboard?__aiden_preview=1");
    let attributes = element.attributes.unwrap();
    assert_eq!(attributes.get("onclick"), None);
    assert_eq!(attributes.get("value"), None);
    assert_eq!(attributes.get("data-api-key").map(String::as_str), Some("[redacted]"));
    let props = element.props.unwrap();
    assert_eq!(props.get("secretToken"), Some(&s("[redacted]")));
    assert_eq!(props.get("size"), Some(&s("lg")));
    assert!(!element.html_snippet.contains("ghp_"));
    assert!(element.html_snippet.contains("[redacted]"));
    assert_eq!(element.text_preview.as_deref(), Some("[redacted]"));
    assert_eq!(element.viewport.and_then(|v| v.zoom_factor), Some(1.25));
}

/// ts: sanitizeRawGrabPayload prevents remote pages from triggering local fetch or file reads via forged _debugStack
#[test]
fn sanitize_raw_grab_payload_prevents_remote_pages_from_triggering_local_fetch_or_file_reads_via_forged_debug_stack() {
    let deps = Deps::new(|_| (200, String::new()));
    let resolver = deps.resolver();
    let remote = sanitize_raw_grab_payload(
        &json!({
            "framework": "react",
            "componentName": "SpoofedCard",
            "componentStack": [
                {
                    "name": "SpoofedCard",
                    "source": {
                        "debugStack":
                            "Error\n    at SpoofedCard (http://127.0.0.1:3000/secret.js:1:1)\n    at Leak (file:///etc/passwd:1:1)",
                    },
                },
                {
                    "name": "StaticSourceFrame",
                    "source": {
                        "fileName": "webpack-internal:///(app-pages-browser)/./src/StaticCard.tsx",
                        "lineNumber": 7,
                    },
                },
            ],
            "source": { "debugStack": "Error\n    at SpoofedCard (file:///Users/dev/app/dist/bundle.js:1:1)" },
            "tagName": "div",
            "selector": "div.card",
            "htmlSnippet": "<div class=\"card\">Hi</div>",
            "boundingBox": { "x": 0, "y": 0, "width": 100, "height": 50 },
            "viewport": { "width": 1280, "height": 720, "devicePixelRatio": 1 },
        }),
        &SanitizeGrabOptions {
            workspace_root: Some(Path::new("/Users/dev/app")),
            source_map_resolver: Some(&resolver),
            ..options("https://evil.example/landing", "remote_guard_1", 1000)
        },
    )
    .unwrap();

    assert_eq!(deps.fetched().len(), 0, "remote page must never trigger loopback fetch");
    assert_eq!(*deps.read_calls.lock().unwrap(), 0, "remote page must never trigger local file read");
    assert_eq!(remote.element.source.as_ref().and_then(|s| s.symbolicated), Some(false));
    // Offline static _debugSource.fileName normalization still works cleanly.
    assert_eq!(
        remote.element.component_stack.as_ref().and_then(|stack| stack.get(1)).and_then(|f| f.source.clone()),
        Some(GrabbedElementSourceLocation {
            file_path: "src/StaticCard.tsx".to_owned(),
            line: Some(7),
            column: None,
            symbolicated: Some(false),
        })
    );
}

/// ts: a grabbed credential field never carries its live value in props, whatever the prop is called
#[test]
fn a_grabbed_credential_field_never_carries_its_live_value_in_props_whatever_the_prop_is_called() {
    #[cfg(target_os = "macos")]
    {
        let page = live::Page::open("<!doctype html><title>Grab runtime</title><body></body>");
        page.install_inspector();
        let otp = page.inspect(
            r#"
            function OtpField() {}
            const otpFiber = {
              type: OtpField,
              return: null,
              memoizedProps: { value: "493817", autoComplete: "one-time-code", code: "493817", label: "Code" },
            };
            const el = document.createElement("input");
            el.__reactFiber$otp = { type: "input", return: otpFiber, _debugOwner: otpFiber }
            "#,
        );
        assert_eq!(
            otp["react"]["props"],
            json!({ "value": "[redacted]", "autoComplete": "one-time-code", "code": "[redacted]", "label": "[redacted]" })
        );
    }

    // The page reports its own props, so the main process applies the same rule to whatever arrives.
    let raw = |props: serde_json::Value, sensitive_target: bool| {
        let mut raw = json!({
            "framework": "react",
            "componentStack": [{ "name": "PasswordField" }],
            "props": props,
            "tagName": "input",
            "selector": "input#password",
            "htmlSnippet": "<input id=\"password\" type=\"password\">",
            "boundingBox": { "x": 0, "y": 0, "width": 200, "height": 30 },
            "viewport": { "width": 1280, "height": 720, "devicePixelRatio": 1 },
        });
        if sensitive_target {
            raw["sensitiveTarget"] = json!(true);
        }
        raw
    };
    let options = options("http://localhost:3000/login", "credential_props", 1);

    let controlled = sanitize_raw_grab_payload(
        &raw(json!({ "value": "hunter2-secret-pass", "placeholder": "Password" }), false),
        &options,
    )
    .unwrap();
    let controlled_props = controlled.element.props.clone().unwrap();
    assert_eq!(controlled_props.get("value"), Some(&s("[redacted]")));
    assert_eq!(controlled_props.get("placeholder"), Some(&s("Password")));

    let typed = sanitize_raw_grab_payload(
        &raw(json!({ "type": "password", "draft": "hunter2-secret-pass", "defaultValue": "x" }), false),
        &options,
    )
    .unwrap();
    assert_eq!(
        typed.element.props,
        Some(IndexMap::from([
            ("type".to_owned(), s("password")),
            ("draft".to_owned(), s("[redacted]")),
            ("defaultValue".to_owned(), s("[redacted]")),
        ]))
    );

    // A wrapper around a password input is sensitive even when its own props don't say so.
    let wrapper = sanitize_raw_grab_payload(
        &raw(json!({ "current": "hunter2-secret-pass", "pin": 4321, "disabled": false }), true),
        &options,
    )
    .unwrap();
    assert_eq!(
        wrapper.element.props,
        Some(IndexMap::from([
            ("current".to_owned(), s("[redacted]")),
            ("pin".to_owned(), s("[redacted]")),
            ("disabled".to_owned(), GrabbedPropValue::Bool(false)),
        ]))
    );
    let all = serde_json::to_string(&[&controlled.element, &typed.element, &wrapper.element]).unwrap();
    assert!(!all.contains("hunter2") && !all.contains("4321"), "{all}");
}

/// ts: a payload taken before the page moved to another origin carries no source hint and fetches nothing
#[test]
fn a_payload_taken_before_the_page_moved_to_another_origin_carries_no_source_hint_and_fetches_nothing() {
    let source_map_json =
        json!({ "version": 3, "sources": ["src/components/Card.tsx"], "mappings": "AAUI" }).to_string();
    let inline_map = format!(
        "data:application/json;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(source_map_json.as_bytes())
    );
    let deps = Deps::new(move |_| (200, format!("console.log(1);\n//# sourceMappingURL={inline_map}\n")));
    let resolver = deps.resolver();
    // The stale stack names the new page's origin, so only the grab-start URL can tell it apart.
    let raw = json!({
        "framework": "react",
        "componentName": "Card",
        "componentStack": [
            { "name": "Card", "source": { "debugStack": "Error\n    at Card (http://localhost:5173/chunks/card.js:1:1)" } },
            { "name": "Shell", "source": { "fileName": "/Users/dev/app/src/Shell.tsx", "lineNumber": 3 } },
        ],
        "source": { "debugStack": "Error\n    at Card (http://localhost:5173/chunks/card.js:1:1)" },
        "tagName": "div",
        "selector": "div.card",
        "htmlSnippet": "<div class=\"card\">Hi</div>",
        "boundingBox": { "x": 0, "y": 0, "width": 100, "height": 50 },
        "viewport": { "width": 1280, "height": 720, "devicePixelRatio": 1 },
    });
    let base = |id: &'static str, page_url: &'static str, grab_page_url: &'static str| SanitizeGrabOptions {
        workspace_root: Some(Path::new("/Users/dev/app")),
        grab_page_url: Some(grab_page_url),
        source_map_resolver: Some(&resolver),
        ..options(page_url, id, 1)
    };
    let frame = |name: &str| GrabbedElementComponentFrame {
        name: name.to_owned(),
        environment: None,
        source: None,
        minified: None,
    };

    let moved = sanitize_raw_grab_payload(
        &raw,
        &base("moved_origin", "http://localhost:5173/", "http://localhost:3000/dashboard"),
    )
    .unwrap();
    assert_eq!(moved.element.source, None);
    assert_eq!(moved.element.component_stack, Some(vec![frame("Card"), frame("Shell")]));
    assert_eq!(deps.fetched(), Vec::<String>::new());

    // A same-origin route change during the grab keeps the page's source hints.
    let routed = sanitize_raw_grab_payload(
        &raw,
        &base("same_origin", "http://localhost:5173/settings", "http://localhost:5173/"),
    )
    .unwrap();
    assert_eq!(
        routed.element.source,
        Some(GrabbedElementSourceLocation {
            file_path: "src/components/Card.tsx".to_owned(),
            line: Some(11),
            column: Some(5),
            symbolicated: Some(true),
        })
    );
    assert_eq!(
        routed.element.component_stack.as_ref().and_then(|stack| stack.get(1)).and_then(|f| f.source.clone()),
        Some(GrabbedElementSourceLocation {
            file_path: "src/Shell.tsx".to_owned(),
            line: Some(3),
            column: None,
            symbolicated: Some(false),
        })
    );
    assert_eq!(deps.fetched(), ["http://localhost:5173/chunks/card.js"]);
}

/// The real CEF engine with one loopback page and the grab runtime's pieces installed (shared with
/// `browser_grab_world`).
#[cfg(target_os = "macos")]
pub mod live {
    use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine, UserAction};
    use aiden_browser::grab_runtime::{
        BROWSER_GRAB_RUNTIME_SOURCE, GrabPoll, grab_eval, poll_grab, resume_grab, start_grab_runtime,
    };
    use aiden_browser::grab_world::browser_grab_inspector_script;
    use serde_json::Value;

    pub const CHANNEL: &str = "aiden-grab-parity";
    const TAB: &str = "grab-parity-tab";
    /// `MOD_SHIFT` in the engine's input protocol.
    const SHIFT: u32 = 1;

    fn bundled_browser_engine() -> std::path::PathBuf {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
        assert!(
            path.is_file(),
            "the real browser engine is missing at {}: run `cargo xtask build-browser-engine`",
            path.display()
        );
        path
    }

    fn serve(body: &'static str) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                // One thread per connection, as Node's http server: Chromium may open a socket it
                // never sends on (a backup connect when its network thread is slow), and reading
                // that one must not hold up the page's request behind it.
                std::thread::spawn(move || {
                    let mut buf = [0u8; 2048];
                    drop(stream.read(&mut buf));
                    drop(stream.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    ));
                });
            }
        });
        port
    }

    pub struct Page {
        engine: SidecarBrowserEngine,
        /// The document has painted, so it takes input ([`Page::ready_for_input`]).
        painted: std::cell::Cell<bool>,
    }

    impl Page {
        /// Opens `body` (served on loopback) in a fresh engine and waits for it to load.
        pub fn open(body: &'static str) -> Self {
            let port = serve(body);
            let engine = SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral();
            engine
                .create_page(
                    UserAction::explicit(),
                    "grab-parity",
                    TAB,
                    "default",
                    Some(&format!("http://127.0.0.1:{port}/")),
                )
                .expect("open the loopback page");
            engine.resize(TAB, 800.0, 600.0, 1.0).expect("size the page");
            let page = Self { engine, painted: std::cell::Cell::new(false) };
            page.wait("the page loads", || page.eval("document.readyState") == "complete");
            page
        }

        /// Chromium drops input a document gets before its first paint, and under load the
        /// first paint can come after `load`. Before its first pointer or key event the page
        /// waits until it has painted and drawn two more animation frames (Playwright's
        /// visible + stable checks before an action).
        fn ready_for_input(&self) {
            if self.painted.get() {
                return;
            }
            self.wait("the page's first paint", || {
                self.eval(
                    "(async () => performance.getEntriesByType('paint').length > 0 && \
                     await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => done(true)))))()",
                ) == Value::Bool(true)
            });
            self.painted.set(true);
        }

        pub fn wait(&self, what: &str, mut ready: impl FnMut() -> bool) {
            use aiden_core::Clock as _;
            // The real engine runs on its own clock: wait on the real one, polling every 30ms.
            let clock = aiden_core::SystemClock::new();
            let deadline = std::time::Duration::from_secs(30);
            while !ready() {
                assert!(clock.monotonic() < deadline, "timed out waiting for {what}");
                std::thread::park_timeout(std::time::Duration::from_millis(30));
            }
        }

        /// Evaluates `expression` in the page's own world.
        pub fn eval(&self, expression: &str) -> Value {
            grab_eval(&self.engine, TAB, expression, None).expect("evaluate in the page")
        }

        /// Evaluates `expression` in Grab's isolated world.
        pub fn eval_isolated(&self, expression: &str) -> Value {
            grab_eval(&self.engine, TAB, expression, Some(aiden_browser::grab_runtime::BROWSER_GRAB_WORLD))
                .expect("evaluate in Grab's world")
        }

        /// The centre of the first element matching `selector`, in CSS pixels.
        pub fn center(&self, selector: &str) -> (f32, f32) {
            let rect = self.eval(&format!(
                "(() => {{ const r = document.querySelector({}).getBoundingClientRect(); \
                 return [r.left + r.width / 2, r.top + r.height / 2]; }})()",
                serde_json::to_string(selector).expect("selector")
            ));
            let at = |i: usize| rect[i].as_f64().expect("coordinate") as f32;
            (at(0), at(1))
        }

        /// A shift-click on `selector`'s centre: the raw payload the runtime parked (Grab resumes).
        pub fn shift_grab(&self, selector: &str) -> Value {
            let (x, y) = self.center(selector);
            self.pointer_move(x, y);
            self.engine.send_mouse(TAB, "down", x, y, "primary", SHIFT, 1).expect("press");
            self.engine.send_mouse(TAB, "up", x, y, "primary", SHIFT, 1).expect("release");
            let mut picked = None;
            self.wait("the grab payload", || match poll_grab(&self.engine, TAB).expect("poll") {
                GrabPoll::Payload(raw) => {
                    picked = Some(raw);
                    true
                }
                GrabPoll::Waiting => false,
                other => panic!("the grab session ended: {other:?}"),
            });
            resume_grab(&self.engine, TAB).expect("resume");
            picked.expect("payload")
        }

        /// `installFrameworkInspector(channel)` in the page's world, as `startGrab` installs it.
        pub fn install_inspector(&self) {
            self.eval(&browser_grab_inspector_script(BROWSER_GRAB_RUNTIME_SOURCE, CHANNEL));
            self.eval(&format!(
                "window.__ask = (element, op) => {{ let detail = null; \
                 const onReply = (event) => {{ detail = event.detail; }}; \
                 document.addEventListener('{CHANNEL}:reply', onReply, true); \
                 try {{ element.dispatchEvent(new MouseEvent('{CHANNEL}:' + op, {{ bubbles: true, composed: true }})); }} \
                 finally {{ document.removeEventListener('{CHANNEL}:reply', onReply, true); }} \
                 return detail; }}; true"
            ));
        }

        /// Runs `setup` (which builds `el`) in the page's world, then asks the inspector
        /// `inspect` about `el` the way `FrameworkBridge.inspect` does: the parsed
        /// `{ react, fw }` answer.
        pub fn inspect(&self, setup: &str) -> Value {
            let reply = self.eval(&format!(
                "(() => {{ {setup}; document.body.appendChild(el); \
                 const detail = window.__ask(el, 'inspect'); el.remove(); return detail; }})()"
            ));
            serde_json::from_str(reply.as_str().expect("the inspector answered")).expect("parse the answer")
        }

        /// `startGrab` on this page.
        pub fn start_grab(&self) {
            start_grab_runtime(&self.engine, TAB, &aiden_shared::browser_element_grab::default_grab_accent(), CHANNEL)
                .expect("Element Grab starts");
        }

        pub fn pointer_move(&self, x: f32, y: f32) {
            self.ready_for_input();
            self.engine.send_mouse(TAB, "move", x, y, "primary", 0, 0).expect("move the pointer");
        }

        pub fn press(&self, key: &str) {
            self.ready_for_input();
            self.engine.send_key(TAB, "down", key, None, 0).expect("key down");
            self.engine.send_key(TAB, "up", key, None, 0).expect("key up");
        }

        /// A shift-click (`keepActive`) at `(x, y)`: returns the tag the grab targeted and resumes.
        pub fn shift_pick(&self, x: f32, y: f32) -> String {
            self.ready_for_input();
            self.engine.send_mouse(TAB, "down", x, y, "primary", SHIFT, 1).expect("press");
            self.engine.send_mouse(TAB, "up", x, y, "primary", SHIFT, 1).expect("release");
            let mut picked = None;
            self.wait("the grab payload", || match poll_grab(&self.engine, TAB).expect("poll") {
                GrabPoll::Payload(raw) => {
                    picked = Some(raw);
                    true
                }
                GrabPoll::Waiting => false,
                other => panic!("the grab session ended: {other:?}"),
            });
            let raw = picked.expect("payload");
            assert_eq!(raw["keepActive"], Value::Bool(true), "a shift-click keeps Grab active");
            resume_grab(&self.engine, TAB).expect("resume");
            raw["tagName"].as_str().expect("tagName").to_ascii_lowercase()
        }
    }
}

/// ts: inspectReactElement extracts React 18 _debugSource, unwraps Memo/ForwardRef, bridges Portals, and redacts secret props
#[cfg(target_os = "macos")]
#[test]
fn inspect_react_element_extracts_react_18_debug_source_unwraps_memo_forward_ref_bridges_portals_and_redacts_secret_props()
 {
    let page = live::Page::open("<!doctype html><title>Grab runtime</title><body></body>");
    page.install_inspector();
    let answer = page.inspect(
        r#"
        function HeroSection() {}
        function InnerButton() {}
        const ForwardedButton = { render: InnerButton };
        const MemoHero = { type: HeroSection };
        function AppRouter() {}

        const routerFiber = { type: AppRouter, return: null };
        const heroFiber = {
          type: MemoHero,
          return: routerFiber,
          _debugSource: { fileName: "webpack-internal:///(app-pages-browser)/./src/HeroSection.tsx", lineNumber: 18, columnNumber: 3 },
          memoizedProps: { title: "Welcome" },
        };
        const portalFiber = { type: null, return: heroFiber };
        const buttonFiber = {
          type: ForwardedButton,
          return: portalFiber,
          _debugOwner: heroFiber,
          _debugSource: { fileName: "/Users/dev/app/src/Button.tsx", lineNumber: 42, columnNumber: 9 },
          memoizedProps: {
            variant: "primary",
            disabled: false,
            apiKey: "sk-super-secret",
            authToken: "secret-123",
            onClick: () => undefined,
            children: "Save",
          },
        };
        const hostFiber = {
          type: "button",
          return: buttonFiber,
          _debugOwner: buttonFiber,
          _debugSource: { fileName: "/Users/dev/app/src/Button.tsx", lineNumber: 45, columnNumber: 5 },
        };
        const el = document.createElement("button");
        el.__reactFiber$test123 = hostFiber
        "#,
    );
    let result = &answer["react"];
    assert!(result.is_object(), "{answer}");
    assert_eq!(result["componentName"], json!("InnerButton"));
    assert_eq!(
        result["componentStack"].as_array().unwrap().iter().map(|frame| frame["name"].clone()).collect::<Vec<_>>(),
        vec![json!("InnerButton"), json!("HeroSection")]
    );
    assert_eq!(result["source"]["fileName"], json!("/Users/dev/app/src/Button.tsx"));
    assert_eq!(result["source"]["lineNumber"], json!(45));
    assert_eq!(
        result["props"],
        json!({
            "variant": "primary",
            "disabled": false,
            "apiKey": "[redacted]",
            "authToken": "[redacted]",
        })
    );
}

/// ts: inspectReactElement handles React 19 _debugStack, RSC Server components, minified production builds, and hostile getters
#[cfg(target_os = "macos")]
#[test]
fn inspect_react_element_handles_react_19_debug_stack_rsc_server_components_minified_production_builds_and_hostile_getters()
 {
    let page = live::Page::open("<!doctype html><title>Grab runtime</title><body></body>");
    page.install_inspector();
    let answer = page.inspect(
        r#"
        window.__getterInvoked = false;
        const hostileProps = { safe: "ok" };
        Object.defineProperty(hostileProps, "boom", {
          enumerable: true,
          get() {
            window.__getterInvoked = true;
            throw new Error("should never run");
          },
        });

        const serverOwner = {
          name: "LandingPage",
          env: "Server",
          debugStack: "Error\n    at LandingPage (http://localhost:3000/app/page.js:12:3)",
        };
        function LandingHeroClient() {}
        const clientFiber = {
          type: LandingHeroClient,
          _debugOwner: serverOwner,
          _debugStack: new Error("react-stack"),
          memoizedProps: hostileProps,
          return: null,
        };
        const hostFiber = {
          type: "section",
          _debugOwner: clientFiber,
          return: clientFiber,
        };
        const el = document.createElement("section");
        el.__reactFiber$r19 = hostFiber
        "#,
    );
    let result = &answer["react"];
    assert!(result.is_object(), "{answer}");
    assert_eq!(page.eval("window.__getterInvoked"), json!(false), "page-defined getters must never be invoked");
    assert_eq!(result["componentName"], json!("LandingHeroClient"));
    assert_eq!(result["componentStack"][1]["name"], json!("LandingPage"));
    assert_eq!(result["componentStack"][1]["environment"], json!("server"));
    assert_eq!(result["props"], json!({ "safe": "ok" }));

    // Minified production build: single-char names are marked minified and not promoted to componentName.
    let min_answer = page.inspect(
        r#"
        function a() {}
        function Le() {}
        const minFiber = { type: a, return: { type: Le, return: null } };
        const el = document.createElement("button");
        el.__reactFiber$prod = { type: "button", return: minFiber }
        "#,
    );
    let min_result = &min_answer["react"];
    assert!(min_result.is_object(), "{min_answer}");
    assert_eq!(min_result.get("componentName"), None);
    assert_eq!(min_result["componentStack"][0]["minified"], json!(true));
}

/// ts: inspectFrameworkElement detects Vue 3, Svelte, Astro, and Preact elements
#[cfg(target_os = "macos")]
#[test]
fn inspect_framework_element_detects_vue_3_svelte_astro_and_preact_elements() {
    let page = live::Page::open("<!doctype html><title>Grab runtime</title><body></body>");
    page.install_inspector();

    let vue = page.inspect(
        r#"
        const el = document.createElement("div");
        el.__vueParentComponent = {
          type: { __name: "PricingCard", __file: "src/PricingCard.vue" },
          parent: { type: { name: "PricingPage" }, parent: null },
        }
        "#,
    );
    let vue = &vue["fw"];
    assert_eq!(vue["framework"], json!("vue"));
    assert_eq!(vue["componentName"], json!("PricingCard"));
    assert_eq!(vue["source"]["fileName"], json!("src/PricingCard.vue"));

    let svelte = page.inspect(
        r#"
        const el = document.createElement("nav");
        el.__svelte_meta = { loc: { file: "src/routes/Nav.svelte", line: 9, char: 4 } }
        "#,
    );
    let svelte = &svelte["fw"];
    assert_eq!(svelte["framework"], json!("svelte"));
    assert_eq!(svelte["componentName"], json!("Nav"));
    assert_eq!(svelte["source"]["lineNumber"], json!(10));

    let astro = page.inspect(
        r#"
        const el = document.createElement("footer");
        el.setAttribute("data-astro-source-file", "src/components/Footer.astro");
        el.setAttribute("data-astro-source-loc", "14:2")
        "#,
    );
    let astro = &astro["fw"];
    assert_eq!(astro["framework"], json!("astro"));
    assert_eq!(astro["componentName"], json!("Footer"));
    assert_eq!(astro["source"]["lineNumber"], json!(14));

    let preact = page.inspect(
        r#"
        function Counter() {}
        const el = document.createElement("div");
        el.__k = { type: Counter, __: null }
        "#,
    );
    let preact = &preact["fw"];
    assert_eq!(preact["framework"], json!("preact"));
    assert_eq!(preact["componentName"], json!("Counter"));
}

/// ts: GrabSteppingState steps up/down ancestors and unlocks on pointer move > 6px
#[cfg(target_os = "macos")]
#[test]
fn grab_stepping_state_steps_up_down_ancestors_and_unlocks_on_pointer_move_6px() {
    // section (0,0 600x300) > button (20,20 100x80) > span (30,25 60x60): the TS points
    // (40,30), (43,32) and (80,80) all land on the span, as the TS fake hit-test says.
    let page = live::Page::open(
        "<!doctype html><title>Grab stepping</title><body style='margin:0'>\
         <section style='position:absolute;left:0;top:0;width:600px;height:300px;margin:0'>\
         <button style='position:absolute;left:20px;top:20px;width:100px;height:80px;padding:0;border:0'>\
         <span style='position:absolute;left:10px;top:5px;width:60px;height:60px;display:block'></span>\
         </button></section></body>",
    );
    page.start_grab();

    page.pointer_move(40.0, 30.0);
    // `getCurrent()` is the span: a pick with no keyboard steps hits the span.
    assert_eq!(page.shift_pick(40.0, 30.0), "span");

    // `stepUp()` → button (depth 1), then section (depth 2): each pick takes the stepped target.
    page.press("ArrowUp");
    assert_eq!(page.shift_pick(40.0, 30.0), "button");
    page.press("ArrowUp");
    assert_eq!(page.shift_pick(40.0, 30.0), "section");

    // Small pointer jitter (<= 6px) keeps keyboard-stepped target locked.
    page.pointer_move(43.0, 32.0);
    assert_eq!(page.shift_pick(43.0, 32.0), "section");

    // Stepping back down restores descendant trail.
    page.press("ArrowDown");
    assert_eq!(page.shift_pick(43.0, 32.0), "button");

    // Larger pointer move (> 6px) unlocks and resumes live hover tracking (depth 0: the pick
    // re-hit-tests the pointer's element).
    page.pointer_move(80.0, 80.0);
    assert_eq!(page.shift_pick(80.0, 80.0), "span");
}
