//! The live inline guest page of a presented HTML visual (`HtmlArtifactIframe` in
//! `renderer/components/html-artifact-frame.tsx`) and MCP App frames (`McpAppFrame` in
//! `renderer/components/mcp-app-frame.tsx`).
//!
//! React draws `<iframe sandbox="allow-scripts" src="aiden-genui://preview/<token>">` inside the
//! app document and listens for its `message` events. The Rune app has no web document, so each
//! mounted visual or MCP App is one offline engine tab
//! ([`crate::engine::BrowserEngine::create_guest_page`]): a `data:` host page standing in for
//! Aiden's window, holding the same sandboxed frame (opaque origin, guest CSP) and relaying what
//! React's `receiveMessage` sees — only messages whose `event.source` is that frame's own window —
//! plus the frame's `load`, back to the app as [`GuestPageEvent`]s. `guest.postMessage(message, "*")`
//! is [`guest_post_expression`].

use base64::Engine as _;
use serde_json::Value;

use crate::engine::{BrowserEngine, BrowserEngineError};

/// The console prefix the host page relays guest events under. The engine forwards only
/// messages logged by the `data:` host page itself (never by the `about:srcdoc` guest).
pub const GUEST_RELAY_PREFIX: &str = "\u{1}aiden-genui-host:";

/// The profile id offline guest tabs run in: an in-memory request context of their own.
pub const GUEST_PAGE_PROFILE: &str = "aiden-genui-guests";

/// The host page's policy: `GENERATIVE_UI_GUEST_CSP` with `frame-src` opened for the one
/// srcdoc frame (a srcdoc document inherits this policy on top of its own), as the HTML
/// snapshot worker's host page.
pub const GUEST_HOST_PAGE_CSP: &str = "default-src 'none'; script-src 'unsafe-inline' aiden-genui://chart.js aiden-genui://plotly.js aiden-genui://katex.js; style-src 'unsafe-inline' aiden-genui://katex.css aiden-genui://aiden-ui.css; img-src data: blob:; font-src data:; connect-src 'none'; frame-src about:srcdoc; object-src 'none'; base-uri 'none'; form-action 'none'; worker-src 'none'; media-src data:; webrtc 'block'";

/// The `allow` attribute denying every sensitive device capability to an MCP App iframe.
pub const MCP_APP_IFRAME_ALLOW: &str = "camera 'none'; microphone 'none'; geolocation 'none'; clipboard-read 'none'; clipboard-write 'none'; display-capture 'none'; usb 'none'; serial 'none'; hid 'none'; bluetooth 'none'; payment 'none'";

/// One event the host page relayed for its guest.
#[derive(Clone, Debug, PartialEq)]
pub enum GuestPageEvent {
    /// The guest frame finished loading (`iframe` `load`).
    Load,
    /// `message` from the guest frame's own window, with its `data`.
    Message(Value),
}

impl GuestPageEvent {
    /// Parses one relayed record (`{kind, data}`).
    pub fn from_relay(record: &Value) -> Option<Self> {
        match record.get("kind").and_then(Value::as_str)? {
            "load" => Some(Self::Load),
            "message" => Some(Self::Message(record.get("data").cloned().unwrap_or(Value::Null))),
            _ => None,
        }
    }
}

fn escape_attr(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

fn css_color(value: &str) -> &str {
    let ok = value.starts_with('#') && value.len() <= 9 && value[1..].chars().all(|c| c.is_ascii_hexdigit());
    if ok { value } else { "transparent" }
}

/// One guest page to open: a small host page, then the document its frame shows. The document does
/// not go in the address, because Chromium opens no address longer than 2 MB (a visual with its
/// chart library inlined, or a large app, is).
#[derive(Clone, Debug, PartialEq)]
pub struct GuestPage {
    /// The engine tab.
    pub tab_id: String,
    /// The host page's `data:` address.
    pub url: String,
    /// The guest's own document.
    pub document: String,
    /// The slot's size in CSS px.
    pub width: f32,
    pub height: f32,
    /// Device pixels for each CSS px.
    pub scale: f32,
    /// The only `https://` origins (`https://host`, `https://*.host`) anything in the tab may load
    /// from; empty for a page with no network at all. The guest's own policy narrows them further.
    pub allowed_origins: Vec<String>,
}

impl GuestPage {
    /// The page of a presented HTML visual: `document` is already wrapped and self-contained,
    /// painted `background` behind the guest's transparent inline canvas.
    pub fn visual(tab_id: &str, document: String, title: &str, background: &str) -> Self {
        let url = host_page_url(GUEST_HOST_PAGE_CSP, title, "", background);
        Self {
            tab_id: tab_id.to_owned(),
            url,
            document,
            width: 0.0,
            height: 0.0,
            scale: 1.0,
            allowed_origins: Vec::new(),
        }
    }

    /// The page of a connector's app (`mcp-apps-document.ts`): untrusted HTML in the same isolated
    /// frame (opaque origin, no referrer, only its own window's messages relayed), with the app's
    /// own policy and no device permissions.
    pub fn mcp_app(
        tab_id: &str,
        app_html: &str,
        title: &str,
        csp: &aiden_shared::mcp_apps::McpAppCsp,
        background: &str,
    ) -> Self {
        let app_csp = aiden_shared::mcp_apps::mcp_app_content_security_policy(csp);
        let host_csp = app_csp.replacen("frame-src 'none'", "frame-src about:srcdoc", 1);
        let url = host_page_url(&host_csp, title, &format!(r#" allow="{MCP_APP_IFRAME_ALLOW}""#), background);
        Self {
            tab_id: tab_id.to_owned(),
            url,
            document: with_mcp_app_csp(app_html, &app_csp),
            width: 0.0,
            height: 0.0,
            scale: 1.0,
            allowed_origins: aiden_shared::mcp_apps::mcp_app_allowed_origins(csp),
        }
    }

    /// The page in a slot of `width` by `height` CSS px, drawn at `scale` device pixels for each.
    #[must_use]
    pub fn sized(mut self, width: f32, height: f32, scale: f32) -> Self {
        (self.width, self.height, self.scale) = (width, height, scale);
        self
    }

    /// The engine's `create_page` request for this page.
    pub(crate) fn create_params(&self) -> Value {
        serde_json::json!({
            "workspaceId": "",
            "tabId": self.tab_id,
            "profileId": GUEST_PAGE_PROFILE,
            "url": self.url,
            "offlineOnly": true,
            "allowedOrigins": self.allowed_origins,
            "width": self.width,
            "height": self.height,
            "scale": self.scale,
        })
    }

    /// Shows the document in the host page's frame, evaluated once the host page has loaded.
    pub fn open_expression(&self) -> String {
        format!("window.__aidenGuestOpen({})", Value::String(self.document.clone()))
    }
}

/// One PDF to show in the browser engine's own PDF viewer. The engine gets the bytes, so the page
/// reaches no file and no network, and scripts inside the PDF do not run.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfPage {
    /// The engine tab.
    pub tab_id: String,
    /// The file's name, which the viewer shows.
    pub name: String,
    /// The PDF.
    pub bytes: Vec<u8>,
    /// The slot's size in CSS px.
    pub width: f32,
    pub height: f32,
    /// Device pixels for each CSS px.
    pub scale: f32,
}

impl PdfPage {
    /// The engine's `create_pdf_page` request for this page.
    pub(crate) fn params(&self) -> Value {
        serde_json::json!({
            "tabId": self.tab_id,
            "name": self.name,
            "scale": self.scale,
            "data": base64::engine::general_purpose::STANDARD.encode(&self.bytes),
            "width": self.width,
            "height": self.height,
        })
    }
}

/// Chromium's PDF viewer, the frame that draws a [`PdfPage`].
const PDF_VIEWER: &str = "chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai/";

/// Has the viewer keep the web and mail links of its PDF that are clicked, and gives those kept so far.
/// Every other link goes on as before: to another page of the PDF, or nowhere, as the engine refuses it.
const PDF_LINKS: &str = r"(() => {
  const viewer = document.querySelector('pdf-viewer');
  if (!viewer || typeof viewer.handleNavigate_ !== 'function') return [];
  if (!viewer.aidenLinks) {
    viewer.aidenLinks = [];
    const go = viewer.handleNavigate_;
    viewer.handleNavigate_ = function (url, ...rest) {
      if (/^(https?|mailto):/i.test(url)) viewer.aidenLinks.push(String(url));
      else return go.call(this, url, ...rest);
    };
  }
  return viewer.aidenLinks.splice(0);
})()";

/// The web and mail links of `tab_id`'s PDF that were clicked since the last call. Clicks before the
/// first call are not in it: ask once before the click goes to the page. The PDF chose the addresses, so
/// they are checked and shown to the person like any link of a stranger.
pub fn clicked_pdf_links(engine: &dyn BrowserEngine, tab_id: &str) -> Result<Vec<String>, BrowserEngineError> {
    let frames = engine.interact(tab_id, "frames", serde_json::json!({}))?;
    let is_viewer = |frame: &&Value| frame["url"].as_str().is_some_and(|url| url.starts_with(PDF_VIEWER));
    let Some(viewer) = frames["frames"].as_array().and_then(|all| all.iter().find(is_viewer)) else {
        return Ok(Vec::new());
    };
    let asked = serde_json::json!({ "expression": PDF_LINKS, "frame": viewer["index"] });
    let answer = engine.interact(tab_id, "evaluate", asked)?;
    Ok(serde_json::from_value(answer["value"].clone()).unwrap_or_default())
}

/// The host page: one empty sandboxed frame, the relay of what its own window posts, and the
/// calls the app makes into it.
fn host_page(csp: &str, title: &str, frame_attributes: &str, background: &str) -> String {
    let (csp, title) = (escape_attr(csp), escape_attr(title));
    let prefix = Value::from(GUEST_RELAY_PREFIX);
    let background = css_color(background);
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="{csp}"><style>
html,body{{margin:0;height:100%;overflow:hidden;background:{background};}}
iframe{{border:0;display:block;width:100%;height:100%;}}
</style></head><body><iframe id="guest" title="{title}" sandbox="allow-scripts" referrerpolicy="no-referrer"{frame_attributes}></iframe><script>
(() => {{
  const frame = document.getElementById("guest");
  const relay = (kind, data) => {{
    let text;
    try {{ text = JSON.stringify({{ kind, data }}); }} catch {{ return; }}
    console.debug({prefix} + text);
  }};
  let opened = false;
  window.addEventListener("message", (event) => {{
    if (opened && event.source === frame.contentWindow) relay("message", event.data);
  }});
  frame.addEventListener("load", () => {{
    if (opened) relay("load", null);
  }});
  window.__aidenGuestOpen = (html) => {{
    opened = true;
    frame.srcdoc = html;
  }};
  window.__aidenGuestPost = (message) => {{
    if (frame.contentWindow) frame.contentWindow.postMessage(message, "*");
  }};
  window.__aidenGuestBackground = (color) => {{
    if (/^#[0-9a-f]{{3,8}}$/i.test(color)) document.documentElement.style.background = document.body.style.background = color;
  }};
}})();
</script></body></html>"#
    )
}

/// The `data:` address a guest tab opens for [`host_page`].
fn host_page_url(csp: &str, title: &str, frame_attributes: &str, background: &str) -> String {
    let page = host_page(csp, title, frame_attributes, background);
    format!("data:text/html;charset=utf-8;base64,{}", base64::engine::general_purpose::STANDARD.encode(page))
}

/// `html` with the app's own policy ahead of everything else in it, so no markup the app puts
/// before its `<head>` runs outside the policy.
fn with_mcp_app_csp(html: &str, csp: &str) -> String {
    let meta = format!(r#"<meta http-equiv="Content-Security-Policy" content="{}">"#, escape_attr(csp));
    let start = html.len() - html.trim_start_matches(|c: char| c == '\u{feff}' || c.is_ascii_whitespace()).len();
    let is_doctype = |text: &str| text.get(..9).is_some_and(|word| word.eq_ignore_ascii_case("<!doctype"));
    if is_doctype(&html[start..])
        && let Some(end) = html[start..].find('>')
    {
        let (doctype, rest) = html.split_at(start + end + 1);
        return format!("{doctype}{meta}{rest}");
    }
    // A doctype behind a comment still means standards mode, which only a leading one gives.
    let standards = html.to_ascii_lowercase().contains("<!doctype");
    format!("{}{meta}{html}", if standards { "<!doctype html>" } else { "" })
}

/// `guest.postMessage(message, "*")`, evaluated in the host page.
pub fn guest_post_expression(message: &Value) -> String {
    format!("window.__aidenGuestPost?.({message})")
}

/// Repaints the host page behind a transparent guest (a theme change).
pub fn guest_background_expression(background: &str) -> String {
    format!("window.__aidenGuestBackground?.({})", Value::from(css_color(background)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_records_parse_to_events() {
        assert_eq!(
            GuestPageEvent::from_relay(&serde_json::json!({ "kind": "load", "data": null })),
            Some(GuestPageEvent::Load)
        );
        assert_eq!(
            GuestPageEvent::from_relay(&serde_json::json!({ "kind": "message", "data": { "type": "x" } })),
            Some(GuestPageEvent::Message(serde_json::json!({ "type": "x" })))
        );
        assert_eq!(GuestPageEvent::from_relay(&serde_json::json!({ "kind": "other" })), None);
    }

    fn page_of(page: &GuestPage) -> String {
        let data = page.url.strip_prefix("data:text/html;charset=utf-8;base64,").expect("a data: page");
        String::from_utf8(base64::engine::general_purpose::STANDARD.decode(data).expect("base64")).expect("utf-8")
    }

    #[test]
    fn a_visuals_page_sandboxes_its_guest_without_same_origin_or_network() {
        let visual = GuestPage::visual("t", "<p>\"x\"</p>".to_owned(), "T\"", "#ffffff").sized(320.0, 200.0, 2.0);
        let page = page_of(&visual);
        assert!(page.contains(r#"title="T&quot;" sandbox="allow-scripts" referrerpolicy="no-referrer"></iframe>"#));
        assert!(!page.contains("allow-same-origin"));
        assert!(page.contains("connect-src 'none'"));
        assert_eq!(visual.open_expression(), r#"window.__aidenGuestOpen("<p>\"x\"</p>")"#);
        assert_eq!((visual.width, visual.height), (320.0, 200.0));
        assert!(visual.allowed_origins.is_empty());
        let odd = GuestPage::visual("t", String::new(), "T", "red;}");
        assert!(page_of(&odd).contains("background:transparent;"));
    }

    #[test]
    fn a_large_document_stays_out_of_the_address() {
        let visual = GuestPage::visual("t", "x".repeat(6 << 20), "T", "#ffffff");
        assert!(visual.url.len() < 16 * 1024, "{}", visual.url.len());
    }

    #[test]
    fn an_apps_page_applies_its_own_policy_and_gives_no_device_permission() {
        let csp = aiden_shared::mcp_apps::McpAppCsp {
            connect_domains: vec!["https://api.example.org".to_owned()],
            resource_domains: vec!["https://*.example.net".to_owned(), "https://api.example.org".to_owned()],
        };
        let app = GuestPage::mcp_app("t", "<html><head></head><body><p>hi</p></body></html>", "Demo", &csp, "#ffffff");
        let page = page_of(&app);
        assert!(page.contains(r#"sandbox="allow-scripts" referrerpolicy="no-referrer" allow="camera 'none';"#));
        assert!(page.contains("clipboard-write 'none'"));
        assert!(!page.contains("allow-same-origin"));
        assert!(page.contains("connect-src https://api.example.org"));
        assert!(page.contains("frame-src about:srcdoc"));
        assert!(app.document.contains("frame-src 'none'"));
        assert_eq!(app.allowed_origins, ["https://api.example.org", "https://*.example.net"]);
    }

    #[test]
    fn an_apps_policy_comes_before_anything_the_app_wrote() {
        let policy = r#"<meta http-equiv="Content-Security-Policy" content="P">"#;
        for (html, expected) in [
            ("<script>a</script><head></head>", format!("{policy}<script>a</script><head></head>")),
            ("\n<!DOCTYPE html><html><head>", format!("\n<!DOCTYPE html>{policy}<html><head>")),
            ("<!--><script>a</script><!doctype html>-->", {
                format!("<!doctype html>{policy}<!--><script>a</script><!doctype html>-->")
            }),
        ] {
            assert_eq!(with_mcp_app_csp(html, "P"), expected);
        }
    }
}
