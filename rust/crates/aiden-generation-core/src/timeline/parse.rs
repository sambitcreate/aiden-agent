//! `parseGenerationTimeline`: validates the renderer-safe subset before replaying a timeline
//! from local chat storage.

use std::collections::HashSet;
use std::sync::LazyLock;

use aiden_json::{Object, Value};
use aiden_protocol::{GENERATION_CANCELLATION_ORIGINS, GenerationTimeline, MAX_GENERATION_TIMELINE_STEPS};
use regex::Regex;

use super::descriptor::{MAX_DETAIL_LENGTH, MAX_LINE_CHANGE_COUNT, windows_absolute};
use super::{is_tool, step_id, step_status};
use crate::js::{num, safe_int, str_at};
use crate::recaps::{
    ASK_USER_QUESTION_TOOL_NAME, BROWSER_RECORDING_STOP_TOOL_NAME, StepRecaps, WEB_FETCH_TOOL_NAME,
    parse_browser_recording_recap, parse_produced_file,
};

const STEP_STATUSES: [&str; 7] =
    ["pending", "awaiting_approval", "running", "completed", "failed", "blocked", "cancelled"];
const TIMELINE_STATUSES: [&str; 4] = ["running", "completed", "failed", "cancelled"];
const CURRENT_VERSION: f64 = 3.0;

static SAFE_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^[a-z0-9._:\-]+$").ok());
static TOOL_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^tool-[1-9][0-9]*$").ok());
static CALL_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^call-[1-9][0-9]*$").ok());
static THINK_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^think-[1-9][0-9]*$").ok());

fn matches(regex: &LazyLock<Option<Regex>>, text: &str) -> bool {
    regex.as_ref().is_some_and(|regex| regex.is_match(text))
}

fn finite_timestamp(value: Option<&Value>) -> bool {
    value.and_then(Value::as_f64).is_some_and(|n| n.is_finite() && n >= 0.0)
}

fn optional_timestamp(value: Option<&Value>) -> bool {
    value.is_none() || finite_timestamp(value)
}

fn safe_stored_target(value: &Value) -> bool {
    let Some(text) = value.as_js_string() else { return false };
    let length = text.utf16_len();
    let text = text.as_str();
    if length == 0 || length > 240 || text.starts_with('/') || text.starts_with('~') || windows_absolute(text) {
        return false;
    }
    !text.split(['\\', '/']).any(|segment| segment == "..")
}

/// Details render as one feed line, so reject anything multi-line or oversized.
fn safe_stored_detail(value: &Value) -> bool {
    let Some(text) = value.as_js_string() else { return false };
    let length = text.utf16_len();
    length > 0
        && length <= MAX_DETAIL_LENGTH
        && !text.as_str().chars().any(|character| u32::from(character) < 32 || u32::from(character) == 127)
}

fn copy(out: &mut Object, step: &Object, key: &str) {
    if let Some(value) = step.get(key) {
        out.insert(key, value.clone());
    }
}

fn len_within(value: Option<&Value>, max: usize) -> bool {
    value.and_then(Value::as_js_string).is_some_and(|text| (1..=max).contains(&text.utf16_len()))
}

fn parse_tool_step(
    step: &Object,
    index: f64,
    content_offset: Option<f64>,
    current: bool,
    recaps: &dyn StepRecaps,
) -> Option<Object> {
    let name = str_at(step, "toolName").unwrap_or("");
    let produced_file = parse_produced_file(step.get("producedFile"), name);
    let questionnaire = step.get("questionnaire").and_then(|value| recaps.questionnaire(value));
    let extraction = step.get("extraction").and_then(|value| recaps.extraction(value));
    let recording = step.get("recording").and_then(|value| parse_browser_recording_recap(Some(value)));
    let status = str_at(step, "status");
    let completed = status == Some("completed");
    let valid = str_at(step, "id").is_some_and(|id| matches(&TOOL_ID, id))
        && str_at(step, "toolCallId").is_some_and(|id| matches(&CALL_ID, id))
        && len_within(step.get("toolName"), 80)
        && len_within(step.get("label"), 120)
        && status.is_some_and(|status| STEP_STATUSES.contains(&status))
        && (!step.contains_key("producedFile") || (produced_file.is_some() && completed))
        && step.get("target").is_none_or(safe_stored_target)
        && step.get("detail").is_none_or(safe_stored_detail)
        && (!step.contains_key("questionnaire")
            || (current && questionnaire.is_some() && name == ASK_USER_QUESTION_TOOL_NAME && completed))
        && (!step.contains_key("extraction")
            || (current && extraction.is_some() && name == WEB_FETCH_TOOL_NAME && completed))
        && (!step.contains_key("recording")
            || (current && recording.is_some() && name == BROWSER_RECORDING_STOP_TOOL_NAME && completed))
        && step.get("lineChanges").is_none_or(|raw| {
            let count = |key: &str| {
                safe_int(raw.as_object().and_then(|changes| changes.get(key)))
                    .is_some_and(|n| (0.0..=MAX_LINE_CHANGE_COUNT).contains(&n))
            };
            current
                && raw.as_object().is_some()
                && (name == "write_file" || name == "edit_file")
                && completed
                && count("additions")
                && count("deletions")
        })
        && step
            .get("stoppedByUser")
            .is_none_or(|stopped| current && *stopped == Value::Bool(true) && status == Some("cancelled"));
    if !valid {
        return None;
    }
    let mut out = Object::new();
    copy(&mut out, step, "id");
    out.insert("order", num(index));
    out.insert("kind", Value::from("tool"));
    copy(&mut out, step, "toolCallId");
    copy(&mut out, step, "toolName");
    copy(&mut out, step, "label");
    copy(&mut out, step, "status");
    copy(&mut out, step, "startedAt");
    copy(&mut out, step, "updatedAt");
    copy(&mut out, step, "finishedAt");
    if let Some(offset) = content_offset {
        out.insert("contentOffset", num(offset));
    }
    copy(&mut out, step, "target");
    if let Some(file) = produced_file {
        out.insert("producedFile", file);
    }
    copy(&mut out, step, "detail");
    if let Some(questionnaire) = questionnaire {
        out.insert("questionnaire", questionnaire);
    }
    if let Some(extraction) = extraction {
        out.insert("extraction", extraction);
    }
    if let Some(recording) = recording {
        out.insert("recording", recording);
    }
    if step.get("stoppedByUser") == Some(&Value::Bool(true)) {
        out.insert("stoppedByUser", Value::Bool(true));
    }
    if let Some(changes) = step.get("lineChanges").and_then(Value::as_object) {
        let mut line_changes = Object::new();
        copy(&mut line_changes, changes, "additions");
        copy(&mut line_changes, changes, "deletions");
        out.insert("lineChanges", Value::Object(line_changes));
    }
    Some(out)
}

fn parse_thinking_step(step: &Object, index: f64, content_offset: Option<f64>) -> Option<Object> {
    if !str_at(step, "id").is_some_and(|id| matches(&THINK_ID, id)) || !optional_timestamp(step.get("durationMs")) {
        return None;
    }
    let mut out = Object::new();
    copy(&mut out, step, "id");
    out.insert("order", num(index));
    out.insert("kind", Value::from("thinking"));
    copy(&mut out, step, "startedAt");
    copy(&mut out, step, "updatedAt");
    copy(&mut out, step, "finishedAt");
    if let Some(offset) = content_offset {
        out.insert("contentOffset", num(offset));
    }
    copy(&mut out, step, "reasoningStartOffset");
    copy(&mut out, step, "reasoningEndOffset");
    copy(&mut out, step, "durationMs");
    Some(out)
}

/// `parseGenerationTimeline(value, contentLength, reasoningLength)` over raw JSON: the
/// validated timeline in JavaScript key order, or `None`. `recaps` parses the questionnaire and
/// extraction recaps other crates own.
pub fn parse_generation_timeline_value(
    value: &Value,
    content_length: Option<f64>,
    reasoning_length: Option<f64>,
    recaps: &dyn StepRecaps,
) -> Option<Value> {
    let candidate = value.as_object()?;
    let version = candidate.get("version").and_then(Value::as_f64).filter(|v| [1.0, 2.0, 3.0].contains(v))?;
    let generation_id = candidate.get("generationId").and_then(Value::as_js_string)?;
    let status = str_at(candidate, "status").filter(|status| TIMELINE_STATUSES.contains(status))?;
    let raw_steps = candidate.get("steps").and_then(Value::as_array)?;
    if generation_id.utf16_len() == 0
        || generation_id.utf16_len() > 128
        || !matches(&SAFE_ID, generation_id.as_str())
        || !finite_timestamp(candidate.get("startedAt"))
        || !optional_timestamp(candidate.get("finishedAt"))
        || raw_steps.len() > MAX_GENERATION_TIMELINE_STEPS
    {
        return None;
    }
    if let Some(origin) = candidate.get("cancellationOrigin")
        && (status != "cancelled"
            || !origin.as_str().is_some_and(|origin| GENERATION_CANCELLATION_ORIGINS.contains(&origin)))
    {
        return None;
    }
    let current = version == CURRENT_VERSION;
    let mut steps: Vec<Object> = Vec::with_capacity(raw_steps.len());
    let mut previous_content_offset = 0.0;
    let mut previous_reasoning_end = 0.0;
    for (index, raw_step) in raw_steps.iter().enumerate() {
        let index = index as f64;
        let step = raw_step.as_object()?;
        if step.get("order").and_then(Value::as_f64) != Some(index)
            || !finite_timestamp(step.get("startedAt"))
            || !finite_timestamp(step.get("updatedAt"))
            || !optional_timestamp(step.get("finishedAt"))
        {
            return None;
        }
        let content_offset = if current { step.get("contentOffset") } else { None };
        if current {
            let offset = safe_int(content_offset)?;
            if offset < previous_content_offset || content_length.is_some_and(|length| offset > length) {
                return None;
            }
        }
        // A present but non-number offset only reaches here on legacy versions, where it is unset.
        let content_offset = content_offset.and_then(Value::as_f64);
        if let Some(offset) = content_offset {
            previous_content_offset = offset;
        }
        let kind = str_at(step, "kind");
        if kind == Some("thinking") && current {
            let start = step.get("reasoningStartOffset");
            let end = step.get("reasoningEndOffset");
            let start_number = safe_int(start);
            if start.is_some()
                && start_number.is_none_or(|start| {
                    start < previous_reasoning_end || reasoning_length.is_some_and(|length| start > length)
                })
            {
                return None;
            }
            if let Some(end) = end {
                let end_number = safe_int(Some(end));
                let invalid = match (start_number, end_number) {
                    (Some(start), Some(end)) => end < start || reasoning_length.is_some_and(|length| end > length),
                    _ => true,
                };
                if start.is_none() || invalid {
                    return None;
                }
                previous_reasoning_end = end_number.unwrap_or(previous_reasoning_end);
            } else if start.is_some() && step.contains_key("finishedAt") {
                return None;
            }
        } else if !current && (step.contains_key("reasoningStartOffset") || step.contains_key("reasoningEndOffset")) {
            return None;
        }
        // Version 1 predates reasoning steps. Version 2 predates text offsets.
        let parsed = match kind {
            Some("tool") => parse_tool_step(step, index, content_offset, current, recaps),
            Some("thinking") if version != 1.0 => parse_thinking_step(step, index, content_offset),
            _ => None,
        }?;
        steps.push(parsed);
    }

    let claim_check = match candidate.get("claimCheck") {
        None => None,
        Some(raw) => {
            let raw = raw.as_object()?;
            let ids = raw.get("stepIds").and_then(Value::as_array)?;
            let unique: HashSet<&str> = ids.iter().filter_map(Value::as_str).collect();
            let all_known = ids.iter().all(|id| {
                id.as_str().is_some_and(|id| {
                    steps.iter().any(|step| {
                        step_id(step) == id
                            && is_tool(step)
                            && matches!(step_status(step), "failed" | "blocked" | "cancelled")
                    })
                })
            });
            if status == "running"
                || str_at(raw, "kind") != Some("unverified_success")
                || ids.is_empty()
                || ids.len() > 20
                || !all_known
                || unique.len() != ids.len()
            {
                return None;
            }
            let mut out = Object::new();
            out.insert("kind", Value::from("unverified_success"));
            out.insert("stepIds", Value::Array(ids.clone()));
            Some(out)
        }
    };

    let mut out = Object::new();
    out.insert("version", num(version));
    out.insert("generationId", Value::String(generation_id.clone()));
    out.insert("status", Value::from(status));
    copy(&mut out, candidate, "startedAt");
    copy(&mut out, candidate, "finishedAt");
    out.insert("steps", Value::Array(steps.into_iter().map(Value::Object).collect()));
    copy(&mut out, candidate, "cancellationOrigin");
    if let Some(claim_check) = claim_check {
        out.insert("claimCheck", Value::Object(claim_check));
    }
    Some(Value::Object(out))
}

/// `parseGenerationTimeline` as the typed protocol struct.
pub fn parse_generation_timeline(
    value: &Value,
    content_length: Option<f64>,
    reasoning_length: Option<f64>,
    recaps: &dyn StepRecaps,
) -> Option<GenerationTimeline> {
    let parsed = parse_generation_timeline_value(value, content_length, reasoning_length, recaps)?;
    aiden_json::from_value(parsed).ok()
}
