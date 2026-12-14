//! `main/services/context-pressure-tools.ts`: the tool declarations a desktop turn adds beyond the
//! static tool set, counted by the passive context meter before any generation ran.

use std::sync::{Arc, LazyLock};

use aiden_agent_core::{AgentTool, CancelSignal};
use aiden_agent_runtime::codemode::{
    CodemodeExecuteFuture, CodemodeToolOutcome, PiCodemodeHost, create_pi_codemode_tool,
};
use aiden_agent_runtime::tool_discovery::{PiToolDiscoveryHost, create_pi_tool_discovery};
use aiden_json::Value;

use super::context::ContextTool;

/// `MAX_AMBIENT_MCP_TOOLS`: declared MCP tools counted in a passive estimate, at most.
pub const MAX_AMBIENT_MCP_TOOLS: usize = 512;

struct PassiveCodemodeHost;

impl PiCodemodeHost for PassiveCodemodeHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        Vec::new()
    }

    fn execute_tool(
        &self,
        _parent_tool_call_id: String,
        _name: String,
        _args: Value,
        _signal: CancelSignal,
    ) -> CodemodeExecuteFuture {
        Box::pin(
            async move { CodemodeToolOutcome { result: aiden_agent_core::AgentToolResult::text(""), is_error: true } },
        )
    }
}

struct PassiveDiscoveryHost;

impl PiToolDiscoveryHost for PassiveDiscoveryHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        Vec::new()
    }

    fn is_callable(&self, _tool: &dyn AgentTool) -> bool {
        false
    }
}

static CODEMODE_LANE_TOOLS: LazyLock<Vec<ContextTool>> = LazyLock::new(|| {
    let codemode = create_pi_codemode_tool(Arc::new(PassiveCodemodeHost));
    let tool_search = create_pi_tool_discovery(Arc::new(PassiveDiscoveryHost)).tool_search();
    vec![ContextTool::from_agent_tool(codemode.as_ref()), ContextTool::from_agent_tool(tool_search.as_ref())]
});

/// `ambientRuntimeToolEstimate({ codemode, mcpTools })`:
/// - When `codemode` is `true`, counts the `codemode` + `tool_search` lane declarations plus any
///   MCP tools from servers set to "Always visible" (`codemode && always_declared`), capped.
/// - When `codemode` is `false`, counts the MCP tools already built in this process, capped at
///   [`MAX_AMBIENT_MCP_TOOLS`].
pub fn ambient_runtime_tool_estimate_for(codemode: bool, mcp_tools: &[ContextTool]) -> Vec<ContextTool> {
    if codemode {
        let mut out = CODEMODE_LANE_TOOLS.clone();
        out.extend(
            mcp_tools.iter().filter(|tool| tool.codemode && tool.always_declared).take(MAX_AMBIENT_MCP_TOOLS).cloned(),
        );
        out
    } else {
        mcp_tools.iter().take(MAX_AMBIENT_MCP_TOOLS).cloned().collect()
    }
}

/// Direct-lane shorthand for [`ambient_runtime_tool_estimate_for`].
pub fn ambient_runtime_tool_estimate(mcp_tools: &[ContextTool]) -> Vec<ContextTool> {
    ambient_runtime_tool_estimate_for(false, mcp_tools)
}
