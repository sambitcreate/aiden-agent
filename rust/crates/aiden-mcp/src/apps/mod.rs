//! MCP Apps: the per-chat store, the tool-call hand-off and one-time documents.

pub mod document;
pub mod ledger;
pub mod store;

/// Id of the runtime extension that shows a turn's MCP apps (`MCP_APPS_EXTENSION_ID`).
pub const MCP_APPS_EXTENSION_ID: &str = "aiden.mcp-apps";
