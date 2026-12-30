//! The tool seam: what an agent tool is (`AgentTool` in Pi), one call, and its result.

use std::fmt;
use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_json::{Object, Value};

/// How the runtime may schedule a tool's calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionMode {
    /// May overlap other calls (the runtime default).
    Parallel,
    /// One at a time, in order.
    Sequential,
}

/// The `tools/list` entry an MCP tool was built from.
#[derive(Debug, Clone, PartialEq)]
pub struct McpDescriptor {
    /// `annotations`.
    pub annotations: Value,
    /// `execution`.
    pub execution: Option<Value>,
}

/// An MCP tool's identity (`markMcpAgentTool`) and descriptor (`tagMcpAgentTool`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpToolIdentity {
    /// Server id.
    pub server_id: String,
    /// The server's own tool name.
    pub tool_name: String,
    /// The descriptor, when tagged.
    pub descriptor: Option<McpDescriptor>,
}

/// One call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// Call id.
    pub id: String,
    /// Arguments.
    pub arguments: Value,
}

impl ToolCall {
    /// A call.
    pub fn new(id: impl Into<String>, arguments: Value) -> Self {
        Self { id: id.into(), arguments }
    }
}

/// One content block of a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolContent {
    /// `{ type: "text", text }`.
    Text(String),
}

/// A tool's result.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    /// Content blocks for the model.
    pub content: Vec<ToolContent>,
    /// Typed structured content for scripts.
    pub structured_content: Option<Value>,
    /// Host-only details (`null` when none).
    pub details: Value,
}

impl ToolResult {
    /// A single text block, no details.
    pub fn text(text: impl Into<String>) -> Self {
        Self { content: vec![ToolContent::Text(text.into())], structured_content: None, details: Value::Null }
    }

    /// The first text block.
    pub fn first_text(&self) -> Option<&str> {
        self.content.first().map(|ToolContent::Text(text)| text.as_str())
    }
}

/// A failed call: the message the model sees.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ToolError {
    /// Message.
    pub message: String,
    /// Cancelled rather than failed.
    pub aborted: bool,
}

impl ToolError {
    /// A failure.
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), aborted: false }
    }

    /// A cancellation.
    pub fn aborted() -> Self {
        Self { message: "The operation was aborted.".to_owned(), aborted: true }
    }
}

/// The call body.
pub type Execute = Arc<dyn Fn(&ToolCall, Option<&AbortSignal>) -> Result<ToolResult, ToolError> + Send + Sync>;

/// Rewrites raw arguments before they are checked against the schema; `None` keeps them.
pub type PrepareArguments = fn(&Object) -> Option<Object>;

/// How a crash recovery may replay a call (`declarePiRuntimeReplay`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayPolicy {
    /// Never replayed after a crash.
    Never,
    /// Safe to replay.
    Safe,
}

/// An agent tool (`ToolSpec`).
#[derive(Clone)]
pub struct ToolSpec {
    /// Name.
    pub name: String,
    /// Label.
    pub label: String,
    /// Description.
    pub description: String,
    /// JSON Schema of the parameters.
    pub parameters: Value,
    /// JSON Schema of the structured result.
    pub output_schema: Option<Value>,
    /// Scheduling.
    pub execution_mode: Option<ExecutionMode>,
    /// An MCP tool's identity.
    pub mcp: Option<McpToolIdentity>,
    /// Callable from code-mode scripts.
    pub codemode: bool,
    /// Crash replay.
    pub replay: Option<ReplayPolicy>,
    /// `prepareArguments`, for a tool that takes more forms than its schema names.
    pub prepare_arguments: Option<PrepareArguments>,
    /// The call body.
    pub execute: Execute,
}

impl fmt::Debug for ToolSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolSpec")
            .field("name", &self.name)
            .field("execution_mode", &self.execution_mode)
            .field("mcp", &self.mcp)
            .finish_non_exhaustive()
    }
}

impl ToolSpec {
    /// A tool with an empty-object schema.
    pub fn new(name: &str, execute: Execute) -> Self {
        Self {
            name: name.to_owned(),
            label: name.to_owned(),
            description: name.to_owned(),
            parameters: aiden_json::json!({"type": "object", "properties": {}}),
            output_schema: None,
            execution_mode: None,
            mcp: None,
            codemode: false,
            replay: None,
            prepare_arguments: None,
            execute,
        }
    }

    /// Runs one call.
    pub fn call(&self, call: &ToolCall, signal: Option<&AbortSignal>) -> Result<ToolResult, ToolError> {
        (self.execute)(call, signal)
    }
}
