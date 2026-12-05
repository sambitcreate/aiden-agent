//! `createSideBySideToolPolicy` for [`AgentTool`]s: Aiden tools share workspace, scheduler and
//! external-service state, so only reads run side by side (at most
//! [`MAX_SIDE_BY_SIDE_TOOL_CALLS`] at once); every other tool is marked sequential, which keeps
//! its whole batch one call at a time. MCP read-only classification arrives with MCP in the loop
//! (v0.4); until then only the built-in reads run side by side.

use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_json::{Object, Value};
use aiden_tools::seam::{ExecutionMode, ReplayPolicy};
use async_trait::async_trait;
use tokio::sync::Semaphore;

/// `MAX_SIDE_BY_SIDE_TOOL_CALLS`.
pub use aiden_tools::side_by_side::MAX_SIDE_BY_SIDE_TOOL_CALLS;

const SIDE_BY_SIDE_BUILT_IN_TOOLS: [&str; 6] = ["read_file", "list_dir", "glob", "grep", "web_search", "web_fetch"];

/// `runsSideBySide` for a built-in tool.
pub fn runs_side_by_side(tool: &dyn AgentTool) -> bool {
    tool.execution_mode() != Some(ExecutionMode::Sequential) && SIDE_BY_SIDE_BUILT_IN_TOOLS.contains(&tool.name())
}

enum Wrap {
    Slots(Arc<Semaphore>),
    Sequential,
}

struct PolicyTool {
    inner: Arc<dyn AgentTool>,
    wrap: Wrap,
}

#[async_trait]
impl AgentTool for PolicyTool {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn label(&self) -> &str {
        self.inner.label()
    }
    fn description(&self) -> &str {
        self.inner.description()
    }
    fn parameters(&self) -> &Value {
        self.inner.parameters()
    }
    fn execution_mode(&self) -> Option<ExecutionMode> {
        match self.wrap {
            Wrap::Slots(_) => self.inner.execution_mode(),
            Wrap::Sequential => Some(ExecutionMode::Sequential),
        }
    }
    fn replay(&self) -> Option<ReplayPolicy> {
        self.inner.replay()
    }
    fn prepare_arguments(&self, arguments: &Object) -> Option<Object> {
        self.inner.prepare_arguments(arguments)
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        match &self.wrap {
            Wrap::Sequential => self.inner.execute(tool_call_id, arguments, signal, updates).await,
            Wrap::Slots(slots) => {
                let permit = tokio::select! {
                    permit = Arc::clone(slots).acquire_owned() => permit.map_err(|_| ToolFailure("Tool slots are unavailable.".to_owned()))?,
                    () = signal.cancelled() => return Err(ToolFailure("Operation aborted".to_owned())),
                };
                let result = self.inner.execute(tool_call_id, arguments, signal, updates).await;
                drop(permit);
                result
            }
        }
    }
}

fn address(tool: &Arc<dyn AgentTool>) -> usize {
    Arc::as_ptr(tool).cast::<()>() as usize
}

/// An original tool and the policy's copy of it.
type CopyPair = (Arc<dyn AgentTool>, Arc<dyn AgentTool>);

/// One policy per harness: each tool is copied once, and the policy's own copies pass through.
pub struct SideBySideTools {
    slots: Arc<Semaphore>,
    copies: Mutex<Vec<CopyPair>>,
}

impl SideBySideTools {
    /// A policy with `limit` shared read slots.
    pub fn new(limit: usize) -> Self {
        Self { slots: Arc::new(Semaphore::new(limit.max(1))), copies: Mutex::new(Vec::new()) }
    }

    /// The policy's tools for one request.
    pub fn apply(&self, tools: &[Arc<dyn AgentTool>]) -> Vec<Arc<dyn AgentTool>> {
        let mut copies = self.copies.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        tools
            .iter()
            .map(|tool| {
                let at = address(tool);
                if let Some((_, copy)) = copies.iter().find(|(o, c)| address(o) == at || address(c) == at) {
                    return Arc::clone(copy);
                }
                let copy: Arc<dyn AgentTool> = if runs_side_by_side(tool.as_ref()) {
                    Arc::new(PolicyTool { inner: Arc::clone(tool), wrap: Wrap::Slots(Arc::clone(&self.slots)) })
                } else if tool.execution_mode() == Some(ExecutionMode::Sequential) {
                    Arc::clone(tool)
                } else {
                    Arc::new(PolicyTool { inner: Arc::clone(tool), wrap: Wrap::Sequential })
                };
                copies.push((Arc::clone(tool), Arc::clone(&copy)));
                copy
            })
            .collect()
    }
}

impl Default for SideBySideTools {
    fn default() -> Self {
        Self::new(MAX_SIDE_BY_SIDE_TOOL_CALLS)
    }
}
