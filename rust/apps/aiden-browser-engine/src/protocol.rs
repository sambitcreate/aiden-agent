//! Unified newline-delimited JSON (NDJSON) stdio wire protocol shared by
//! `aiden-browser-engine` and `aiden_browser::engine::SidecarBrowserEngine`.
//!
//! # Protocol specification
//!
//! All messages travel over stdin (host → engine) and stdout (engine → host) as single-line
//! UTF-8 JSON objects terminated by `\n`.
//!
//! ## Requests (host → engine)
//! ```json
//! {"id": 1, "method": "create_page", "params": {"workspaceId": "w1", "tabId": "tab-1", "profileId": "default", "url": "http://127.0.0.1:8080/"}}
//! ```
//!
//! ## Responses (engine → host)
//! ```json
//! {"id": 1, "result": {"url": "http://127.0.0.1:8080/", "title": "Example", "canGoBack": false, "canGoForward": false}}
//! {"id": 2, "error": "Tab not found"}
//! ```
//!
//! ## Unsolicited push events (engine → host)
//! Distinguished from responses by the presence of `"event"` and absence of `"id"`:
//! ```json
//! {"event": "frame", "params": {"tabId": "tab-1", "frameId": 1, "width": 1280, "height": 800, "bgraBase64": "..."}}
//! {"event": "tab_update", "params": {"tabId": "tab-1", "url": "...", "title": "...", "loading": false, "canGoBack": false, "canGoForward": false}}
//! {"event": "find_result", "params": {"tabId": "tab-1", "count": 3, "activeMatch": 1, "finalUpdate": true}}
//! {"event": "download", "params": {"tabId": "tab-1", "id": "dl-1", "name": "report.pdf", "mime": "application/pdf", "bytes": 4096, "done": true}}
//! ```
//!
//! ## One-shot HTML visual snapshot mode (`--html-snapshot`)
//! Reads a single JSON line from stdin:
//! ```json
//! {"guestHtml": "...", "columnWidth": 720, "padding": 16, "timeoutMs": 6000}
//! ```
//! Writes a single JSON line to stdout and exits:
//! ```json
//! {"pngBase64": "...", "width": 752, "height": 292}
//! ```

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MOD_SHIFT: u8 = 1 << 0;
pub const MOD_CTRL: u8 = 1 << 1;
pub const MOD_ALT: u8 = 1 << 2;
pub const MOD_CMD: u8 = 1 << 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarResponse {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarEvent {
    pub event: String,
    pub params: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnginePageInfo {
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub can_go_back: bool,
    #[serde(default)]
    pub can_go_forward: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlSnapshotRequest {
    pub guest_html: String,
    pub column_width: u32,
    pub padding: u32,
    pub timeout_ms: u64,
    /// The host wants to know when the browser is up. An older one takes the first line as the answer.
    #[serde(default)]
    pub announce_browser: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<f64>,
    /// The URL the cookie is set for (Electron `cookies.set({ url })`). With it, an empty
    /// `domain` sets a host-only cookie instead of being refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// `no_restriction` | `lax` | `strict` | `unspecified` (Electron `sameSite`); Lax when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_site: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadInfo {
    pub id: String,
    pub tab_id: String,
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    pub path: String,
    pub done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
