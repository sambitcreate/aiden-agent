//! What a turn's codemode scripts and tool search can see and call.

use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentTool;
use aiden_agent_runtime::RuntimeHarness;
use aiden_json::Value;

use super::lock;

/// The turn as codemode and tool discovery see it.
pub(super) struct TurnCodemodeHost {
    pub(super) tools: Vec<Arc<dyn AgentTool>>,
    pub(super) harness: Arc<Mutex<Option<RuntimeHarness>>>,
    /// `lateMcpDiscovery`: servers still discovering when the turn started.
    pub(super) late: Option<crate::mcp::McpLateTurnTools>,
}

impl TurnCodemodeHost {
    /// `candidate?.getCallableTools()`: once the turn's harness exists, its live callable tools
    /// (declared, deferred, and MCP tools admitted since the turn started); before that, the
    /// inventory the turn was built with.
    fn live_tools(&self) -> Vec<Arc<dyn AgentTool>> {
        match lock(&self.harness).as_ref() {
            Some(harness) => harness.callable_tools(),
            None => self.tools.clone(),
        }
    }
}

impl aiden_agent_runtime::tool_discovery::PiToolDiscoveryHost for TurnCodemodeHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.live_tools()
    }

    fn is_callable(&self, tool: &dyn AgentTool) -> bool {
        aiden_agent_runtime::codemode::is_pi_codemode_callable(tool)
    }

    /// `settled: (signal) => lateMcpDiscovery.settled(signal)`.
    fn settled(
        &self,
        signal: aiden_agent_core::CancelSignal,
    ) -> Option<aiden_agent_runtime::tool_discovery::DiscoverySettledFuture> {
        self.late.as_ref().map(|late| late.settled(signal))
    }
}

impl aiden_agent_runtime::codemode::PiCodemodeHost for TurnCodemodeHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.live_tools()
    }

    fn execute_tool(
        &self,
        parent_tool_call_id: String,
        name: String,
        args: Value,
        signal: aiden_agent_core::CancelSignal,
    ) -> aiden_agent_runtime::codemode::CodemodeExecuteFuture {
        let harness = lock(&self.harness).clone();
        Box::pin(async move {
            let Some(harness) = harness else {
                return aiden_agent_runtime::codemode::CodemodeToolOutcome {
                    result: aiden_agent_core::AgentToolResult::text("The runtime turn is no longer active."),
                    is_error: true,
                };
            };
            match harness.execute_nested_tool_call(&parent_tool_call_id, &name, args, signal).await {
                Ok(outcome) => outcome,
                Err(err) => aiden_agent_runtime::codemode::CodemodeToolOutcome {
                    result: aiden_agent_core::AgentToolResult::text(err),
                    is_error: true,
                },
            }
        })
    }

    /// `settled: (signal) => lateMcpDiscovery.settled(signal)`: a script's inventory lookups wait
    /// for servers still discovering.
    fn settled(
        &self,
        signal: aiden_agent_core::CancelSignal,
    ) -> Option<aiden_agent_runtime::tool_discovery::DiscoverySettledFuture> {
        self.late.as_ref().map(|late| late.settled(signal))
    }
}
