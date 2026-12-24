//! The live inline guest page of a presented HTML visual (`HtmlArtifactIframe` in
//! `renderer/components/html-artifact-frame.tsx`) and MCP App frames (`McpAppFrame` in
//! `renderer/components/mcp-app-frame.tsx`).
//!
//! React draws `<iframe sandbox="allow-scripts" src="aiden-genui://preview/<token>">` inside the
//! app document and listens for its `message` events. The Rune app has no web document, so each
//! mounted visual or MCP App is one offline engine tab
//! ([`crate::engine::BrowserEngine::create_offline_page`]): a `data:` host page standing in for
//! Aiden's window, holding the same sandboxed frame (opaque origin, guest CSP) and relaying what
//! React's `receiveMessage` sees — only messages whose `event.source` is that frame's own window —
//! plus the frame's `load`, back to the app as [`GuestPageEvent`]s. `guest.postMessage(message, "*")`
//! is [`guest_post_expression`].

use base64::Engine as _;
use serde_json::Value;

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
pub const MCP_APP_IFRAME_ALLOW: &str = "camera 'none'; microphone 'none'; geolocation 'none'; clipboard-read 'none'; display-capture 'none'; usb 'none'; serial 'none'; hid 'none'; bluetooth 'none'; payment 'none'";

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

/// The host page around `guest_html` (an already wrapped, self-contained guest document),
/// painted `background` behind the guest's transparent inline canvas.
pub fn guest_host_page(guest_html: &str, title: &str, background: &str) -> String {
    let escaped = escape_attr(guest_html);
    let title = escape_attr(title);
    let prefix = serde_json::to_string(GUEST_RELAY_PREFIX).unwrap_or_default();
    let background = css_color(background);
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="{GUEST_HOST_PAGE_CSP}"><style>
html,body{{margin:0;height:100%;overflow:hidden;background:{background};}}
iframe{{border:0;display:block;width:100%;height:100%;}}
</style></head><body><iframe id="guest" title="{title}" sandbox="allow-scripts" referrerpolicy="no-referrer" srcdoc="{escaped}"></iframe><script>
(() => {{
  const frame = document.getElementById("guest");
  const relay = (kind, data) => {{
    let text;
    try {{ text = JSON.stringify({{ kind, data }}); }} catch {{ return; }}
    console.debug({prefix} + text);
  }};
  window.addEventListener("message", (event) => {{
    if (event.source === frame.contentWindow) relay("message", event.data);
  }});
  frame.addEventListener("load", () => relay("load", null));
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

/// The `data:` URL an offline guest tab loads for [`guest_host_page`].
pub fn guest_host_page_url(guest_html: &str, title: &str, background: &str) -> String {
    format!(
        "data:text/html;charset=utf-8;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(guest_host_page(guest_html, title, background))
    )
}

/// Inject the app's own CSP meta tag at the start of `<head>` (or document) so the `srcdoc`
/// document enforces its own `frame-src 'none'` on top of the host page's policy.
fn inject_mcp_app_csp_meta(html: &str, csp: &str) -> String {
    let meta = format!(r#"<meta http-equiv="Content-Security-Policy" content="{}">"#, escape_attr(csp));
    if let Some(pos) = html.to_ascii_lowercase().find("<head")
        && let Some(close) = html[pos..].find('>')
    {
        let insert_at = pos + close + 1;
        let mut out = String::with_capacity(html.len() + meta.len());
        out.push_str(&html[..insert_at]);
        out.push_str(&meta);
        out.push_str(&html[insert_at..]);
        return out;
    }
    format!("<!doctype html><html><head><meta charset=\"utf-8\">{meta}</head><body>{html}</body></html>")
}

/// The host page around an MCP App's untrusted HTML document (`mcp-apps-document.ts`),
/// rendered inside the same isolated guest (`sandbox="allow-scripts"`, opaque origin,
/// `referrerpolicy="no-referrer"`, `event.source === frame.contentWindow` relay) with the
/// app's strict per-app CSP and device permissions policy enforced.
pub fn mcp_app_host_page(
    app_html: &str,
    title: &str,
    csp: &aiden_shared::mcp_apps::McpAppCsp,
    background: &str,
) -> String {
    let app_csp = aiden_shared::mcp_apps::mcp_app_content_security_policy(csp);
    let host_csp = app_csp.replacen("frame-src 'none'", "frame-src about:srcdoc", 1);
    let injected_html = inject_mcp_app_csp_meta(app_html, &app_csp);
    let escaped = escape_attr(&injected_html);
    let title = escape_attr(title);
    let host_csp_escaped = escape_attr(&host_csp);
    let prefix = serde_json::to_string(GUEST_RELAY_PREFIX).unwrap_or_default();
    let background = css_color(background);
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="{host_csp_escaped}"><style>
html,body{{margin:0;height:100%;overflow:hidden;background:{background};}}
iframe{{border:0;display:block;width:100%;height:100%;}}
</style></head><body><iframe id="guest" title="{title}" sandbox="allow-scripts" referrerpolicy="no-referrer" allow="{MCP_APP_IFRAME_ALLOW}" srcdoc="{escaped}"></iframe><script>
(() => {{
  const frame = document.getElementById("guest");
  const relay = (kind, data) => {{
    let text;
    try {{ text = JSON.stringify({{ kind, data }}); }} catch {{ return; }}
    console.debug({prefix} + text);
  }};
  window.addEventListener("message", (event) => {{
    if (event.source === frame.contentWindow) relay("message", event.data);
  }});
  frame.addEventListener("load", () => relay("load", null));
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

/// The `data:` URL an isolated guest tab loads for [`mcp_app_host_page`].
pub fn mcp_app_host_page_url(
    app_html: &str,
    title: &str,
    csp: &aiden_shared::mcp_apps::McpAppCsp,
    background: &str,
) -> String {
    format!(
        "data:text/html;charset=utf-8;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(mcp_app_host_page(app_html, title, csp, background))
    )
}

/// `guest.postMessage(message, "*")`, evaluated in the host page.
pub fn guest_post_expression(message: &Value) -> String {
    format!("window.__aidenGuestPost?.({})", serde_json::to_string(message).unwrap_or_else(|_| "null".to_owned()))
}

/// Repaints the host page behind a transparent guest (a theme change).
pub fn guest_background_expression(background: &str) -> String {
    format!(
        "window.__aidenGuestBackground?.({})",
        serde_json::to_string(css_color(background)).unwrap_or_else(|_| "\"transparent\"".to_owned())
    )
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

    #[test]
    fn the_host_page_sandboxes_its_guest_without_same_origin() {
        let page = guest_host_page("<p>\"x\"</p>", "T", "#ffffff");
        assert!(page.contains(
            r#"sandbox="allow-scripts" referrerpolicy="no-referrer" srcdoc="&lt;p&gt;&quot;x&quot;&lt;/p&gt;""#
        ));
        assert!(!page.contains("allow-same-origin"));
        assert!(guest_host_page("", "T", "red;}").contains("background:transparent;"));
    }

    #[test]
    fn mcp_app_host_page_sandboxes_without_same_origin_and_applies_strict_csp() {
        let csp = aiden_shared::mcp_apps::McpAppCsp {
            connect_domains: vec!["https://api.example.org".to_owned()],
            resource_domains: vec![],
        };
        let page = mcp_app_host_page("<html><head></head><body><p>hi</p></body></html>", "Demo", &csp, "#ffffff");
        assert!(page.contains(r#"sandbox="allow-scripts" referrerpolicy="no-referrer""#));
        assert!(page.contains("camera 'none'"));
        assert!(!page.contains("allow-same-origin"));
        assert!(page.contains("connect-src https://api.example.org"));
        assert!(page.contains("frame-src about:srcdoc"));
        assert!(page.contains("frame-src 'none'"));
    }
}
