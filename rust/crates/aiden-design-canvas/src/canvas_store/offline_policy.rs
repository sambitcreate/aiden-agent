//! Offline session policy for hidden export/inspect windows
//! (`main/services/design-canvas/offline-policy.ts` and `offline-session.ts`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_design_core::url::DESIGN_SCHEME;
use url::Url;

use crate::canvas_store::protocol::DesignResponse;

/// Generative UI local protocol scheme (`renderer/shared/generative-ui.ts`).
pub const GENERATIVE_UI_PROTOCOL_SCHEME: &str = "aiden-genui";

/// In-memory session partition name (no `persist:` prefix).
pub const DESIGN_OFFLINE_PARTITION: &str = "aiden-design-offline";

/// Fixed unreachable proxy config blocking all network and loopback egress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignOfflineProxy {
    /// Proxy mode (`"fixed_servers"`).
    pub mode: &'static str,
    /// Proxy rules (`"http://127.0.0.1:0"`).
    pub proxy_rules: &'static str,
    /// Proxy bypass rules (`"<-loopback>"`).
    pub proxy_bypass_rules: &'static str,
}

/// Offline session proxy configuration.
pub const DESIGN_OFFLINE_PROXY: DesignOfflineProxy =
    DesignOfflineProxy { mode: "fixed_servers", proxy_rules: "http://127.0.0.1:0", proxy_bypass_rules: "<-loopback>" };

/// Sandbox policy added to every `aiden-design://` response in the hidden window.
pub const DESIGN_OFFLINE_SANDBOX_POLICY: &str = "sandbox allow-scripts allow-same-origin";

/// Sandbox policy added to every `aiden-genui://` preview in the hidden window (opaque origin).
pub const GENERATIVE_UI_OFFLINE_SANDBOX_POLICY: &str = "sandbox allow-scripts";

/// Whether the hidden offline window may request `url`: only Aiden's local schemes, inline data,
/// `about:blank`/`about:srcdoc`, and `blob:` URLs derived from them.
pub fn design_offline_request_allowed(url_str: &str) -> bool {
    let Ok(parsed) = Url::parse(url_str) else {
        return false;
    };
    let scheme = parsed.scheme();
    if scheme == "blob" {
        let Some(rest) = url_str.strip_prefix("blob:").or_else(|| {
            // Case-insensitive blob: prefix
            if url_str.len() >= 5 && url_str[..5].eq_ignore_ascii_case("blob:") { Some(&url_str[5..]) } else { None }
        }) else {
            return false;
        };
        return design_offline_request_allowed(rest);
    }
    if scheme == "about" {
        return parsed.path() == "blank" || parsed.path() == "srcdoc";
    }
    scheme == DESIGN_SCHEME || scheme == GENERATIVE_UI_PROTOCOL_SCHEME || scheme == "data"
}

/// Returns `response` with an offline sandbox CSP header appended beside its existing CSP.
pub fn with_design_offline_sandbox(mut response: DesignResponse, policy: Option<&str>) -> DesignResponse {
    let policy = policy.unwrap_or(DESIGN_OFFLINE_SANDBOX_POLICY);
    response.append_header("content-security-policy", policy);
    response
}

/// Chromium-generated notices about the offline sandbox that inspect drops.
pub fn is_design_offline_notice(message: &str) -> bool {
    if let Some(rest) = message.strip_prefix("Ignored call to '")
        && let Some(end_quote) = rest.find('\'')
        && rest[end_quote + 1..].starts_with(". The document is sandboxed")
    {
        return true;
    }
    message.starts_with("Unrecognized Content-Security-Policy directive 'webrtc'")
        || message.starts_with(
            "An iframe which has both allow-scripts and allow-same-origin for its sandbox attribute can escape its sandboxing",
        )
}

/// Details of a completed subresource request in the hidden window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfflineCompletedDetails<'a> {
    /// Request URL.
    pub url: &'a str,
    /// HTTP status code.
    pub status_code: u16,
    /// Chromium resource type (`"mainFrame"`, `"script"`, `"stylesheet"`, etc.).
    pub resource_type: &'a str,
}

/// Returns the missing workspace file URL when `aiden-design://` answered >= 400 for a non-mainFrame resource.
pub fn design_offline_missing_file<'a>(details: OfflineCompletedDetails<'a>) -> Option<&'a str> {
    if details.status_code < 400 || details.resource_type == "mainFrame" {
        return None;
    }
    let prefix = format!("{DESIGN_SCHEME}://");
    details.url.starts_with(&prefix).then_some(details.url)
}

type MissingFileCallback = Arc<dyn Fn(&str) + Send + Sync>;
type MissingWatcherMap = HashMap<u64, (u64, MissingFileCallback)>;

/// Missing-file watcher registry keyed by `web_contents_id` (`offline-session.ts`).
#[derive(Default)]
pub struct OfflineMissingFileWatchers {
    watchers: Arc<Mutex<MissingWatcherMap>>,
    next_token: Arc<Mutex<u64>>,
}

impl OfflineMissingFileWatchers {
    /// Creates an empty watcher registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `on_missing` for `web_contents_id`, returning an unsubscribe closure.
    pub fn watch(&self, web_contents_id: u64, on_missing: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let token = {
            let mut next = self.next_token.lock().unwrap_or_else(|e| e.into_inner());
            *next += 1;
            *next
        };
        {
            let mut map = self.watchers.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(web_contents_id, (token, on_missing));
        }
        let watchers = Arc::clone(&self.watchers);
        Box::new(move || {
            let mut map = watchers.lock().unwrap_or_else(|e| e.into_inner());
            if map.get(&web_contents_id).is_some_and(|(t, _)| *t == token) {
                map.remove(&web_contents_id);
            }
        })
    }

    /// Dispatches a completed request to the matching `web_contents_id` watcher if it was a missing workspace file.
    pub fn on_completed(&self, web_contents_id: u64, details: OfflineCompletedDetails<'_>) {
        let Some(missing) = design_offline_missing_file(details) else {
            return;
        };
        let cb = {
            let map = self.watchers.lock().unwrap_or_else(|e| e.into_inner());
            map.get(&web_contents_id).map(|(_, cb)| Arc::clone(cb))
        };
        if let Some(cb) = cb {
            cb(missing);
        }
    }
}
