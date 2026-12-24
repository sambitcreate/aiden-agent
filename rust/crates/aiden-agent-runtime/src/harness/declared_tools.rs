//! The tools a run declares, once some are held back until the model loads them.

use std::sync::Arc;

use aiden_agent_core::AgentTool;

use super::{RuntimeHarness, lock};

impl RuntimeHarness {
    /// Replaces the tools the next run declares and can call. Held-back tools join them as the
    /// model loads them, so the preflight measures only what a request carries.
    pub fn set_declared_tools(&self, tools: Vec<Arc<dyn AgentTool>>) {
        if let Some(opts) = lock(&self.0.context_projection_options).as_mut() {
            opts.tools.clone_from(&tools);
        }
        self.0.agent.set_tools(tools);
    }
}
