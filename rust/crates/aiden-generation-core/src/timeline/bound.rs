//! `boundGenerationTimelineSteps` (`renderer/shared/generation-timeline.ts`): keeps a long
//! run's timeline within what every reader accepts.

use std::collections::HashMap;

use aiden_json::{Object, Value};
use indexmap::{IndexMap, IndexSet};

use super::{content_offset, is_finished_thinking, is_terminal_status, is_tool, step_id, step_status, tool_name};
use crate::js::{num, number_at, truthy};
use crate::recaps::BROWSER_RECORDING_STOP_TOOL_NAME;
use aiden_protocol::MAX_GENERATION_TIMELINE_STEPS;

/// The newest steps are kept exact while older ones can still fold.
const BOUND_KEPT_TAIL: usize = 40;
/// Folded only when the run cannot fit otherwise.
const LAST_RESORT_RANK: u8 = 4;

/// Calls whose row carries nothing beyond its line and that change nothing.
const ROUTINE_TOOLS: [&str; 9] = [
    "read_file",
    "list_dir",
    "glob",
    "grep",
    "web_search",
    "browser_status",
    "browser_snapshot",
    "browser_wait_for",
    "browser_scroll",
];

/// Calls other rows point at (images and visuals are placed after them).
const ANCHOR_TOOLS: [&str; 5] = ["display_image", "share_image", "generate_image", "render_artifact", "render_ui"];

/// What a bounded timeline already folded, so later updates never bring a step back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GenerationTimelineFolds {
    /// Dropped step ids, in the order they dropped.
    pub dropped: IndexSet<String>,
    /// A thinking step's id, mapped to the earlier thinking step it joined.
    pub merged_into: IndexMap<String, String>,
}

impl GenerationTimelineFolds {
    /// `emptyGenerationTimelineFolds()`.
    pub fn new() -> Self {
        Self::default()
    }
}

fn is_anchor(name: &str) -> bool {
    ANCHOR_TOOLS.contains(&name)
}

/// `toolStepEndsActivityGroup` over a raw tool step: reserves a media boundary before output
/// arrives, including failed calls.
pub fn tool_step_ends_activity_group(step: &Object) -> bool {
    let name = tool_name(step);
    is_anchor(name)
        || name == BROWSER_RECORDING_STOP_TOOL_NAME
        || step.contains_key("recording")
        || step.contains_key("extraction")
}

fn carries_recap(step: &Object) -> bool {
    ["producedFile", "lineChanges", "questionnaire", "extraction"].iter().any(|key| truthy(step.get(key)))
}

/// Lower drops first; `None` never drops.
fn fold_rank(step: &Object) -> Option<u8> {
    if !is_tool(step) || !is_terminal_status(step_status(step)) {
        return None;
    }
    let name = tool_name(step);
    if name == "subagent" || truthy(step.get("recording")) {
        return Some(LAST_RESORT_RANK);
    }
    if step_status(step) != "completed" {
        return Some(3);
    }
    if ROUTINE_TOOLS.contains(&name) && !carries_recap(step) {
        return Some(0);
    }
    if !is_anchor(name) && !carries_recap(step) {
        return Some(1);
    }
    Some(2)
}

fn merge_thinking(steps: &[Object]) -> Object {
    let (Some(first), Some(last)) = (steps.first(), steps.last()) else {
        return Object::new();
    };
    let start = steps.iter().find_map(|step| step.get("reasoningStartOffset").cloned());
    let end = steps.iter().rev().find_map(|step| step.get("reasoningEndOffset").cloned());
    let mut merged = first.clone();
    let updated = steps.iter().map(|step| number_at(step, "updatedAt").unwrap_or(f64::NAN)).fold(
        f64::NEG_INFINITY,
        |max, value| {
            if value.is_nan() || max.is_nan() { f64::NAN } else { max.max(value) }
        },
    );
    merged.insert("updatedAt", num(updated));
    let duration: f64 = steps.iter().map(|step| number_at(step, "durationMs").unwrap_or(0.0)).sum();
    merged.insert("durationMs", num(duration));
    match last.get("finishedAt") {
        None => {
            merged.remove("finishedAt");
        }
        Some(finished) => {
            merged.insert("finishedAt", finished.clone());
        }
    }
    merged.remove("reasoningStartOffset");
    merged.remove("reasoningEndOffset");
    // A reopened last thought is still streaming, so the span stays open like a single open thought.
    if let Some(start) = start {
        if !last.contains_key("finishedAt") {
            merged.insert("reasoningStartOffset", start);
        } else if let Some(end) = end {
            merged.insert("reasoningStartOffset", start);
            merged.insert("reasoningEndOffset", end);
        }
    }
    merged
}

fn shares_activity_row(a: Option<&Object>, b: Option<&Object>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            is_tool(a)
                && is_tool(b)
                && !tool_step_ends_activity_group(a)
                && !truthy(a.get("questionnaire"))
                && !truthy(b.get("questionnaire"))
                && content_offset(a) == content_offset(b)
        }
        _ => false,
    }
}

/// Whether dropping `list[index]` leaves the rest of the reply where it was.
fn can_drop(list: &[Object], index: usize) -> bool {
    let step = &list[index];
    let before = if index > 0 { content_offset(&list[index - 1]) } else { Some(0.0) };
    let next_offset = list.get(index + 1).and_then(content_offset);
    if before != content_offset(step) && next_offset != content_offset(step) {
        return false;
    }
    let previous = index.checked_sub(1).and_then(|i| list.get(i));
    if shares_activity_row(previous, Some(step)) {
        let next = list.get(index + 1);
        // Removing a group's closing media call must not merge the next group's media into
        // this group's identity.
        return !(is_tool(step)
            && tool_step_ends_activity_group(step)
            && next.is_some_and(|next| {
                is_tool(next) && !truthy(next.get("questionnaire")) && content_offset(next) == content_offset(step)
            }));
    }
    let mut next = index + 1;
    while shares_activity_row(list.get(next - 1), list.get(next)) {
        let later = tool_name(&list[next]);
        if is_anchor(later) || later == "subagent" {
            return false;
        }
        next += 1;
    }
    true
}

struct Bounder<'a> {
    list: Vec<Object>,
    groups: HashMap<String, Vec<Object>>,
    folds: &'a mut GenerationTimelineFolds,
}

impl Bounder<'_> {
    /// Joins `list[index]` into the thought before it when both are finished.
    fn merge_into_previous(&mut self, index: usize, careful: bool) -> bool {
        if index == 0 || index >= self.list.len() {
            return false;
        }
        let earlier = &self.list[index - 1];
        let later = &self.list[index];
        if !is_finished_thinking(earlier) || !is_finished_thinking(later) {
            return false;
        }
        if careful && content_offset(earlier) != content_offset(later) {
            return false;
        }
        let earlier_id = step_id(earlier).to_owned();
        let later_id = step_id(later).to_owned();
        let mut group = self.groups.get(&earlier_id).cloned().unwrap_or_else(|| vec![earlier.clone()]);
        group.extend(self.groups.get(&later_id).cloned().unwrap_or_else(|| vec![later.clone()]));
        self.list[index - 1] = merge_thinking(&group);
        self.groups.insert(earlier_id.clone(), group);
        self.groups.remove(&later_id);
        self.folds.merged_into.insert(later_id, earlier_id);
        self.list.remove(index);
        true
    }
}

/// `boundGenerationTimelineSteps(steps, folds, max)`. Pass the same `folds` on every update of
/// one run so a folded step stays folded.
pub fn bound_generation_timeline_steps(
    steps: &[Object],
    folds: &mut GenerationTimelineFolds,
    max: usize,
) -> Vec<Object> {
    if steps.len() <= max && folds.dropped.is_empty() && folds.merged_into.is_empty() {
        return steps.to_vec();
    }
    let root_of = |folds: &GenerationTimelineFolds, id: &str| -> String {
        let mut root = id.to_owned();
        while let Some(next) = folds.merged_into.get(&root) {
            root = next.clone();
        }
        root
    };
    let mut groups: HashMap<String, Vec<Object>> = HashMap::new();
    let mut list = Vec::new();
    for step in steps {
        let id = step_id(step);
        if folds.dropped.contains(id) {
            continue;
        }
        let root = root_of(folds, id);
        if root != id {
            if let Some(group) = groups.get_mut(&root) {
                group.push(step.clone());
            }
            continue;
        }
        if !is_tool(step) {
            groups.insert(id.to_owned(), vec![step.clone()]);
        }
        list.push(step.clone());
    }
    for slot in &mut list {
        if let Some(group) = groups.get(step_id(slot)).filter(|group| group.len() > 1) {
            *slot = merge_thinking(group);
        }
    }
    let mut bounder = Bounder { list, groups, folds };
    let passes = [(true, true), (true, false), (false, true), (false, false)];
    for (careful, keep_tail) in passes {
        let last_rank = if careful { LAST_RESORT_RANK - 1 } else { LAST_RESORT_RANK };
        let mut rank = 0;
        while rank <= last_rank && bounder.list.len() > max {
            let mut index = 0;
            while bounder.list.len() > max
                && index < bounder.list.len().saturating_sub(if keep_tail { BOUND_KEPT_TAIL } else { 0 })
            {
                if bounder.merge_into_previous(index, careful) {
                    continue;
                }
                let step = &bounder.list[index];
                if fold_rank(step) != Some(rank) || (careful && !can_drop(&bounder.list, index)) {
                    index += 1;
                    continue;
                }
                let id = step_id(step).to_owned();
                bounder.folds.dropped.insert(id);
                bounder.list.remove(index);
                bounder.merge_into_previous(index, careful);
            }
            rank += 1;
        }
    }
    bounder
        .list
        .into_iter()
        .enumerate()
        .map(|(order, mut step)| {
            let order = order as f64;
            if number_at(&step, "order") != Some(order) {
                step.insert("order", Value::Number(order));
            }
            step
        })
        .collect()
}

/// `boundGenerationTimelineSteps` with the reader limit [`MAX_GENERATION_TIMELINE_STEPS`].
pub fn bound_steps(steps: &[Object], folds: &mut GenerationTimelineFolds) -> Vec<Object> {
    bound_generation_timeline_steps(steps, folds, MAX_GENERATION_TIMELINE_STEPS)
}
