//! The live page of a design canvas File, App or Component frame.
//!
//! Electron draws `<iframe name sandbox allow src>` in the canvas and main's default-session
//! handlers watch its requests and navigations. The Rune app has no web document, so each live
//! frame is one engine page: a host page standing in for Aiden's window, holding that same
//! iframe. [`DesignPage`] opens it; [`DesignPageEvent`] is what main and the canvas would have
//! seen; [`DesignPageMessage`] is how they answer. The engine asks before every HTTP request, and
//! a request nobody allows never leaves the machine.
//!
//! The host page sits on a different port of the app's own host name, so the app stays same-site
//! with its window (its cookies work) but never same-origin (it cannot reach the host page).

use std::sync::Arc;

use base64::Engine as _;
use serde_json::{Value, json};

/// The port of the address the host page is served at. Nothing listens there: the engine answers
/// that one address from memory, and only for the host page itself.
const HOST_PORT: u16 = 65_533;

/// Replaced by the engine with a fresh value per document in [`DesignPage::bridge`].
pub const BRIDGE_NONCE_PLACEHOLDER: &str = "__AIDEN_BRIDGE_NONCE__";

/// What a page shows, which also decides what it may reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesignPageKind {
    /// `aiden-design:` pages: their own host and inline data only.
    File,
    /// App and component pages: every HTTP request is asked about.
    App,
}

/// One `<iframe>` of the canvas and the page around it.
#[derive(Clone, Debug)]
pub struct DesignPage {
    pub tab_id: String,
    pub kind: DesignPageKind,
    pub title: String,
    pub src: String,
    pub name: String,
    pub sandbox: String,
    pub allow: String,
    pub referrer_policy: String,
    pub color_scheme: String,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    /// At least 32 characters no page can guess: it marks the host page's own messages.
    pub secret: String,
    /// Script run in every document of the frame that answered below 400.
    pub bridge: Option<String>,
    /// Aiden's own loopback ports, never reachable from a page.
    pub own_ports: Vec<u16>,
    /// The document at `src`, when the page is that document itself with no canvas around it:
    /// how a frame is drawn for a file (`renderDesignFrame` opens it in a window of its own).
    pub document: Option<String>,
}

fn attr(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

/// JSON that is also safe inside a `<script>` element.
fn script_json(value: &Value) -> String {
    value.to_string().replace('<', "\\u003c").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

impl DesignPage {
    fn relay_prefix(&self) -> String {
        format!("\u{1}aiden-design-host:{}:", self.secret)
    }

    /// The host page's address: same site as the app, another origin.
    pub fn host_url(&self) -> String {
        if self.document.is_some() {
            return self.src.clone();
        }
        let app = url::Url::parse(&self.src).ok().filter(|u| u.scheme() == "http");
        let host = app.as_ref().and_then(|u| u.host_str()).unwrap_or("localhost");
        let port = if app.as_ref().and_then(url::Url::port) == Some(HOST_PORT) { HOST_PORT - 1 } else { HOST_PORT };
        format!("http://{host}:{port}/aiden-canvas-frame")
    }

    /// The document around the frame. It relays what React's `message` and `load` listeners see:
    /// only messages whose `event.source` is this iframe's window.
    pub fn host_html(&self) -> String {
        if let Some(document) = &self.document {
            return document.clone();
        }
        let scheme = if self.color_scheme == "dark" { "dark" } else { "light" };
        let prefix = script_json(&json!(self.relay_prefix()));
        let (name, title, sandbox) = (attr(&self.name), attr(&self.title), attr(&self.sandbox));
        // The engine serves the app's document itself, so Chromium no longer knows it came from
        // this machine, and lets it reach other loopback ports (and Vite's own WebSocket) only
        // when the page around it hands that on. Each request is still asked about.
        let allow = match self.kind {
            DesignPageKind::App => format!("{}; loopback-network", self.allow),
            DesignPageKind::File => self.allow.clone(),
        };
        let (allow, referrer, src) = (attr(&allow), attr(&self.referrer_policy), attr(&self.src));
        format!(
            r#"<!doctype html><html><head><meta charset="utf-8"><meta name="referrer" content="no-referrer"><style>
html,body{{margin:0;height:100%;overflow:hidden;background:#fff;}}
iframe{{border:0;display:block;width:100%;height:100%;color-scheme:{scheme};}}
</style></head><body><script>
(() => {{
  let frame = null;
  const log = console.debug.bind(console);
  const relay = (record) => {{
    let text;
    try {{ text = JSON.stringify(record); }} catch {{ return; }}
    log({prefix} + text);
  }};
  window.addEventListener("message", (event) => {{
    if (frame && event.source === frame.contentWindow) relay({{ kind: "message", origin: event.origin, data: event.data }});
  }});
  window.__aidenDesign = {{
    attach(element) {{ frame = element; frame.addEventListener("load", () => relay({{ kind: "load" }})); }},
    post(data, origin) {{ frame?.contentWindow?.postMessage(data, origin); }},
    navigate(src) {{ if (frame) frame.src = src; }},
    scheme(value) {{ if (frame) frame.style.colorScheme = value; }},
    focus() {{ frame?.focus(); }},
  }};
}})();
</script><iframe name="{name}" title="{title}" sandbox="{sandbox}" allow="{allow}" referrerpolicy="{referrer}" src="{src}"></iframe><script>
window.__aidenDesign.attach(document.querySelector("iframe"));
</script></body></html>"#
        )
    }

    /// The engine's `create_design_page` request.
    pub fn params(&self) -> Value {
        json!({
            "tabId": self.tab_id,
            "kind": match self.kind { DesignPageKind::File => "file", DesignPageKind::App => "app" },
            "src": self.src,
            "hostUrl": self.host_url(),
            "hostHtml": self.host_html(),
            "relayPrefix": self.relay_prefix(),
            "bridge": self.bridge,
            "width": self.width,
            "height": self.height,
            "scale": self.scale,
            "ownPorts": self.own_ports,
        })
    }
}

/// One frame of a request, innermost first; the last is the host page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesignPageFrame {
    pub id: String,
    pub url: String,
    pub main: bool,
}

/// What a design page asks or reports.
#[derive(Clone, Debug, PartialEq)]
pub enum DesignPageEvent {
    /// May this HTTP request go out? Answer with [`DesignPageMessage::Net`].
    Net {
        tab_id: String,
        id: u64,
        url: String,
        /// Electron's `resourceType`.
        resource_type: String,
        initiator: Option<String>,
        frames: Vec<DesignPageFrame>,
        navigation: bool,
        redirect: bool,
    },
    /// A frame's document answered; rewrite its headers with [`DesignPageMessage::Headers`].
    Headers { tab_id: String, id: u64, url: String, status: i64, headers: Vec<(String, String)> },
    /// Read one `aiden-design:` address; answer with [`DesignPageMessage::Body`].
    Fetch { tab_id: String, id: u64, url: String, method: String },
    /// The frame committed a document (`did-frame-navigate`), with its HTTP status (0: none).
    Commit { tab_id: String, url: String, status: i64 },
    /// The frame's document failed to load (`did-fail-provisional-load`).
    Failed { tab_id: String, url: String, code: i64 },
    /// The iframe's `load` event.
    Load { tab_id: String },
    /// A `message` event from the iframe's own window.
    Message { tab_id: String, origin: String, data: Value },
    /// A console line of any frame. `error` for the lines Chromium shows as errors.
    Console { tab_id: String, message: String, error: bool, line: Option<u32>, source: Option<String> },
    /// The engine itself refused something that is not HTTP.
    Blocked { tab_id: String, url: String, navigation: bool, frames: Vec<DesignPageFrame> },
    /// The page's renderer died, or the host page itself failed.
    Gone { tab_id: String },
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn frames(value: &Value) -> Vec<DesignPageFrame> {
    value
        .get("frames")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|f| DesignPageFrame {
                    id: text(f, "id"),
                    url: text(f, "url"),
                    main: f.get("main").and_then(Value::as_bool).unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default()
}

impl DesignPageEvent {
    /// Parse one `design_*` push event of the engine.
    pub fn parse(event: &str, value: &Value) -> Option<Self> {
        let tab_id = value.get("tabId").and_then(Value::as_str)?.to_owned();
        let flag = |key: &str| value.get(key).and_then(Value::as_bool).unwrap_or(false);
        let number = |key: &str| value.get(key).and_then(Value::as_i64).unwrap_or(0);
        let url = text(value, "url");
        Some(match event {
            "design_net" => Self::Net {
                tab_id,
                id: value.get("id").and_then(Value::as_u64)?,
                url,
                resource_type: text(value, "resourceType"),
                initiator: value.get("initiator").and_then(Value::as_str).map(str::to_owned),
                frames: frames(value),
                navigation: flag("navigation"),
                redirect: flag("redirect"),
            },
            "design_headers" => Self::Headers {
                tab_id,
                id: value.get("id").and_then(Value::as_u64)?,
                url,
                status: number("status"),
                headers: value
                    .get("headers")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(|h| Some((h.get(0)?.as_str()?.to_owned(), h.get(1)?.as_str()?.to_owned())))
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            "design_fetch" => {
                Self::Fetch { tab_id, id: value.get("id").and_then(Value::as_u64)?, url, method: text(value, "method") }
            }
            "design_event" => match value.get("kind").and_then(Value::as_str)? {
                "commit" => Self::Commit { tab_id, url, status: number("status") },
                "error" => Self::Failed { tab_id, url, code: number("code") },
                "console" => Self::Console {
                    tab_id,
                    message: text(value, "message"),
                    error: text(value, "level") == "error",
                    line: u32::try_from(number("line")).ok().filter(|line| *line > 0),
                    source: Some(text(value, "source")).filter(|source| !source.is_empty()),
                },
                "blocked" => Self::Blocked { tab_id, url, navigation: flag("navigation"), frames: frames(value) },
                "crashed" | "host_error" => Self::Gone { tab_id },
                "relay" => {
                    let record = value.get("record")?;
                    match record.get("kind").and_then(Value::as_str)? {
                        "load" => Self::Load { tab_id },
                        "message" => Self::Message {
                            tab_id,
                            origin: text(record, "origin"),
                            data: record.get("data").cloned().unwrap_or(Value::Null),
                        },
                        _ => return None,
                    }
                }
                _ => return None,
            },
            _ => return None,
        })
    }
}

/// Hears every design page event, on the engine's reader thread.
pub type DesignPageHandler = Arc<dyn Fn(DesignPageEvent) + Send + Sync>;

/// One answer or post to a design page.
#[derive(Clone, Debug, PartialEq)]
pub enum DesignPageMessage {
    Net {
        tab_id: String,
        id: u64,
        allow: bool,
    },
    /// `None` keeps the headers as they came.
    Headers {
        tab_id: String,
        id: u64,
        headers: Option<Vec<(String, String)>>,
    },
    Body {
        tab_id: String,
        id: u64,
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
    /// `iframe.contentWindow.postMessage(data, origin)`.
    Post {
        tab_id: String,
        data: Value,
        origin: String,
    },
    /// `iframe.src = src`.
    Navigate {
        tab_id: String,
        src: String,
    },
    /// `iframe.style.colorScheme = dark ? "dark" : "light"`.
    ColorScheme {
        tab_id: String,
        dark: bool,
    },
    /// `iframe.focus()`, or the iframe losing focus to the canvas.
    Focus {
        tab_id: String,
        focused: bool,
    },
    /// Aiden's own loopback ports changed ([`DesignPage::own_ports`]), for every open page.
    OwnPorts {
        ports: Vec<u16>,
    },
}

fn pairs(headers: &[(String, String)]) -> Vec<Value> {
    headers.iter().map(|(name, value)| json!([name, value])).collect()
}

impl DesignPageMessage {
    /// The engine method and its parameters.
    pub fn wire(&self) -> (&'static str, Value) {
        let script = |tab_id: &str, script: String| ("design_post", json!({ "tabId": tab_id, "script": script }));
        match self {
            Self::Net { tab_id, id, allow } => {
                ("design_net_reply", json!({ "tabId": tab_id, "id": id, "allow": allow }))
            }
            Self::Headers { tab_id, id, headers } => (
                "design_headers_reply",
                json!({
                    "tabId": tab_id,
                    "id": id,
                    "headers": headers.as_deref().map(pairs),
                }),
            ),
            Self::Body { tab_id, id, status, headers, body } => (
                "design_fetch_reply",
                json!({
                    "tabId": tab_id,
                    "id": id,
                    "status": status,
                    "headers": pairs(headers),
                    "bodyBase64": base64::engine::general_purpose::STANDARD.encode(body),
                }),
            ),
            Self::Post { tab_id, data, origin } => script(
                tab_id,
                format!("window.__aidenDesign?.post({},{});", script_json(data), script_json(&json!(origin))),
            ),
            Self::Navigate { tab_id, src } => {
                script(tab_id, format!("window.__aidenDesign?.navigate({});", script_json(&json!(src))))
            }
            Self::ColorScheme { tab_id, dark } => {
                script(tab_id, format!("window.__aidenDesign?.scheme(\"{}\");", if *dark { "dark" } else { "light" }))
            }
            Self::OwnPorts { ports } => ("design_own_ports", json!({ "ownPorts": ports })),
            Self::Focus { tab_id, focused } => {
                let focus = if *focused { "window.__aidenDesign?.focus();" } else { "" };
                let (method, mut params) = script(tab_id, focus.to_owned());
                params["focus"] = json!(focused);
                (method, params)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(src: &str) -> DesignPage {
        DesignPage {
            tab_id: "t".to_owned(),
            kind: DesignPageKind::App,
            title: "A \"page\"".to_owned(),
            src: src.to_owned(),
            name: "aiden-app:f:t".to_owned(),
            sandbox: "allow-scripts".to_owned(),
            allow: String::new(),
            referrer_policy: "no-referrer".to_owned(),
            color_scheme: "light".to_owned(),
            width: 100.0,
            height: 80.0,
            scale: 1.0,
            secret: "s".repeat(32),
            bridge: None,
            own_ports: Vec::new(),
            document: None,
        }
    }

    #[test]
    fn the_host_page_is_same_site_but_never_same_origin_with_the_app() {
        assert_eq!(page("http://localhost:5173/a").host_url(), "http://localhost:65533/aiden-canvas-frame");
        assert_eq!(page("http://127.0.0.1:65533/").host_url(), "http://127.0.0.1:65532/aiden-canvas-frame");
        assert_eq!(page("aiden-design://grant/a.html").host_url(), "http://localhost:65533/aiden-canvas-frame");
    }

    #[test]
    fn page_text_cannot_leave_the_frame_markup_or_a_post_script() {
        let html = page("http://localhost:1/?a=\"><script>x</script>").host_html();
        assert!(html.contains("src=\"http://localhost:1/?a=&quot;&gt;&lt;script&gt;x&lt;/script&gt;\""));
        let post = DesignPageMessage::Post {
            tab_id: "t".to_owned(),
            data: json!({ "a": "</script>\u{2028}" }),
            origin: "*".to_owned(),
        };
        let script = post.wire().1["script"].as_str().unwrap_or_default().to_owned();
        assert_eq!(script, "window.__aidenDesign?.post({\"a\":\"\\u003c/script>\\u2028\"},\"*\");");
    }

    #[test]
    fn an_event_without_its_request_id_is_dropped() {
        let net = json!({ "tabId": "t", "url": "http://localhost:1/" });
        assert_eq!(DesignPageEvent::parse("design_net", &net), None);
        let load = json!({ "tabId": "t", "kind": "relay", "record": { "kind": "load" } });
        assert_eq!(
            DesignPageEvent::parse("design_event", &load),
            Some(DesignPageEvent::Load { tab_id: "t".to_owned() })
        );
    }
}
