//! `AgentTool`: what the loop executes, and the adapter over aiden-tools' synchronous
//! [`ToolSpec`].

use std::sync::{Arc, Mutex};

use aiden_approvals::coordinator::AbortSignal;
use aiden_json::{Object, Value};
use aiden_pi_ai::{Content, Tool, Usage};
use aiden_tools::seam::{ExecutionMode, ReplayPolicy, ToolCall as SpecToolCall, ToolContent, ToolSpec};
use async_trait::async_trait;

use crate::signal::CancelSignal;

/// Host-owned namespace discovery metadata (`PiToolDiscoveryMetadata`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolDiscoveryMetadata {
    pub namespace: String,
    pub label: String,
    pub alias: Option<String>,
    pub description: Option<String>,
    pub instructions: Option<String>,
}

/// `AgentToolResult`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentToolResult {
    /// Content for the model.
    pub content: Vec<Content>,
    /// Host-only details (`{}` for error results).
    pub details: Option<Value>,
    /// Typed structured content.
    pub structured_content: Option<Value>,
    /// Usage a tool reported.
    pub usage: Option<Usage>,
    /// Ends the batch when every result in it terminates.
    pub terminate: Option<bool>,
    /// A tool that reports its own failure.
    pub is_error: Option<bool>,
}

impl AgentToolResult {
    /// A text result.
    pub fn text(text: impl Into<String>) -> Self {
        Self { content: vec![Content::text(text)], ..Self::default() }
    }

    /// `createErrorToolResult(message)`.
    pub fn error(message: impl Into<String>) -> Self {
        Self { content: vec![Content::text(message)], details: Some(Value::Object(Object::new())), ..Self::default() }
    }

    /// The first text block.
    pub fn first_text(&self) -> Option<&str> {
        self.content.iter().find_map(|b| match b {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
    }
}

/// A thrown tool failure: the message the model sees.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ToolFailure(pub String);

/// Partial results a tool streams while it runs (`onUpdate`).
#[derive(Clone, Default)]
pub struct ToolUpdates(Arc<Mutex<Option<Vec<AgentToolResult>>>>);

impl ToolUpdates {
    /// An accepting sink.
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(Some(Vec::new()))))
    }

    /// Report a partial result. Ignored once the call has finished.
    pub fn update(&self, partial: AgentToolResult) {
        if let Ok(mut guard) = self.0.lock()
            && let Some(list) = guard.as_mut()
        {
            list.push(partial);
        }
    }

    /// Stop accepting and take what arrived.
    pub fn close(&self) -> Vec<AgentToolResult> {
        self.0.lock().ok().and_then(|mut g| g.take()).unwrap_or_default()
    }
}

/// `AgentTool`.
#[async_trait]
pub trait AgentTool: Send + Sync {
    /// Name.
    fn name(&self) -> &str;
    /// Label shown in the UI.
    fn label(&self) -> &str {
        self.name()
    }
    /// Description for the model.
    fn description(&self) -> &str;
    /// JSON Schema of the arguments.
    fn parameters(&self) -> &Value;
    /// Scheduling.
    fn execution_mode(&self) -> Option<ExecutionMode> {
        None
    }
    /// Crash replay policy.
    fn replay(&self) -> Option<ReplayPolicy> {
        None
    }
    /// Optional structured-content JSON Schema (`outputSchema`).
    fn output_schema(&self) -> Option<&Value> {
        None
    }
    /// Explicit host admission for programmatic codemode calls (`codemode?: boolean`).
    fn codemode(&self) -> Option<bool> {
        None
    }
    /// Whether this tool stays directly declared even when codemode would defer it (`alwaysDeclared`).
    fn always_declared(&self) -> bool {
        false
    }
    /// Optional discovery metadata for deferred/MCP tools.
    fn discovery(&self) -> Option<ToolDiscoveryMetadata> {
        None
    }
    /// Optional `(server_id, tool_name)` MCP identity.
    fn mcp_identity(&self) -> Option<(String, String)> {
        None
    }
    /// `prepareArguments`: rewrite raw arguments before validation. `None` keeps them.
    fn prepare_arguments(&self, _arguments: &Object) -> Option<Object> {
        None
    }
    /// `constrainedSampling`: the provider's constrained-decoding config the declaration carries
    /// (`toToolDeclaration` copies it). `None` declares none.
    fn constrained_sampling(&self) -> Option<Value> {
        None
    }
    /// Runs the call.
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure>;
}

/// `toToolDeclaration(tool)`.
pub fn tool_declaration(tool: &dyn AgentTool) -> Tool {
    Tool {
        name: tool.name().to_owned(),
        description: tool.description().to_owned(),
        parameters: tool.parameters().clone(),
        constrained_sampling: tool.constrained_sampling(),
    }
}

/// An aiden-tools [`ToolSpec`] as an [`AgentTool`]; the synchronous body runs on the blocking
/// pool and sees the run's cancellation as an [`AbortSignal`].
pub struct SpecTool(pub ToolSpec);

#[async_trait]
impl AgentTool for SpecTool {
    fn name(&self) -> &str {
        &self.0.name
    }
    fn label(&self) -> &str {
        &self.0.label
    }
    fn description(&self) -> &str {
        &self.0.description
    }
    fn parameters(&self) -> &Value {
        &self.0.parameters
    }
    fn execution_mode(&self) -> Option<ExecutionMode> {
        self.0.execution_mode
    }
    fn replay(&self) -> Option<ReplayPolicy> {
        self.0.replay
    }
    fn output_schema(&self) -> Option<&Value> {
        self.0.output_schema.as_ref()
    }
    fn codemode(&self) -> Option<bool> {
        if self.0.codemode { Some(true) } else { None }
    }
    fn prepare_arguments(&self, arguments: &Object) -> Option<Object> {
        self.0.prepare_arguments.and_then(|prepare| prepare(arguments))
    }
    fn mcp_identity(&self) -> Option<(String, String)> {
        self.0.mcp.as_ref().map(|m| (m.server_id.clone(), m.tool_name.clone()))
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let abort = AbortSignal::new();
        if signal.is_cancelled() {
            abort.abort();
        }
        let bridge = {
            let abort = abort.clone();
            let signal = signal.clone();
            tokio::spawn(async move {
                signal.cancelled().await;
                abort.abort();
            })
        };
        let execute = self.0.execute.clone();
        let call = SpecToolCall::new(tool_call_id, Value::Object(arguments));
        let outcome = tokio::task::spawn_blocking(move || execute(&call, Some(&abort))).await;
        bridge.abort();
        match outcome {
            Ok(Ok(result)) => Ok(AgentToolResult {
                content: result.content.into_iter().map(|ToolContent::Text(text)| Content::text(text)).collect(),
                details: if result.details.is_null() { None } else { Some(result.details) },
                structured_content: result.structured_content,
                ..AgentToolResult::default()
            }),
            Ok(Err(error)) => Err(ToolFailure(error.message)),
            Err(join) => Err(ToolFailure(join.to_string())),
        }
    }
}
