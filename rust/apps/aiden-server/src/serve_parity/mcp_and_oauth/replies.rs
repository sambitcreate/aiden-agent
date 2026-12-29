//! What serve keeps of an MCP server's replies.

use aiden_shared::redaction::redact_untrusted_error;
use serde_json::Value;

/// The most text of a server's error that is redacted and kept; a reply may be 32 MiB.
const MAX_ERROR_TEXT_BYTES: usize = 64 * 1024;

/// A server's error as serve may show it.
pub(super) fn server_error_text(text: &str) -> String {
    redact_untrusted_error(text, MAX_ERROR_TEXT_BYTES)
}

/// Whether the model may be offered this listed tool. A connector app's own tools are for the app,
/// which `aiden serve` never shows.
pub(super) fn offered_to_model(tool: &Value) -> bool {
    aiden_mcp::exposure::mcp_tool_visible_to_model(&super::sj_to_aj(tool))
}
