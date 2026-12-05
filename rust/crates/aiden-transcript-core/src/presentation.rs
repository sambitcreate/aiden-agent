//! `renderer/lib/assistant-message-presentation.ts`: the chronological rows of an assistant
//! reply rebuilt from the timeline's UTF-16 `contentOffset`s.
//!
//! Offsets stay UTF-16 (they are stored on disk and sent to the phones); [`Utf16Index`] maps
//! them to byte ranges once per call, so slicing never splits a char.

use std::borrow::Cow;

use aiden_core::Utf16Index;
use aiden_protocol::{
    AgentStep, AgentThinkingStep, AgentToolStep, GenerationClaimCheck, GenerationTimeline, GenerationTimelineStatus,
};
use aiden_shared::js::is_safe_integer;

use crate::js::{trim, utf16_slice};
use crate::steps::is_active_step;
use crate::timeline::{
    as_tool, content_offset, extraction, questionnaire, recording, tool_step_ends_activity_group, updated_at,
};

/// One row of an assistant reply (`AssistantPresentationRow`).
#[derive(Debug, Clone, PartialEq)]
pub enum PresentationRow {
    /// Prose between two activity boundaries.
    Text {
        /// Stable key (`text-<start>`): the streaming tail grows without a remount.
        key: String,
        /// The prose.
        content: String,
        /// UTF-16 start offset.
        start_offset: usize,
        /// UTF-16 end offset.
        end_offset: usize,
    },
    /// Tool calls that share one text boundary.
    Activity {
        /// Stable key.
        key: String,
        /// UTF-16 offset of the boundary.
        content_offset: usize,
        /// The grouped steps.
        steps: Vec<AgentStep>,
    },
    /// One stretch of model reasoning.
    Reasoning {
        /// Stable key.
        key: String,
        /// The readable reasoning span.
        content: String,
        /// The thinking step.
        step: AgentThinkingStep,
    },
    /// An answered questionnaire (its recap is `step.extra["questionnaire"]`).
    Questionnaire {
        /// Stable key.
        key: String,
        /// The tool step.
        step: AgentToolStep,
    },
    /// Values a `web_fetch` read (`step.extra["extraction"]`).
    Extraction {
        /// Stable key.
        key: String,
        /// The tool step.
        step: AgentToolStep,
    },
    /// A saved browser recording (`step.extra["recording"]`).
    Recording {
        /// Stable key.
        key: String,
        /// The tool step.
        step: AgentToolStep,
    },
}

/// A row's kind, for matching without the payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowKind {
    /// [`PresentationRow::Text`].
    Text,
    /// [`PresentationRow::Activity`].
    Activity,
    /// [`PresentationRow::Reasoning`].
    Reasoning,
    /// [`PresentationRow::Questionnaire`].
    Questionnaire,
    /// [`PresentationRow::Extraction`].
    Extraction,
    /// [`PresentationRow::Recording`].
    Recording,
}

impl PresentationRow {
    /// The row's stable key.
    pub fn key(&self) -> &str {
        match self {
            Self::Text { key, .. }
            | Self::Activity { key, .. }
            | Self::Reasoning { key, .. }
            | Self::Questionnaire { key, .. }
            | Self::Extraction { key, .. }
            | Self::Recording { key, .. } => key,
        }
    }

    /// The row's kind.
    pub fn kind(&self) -> RowKind {
        match self {
            Self::Text { .. } => RowKind::Text,
            Self::Activity { .. } => RowKind::Activity,
            Self::Reasoning { .. } => RowKind::Reasoning,
            Self::Questionnaire { .. } => RowKind::Questionnaire,
            Self::Extraction { .. } => RowKind::Extraction,
            Self::Recording { .. } => RowKind::Recording,
        }
    }

    /// The text of a text or reasoning row.
    pub fn content(&self) -> Option<&str> {
        match self {
            Self::Text { content, .. } | Self::Reasoning { content, .. } => Some(content),
            _ => None,
        }
    }
}

/// `isQuestionnaireStep`.
pub fn is_questionnaire_step(step: &AgentStep) -> bool {
    as_tool(step).is_some_and(|tool| questionnaire(tool).is_some())
}

/// `isExtractionStep`.
pub fn is_extraction_step(step: &AgentStep) -> bool {
    as_tool(step).is_some_and(|tool| extraction(tool).is_some())
}

/// `isRecordingStep`.
pub fn is_recording_step(step: &AgentStep) -> bool {
    as_tool(step).is_some_and(|tool| recording(tool).is_some())
}

fn text_row(content: &str, index: &Utf16Index, start: usize, end: usize) -> Option<PresentationRow> {
    let slice = utf16_slice(content, index, start, end);
    if trim(slice).is_empty() {
        return None;
    }
    Some(PresentationRow::Text {
        key: format!("text-{start}"),
        content: slice.to_owned(),
        start_offset: start,
        end_offset: end,
    })
}

fn ahead(offset: Option<f64>, length: f64) -> bool {
    offset.is_some_and(|o| o > length)
}

/// `clampLiveTimelineToContent`: pin live offsets that point past what is shown.
/// `reasoning_length` of `None` is `Infinity`.
pub fn clamp_live_timeline_to_content(
    timeline: &GenerationTimeline,
    content_length: usize,
    reasoning_length: Option<usize>,
) -> Cow<'_, GenerationTimeline> {
    let content_len = content_length as f64;
    let reasoning_len = reasoning_length.map_or(f64::INFINITY, |l| l as f64);
    let reasoning_ahead = |step: &AgentStep| match step {
        AgentStep::Thinking(t) => {
            ahead(t.reasoning_start_offset, reasoning_len) || ahead(t.reasoning_end_offset, reasoning_len)
        }
        AgentStep::Tool(_) => false,
    };
    if !timeline.steps.iter().any(|step| ahead(content_offset(step), content_len) || reasoning_ahead(step)) {
        return Cow::Borrowed(timeline);
    }
    let mut clamped = timeline.clone();
    for step in &mut clamped.steps {
        let pinned = if ahead(content_offset(step), content_len) { Some(content_len) } else { content_offset(step) };
        let needs_reasoning = reasoning_ahead(step);
        match step {
            AgentStep::Tool(tool) => tool.content_offset = pinned,
            AgentStep::Thinking(thinking) => {
                thinking.content_offset = pinned;
                if needs_reasoning {
                    thinking.reasoning_start_offset = thinking.reasoning_start_offset.map(|o| o.min(reasoning_len));
                    thinking.reasoning_end_offset = thinking.reasoning_end_offset.map(|o| o.min(reasoning_len));
                }
            }
        }
    }
    Cow::Owned(clamped)
}

/// `liveAssistantPresentationRows`: rows of a still-streaming reply.
pub fn live_assistant_presentation_rows(
    content: &str,
    timeline: Option<&GenerationTimeline>,
    reasoning: &str,
) -> Option<Vec<PresentationRow>> {
    let timeline = timeline?;
    let clamped = clamp_live_timeline_to_content(
        timeline,
        aiden_core::utf16_len(content),
        Some(aiden_core::utf16_len(reasoning)),
    );
    assistant_presentation_rows(content, Some(&clamped), reasoning)
}

fn safe_offset(value: Option<f64>) -> Option<usize> {
    value.filter(|v| is_safe_integer(*v) && *v >= 0.0).map(|v| v as usize)
}

/// `assistantPresentationRows`: `None` for legacy or malformed timelines, so the caller keeps
/// the activity-first layout.
pub fn assistant_presentation_rows(
    content: &str,
    timeline: Option<&GenerationTimeline>,
    reasoning: &str,
) -> Option<Vec<PresentationRow>> {
    let timeline = timeline.filter(|t| !t.steps.is_empty())?;
    let content_index = Utf16Index::new(content);
    let content_len = content_index.utf16_len();
    let mut offsets = Vec::with_capacity(timeline.steps.len());
    for step in &timeline.steps {
        let offset = safe_offset(content_offset(step))?;
        if offset > content_len || offsets.last().is_some_and(|previous| offset < *previous) {
            return None;
        }
        offsets.push(offset);
    }

    let reasoning_index = Utf16Index::new(reasoning);
    let reasoning_len = reasoning_index.utf16_len();
    let span_end = |step: &AgentThinkingStep| -> Option<f64> {
        step.reasoning_end_offset.or(step.finished_at.is_none().then_some(reasoning_len as f64))
    };
    let mut reasoning_cursor = 0usize;
    let mut has_reasoning_span = false;
    for step in &timeline.steps {
        let AgentStep::Thinking(thinking) = step else { continue };
        let Some(start) = thinking.reasoning_start_offset else { continue };
        let start = safe_offset(Some(start)).filter(|_| is_safe_integer(start))?;
        let end = span_end(thinking).filter(|e| is_safe_integer(*e))?;
        if end < 0.0 {
            return None;
        }
        let end = end as usize;
        if start < reasoning_cursor
            || end < start
            || end > reasoning_len
            || !trim(utf16_slice(reasoning, &reasoning_index, reasoning_cursor, start)).is_empty()
        {
            return None;
        }
        reasoning_cursor = end;
        has_reasoning_span = true;
    }
    if !reasoning.is_empty()
        && (!has_reasoning_span
            || !trim(utf16_slice(reasoning, &reasoning_index, reasoning_cursor, reasoning_len)).is_empty())
    {
        return None;
    }

    let steps = &timeline.steps;
    let mut rows = Vec::new();
    let mut cursor = 0usize;
    let mut step_index = 0usize;
    while step_index < steps.len() {
        let step = &steps[step_index];
        let offset = offsets[step_index];
        if let Some(narrative) = text_row(content, &content_index, cursor, offset) {
            rows.push(narrative);
        }
        let tool = match step {
            AgentStep::Thinking(thinking) => {
                let start = thinking.reasoning_start_offset;
                let end = span_end(thinking);
                let text = match (start, end) {
                    (Some(start), Some(end)) => {
                        utf16_slice(reasoning, &reasoning_index, start as usize, end as usize).to_owned()
                    }
                    _ => String::new(),
                };
                rows.push(PresentationRow::Reasoning {
                    key: format!("reasoning-{}", thinking.id),
                    content: text,
                    step: thinking.clone(),
                });
                step_index += 1;
                cursor = offset;
                continue;
            }
            AgentStep::Tool(tool) => tool,
        };
        if questionnaire(tool).is_some() {
            rows.push(PresentationRow::Questionnaire { key: format!("questionnaire-{}", tool.id), step: tool.clone() });
            step_index += 1;
            cursor = offset;
            continue;
        }
        let mut grouped: Vec<AgentStep> = Vec::new();
        while step_index < steps.len() {
            let AgentStep::Tool(candidate) = &steps[step_index] else { break };
            if questionnaire(candidate).is_some() || offsets[step_index] != offset {
                break;
            }
            grouped.push(steps[step_index].clone());
            step_index += 1;
            if tool_step_ends_activity_group(candidate) {
                break;
            }
        }
        let first_id = grouped.first().map_or_else(|| step_index.to_string(), |s| s.id().to_owned());
        let extras: Vec<PresentationRow> = grouped
            .iter()
            .filter_map(as_tool)
            .flat_map(|tool| {
                let mut extra = Vec::new();
                if extraction(tool).is_some() {
                    extra.push(PresentationRow::Extraction {
                        key: format!("extraction-{}", tool.id),
                        step: tool.clone(),
                    });
                }
                if recording(tool).is_some() {
                    extra
                        .push(PresentationRow::Recording { key: format!("recording-{}", tool.id), step: tool.clone() });
                }
                extra
            })
            .collect();
        rows.push(PresentationRow::Activity {
            key: format!("activity-{offset}-{first_id}"),
            content_offset: offset,
            steps: grouped,
        });
        rows.extend(extras);
        cursor = offset;
    }

    if let Some(tail) = text_row(content, &content_index, cursor, content_len) {
        rows.push(tail);
    }
    Some(rows)
}

/// `activityTimelineFragment`: limit one activity feed to the steps at one text boundary.
pub fn activity_timeline_fragment(timeline: &GenerationTimeline, steps: &[AgentStep]) -> GenerationTimeline {
    let running = timeline.status == GenerationTimelineStatus::Running && steps.iter().any(is_active_step);
    let claim_step_ids: Vec<String> = timeline
        .claim_check
        .as_ref()
        .map(|check| check.step_ids.iter().filter(|id| steps.iter().any(|s| s.id() == id.as_str())).cloned().collect())
        .unwrap_or_default();
    let mut fragment = timeline.clone();
    fragment.status = if running {
        GenerationTimelineStatus::Running
    } else if timeline.status == GenerationTimelineStatus::Running {
        GenerationTimelineStatus::Completed
    } else {
        timeline.status
    };
    fragment.finished_at = if running {
        None
    } else {
        Some(timeline.finished_at.or_else(|| steps.last().map(updated_at)).unwrap_or(timeline.started_at))
    };
    fragment.steps = steps.to_vec();
    fragment.claim_check = (!claim_step_ids.is_empty())
        .then(|| GenerationClaimCheck { kind: "unverified_success".to_owned(), step_ids: claim_step_ids });
    fragment
}
