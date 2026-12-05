//! Generation timeline v3: the host projector (`main/services/generation-timeline.ts`) and the
//! shared replay parser and step bound (`renderer/shared/generation-timeline.ts`).
//!
//! Steps are held as [`aiden_json::Object`]s so every published snapshot keeps JavaScript's key
//! order byte for byte; [`to_typed`] converts a snapshot to
//! [`aiden_protocol::GenerationTimeline`].

mod bound;
mod descriptor;
mod parse;
mod projector;

use aiden_json::{Object, Value};
use aiden_protocol::GenerationTimeline;

pub use bound::{GenerationTimelineFolds, bound_generation_timeline_steps, bound_steps, tool_step_ends_activity_group};
pub use descriptor::{
    SafeToolDescriptor, SafeToolIssueCode, safe_tool_descriptor, safe_tool_issue_details, safe_tool_issue_value,
};
pub use parse::{parse_generation_timeline, parse_generation_timeline_value};
pub use projector::{CompactionMetrics, ContentAnchors, GenerationTimelineProjector, ReasoningSpan};

/// `isTerminalAgentStep(status)`.
pub fn is_terminal_status(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "blocked" | "cancelled")
}

pub(crate) fn is_tool(step: &Object) -> bool {
    step.get("kind").and_then(Value::as_str) == Some("tool")
}

pub(crate) fn step_id(step: &Object) -> &str {
    step.get("id").and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn step_status(step: &Object) -> &str {
    step.get("status").and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn tool_name(step: &Object) -> &str {
    step.get("toolName").and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn content_offset(step: &Object) -> Option<f64> {
    step.get("contentOffset").and_then(Value::as_f64)
}

pub(crate) fn is_finished_thinking(step: &Object) -> bool {
    !is_tool(step) && step.contains_key("finishedAt")
}

/// A projected or parsed timeline as the typed protocol struct.
pub fn to_typed(timeline: &Value) -> Result<GenerationTimeline, aiden_json::Error> {
    aiden_json::from_value_ref(timeline)
}
