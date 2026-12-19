//! `GenerationTimelineProjector`: projects one generation's tool calls and reasoning onto the
//! renderer-safe v3 timeline and publishes a bounded snapshot after every visible change.

use std::collections::HashMap;

use aiden_json::{JsString, Object, Value};
use aiden_protocol::GENERATION_TIMELINE_VERSION;
use aiden_shared::js::is_safe_integer;

use super::bound::{GenerationTimelineFolds, bound_steps};
use super::descriptor::{
    SafeToolDescriptor, safe_form_fill_outcome, safe_label, safe_line_changes, safe_tool_descriptor, safe_tool_issue,
    safe_tool_name,
};
use super::{content_offset, is_terminal_status, is_tool, step_status, tool_name};
use crate::compaction::{CompactionEngine, compaction_engine_label};
use crate::js::{field, num, number_at};
use crate::recaps::{
    ASK_USER_QUESTION_TOOL_NAME, BROWSER_RECORDING_STOP_TOOL_NAME, CHECK_BACK_TOOL_NAME, InstalledRecaps, StepRecaps,
    WEB_FETCH_TOOL_NAME, parse_browser_recording_recap, parse_produced_file,
};

/// Receives every published snapshot.
pub type PublishFn = Box<dyn FnMut(&Value) + Send>;
/// The host clock in epoch milliseconds (`Date.now`).
pub type NowFn = Box<dyn FnMut() -> f64 + Send>;
/// Presentation labels for tools the built-in descriptors do not know (an MCP tool's label).
pub type ToolLabelFn = Box<dyn Fn(&str) -> Option<String> + Send>;

/// One canonical reasoning block of the current assistant message.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReasoningSpan {
    /// UTF-16 start offset.
    pub start: f64,
    /// UTF-16 end offset.
    pub end: f64,
}

/// Canonical anchors for [`GenerationTimelineProjector::reconcile_content_offset`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContentAnchors {
    /// The first step of the turn the anchors describe.
    pub step_start: usize,
    /// Where the canonical text of this message starts within the turn.
    pub text_start: f64,
    /// One offset per thinking step, in order.
    pub thinking_offsets: Vec<f64>,
    /// Raw tool call id to canonical offset.
    pub tool_offsets: Vec<(String, f64)>,
}

/// Bounded compaction metrics a completed compaction step may show.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompactionMetrics {
    /// Engine; `None` (or an unknown value) keeps the detail off.
    pub engine: Option<CompactionEngine>,
    /// Wall-clock duration.
    pub duration_ms: Option<f64>,
    /// Estimated tokens before.
    pub tokens_before: f64,
    /// Estimated tokens after.
    pub estimated_tokens_after: f64,
}

#[derive(Debug, Clone, Copy)]
struct OpenThinking {
    index: usize,
    started_at: f64,
}

/// `GenerationTimelineProjector`.
pub struct GenerationTimelineProjector {
    generation_id: String,
    status: &'static str,
    started_at: f64,
    cancellation_origin: Option<String>,
    finished_at: Option<f64>,
    steps: Vec<Object>,
    step_index: HashMap<String, usize>,
    folds: GenerationTimelineFolds,
    tool_sequence: u64,
    thinking_sequence: u64,
    thinking_merge_floor: usize,
    compaction_sequence: u64,
    content_offset: f64,
    reasoning_offset: f64,
    open_thinking: Option<OpenThinking>,
    tool_label: ToolLabelFn,
    publish: PublishFn,
    now: NowFn,
    recaps: Box<dyn StepRecaps>,
}

impl std::fmt::Debug for GenerationTimelineProjector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GenerationTimelineProjector")
            .field("generation_id", &self.generation_id)
            .field("status", &self.status)
            .field("steps", &self.steps.len())
            .finish_non_exhaustive()
    }
}

fn set_or_remove(step: &mut Object, key: &str, value: Option<&JsString>) {
    match value {
        Some(value) => {
            step.insert(key, Value::String(value.clone()));
        }
        None => {
            step.remove(key);
        }
    }
}

impl GenerationTimelineProjector {
    /// `new GenerationTimelineProjector(generationId, publish, now)`.
    pub fn new(generation_id: impl Into<String>, publish: PublishFn, mut now: NowFn) -> Self {
        let started_at = now();
        Self {
            generation_id: generation_id.into(),
            status: "running",
            started_at,
            cancellation_origin: None,
            finished_at: None,
            steps: Vec::new(),
            step_index: HashMap::new(),
            folds: GenerationTimelineFolds::new(),
            tool_sequence: 0,
            thinking_sequence: 0,
            thinking_merge_floor: 0,
            compaction_sequence: 0,
            content_offset: 0.0,
            reasoning_offset: 0.0,
            open_thinking: None,
            tool_label: Box::new(|_| None),
            publish,
            now,
            recaps: Box::new(InstalledRecaps),
        }
    }

    /// Parsers for the questionnaire, extraction and check-back recaps other crates own.
    pub fn set_recaps(&mut self, recaps: Box<dyn StepRecaps>) {
        self.recaps = recaps;
    }

    /// `setToolLabels`: only the step's `label` changes; `toolName` stays as on the wire.
    pub fn set_tool_labels(&mut self, resolve: ToolLabelFn) {
        self.tool_label = resolve;
    }

    fn describe_tool(&self, name: &str, args: Option<&Value>) -> SafeToolDescriptor {
        let descriptor = safe_tool_descriptor(name, args);
        match safe_label((self.tool_label)(name).as_deref()) {
            Some(label) => SafeToolDescriptor { label, ..descriptor },
            None => descriptor,
        }
    }

    fn running(&self) -> bool {
        self.status == "running"
    }

    /// `toolStarted(toolCallId, toolName, args)`.
    pub fn tool_started(&mut self, tool_call_id: &str, name: &str, args: Option<&Value>) {
        if !self.running() {
            return;
        }
        if let Some(&index) = self.step_index.get(tool_call_id) {
            // An early pending step (opened at toolcall_start, before arguments resolve) adopts
            // the full descriptor once execution supplies real args.
            let live =
                self.steps.get(index).is_some_and(|step| is_tool(step) && !is_terminal_status(step_status(step)));
            if live {
                let descriptor = self.describe_tool(name, args);
                let timestamp = (self.now)();
                if let Some(step) = self.steps.get_mut(index) {
                    step.insert("toolName", Value::String(safe_tool_name(name)));
                    step.insert("label", Value::String(descriptor.label.clone()));
                    set_or_remove(step, "target", descriptor.target.as_ref());
                    set_or_remove(step, "detail", descriptor.detail.as_ref());
                    step.insert("updatedAt", num(timestamp));
                }
                self.emit();
            }
            return;
        }
        let timestamp = (self.now)();
        let descriptor = self.describe_tool(name, args);
        self.tool_sequence += 1;
        let mut step = Object::new();
        step.insert("id", Value::from(format!("tool-{}", self.tool_sequence)));
        step.insert("order", Value::from(self.steps.len()));
        step.insert("kind", Value::from("tool"));
        step.insert("toolCallId", Value::from(format!("call-{}", self.tool_sequence)));
        step.insert("toolName", Value::String(safe_tool_name(name)));
        step.insert("label", Value::String(descriptor.label));
        step.insert("status", Value::from("pending"));
        step.insert("startedAt", num(timestamp));
        step.insert("updatedAt", num(timestamp));
        step.insert("contentOffset", num(self.content_offset));
        if let Some(target) = descriptor.target {
            step.insert("target", Value::String(target));
        }
        if let Some(detail) = descriptor.detail {
            step.insert("detail", Value::String(detail));
        }
        self.step_index.insert(tool_call_id.to_owned(), self.steps.len());
        self.steps.push(step);
        self.emit();
    }

    /// `thinkingStarted`: consecutive reasoning blocks merge into the one stretch of thinking the
    /// person perceives, timed against the host clock.
    pub fn thinking_started(&mut self) {
        if !self.running() || self.open_thinking.is_some() {
            return;
        }
        let timestamp = (self.now)();
        let floor = self.thinking_merge_floor;
        let offset = self.content_offset;
        let count = self.steps.len();
        if let Some(last) = self.steps.last_mut()
            && !is_tool(last)
            && number_at(last, "order").is_some_and(|order| order >= floor as f64)
            && content_offset(last) == Some(offset)
        {
            // The stretch reopened on the merged thinking step: mark it open again.
            last.remove("finishedAt");
            last.remove("reasoningEndOffset");
            last.insert("updatedAt", num(timestamp));
            self.open_thinking = Some(OpenThinking { index: count - 1, started_at: timestamp });
            self.emit();
            return;
        }
        self.thinking_sequence += 1;
        let mut step = Object::new();
        step.insert("id", Value::from(format!("think-{}", self.thinking_sequence)));
        step.insert("order", Value::from(count));
        step.insert("kind", Value::from("thinking"));
        step.insert("startedAt", num(timestamp));
        step.insert("updatedAt", num(timestamp));
        step.insert("durationMs", num(0.0));
        step.insert("contentOffset", num(offset));
        self.open_thinking = Some(OpenThinking { index: count, started_at: timestamp });
        self.steps.push(step);
        self.emit();
    }

    /// `thinkingEnded`.
    pub fn thinking_ended(&mut self) {
        if !self.running() || self.open_thinking.is_none() {
            return;
        }
        let timestamp = (self.now)();
        self.settle_thinking(timestamp);
        self.emit();
    }

    /// `stepCount`.
    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// `beginAssistantMessage`: later reasoning never reopens a thought from an earlier message.
    pub fn begin_assistant_message(&mut self) -> usize {
        self.thinking_merge_floor = self.steps.len();
        self.thinking_merge_floor
    }

    /// `reasoningDelta(start, end)`: only readable reasoning deltas open a public span.
    pub fn reasoning_delta(&mut self, start: f64, end: f64) {
        if !is_safe_integer(start) || !is_safe_integer(end) || start < 0.0 || end < start {
            return;
        }
        self.reasoning_offset = end;
        let Some(open) = self.open_thinking else { return };
        let Some(step) = self.steps.get_mut(open.index) else { return };
        if is_tool(step) || start == end {
            return;
        }
        if !step.contains_key("reasoningStartOffset") {
            step.insert("reasoningStartOffset", num(start));
            self.emit();
        }
    }

    /// `reconcileReasoningSegments`: rebases the current assistant message against canonical,
    /// public Pi blocks.
    pub fn reconcile_reasoning_segments(
        &mut self,
        first_step_index: usize,
        segments: &[ReasoningSpan],
        reasoning_length: f64,
    ) {
        let thinking: Vec<usize> =
            (first_step_index..self.steps.len()).filter(|index| !is_tool(&self.steps[*index])).collect();
        let safe = thinking.len() == segments.len()
            && segments.iter().enumerate().all(|(index, span)| {
                is_safe_integer(span.start)
                    && is_safe_integer(span.end)
                    && span.start >= 0.0
                    && span.end >= span.start
                    && span.end <= reasoning_length
                    && (index == 0 || span.start >= segments[index - 1].end)
            });
        let mut changed = false;
        for (ordinal, index) in thinking.into_iter().enumerate() {
            let span = if safe { segments.get(ordinal) } else { None };
            let start = span.filter(|span| span.end > span.start).map(|span| span.start);
            let end = start.and(span.map(|span| span.end));
            let step = &mut self.steps[index];
            if number_at(step, "reasoningStartOffset") != start || number_at(step, "reasoningEndOffset") != end {
                changed = true;
            }
            match start {
                Some(start) => step.insert("reasoningStartOffset", num(start)),
                None => step.remove("reasoningStartOffset"),
            };
            match end {
                Some(end) => step.insert("reasoningEndOffset", num(end)),
                None => step.remove("reasoningEndOffset"),
            };
        }
        self.reasoning_offset = reasoning_length;
        if changed {
            self.emit();
        }
    }

    /// `rewindReasoningOffset(offset)`.
    pub fn rewind_reasoning_offset(&mut self, offset: f64) {
        if !is_safe_integer(offset) || offset < 0.0 {
            return;
        }
        let mut changed = false;
        for step in self.steps.iter_mut().filter(|step| !is_tool(step)) {
            let start = number_at(step, "reasoningStartOffset");
            let end = number_at(step, "reasoningEndOffset");
            if start.is_some_and(|start| start >= offset) {
                step.remove("reasoningStartOffset");
                step.remove("reasoningEndOffset");
                changed = true;
            } else if end.is_some_and(|end| end > offset) {
                step.insert("reasoningEndOffset", num(offset));
                changed = true;
            }
        }
        self.reasoning_offset = offset;
        if changed {
            self.emit();
        }
    }

    /// `compactionStarted`: opens a running `compact_context` step and returns its id.
    pub fn compaction_started(&mut self) -> String {
        self.compaction_sequence += 1;
        let id = format!("pi-compaction-{}", self.compaction_sequence);
        self.tool_started(&id, "compact_context", Some(&Value::Object(Object::new())));
        self.tool_running(&id);
        id
    }

    /// `compactionFinished`: publishes only explicitly selected, bounded metrics.
    pub fn compaction_finished(
        &mut self,
        id: &str,
        status: &str,
        metrics: Option<CompactionMetrics>,
        stopped_by_user: bool,
    ) {
        let index = self.step_index.get(id).copied();
        if let (Some(index), Some(metrics), "completed") = (index, metrics, status)
            && let Some(engine) = metrics.engine
            && let Some(duration) = metrics.duration_ms
            && [duration, metrics.tokens_before, metrics.estimated_tokens_after]
                .iter()
                .all(|value| is_safe_integer(*value) && *value >= 0.0 && *value <= 1_000_000_000.0)
            && let Some(step) = self.steps.get_mut(index).filter(|step| is_tool(step))
        {
            let detail = format!(
                "{} · {}s · ~{} → {} tokens",
                compaction_engine_label(engine),
                aiden_json::js_to_fixed(duration / 1000.0, 1),
                aiden_json::js_number_to_string(metrics.tokens_before),
                aiden_json::js_number_to_string(metrics.estimated_tokens_after),
            );
            step.insert("detail", Value::from(detail));
        }
        self.tool_finished(id, status, None, stopped_by_user);
    }

    /// `setContentOffset`: keeps future activity anchored to the current visible text.
    pub fn set_content_offset(&mut self, offset: f64) {
        if is_safe_integer(offset) && offset >= 0.0 {
            self.content_offset = offset;
        }
    }

    /// `reconcileContentOffset`: re-anchors streamed activity after Pi replaces this turn's
    /// visible text. Strings are compared as UTF-16 units, as JavaScript does.
    pub fn reconcile_content_offset(
        &mut self,
        turn_start: f64,
        streamed_turn: &JsString,
        canonical_turn: &JsString,
        anchors: Option<&ContentAnchors>,
    ) {
        if !is_safe_integer(turn_start) || turn_start < 0.0 {
            return;
        }
        let streamed = streamed_turn.to_utf16();
        let canonical = canonical_turn.to_utf16();
        let streamed_len = streamed.len() as f64;
        let turn_end = turn_start + canonical.len() as f64;
        let mut prefix = 0;
        while prefix < streamed.len() && prefix < canonical.len() && streamed[prefix] == canonical[prefix] {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < streamed.len() - prefix
            && suffix < canonical.len() - prefix
            && streamed[streamed.len() - suffix - 1] == canonical[canonical.len() - suffix - 1]
        {
            suffix += 1;
        }
        let (prefix, suffix) = (prefix as f64, suffix as f64);
        let mut tool_anchors: HashMap<usize, f64> = HashMap::new();
        if let Some(anchors) = anchors {
            for (raw_id, offset) in &anchors.tool_offsets {
                if let Some(&index) = self.step_index.get(raw_id)
                    && index >= anchors.step_start
                {
                    tool_anchors.insert(index, *offset);
                }
            }
        }
        let mut changed = false;
        let mut thinking_ordinal = 0;
        for (index, step) in self.steps.iter_mut().enumerate() {
            let Some(current) = content_offset(step).filter(|offset| *offset >= turn_start) else { continue };
            let streamed_offset = (current - turn_start).min(streamed_len);
            let fallback = if streamed_offset <= prefix {
                turn_start + streamed_offset
            } else if streamed_offset >= streamed_len - suffix {
                turn_end - (streamed_len - streamed_offset)
            } else {
                turn_start + prefix
            };
            let mut canonical_anchor = None;
            if let Some(anchors) = anchors.filter(|anchors| index >= anchors.step_start) {
                if is_tool(step) {
                    canonical_anchor = tool_anchors.get(&index).copied();
                } else {
                    canonical_anchor = anchors.thinking_offsets.get(thinking_ordinal).copied();
                    thinking_ordinal += 1;
                }
            }
            let next = match (canonical_anchor, anchors) {
                (Some(anchor), Some(anchors)) => turn_end.min(turn_start + anchors.text_start + anchor),
                _ => fallback,
            };
            if current != next {
                step.insert("contentOffset", num(next));
                changed = true;
            }
        }
        self.content_offset = turn_end;
        if changed {
            self.emit();
        }
    }

    /// `rewindContentOffset`: compact-and-retry removes failed prose but keeps its activity at
    /// the retry boundary.
    pub fn rewind_content_offset(&mut self, offset: f64) {
        if !is_safe_integer(offset) || offset < 0.0 {
            return;
        }
        let mut changed = false;
        for step in &mut self.steps {
            if content_offset(step).is_some_and(|current| current > offset) {
                step.insert("contentOffset", num(offset));
                changed = true;
            }
        }
        self.content_offset = offset;
        if changed {
            self.emit();
        }
    }

    /// `publicToolCallId`: the renderer-safe `call-N` id of a raw tool call id.
    pub fn public_tool_call_id(&self, tool_call_id: &str) -> Option<String> {
        let step = self.steps.get(*self.step_index.get(tool_call_id)?)?;
        if !is_tool(step) {
            return None;
        }
        step.get("toolCallId").and_then(Value::as_str).map(str::to_owned)
    }

    /// Every projected tool call as raw provider id → renderer-safe `call-N` id: what a reply's
    /// image placements resolve through (`imagePlacements.setResolver(timeline.publicToolCallId)`).
    pub fn public_tool_call_ids(&self) -> Vec<(String, String)> {
        let mut ids = Vec::new();
        for (raw, index) in &self.step_index {
            let Some(step) = self.steps.get(*index).filter(|step| is_tool(step)) else { continue };
            let Some(public) = step.get("toolCallId").and_then(Value::as_str) else { continue };
            ids.push((raw.clone(), public.to_owned()));
        }
        ids.sort();
        ids
    }

    /// `toolAwaitingApproval`.
    pub fn tool_awaiting_approval(&mut self, tool_call_id: &str) {
        self.update_tool(tool_call_id, "awaiting_approval", false, None, false);
    }

    /// `toolRunning`.
    pub fn tool_running(&mut self, tool_call_id: &str) {
        self.update_tool(tool_call_id, "running", false, None, false);
    }

    /// `toolDetail`: bounded non-terminal detail update for a running tool step (counts only).
    pub fn tool_detail(&mut self, tool_call_id: &str, detail: &str) {
        if !self.running() {
            return;
        }
        let Some(&index) = self.step_index.get(tool_call_id) else { return };
        let live = self.steps.get(index).is_some_and(|step| is_tool(step) && !is_terminal_status(step_status(step)));
        if !live {
            return;
        }
        let timestamp = (self.now)();
        if let Some(step) = self.steps.get_mut(index) {
            step.insert("detail", Value::from(detail));
            step.insert("updatedAt", num(timestamp));
        }
        self.emit();
    }

    /// `toolFinished(toolCallId, status, resultDetails, { stoppedByUser })`. `status` is
    /// `"completed"`, `"failed"`, `"blocked"` or `"cancelled"`.
    pub fn tool_finished(
        &mut self,
        tool_call_id: &str,
        status: &str,
        result_details: Option<&Value>,
        stopped_by_user: bool,
    ) {
        self.update_tool(tool_call_id, status, true, result_details, stopped_by_user);
    }

    /// `finish(status, cancellationOrigin)`: settles open thinking, sweeps live steps, and
    /// returns the final snapshot. Only the person's Stop marks the steps this sweep cancels.
    pub fn finish(&mut self, status: &'static str, cancellation_origin: Option<&str>) -> Value {
        if self.running() {
            let timestamp = (self.now)();
            self.settle_thinking(timestamp);
            self.status = status;
            if status == "cancelled"
                && let Some(origin) = cancellation_origin
            {
                self.cancellation_origin = Some(origin.to_owned());
            }
            self.finished_at = Some(timestamp);
            let stopped_by_user = status == "cancelled" && cancellation_origin == Some("user_stop");
            for step in &mut self.steps {
                if is_tool(step) && matches!(step_status(step), "pending" | "awaiting_approval" | "running") {
                    step.insert("status", Value::from(if status == "cancelled" { "cancelled" } else { "failed" }));
                    step.insert("updatedAt", num(timestamp));
                    step.insert("finishedAt", num(timestamp));
                    if stopped_by_user {
                        step.insert("stoppedByUser", Value::Bool(true));
                    }
                }
            }
            self.emit();
        }
        self.snapshot()
    }

    /// `snapshot()`: the projector keeps every step; what it publishes stays within the step
    /// limit every reader accepts.
    pub fn snapshot(&mut self) -> Value {
        let steps = bound_steps(&self.steps, &mut self.folds);
        let mut out = Object::new();
        out.insert("version", Value::from(u32::from(GENERATION_TIMELINE_VERSION)));
        out.insert("generationId", Value::from(self.generation_id.as_str()));
        out.insert("status", Value::from(self.status));
        out.insert("startedAt", num(self.started_at));
        out.insert("steps", Value::Array(steps.into_iter().map(Value::Object).collect()));
        if let Some(origin) = &self.cancellation_origin {
            out.insert("cancellationOrigin", Value::from(origin.as_str()));
        }
        if let Some(finished) = self.finished_at {
            out.insert("finishedAt", num(finished));
        }
        Value::Object(out)
    }

    fn settle_thinking(&mut self, timestamp: f64) {
        let Some(open) = self.open_thinking.take() else { return };
        let reasoning_offset = self.reasoning_offset;
        let Some(step) = self.steps.get_mut(open.index).filter(|step| !is_tool(step)) else { return };
        let duration = number_at(step, "durationMs").unwrap_or(0.0) + (timestamp - open.started_at).max(0.0);
        step.insert("durationMs", num(duration));
        step.insert("updatedAt", num(timestamp));
        step.insert("finishedAt", num(timestamp));
        if step.contains_key("reasoningStartOffset") {
            step.insert("reasoningEndOffset", num(reasoning_offset));
        }
    }

    fn update_tool(
        &mut self,
        tool_call_id: &str,
        status: &str,
        terminal: bool,
        result_details: Option<&Value>,
        stopped_by_user: bool,
    ) {
        if !self.running() {
            return;
        }
        let Some(&index) = self.step_index.get(tool_call_id) else { return };
        let Some(current) = self.steps.get(index).filter(|step| is_tool(step)).map(|step| step_status(step).to_owned())
        else {
            return;
        };
        if is_terminal_status(&current) {
            return;
        }
        // Pi emits many tool_execution_update ticks while a tool runs; republishing on each
        // would copy the whole step list without changing anything the feed can show.
        if !terminal && current == status {
            return;
        }
        let timestamp = (self.now)();
        let recaps = &self.recaps;
        let Some(step) = self.steps.get_mut(index) else { return };
        step.insert("status", Value::from(status));
        step.insert("updatedAt", num(timestamp));
        if terminal {
            step.insert("finishedAt", num(timestamp));
            let name = tool_name(step).to_owned();
            if status == "completed" {
                let line_changes = safe_line_changes(&name, result_details);
                if let Some(changes) = &line_changes {
                    step.insert("lineChanges", changes.clone());
                    let produced = result_details.and_then(|details| field(details, "producedFile"));
                    if let Some(file) = parse_produced_file(produced, &name) {
                        step.insert("producedFile", file);
                    }
                }
                if name == "form_fill"
                    && let Some(outcome) = safe_form_fill_outcome(result_details)
                {
                    step.insert("detail", Value::from(outcome));
                }
                if name == ASK_USER_QUESTION_TOOL_NAME
                    && let Some(questionnaire) = result_details.and_then(|details| recaps.questionnaire(details))
                {
                    step.insert("questionnaire", questionnaire);
                }
                if name == WEB_FETCH_TOOL_NAME
                    && let Some(extraction) = result_details.and_then(|details| recaps.extraction(details))
                {
                    step.insert("extraction", extraction);
                }
                if name == CHECK_BACK_TOOL_NAME
                    && let Some(fire_at) = result_details
                        .and_then(|details| field(details, "checkBack"))
                        .and_then(|check_back| field(check_back, "fireAt"))
                        .and_then(Value::as_f64)
                        .filter(|fire_at| fire_at.is_finite())
                    && let Some(when) = recaps.check_back_when(fire_at, timestamp)
                {
                    step.insert("detail", Value::from(when));
                }
                if name == BROWSER_RECORDING_STOP_TOOL_NAME
                    && let Some(recording) =
                        parse_browser_recording_recap(result_details.and_then(|details| field(details, "recording")))
                {
                    step.insert("recording", recording);
                }
            } else {
                if let Some(issue) = safe_tool_issue(result_details) {
                    step.insert("detail", Value::from(issue));
                }
                if status == "cancelled" && stopped_by_user {
                    step.insert("stoppedByUser", Value::Bool(true));
                }
            }
        }
        self.emit();
    }

    fn emit(&mut self) {
        let snapshot = self.snapshot();
        (self.publish)(&snapshot);
    }
}
