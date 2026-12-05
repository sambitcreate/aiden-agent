//! `renderer/lib/agent-activity.ts`: the agent activity line under the transcript.

use aiden_protocol::{AgentStep, AgentStepStatus};

use crate::model_call_retry::{ModelCallRetryView, model_call_retry_label};
use crate::presentation::PresentationRow;
use crate::timeline::{RENDER_ARTIFACT_TOOL_NAME, RENDER_UI_TOOL_NAME};

/// The presentation delay for non-urgent phase changes, in ms.
pub const ACTIVITY_PRESENTATION_DELAY_MS: f64 = 120.0;

/// `ToolActivity["state"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolActivityState {
    /// Executing.
    Running,
    /// Finished.
    Finished,
    /// Failed.
    Failed,
    /// Blocked.
    Blocked,
}

/// `ToolActivity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolActivity {
    /// Tool state.
    pub state: ToolActivityState,
    /// Tool label.
    pub label: String,
    /// Tool name.
    pub tool_name: String,
}

/// `AgentActivityPhase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentActivityPhase {
    /// Starting the run.
    Preparing,
    /// A local model is loading.
    Loading,
    /// The model is thinking.
    Thinking,
    /// Text is streaming.
    Responding,
    /// A discovery tool runs.
    Searching,
    /// Another tool runs.
    Working,
    /// A visual renders.
    Visualizing,
    /// Waiting on the person.
    Waiting,
    /// A provider usage limit turned the request away.
    Limited,
    /// A failed request waits to be sent again.
    Retrying,
    /// Stopping.
    Stopping,
}

/// `ActivityMark` names the activity line uses (`renderer/shared/activity-marks.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivityMark {
    /// `bounce`.
    Bounce,
    /// `glance`.
    Glance,
    /// `scan-grid`.
    ScanGrid,
    /// `quad-shuffle`.
    QuadShuffle,
    /// `compose`.
    Compose,
    /// `tri-step`.
    TriStep,
}

impl ActivityMark {
    /// The shared mark id.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bounce => "bounce",
            Self::Glance => "glance",
            Self::ScanGrid => "scan-grid",
            Self::QuadShuffle => "quad-shuffle",
            Self::Compose => "compose",
            Self::TriStep => "tri-step",
        }
    }
}

/// `AgentActivity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentActivity {
    /// Phase.
    pub phase: AgentActivityPhase,
    /// Visible label.
    pub label: String,
    /// Animated mark.
    pub mark: ActivityMark,
    /// A usage-limit wait whose next try can be sent now (`canRetryNow`).
    pub can_retry_now: Option<bool>,
}

impl AgentActivity {
    fn new(phase: AgentActivityPhase, label: impl Into<String>, mark: ActivityMark) -> Self {
        Self { phase, label: label.into(), mark, can_retry_now: None }
    }
}

/// A provider usage-limit wait, with its label already formatted by the limits crate
/// (`usageLimitWaitLabel` needs locale-aware time formatting; master plan D21 injects it).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageLimitWait {
    /// The test request is out now.
    pub trying: bool,
    /// Epoch ms of the next try.
    pub next_try_at: f64,
    /// `usageLimitWaitLabel(wait, now)`.
    pub label: String,
}

/// `AgentActivityInput`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentActivityInput {
    /// The run is starting.
    pub is_starting: bool,
    /// Stop was pressed.
    pub is_stopping: bool,
    /// A local model is still loading into memory.
    pub is_model_loading: bool,
    /// The streamed text, or `None` when nothing streams.
    pub streaming_text: Option<String>,
    /// Text deltas are still arriving.
    pub text_streaming: bool,
    /// An approval waits on the person.
    pub pending_approval: bool,
    /// The latest tool activity.
    pub tool_activity: Option<ToolActivity>,
    /// This chat's reply waiting for a provider usage limit.
    pub usage_limit_wait: Option<UsageLimitWait>,
    /// The failed request this reply is about to send again.
    pub model_call_retry: Option<ModelCallRetryView>,
    /// Epoch ms (the TS default is `Date.now()`; callers pass their clock).
    pub now: f64,
}

/// `activityPresentationDelay`: hold transient changes without delaying safety-critical ones.
pub fn activity_presentation_delay(
    current: Option<&AgentActivity>,
    next: Option<&AgentActivity>,
    reduce_motion: bool,
) -> f64 {
    let (Some(current), Some(next)) = (current, next) else { return 0.0 };
    if reduce_motion
        || matches!(
            next.phase,
            AgentActivityPhase::Stopping
                | AgentActivityPhase::Waiting
                | AgentActivityPhase::Limited
                | AgentActivityPhase::Preparing
        )
        || current.phase == next.phase
    {
        return 0.0;
    }
    ACTIVITY_PRESENTATION_DELAY_MS
}

/// `SEARCH_TOOL_PATTERN`: `(?:^|[_:-])(find|glob|grep|list|read|search)(?:$|[_:-])`, case-insensitive.
fn is_search_tool(tool_name: &str) -> bool {
    let lower = tool_name.to_lowercase();
    lower.split(['_', ':', '-']).any(|part| matches!(part, "find" | "glob" | "grep" | "list" | "read" | "search"))
}

/// `resolveAgentActivity`: only real lifecycle signals animate.
pub fn resolve_agent_activity(input: &AgentActivityInput) -> Option<AgentActivity> {
    use AgentActivityPhase as P;
    if input.is_stopping {
        return Some(AgentActivity::new(P::Stopping, "Stopping…", ActivityMark::Bounce));
    }
    if input.pending_approval {
        return Some(AgentActivity::new(P::Waiting, "Waiting on you", ActivityMark::Glance));
    }
    if let Some(wait) = &input.usage_limit_wait
        && (input.is_starting || input.streaming_text.is_some())
    {
        let trying = wait.trying || wait.next_try_at <= input.now;
        return Some(AgentActivity {
            phase: P::Limited,
            label: wait.label.clone(),
            mark: ActivityMark::Glance,
            can_retry_now: Some(!trying),
        });
    }
    if let Some(retry) = &input.model_call_retry {
        return Some(AgentActivity::new(P::Retrying, model_call_retry_label(retry, input.now), ActivityMark::Glance));
    }
    if let Some(tool) = input.tool_activity.as_ref().filter(|t| t.state == ToolActivityState::Running) {
        if tool.tool_name == RENDER_ARTIFACT_TOOL_NAME || tool.tool_name == RENDER_UI_TOOL_NAME {
            return Some(AgentActivity::new(P::Visualizing, "Visualizing", ActivityMark::ScanGrid));
        }
        return Some(if is_search_tool(&tool.tool_name) {
            AgentActivity::new(P::Searching, tool.label.clone(), ActivityMark::ScanGrid)
        } else {
            AgentActivity::new(P::Working, tool.label.clone(), ActivityMark::QuadShuffle)
        });
    }
    if input.is_starting {
        return Some(AgentActivity::new(P::Preparing, "Preparing…", ActivityMark::Bounce));
    }
    if input.is_model_loading {
        return Some(AgentActivity::new(P::Loading, "Model loading…", ActivityMark::Bounce));
    }
    let text = input.streaming_text.as_deref()?;
    Some(if input.text_streaming && !text.is_empty() {
        AgentActivity::new(P::Responding, "Responding…", ActivityMark::Compose)
    } else {
        AgentActivity::new(P::Thinking, "Thinking", ActivityMark::TriStep)
    })
}

/// `AgentActivityVisibility`: which live phases the transcript's last row already shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AgentActivityVisibility {
    /// A live reasoning row is last.
    pub reasoning_visible: bool,
    /// A live render tool sits in the last activity row.
    pub visualizing_visible: bool,
    /// A live tool sits in the last activity row.
    pub tool_visible: bool,
}

/// `livePresentationActivityVisibility`.
pub fn live_presentation_activity_visibility(rows: Option<&[PresentationRow]>) -> AgentActivityVisibility {
    match rows.and_then(<[PresentationRow]>::last) {
        Some(PresentationRow::Reasoning { step, .. }) => {
            AgentActivityVisibility { reasoning_visible: step.finished_at.is_none(), ..Default::default() }
        }
        Some(PresentationRow::Activity { steps, .. }) => {
            let live: Vec<_> = steps
                .iter()
                .filter_map(|step| match step {
                    AgentStep::Tool(tool)
                        if matches!(tool.status, AgentStepStatus::Pending | AgentStepStatus::Running) =>
                    {
                        Some(tool)
                    }
                    _ => None,
                })
                .collect();
            AgentActivityVisibility {
                reasoning_visible: false,
                visualizing_visible: live
                    .iter()
                    .any(|t| t.tool_name == RENDER_ARTIFACT_TOOL_NAME || t.tool_name == RENDER_UI_TOOL_NAME),
                tool_visible: !live.is_empty(),
            }
        }
        _ => AgentActivityVisibility::default(),
    }
}

/// `resolveVisibleAgentActivity`: transcript-owned phase cards replace the generic row.
pub fn resolve_visible_agent_activity(
    activity: Option<AgentActivity>,
    visibility: AgentActivityVisibility,
) -> Option<AgentActivity> {
    let activity = activity?;
    let hidden = (visibility.reasoning_visible && activity.phase == AgentActivityPhase::Thinking)
        || (visibility.visualizing_visible && activity.phase == AgentActivityPhase::Visualizing)
        || (visibility.tool_visible
            && matches!(activity.phase, AgentActivityPhase::Searching | AgentActivityPhase::Working));
    (!hidden).then_some(activity)
}
