//! The offline snapshot of an HTML visual: what is asked for and what comes back.

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::BrowserEngineError;

/// Offline HTML visual snapshot capture request (for `visual_snapshots.rs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlSnapshotRequest {
    /// Self-contained offline guest HTML document (`wrapGenerativeUiHtml` with libraries inlined).
    pub guest_html: String,
    /// Column width in CSS pixels (720 standard, 1024 wide).
    pub column_width: u32,
    /// Outer canvas padding in CSS pixels (16).
    pub padding: u32,
    /// How long the guest may take to settle and be drawn once the browser is up (6,000 ms).
    pub timeout_ms: u64,
}

/// Captured PNG bytes for an HTML visual snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlSnapshotOutput {
    /// PNG bytes.
    pub png: Vec<u8>,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Script errors the guest's own page reported while it drew, oldest first; never the host
    /// page's.
    pub errors: Vec<String>,
}

impl HtmlSnapshotOutput {
    /// The capture process's one-line reply.
    pub(super) fn from_reply(val: &Value) -> Result<Self, BrowserEngineError> {
        if let Some(err) = val.get("error").and_then(|v| v.as_str()) {
            return Err(BrowserEngineError::CommandFailed(err.to_owned()));
        }
        let data = val
            .get("pngBase64")
            .and_then(|v| v.as_str())
            .ok_or_else(|| BrowserEngineError::Protocol("missing pngBase64".to_owned()))?;
        let png = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
        let width = val.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let height = val.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let errors = val.get("errors").and_then(|v| v.as_array()).into_iter().flatten();
        let errors = errors.filter_map(|v| v.as_str()).map(str::to_owned).collect();
        Ok(Self { png, width, height, errors })
    }
}
