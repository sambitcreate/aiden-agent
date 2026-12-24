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
use aiden_mcp::exposure::McpExposure;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_schedule::codemode::{
    ScheduledCodemodeEventInput, ScheduledCodemodeOutcome, ScheduledCodemodeRunOptions, ScheduledCodemodeSandboxOutput,
    ScheduledCodemodeSandboxPort, ScheduledCodemodeSandboxRequest, ScheduledCodemodeToolDef,
    ScheduledCodemodeToolExecutor, ScheduledCodemodeToolOutcome, is_forbidden_scheduled_tool,
    run_scheduled_codemode_check, test_scheduled_codemode_check,
};
use aiden_schedule::tool::{ToolMcpServer, ToolMcpServerAuthority, ToolMcpServerDetails};
use aiden_schedule::trigger::ScheduledTaskCodemodeTestResult;
use aiden_schedule::types::ScheduledCodemodeBinding;
use async_trait::async_trait;
use serde_json::Value;

/// QuickJS behind [`ScheduledCodemodeSandboxPort`].
#[derive(Debug, Default)]
struct QuickJsCheckSandbox;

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

/// One check: its code, what was approved about it, and what it starts from.
#[derive(Debug, Default)]
pub struct ScheduledCheck {
    pub code: String,
    pub binding: Option<ScheduledCodemodeBinding>,
    pub args: Option<Value>,
    pub state: Option<Value>,
    pub now_ms: i64,
    pub runs: u64,
    pub event: Option<ScheduledCodemodeEventInput>,
}

impl ScheduledCheck {
    fn with_tools(self, tools: Vec<Arc<dyn AgentTool>>) -> ScheduledCodemodeRunOptions {
        let tools = CheckTools::new(tools.into_iter().filter(|tool| !is_forbidden_scheduled_tool(tool.name())));
        ScheduledCodemodeRunOptions {
            code: self.code,
            binding: self.binding,
            skip_binding_check: false,
            args: self.args,
            state: self.state.filter(|state| !state.is_null()),
            now_ms: self.now_ms,
            runs: self.runs,
            event: self.event,
            tools: tools.defs(),
            executor: Arc::new(tools),
            sandbox: Arc::new(QuickJsCheckSandbox),
            timeout_ms: None,
            memory_limit_bytes: None,
            max_tool_calls: None,
        }
    }

    /// `runScheduledCodemodeCheck`: only the code and tools that were approved, and only `tools`,
    /// less the ones no check may have.
    pub async fn run(self, tools: Vec<Arc<dyn AgentTool>>) -> ScheduledCodemodeOutcome {
        run_scheduled_codemode_check(self.with_tools(tools)).await
    }

    /// `testScheduledCodemodeCheck`: a dry run of code nobody has approved yet.
    pub async fn test(self, tools: Vec<Arc<dyn AgentTool>>) -> ScheduledTaskCodemodeTestResult {
        test_scheduled_codemode_check(self.with_tools(tools)).await
    }
}

/// A configured server as a scheduled task's approval sees it (`scheduledMcpServerBinding`'s input).
pub fn mcp_binding_details(server: McpServer) -> ToolMcpServerDetails {
    let authority = ToolMcpServerAuthority {
        description: server.description,
        args: (!server.args.is_empty()).then_some(server.args),
        env: (!server.env.is_empty()).then_some(server.env),
        headers: (!server.headers.is_empty()).then_some(server.headers),
        oauth: server.oauth.then_some(Value::Bool(true)),
        auth_server_metadata_url: server.auth_server_metadata_url,
        oauth_client_id: server.oauth_client_id,
        oauth_client_secret: server.oauth_client_secret,
        auth_provider: server.auth_provider,
        preset_id: server.preset_id,
        exposure: Some(
            match server.exposure {
                McpExposure::Auto => "auto",
                McpExposure::Direct => "direct",
                McpExposure::Hidden => "hidden",
            }
            .to_owned(),
        ),
        hidden_tools: (!server.hidden_tools.is_empty()).then_some(server.hidden_tools),
    };
    let server = ToolMcpServer {
        id: server.id,
        name: server.name,
        transport: match server.transport {
            McpTransport::Stdio => "stdio".to_owned(),
            McpTransport::Http => "http".to_owned(),
        },
        url: server.url,
        command: server.command,
        enabled: server.enabled,
    };
    ToolMcpServerDetails { server, authority }
}

/// The tools one check may call. A call resolves to `{content, structuredContent?, isError}`, a
/// failed one included, exactly as in a chat's codemode.
#[derive(Default)]
struct CheckTools {
    tools: HashMap<String, Arc<dyn AgentTool>>,
    order: Vec<String>,
    cancel: CancelSignal,
    calls: AtomicU64,
}

impl CheckTools {
    fn new(tools: impl IntoIterator<Item = Arc<dyn AgentTool>>) -> Self {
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
    fn defs(&self) -> Vec<ScheduledCodemodeToolDef> {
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
