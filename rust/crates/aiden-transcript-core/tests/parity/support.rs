//! Builders shared by the transcript parity tests (the TypeScript `step`, `thinking`, `timeline`).

use aiden_json::{Value, from_value, json, to_value};
use aiden_protocol::{AgentStep, GenerationTimeline};

/// Merge the keys of `extra` into the JSON of `base`.
pub fn merge(mut base: Value, extra: Value) -> Value {
    if let (Some(object), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        for (key, value) in extra.iter() {
            object.insert(key.clone(), value.clone());
        }
    }
    base
}

/// Remove keys from a step's JSON.
pub fn without(step: &AgentStep, keys: &[&str]) -> AgentStep {
    let mut value = to_value(step).expect("step serializes");
    if let Some(object) = value.as_object_mut() {
        for key in keys {
            object.remove(key);
        }
    }
    from_value(value).expect("step parses")
}

/// A step from raw JSON.
pub fn step_from(value: Value) -> AgentStep {
    from_value(value).expect("step parses")
}

/// `step(id, order, toolName, status, extra)`.
pub fn step(id: &str, order: u32, tool_name: &str, status: &str, extra: Value) -> AgentStep {
    step_from(merge(
        json!({
            "id": id,
            "order": order,
            "kind": "tool",
            "toolCallId": format!("call-{}", order + 1),
            "toolName": tool_name,
            "label": tool_name,
            "status": status,
            "startedAt": order,
            "updatedAt": order,
        }),
        extra,
    ))
}

/// `step(...)` with no extra fields.
pub fn tool(id: &str, order: u32, tool_name: &str, status: &str) -> AgentStep {
    step(id, order, tool_name, status, json!({}))
}

/// `thinking(id, order, durationMs?)`.
pub fn thinking(id: &str, order: u32, duration_ms: Option<f64>) -> AgentStep {
    let mut value = json!({ "id": id, "order": order, "kind": "thinking", "startedAt": order, "updatedAt": order });
    if let Some(duration) = duration_ms {
        value = merge(value, json!({ "durationMs": duration, "finishedAt": order + 1 }));
    }
    step_from(value)
}

/// A step with extra JSON fields.
pub fn with(step: &AgentStep, extra: Value) -> AgentStep {
    step_from(merge(to_value(step).expect("step serializes"), extra))
}

/// `timeline(status, steps, extra)`.
pub fn timeline_with(status: &str, steps: &[AgentStep], extra: Value) -> GenerationTimeline {
    let mut value = json!({ "version": 3, "generationId": "generation-1", "status": status, "startedAt": 1 });
    if status != "running" {
        value = merge(value, json!({ "finishedAt": 2 }));
    }
    let steps: Vec<Value> = steps.iter().map(|step| to_value(step).expect("step serializes")).collect();
    value = merge(value, json!({ "steps": Value::from(steps) }));
    from_value(merge(value, extra)).expect("timeline parses")
}

/// `timeline(status, steps)`.
pub fn timeline(status: &str, steps: &[AgentStep]) -> GenerationTimeline {
    timeline_with(status, steps, json!({}))
}

/// `tools({ name: count })`, in the given order.
pub fn tools(counts: &[(&str, usize)]) -> Vec<AgentStep> {
    let mut steps = Vec::new();
    for (name, count) in counts {
        for index in 0..*count {
            let order = steps.len() as u32;
            steps.push(tool(&format!("{name}-{index}"), order, name, "completed"));
        }
    }
    steps
}

/// `positionedTool(order, contentOffset, toolName)`.
pub fn positioned_tool(order: u32, content_offset: usize, tool_name: &str) -> AgentStep {
    step(&format!("tool-{}", order + 1), order, tool_name, "completed", json!({ "contentOffset": content_offset }))
}
