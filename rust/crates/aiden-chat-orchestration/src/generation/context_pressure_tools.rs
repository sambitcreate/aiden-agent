//! `main/services/context-pressure-tools.ts`: the tool declarations a desktop turn adds beyond the
//! static tool set, counted by the passive context meter before any generation ran.
//!
//! Only the direct (non-codemode) lane exists until codemode lands (plan §10 v0.4 "codemode, MCP in
//! the loop"): a direct turn declares the MCP tools this process already built, capped. The
//! codemode lane (`codemode` + `tool_search`, plus servers set to "Always visible") arrives with it.

use super::context::ContextTool;

/// `MAX_AMBIENT_MCP_TOOLS`: declared MCP tools counted in a passive estimate, at most.
pub const MAX_AMBIENT_MCP_TOOLS: usize = 512;

/// `ambientRuntimeToolEstimate({ codemode: false, mcpTools })`: a direct turn declares the MCP
/// tools already built in this process (the estimate never connects), capped at
/// [`MAX_AMBIENT_MCP_TOOLS`].
pub fn ambient_runtime_tool_estimate(mcp_tools: &[ContextTool]) -> Vec<ContextTool> {
    mcp_tools.iter().take(MAX_AMBIENT_MCP_TOOLS).cloned().collect()
}
