//! Incremental timeline step deltas (`parseGenerationTimelineStep`,
//! `applyGenerationTimelineStep`, `GenerationTimelineStepDelta` in
//! `renderer/shared/generation-timeline.ts`).

use aiden_json::{Object, Value};
use aiden_protocol::{AgentStep, GenerationTimeline, MAX_GENERATION_TIMELINE_STEPS};

use super::parse::{parse_thinking_step_delta, parse_tool_step_delta};
use super::step_id;
use crate::js::{num, safe_int, str_at};
use crate::recaps::StepRecaps;

/// Incremental single-step delta emitted by [`super::GenerationTimelineProjector`].
#[derive(Debug, Clone, PartialEq)]
pub struct GenerationTimelineStepDelta {
    pub generation_id: String,
    pub revision: u64,
    pub step: Value,
}

fn finite_timestamp(value: Option<&Value>) -> bool {
    value.and_then(Value::as_f64).is_some_and(|n| n.is_finite() && n >= 0.0)
}

fn optional_timestamp(value: Option<&Value>) -> bool {
    value.is_none() || finite_timestamp(value)
}

/// Validate one renderer-safe step for incremental `chat:timeline-step` deltas.
pub fn parse_generation_timeline_step_value(value: &Value, recaps: &dyn StepRecaps) -> Option<Value> {
    let step = value.as_object()?;
    let order = safe_int(step.get("order"))?;
    if order < 0.0
        || order >= MAX_GENERATION_TIMELINE_STEPS as f64
        || !finite_timestamp(step.get("startedAt"))
        || !finite_timestamp(step.get("updatedAt"))
        || !optional_timestamp(step.get("finishedAt"))
    {
        return None;
    }
    let content_offset = match step.get("contentOffset") {
        None => None,
        Some(raw) => {
            let offset = safe_int(Some(raw))?;
            if offset < 0.0 {
                return None;
            }
            Some(offset)
        }
    };
    match str_at(step, "kind") {
        Some("tool") => parse_tool_step_delta(step, order, content_offset, recaps).map(Value::Object),
        Some("thinking") => {
            if let Some(raw) = step.get("reasoningStartOffset")
                && safe_int(Some(raw)).is_none_or(|n| n < 0.0)
            {
                return None;
            }
            if let Some(raw) = step.get("reasoningEndOffset")
                && safe_int(Some(raw)).is_none_or(|n| n < 0.0)
            {
                return None;
            }
            parse_thinking_step_delta(step, order, content_offset).map(Value::Object)
        }
        _ => None,
    }
}

/// Patch one step inside a raw JSON timeline object without cloning unrelated fields.
/// Returns `None` if `step` is not present in `timeline`.
pub fn apply_generation_timeline_step_value(timeline: &Value, step: &Value) -> Option<Value> {
    let tl_obj = timeline.as_object()?;
    let step_obj = step.as_object()?;
    let target_id = step_id(step_obj);
    if target_id.is_empty() {
        return None;
    }
    let steps = tl_obj.get("steps")?.as_array()?;
    let order_hint = safe_int(step_obj.get("order")).map(|n| n as usize);
    let index = match order_hint {
        Some(idx) if idx < steps.len() && steps[idx].as_object().is_some_and(|s| step_id(s) == target_id) => idx,
        _ => steps.iter().position(|candidate| candidate.as_object().is_some_and(|s| step_id(s) == target_id))?,
    };
    let mut patched_step: Object = step_obj.clone();
    if order_hint != Some(index) {
        patched_step.insert("order", num(index as f64));
    }
    let mut next_steps = steps.clone();
    next_steps[index] = Value::Object(patched_step);
    let mut next = tl_obj.clone();
    next.insert("steps", Value::Array(next_steps));
    Some(Value::Object(next))
}

/// Patch one step inside a typed [`GenerationTimeline`]. Returns `None` if `step` is not present.
pub fn apply_generation_timeline_step(
    timeline: &GenerationTimeline,
    mut step: AgentStep,
) -> Option<GenerationTimeline> {
    let target_id = step.id().to_owned();
    let order_hint = match &step {
        AgentStep::Tool(t) => t.order,
        AgentStep::Thinking(t) => t.order,
    };
    let index = if order_hint < timeline.steps.len() && timeline.steps[order_hint].id() == target_id {
        order_hint
    } else {
        timeline.steps.iter().position(|candidate| candidate.id() == target_id)?
    };
    match &mut step {
        AgentStep::Tool(t) => t.order = index,
        AgentStep::Thinking(t) => t.order = index,
    }
    let mut next = timeline.clone();
    next.steps[index] = step;
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recaps::InstalledRecaps;
    use aiden_json::json;

    #[test]
    fn parses_valid_tool_step_delta_and_rejects_bad_order() {
        let valid = json!({
            "id": "tool-1",
            "order": 0,
            "kind": "tool",
            "toolCallId": "call-1",
            "toolName": "run_command",
            "label": "Run command",
            "status": "running",
            "startedAt": 100,
            "updatedAt": 120
        });
        assert!(parse_generation_timeline_step_value(&valid, &InstalledRecaps).is_some());

        let bad_order = json!({
            "id": "tool-1",
            "order": -1,
            "kind": "tool",
            "toolCallId": "call-1",
            "toolName": "run_command",
            "label": "Run command",
            "status": "running",
            "startedAt": 100,
            "updatedAt": 120
        });
        assert!(parse_generation_timeline_step_value(&bad_order, &InstalledRecaps).is_none());
    }

    #[test]
    fn patches_existing_step_and_returns_none_for_unknown_step() {
        let tl = json!({
            "version": 3,
            "generationId": "gen-1",
            "status": "running",
            "startedAt": 100,
            "steps": [
                {
                    "id": "tool-1",
                    "order": 0,
                    "kind": "tool",
                    "toolCallId": "call-1",
                    "toolName": "run_command",
                    "label": "Run command",
                    "status": "running",
                    "startedAt": 100,
                    "updatedAt": 110
                }
            ]
        });
        let updated = json!({
            "id": "tool-1",
            "order": 0,
            "kind": "tool",
            "toolCallId": "call-1",
            "toolName": "run_command",
            "label": "Run command",
            "status": "completed",
            "startedAt": 100,
            "updatedAt": 200,
            "finishedAt": 200
        });
        let patched = apply_generation_timeline_step_value(&tl, &updated).expect("patch should succeed");
        let steps = patched.get("steps").and_then(Value::as_array).expect("steps");
        assert_eq!(steps[0].get("status").and_then(Value::as_str), Some("completed"));

        let missing = json!({
            "id": "tool-99",
            "order": 0,
            "kind": "tool",
            "toolCallId": "call-99",
            "toolName": "run_command",
            "label": "Run command",
            "status": "completed",
            "startedAt": 100,
            "updatedAt": 200
        });
        assert!(apply_generation_timeline_step_value(&tl, &missing).is_none());
    }
}
