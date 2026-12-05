//! The read-only `renderer/shared/generation-timeline.ts` helpers the transcript needs:
//! `isToolStep`, `hasActiveThinkingStep`, `hasActiveToolStep`, `latestActiveAgentStep` and
//! `toolStepEndsActivityGroup`. The timeline parser and fold live in `aiden-generation-core`.

use aiden_protocol::{AgentStep, AgentStepStatus, AgentToolStep, GenerationTimeline, GenerationTimelineStatus, Value};

/// `ANCHOR_TOOLS`: tools whose output (an image or visual) anchors its own activity row.
pub const ANCHOR_TOOLS: [&str; 5] = ["display_image", "share_image", "generate_image", "render_artifact", "render_ui"];

/// `BROWSER_RECORDING_STOP_TOOL_NAME`.
pub const BROWSER_RECORDING_STOP_TOOL_NAME: &str = "browser_recording_stop";
/// `RENDER_ARTIFACT_TOOL_NAME`.
pub const RENDER_ARTIFACT_TOOL_NAME: &str = "render_artifact";
/// `RENDER_UI_TOOL_NAME`.
pub const RENDER_UI_TOOL_NAME: &str = "render_ui";
/// `ASK_USER_QUESTION_TOOL_NAME`.
pub const ASK_USER_QUESTION_TOOL_NAME: &str = "ask_user_question";
/// `GENERATE_IMAGE_TOOL_NAME`.
pub const GENERATE_IMAGE_TOOL_NAME: &str = "generate_image";

/// The step as a tool step (`isToolStep`).
pub fn as_tool(step: &AgentStep) -> Option<&AgentToolStep> {
    match step {
        AgentStep::Tool(tool) => Some(tool),
        AgentStep::Thinking(_) => None,
    }
}

/// `isToolStep(step)`.
pub fn is_tool_step(step: &AgentStep) -> bool {
    matches!(step, AgentStep::Tool(_))
}

/// Whether a tool status is still in flight (`pending`, `awaiting_approval` or `running`).
pub fn is_live_status(status: AgentStepStatus) -> bool {
    matches!(status, AgentStepStatus::Pending | AgentStepStatus::AwaitingApproval | AgentStepStatus::Running)
}

/// A step's `contentOffset`.
pub fn content_offset(step: &AgentStep) -> Option<f64> {
    match step {
        AgentStep::Tool(tool) => tool.content_offset,
        AgentStep::Thinking(thinking) => thinking.content_offset,
    }
}

/// A step's `updatedAt`.
pub fn updated_at(step: &AgentStep) -> f64 {
    match step {
        AgentStep::Tool(tool) => tool.updated_at,
        AgentStep::Thinking(thinking) => thinking.updated_at,
    }
}

/// `step.questionnaire` (an `AskUserQuestionRecapV1`), when present.
pub fn questionnaire(step: &AgentToolStep) -> Option<&Value> {
    step.extra.get("questionnaire").filter(|v| !matches!(v, Value::Null))
}

/// `step.extraction` (a `WebExtractRecapV1`), when present.
pub fn extraction(step: &AgentToolStep) -> Option<&Value> {
    step.extra.get("extraction").filter(|v| !matches!(v, Value::Null))
}

/// `step.recording` (a `BrowserRecordingRecapV1`), when present.
pub fn recording(step: &AgentToolStep) -> Option<&Value> {
    step.extra.get("recording").filter(|v| !matches!(v, Value::Null))
}

/// `toolStepEndsActivityGroup`: reserve a media boundary before output arrives.
pub fn tool_step_ends_activity_group(step: &AgentToolStep) -> bool {
    ANCHOR_TOOLS.contains(&step.tool_name.as_str())
        || step.tool_name == BROWSER_RECORDING_STOP_TOOL_NAME
        || recording(step).is_some()
        || extraction(step).is_some()
}

/// `hasActiveThinkingStep`.
pub fn has_active_thinking_step(timeline: Option<&GenerationTimeline>) -> bool {
    let Some(timeline) = timeline else { return false };
    if timeline.status != GenerationTimelineStatus::Running {
        return false;
    }
    match timeline.steps.last() {
        Some(AgentStep::Thinking(step)) => step.finished_at.is_none(),
        _ => false,
    }
}

/// `hasActiveToolStep`.
pub fn has_active_tool_step(timeline: Option<&GenerationTimeline>, tool_name: &str) -> bool {
    let Some(timeline) = timeline else { return false };
    timeline.status == GenerationTimelineStatus::Running
        && timeline
            .steps
            .iter()
            .filter_map(as_tool)
            .any(|step| step.tool_name == tool_name && is_live_status(step.status))
}

/// `latestActiveAgentStep`.
pub fn latest_active_agent_step(timeline: Option<&GenerationTimeline>) -> Option<&AgentToolStep> {
    timeline?.steps.iter().rev().filter_map(as_tool).find(|step| is_live_status(step.status))
}
