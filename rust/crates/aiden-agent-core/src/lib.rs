//! The Pi agent loop (pi-agent-core 1.10.0 `agent-loop.js` and `agent.js`): steering,
//! follow-ups, sequential and parallel tool batches, the truncated batch, before/after hooks,
//! `declareToolChanges` and nested `runToolCall`.
//!
//! Tier 3 headless crate. The loop runs on tokio with one [`CancelSignal`] per run; the
//! public API carries no tokio types.

#![forbid(unsafe_code)]

pub mod agent;
pub mod agent_loop;
pub mod events;
pub mod message;
pub mod signal;
pub mod tool;
pub mod validate;

pub use agent::{Agent, AgentListener, AgentOptions, AgentState, QueueMode, unknown_model};
pub use agent_loop::{
    AfterToolCallContext, AfterToolCallResult, AgentContext, AgentError, AgentHooks, AssistantEventStream,
    BeforeToolCallContext, BeforeToolCallResult, CompletedTurn, EventSink, FinalizedToolCall, LoopConfig, NoHooks,
    RequestSnapshot, RunToolCallOptions, StreamFn, StreamRequest, ToolBatch, ToolExecution, TurnAction, TurnUpdate,
    declare_tool_changes, fold_event, run_agent_loop, run_agent_loop_continue, run_tool_call, tool_state_changes,
    truncated_tool_call_text,
};
pub use aiden_tools::seam::ReplayPolicy;
pub use events::AgentEvent;
pub use message::{
    AgentMessage, AgentToolResultMessage, BranchSummaryMessage, CompactionSummaryMessage, CustomMessage,
    convert_to_llm, default_convert_to_llm,
};
pub use signal::CancelSignal;
pub use tool::{
    AgentTool, AgentToolResult, SpecTool, ToolDiscoveryMetadata, ToolFailure, ToolUpdates, tool_declaration,
};
