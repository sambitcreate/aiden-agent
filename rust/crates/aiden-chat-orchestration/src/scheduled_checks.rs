//! The JavaScript checks scheduled tasks run without a model, over real agent tools
//! (`main/services/scheduled-codemode.ts`, `schedule-execution.ts` `executeCodemodeCheck`): the
//! sandbox and tool bridge the desktop app and `aiden serve` share.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolUpdates};
use aiden_agent_runtime::codemode::{CodemodeToolOutcome, capture_mcp_script_result, project_nested};
use aiden_agent_runtime::scheduled_codemode::{
    QuickJsCodemodeRequest, QuickJsCodemodeTool, QuickJsToolDispatcher, run_quickjs_codemode_script,
};
use aiden_schedule::codemode::{
    ScheduledCodemodeSandboxOutput, ScheduledCodemodeSandboxPort, ScheduledCodemodeSandboxRequest,
    ScheduledCodemodeToolDef, ScheduledCodemodeToolExecutor, ScheduledCodemodeToolOutcome,
};
use async_trait::async_trait;
use serde_json::Value;

/// QuickJS behind [`ScheduledCodemodeSandboxPort`].
#[derive(Debug, Default)]
pub struct QuickJsCheckSandbox;

struct Dispatcher(Arc<dyn ScheduledCodemodeToolExecutor>);

#[async_trait]
impl QuickJsToolDispatcher for Dispatcher {
    async fn call_tool(&self, name: &str, args: aiden_json::Value) -> Result<aiden_json::Value, String> {
        let args = serde_json::from_str(&aiden_json::to_string(&args)).unwrap_or(Value::Null);
        let outcome = self.0.execute(name, args).await?;
        aiden_json::parse(&outcome.value.to_string()).map_err(|error| error.to_string())
    }
}

#[async_trait]
impl ScheduledCodemodeSandboxPort for QuickJsCheckSandbox {
    async fn execute(
        &self,
        request: ScheduledCodemodeSandboxRequest,
        executor: Arc<dyn ScheduledCodemodeToolExecutor>,
    ) -> Result<ScheduledCodemodeSandboxOutput, String> {
        let tools = request.tools.into_iter();
        let request = QuickJsCodemodeRequest {
            wrapped_code: request.wrapped_code,
            tools: tools.map(|tool| QuickJsCodemodeTool { name: tool.name, description: tool.description }).collect(),
            input_json: request.input_json,
            timeout_ms: request.timeout_ms,
            memory_limit_bytes: request.memory_limit_bytes,
            max_tool_calls: request.max_tool_calls,
        };
        let output = run_quickjs_codemode_script(request, Arc::new(Dispatcher(executor))).await?;
        Ok(ScheduledCodemodeSandboxOutput {
            ok: output.ok,
            value: output.value.and_then(|value| serde_json::from_str(&aiden_json::to_string(&value)).ok()),
            logs: output.logs,
            tool_calls: output.tool_calls,
            error: output.error,
        })
    }
}

/// The tools one check may call. A call resolves to `{content, structuredContent?, isError}`, a
/// failed one included, exactly as in a chat's codemode.
#[derive(Default)]
pub struct CheckTools {
    tools: HashMap<String, Arc<dyn AgentTool>>,
    order: Vec<String>,
    cancel: CancelSignal,
    calls: AtomicU64,
}

impl CheckTools {
    pub fn new(tools: impl IntoIterator<Item = Arc<dyn AgentTool>>) -> Self {
        let mut all = Self::default();
        for tool in tools {
            let name = tool.name().to_owned();
            if all.tools.insert(name.clone(), tool).is_none() {
                all.order.push(name);
            }
        }
        all
    }

    /// What the check's code is bound against.
    pub fn defs(&self) -> Vec<ScheduledCodemodeToolDef> {
        let tools = self.order.iter().filter_map(|name| self.tools.get(name));
        tools
            .map(|tool| ScheduledCodemodeToolDef {
                name: tool.name().to_owned(),
                description: tool.description().to_owned(),
            })
            .collect()
    }
}

impl Drop for CheckTools {
    /// A check that ended, or that nobody waits for any more, leaves no tool call running.
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn failed(message: &str) -> CodemodeToolOutcome {
    CodemodeToolOutcome { result: AgentToolResult::text(message), is_error: true }
}

#[async_trait]
impl ScheduledCodemodeToolExecutor for CheckTools {
    async fn execute(&self, name: &str, args: Value) -> Result<ScheduledCodemodeToolOutcome, String> {
        let call = format!("scheduled-codemode-{}", self.calls.fetch_add(1, Ordering::Relaxed) + 1);
        let args = aiden_json::parse(&args.to_string()).ok().and_then(|args| args.as_object().cloned());
        let run = async {
            let Some(tool) = self.tools.get(name) else { return failed(&format!("Tool {name} is not permitted.")) };
            match tool.execute(&call, args.unwrap_or_default(), self.cancel.clone(), ToolUpdates::new()).await {
                Ok(result) => CodemodeToolOutcome { is_error: result.is_error == Some(true), result },
                Err(error) => failed(&error.0),
            }
        };
        let (outcome, script) = capture_mcp_script_result(run).await;
        let is_error = outcome.is_error;
        let value = project_nested(outcome, script);
        let value = serde_json::from_str(&aiden_json::to_string(&value)).map_err(|error| error.to_string())?;
        Ok(ScheduledCodemodeToolOutcome { value, is_error })
    }
}
