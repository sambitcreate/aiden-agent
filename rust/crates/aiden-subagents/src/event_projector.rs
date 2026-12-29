//! Monotonic subagent lifecycle event projector (`subagent-event-projector.ts`).
//!
//! Projects child agent lifecycle callbacks into renderer-safe `SubagentRunSnapshotV1` (and
//! optional V2 control/attention projections) while enforcing:
//! - closed, privacy-safe activity classes and bounded milestone enums;
//! - zero durable writes for live context usage updates;
//! - hard durable-write caps on turn/usage/tool telemetry;
//! - withholding raw streamed text across chunk boundaries until terminal sanitization;
//! - strict monotonic timestamps, revisions, and `projection_notices`;
//! - control-snapshot fencing so a newer `stopped` snapshot blocks all late telemetry/finish.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::safe_text::{
    SanitizedSnapshotText, collapse_subagent_text_to_single_line, is_safe_subagent_identifier,
    normalize_subagent_model_text, sanitize_subagent_snapshot_text, sanitize_subagent_snapshot_text_with_facts,
};
use crate::wire::{
    MAX_SUBAGENT_ACTIVITY_CHARS, MAX_SUBAGENT_ERROR_CHARS, MAX_SUBAGENT_LABEL_CHARS, MAX_SUBAGENT_LATEST_TEXT_CHARS,
    MAX_SUBAGENT_MILESTONES, MAX_SUBAGENT_TASK_PREVIEW_CHARS, MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS,
    MAX_SUBAGENT_WARNING_CHARS, MAX_SUBAGENT_WARNINGS, SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY,
    SUBAGENT_RUN_SNAPSHOT_VERSION, SubagentMessageReferenceV1, SubagentMilestoneKind, SubagentModelSelectionSource,
    SubagentProjectionNoticeKind, SubagentRole, SubagentRunSnapshotV1, SubagentRunSnapshotV2, SubagentRunState,
    SubagentRunStateV2, parse_subagent_run_snapshot_v1, project_subagent_run_snapshot_to_v1,
    subagent_message_reference,
};

pub const MAX_SUBAGENT_TELEMETRY_WRITES_PER_RUN: usize = 32;
pub const SUBAGENT_REPORT_TRUNCATED_MARKER: &str = "\n\n... [report truncated]";
pub const SUBAGENT_TASK_PREVIEW_TRUNCATED_MARKER: &str = "... [task preview truncated]";

/// Live context window usage emitted separately without bumping revision or writing to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSubagentContextUsage {
    pub run_id: String,
    pub context_tokens: u64,
    pub context_window: u64,
    pub percent: u8,
}

/// Initialization input for registering a new child run in `SubagentEventProjector`.
#[derive(Debug, Clone)]
pub struct RegisterSubagentRunInput {
    pub run_id: String,
    pub group_id: String,
    pub generation_id: String,
    pub child_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub role: SubagentRole,
    pub label: String,
    pub task: String,
    pub model_id: String,
    pub model_selection_source: Option<SubagentModelSelectionSource>,
    pub context_window: Option<u64>,
}

/// The resolved child model passed to [`SubagentEventProjector::register_with_model`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterSubagentRunModel {
    pub provider_id: String,
    pub thinking_level: String,
}

/// Terminal finish input for a child run.
#[derive(Debug, Clone)]
pub struct FinishSubagentRunInput {
    pub run_id: String,
    pub state: SubagentRunState,
    pub report: Option<String>,
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub turns: Option<u32>,
    pub tools: Option<u32>,
    pub tokens: Option<u64>,
    pub report_truncated: bool,
}

/// Async persistence callback for `SubagentEventProjector`.
pub type PersistSnapshotFn =
    Arc<dyn Fn(SubagentRunSnapshotV1) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// Options for `SubagentEventProjector`.
pub struct SubagentEventProjectorOptions {
    pub generation_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub persist: Option<PersistSnapshotFn>,
    pub publish: Option<Arc<dyn Fn(Vec<SubagentRunSnapshotV1>) + Send + Sync>>,
    pub publish_context_usage: Option<Arc<dyn Fn(LiveSubagentContextUsage) + Send + Sync>>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

struct RunEntry {
    snapshot: SubagentRunSnapshotV1,
    telemetry_writes: usize,
    context_window: Option<u64>,
    control_fenced: bool,
    buffered_text: String,
}

struct ProjectorState {
    generation_id: String,
    chat_id: String,
    workspace_id: String,
    order: Vec<String>,
    runs: HashMap<String, RunEntry>,
    pending_writes: Vec<tokio::task::JoinHandle<Result<(), String>>>,
    finish_error: Option<String>,
}

/// Maps a child tool name to a closed, renderer-safe activity label and optional milestone kind.
pub fn closed_activity_for_tool(tool_name: &str) -> (&'static str, Option<SubagentMilestoneKind>) {
    match tool_name {
        "read_file" | "read" => ("Reading files", Some(SubagentMilestoneKind::Reading)),
        "list_dir" | "ls" => ("Listing files", Some(SubagentMilestoneKind::Listing)),
        "glob" | "find_files" => ("Matching files", Some(SubagentMilestoneKind::Matching)),
        "grep" | "search_files" => ("Searching files", Some(SubagentMilestoneKind::Searching)),
        "write_file" | "write" | "edit_file" | "edit" => {
            ("Preparing a workspace update", Some(SubagentMilestoneKind::Inspecting))
        }
        "run_command" | "bash" | "shell" => ("Preparing a command", Some(SubagentMilestoneKind::Inspecting)),
        "web_search" | "web_fetch" | "browse" => ("Using public-web access", Some(SubagentMilestoneKind::Inspecting)),
        "subagent" => ("Preparing a delegation", Some(SubagentMilestoneKind::Inspecting)),
        "contact_supervisor" => ("Contacting supervisor", Some(SubagentMilestoneKind::Inspecting)),
        "submit_result" => ("Submitting structured result", Some(SubagentMilestoneKind::Inspecting)),
        name if name.starts_with("mcp_") || name.contains("__") => {
            ("Preparing connector access", Some(SubagentMilestoneKind::Inspecting))
        }
        _ => ("Preparing a tool", Some(SubagentMilestoneKind::Inspecting)),
    }
}

/// The task as a run's snapshot shows it (`taskPreview`); its launch manifest stores the same text.
#[must_use]
pub fn subagent_task_preview(task: &str) -> String {
    sanitize_task_preview(task).0
}

/// Main filters the text as the model wrote it and only then removes the colors and other control characters
/// (`main/services/subagents/subagent-event-projector.ts:88`): one of them beside a value can hide the text.
fn sanitize_model_text(value: &str) -> SanitizedSnapshotText {
    let text = normalize_subagent_model_text(&sanitize_subagent_snapshot_text(value));
    let redacted = text != normalize_subagent_model_text(value);
    SanitizedSnapshotText { text, redacted }
}

fn sanitize_task_preview(value: &str) -> (String, bool, bool) {
    let first = sanitize_model_text(value);
    let collapsed = collapse_subagent_text_to_single_line(&first.text);
    let sanitized = sanitize_subagent_snapshot_text_with_facts(&collapsed);
    let collapsed = collapse_subagent_text_to_single_line(&sanitized.text);
    let (bounded, was_truncated) = if collapsed.chars().count() > MAX_SUBAGENT_TASK_PREVIEW_CHARS {
        let max_body =
            MAX_SUBAGENT_TASK_PREVIEW_CHARS.saturating_sub(SUBAGENT_TASK_PREVIEW_TRUNCATED_MARKER.chars().count() + 1);
        let prefix: String = collapsed.chars().take(max_body).collect();
        (format!("{} {SUBAGENT_TASK_PREVIEW_TRUNCATED_MARKER}", prefix.trim_end()), true)
    } else {
        (collapsed, false)
    };
    let resanitized = sanitize_subagent_snapshot_text(&bounded);
    let final_text = collapse_subagent_text_to_single_line(&resanitized);
    let (final_text, extra_cut) = truncate_chars(&final_text, MAX_SUBAGENT_TASK_PREVIEW_CHARS);
    let redacted = first.redacted || sanitized.redacted || resanitized != bounded;
    if final_text.is_empty() {
        ("Subagent task".to_owned(), redacted, was_truncated || extra_cut)
    } else {
        (final_text, redacted, was_truncated || extra_cut)
    }
}

fn sanitize_latest_text(value: &str) -> (Option<String>, bool) {
    if normalize_subagent_model_text(value).trim().is_empty() {
        return (None, false);
    }
    let first = sanitize_model_text(value);
    let (bounded, _) = truncate_chars(&first.text, MAX_SUBAGENT_LATEST_TEXT_CHARS);
    let resanitized = sanitize_subagent_snapshot_text(&bounded);
    let (final_safe, _) = truncate_chars(&resanitized, MAX_SUBAGENT_LATEST_TEXT_CHARS);
    let redacted = first.redacted || resanitized != bounded;
    if final_safe.trim().is_empty() { (None, redacted) } else { (Some(final_safe), redacted) }
}

fn truncate_chars(value: &str, max_chars: usize) -> (String, bool) {
    if value.chars().count() <= max_chars {
        return (value.to_owned(), false);
    }
    let truncated: String = value.chars().take(max_chars).collect();
    (truncated, true)
}

fn sanitize_single_line_bounded(value: &str, max_chars: usize, fallback: &str) -> (String, bool, bool) {
    let first = sanitize_model_text(value);
    let sanitized = sanitize_subagent_snapshot_text_with_facts(&collapse_subagent_text_to_single_line(&first.text));
    let collapsed = collapse_subagent_text_to_single_line(&sanitized.text);
    let (bounded, was_truncated) = truncate_chars(&collapsed, max_chars);
    // Re-sanitize after cutting in case a truncation boundary formed a new sensitive token.
    let resanitized = sanitize_subagent_snapshot_text(&bounded);
    let final_text = collapse_subagent_text_to_single_line(&resanitized);
    let (final_text, extra_cut) = truncate_chars(&final_text, max_chars);
    let redacted = first.redacted || sanitized.redacted || resanitized != bounded;
    if final_text.is_empty() {
        (fallback.to_owned(), redacted, was_truncated || extra_cut)
    } else {
        (final_text, redacted, was_truncated || extra_cut)
    }
}

fn sanitize_terminal_markdown(value: &str) -> (Option<String>, bool, bool) {
    if normalize_subagent_model_text(value).trim().is_empty() {
        return (None, false, false);
    }
    let first = sanitize_model_text(value);
    let max_body =
        MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS.saturating_sub(SUBAGENT_REPORT_TRUNCATED_MARKER.chars().count());
    let (body, truncated) = if first.text.chars().count() > MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS {
        let cut: String = first.text.chars().take(max_body).collect();
        (cut, true)
    } else {
        (first.text.clone(), false)
    };
    let resanitized = sanitize_subagent_snapshot_text(&body);
    let final_md = if truncated {
        format!("{}{SUBAGENT_REPORT_TRUNCATED_MARKER}", resanitized.trim_end())
    } else {
        resanitized.clone()
    };
    let final_safe = sanitize_subagent_snapshot_text(&final_md);
    let (final_safe, extra_cut) = truncate_chars(&final_safe, MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS);
    let redacted = first.redacted || resanitized != body || final_safe != final_md;
    if final_safe.trim().is_empty() {
        (None, redacted, truncated || extra_cut)
    } else {
        (Some(final_safe), redacted, truncated || extra_cut)
    }
}

/// Monotonic subagent event projector (`SubagentEventProjector`).
pub struct SubagentEventProjector {
    state: Mutex<ProjectorState>,
    persist: Option<PersistSnapshotFn>,
    publish: Option<Arc<dyn Fn(Vec<SubagentRunSnapshotV1>) + Send + Sync>>,
    publish_context_usage: Option<Arc<dyn Fn(LiveSubagentContextUsage) + Send + Sync>>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl SubagentEventProjector {
    pub fn new(options: SubagentEventProjectorOptions) -> Self {
        let now =
            options.now.unwrap_or_else(|| Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())));
        Self {
            state: Mutex::new(ProjectorState {
                generation_id: options.generation_id,
                chat_id: options.chat_id,
                workspace_id: options.workspace_id,
                order: Vec::new(),
                runs: HashMap::new(),
                pending_writes: Vec::new(),
                finish_error: None,
            }),
            persist: options.persist,
            publish: options.publish,
            publish_context_usage: options.publish_context_usage,
            now,
        }
    }

    fn current_time(&self) -> i64 {
        (self.now)().max(0)
    }

    fn emit_and_persist(&self, st: &mut ProjectorState, snapshot: &SubagentRunSnapshotV1, do_persist: bool) {
        if let Some(ref pub_cb) = self.publish {
            let list: Vec<SubagentRunSnapshotV1> =
                st.order.iter().filter_map(|id| st.runs.get(id).map(|e| e.snapshot.clone())).collect();
            pub_cb(list);
        }
        if do_persist && let Some(ref persist) = self.persist {
            let fut = persist(snapshot.clone());
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let task = handle.spawn(fut);
                st.pending_writes.push(task);
            }
        }
    }

    /// Registers a newly queued run and persists revision 1.
    pub fn register(&self, input: RegisterSubagentRunInput) -> Result<SubagentRunSnapshotV1, String> {
        self.register_with_model(input, None)
    }

    /// [`Self::register`] with the resolved child model (TS `register(request, model)`): the
    /// revision-1 queued snapshot already carries `providerId` and `thinkingLevel`, which the
    /// renderer's identity fence then holds fixed for the run's lifetime.
    pub fn register_with_model(
        &self,
        input: RegisterSubagentRunInput,
        model: Option<RegisterSubagentRunModel>,
    ) -> Result<SubagentRunSnapshotV1, String> {
        if !is_safe_subagent_identifier(&input.run_id)
            || !is_safe_subagent_identifier(&input.group_id)
            || !is_safe_subagent_identifier(&input.generation_id)
            || !is_safe_subagent_identifier(&input.child_id)
            || !is_safe_subagent_identifier(&input.chat_id)
            || !is_safe_subagent_identifier(&input.workspace_id)
        {
            return Err("Invalid subagent run registration identifiers.".to_owned());
        }
        let now = self.current_time();
        let (label, label_redacted, _) =
            sanitize_single_line_bounded(&input.label, MAX_SUBAGENT_LABEL_CHARS, "Subagent task");
        let (task_preview, task_redacted, task_truncated) = sanitize_task_preview(&input.task);
        let (model_id, model_redacted, _) = sanitize_single_line_bounded(&input.model_id, 160, "Unknown model");
        let provider = model.as_ref().map(|m| sanitize_single_line_bounded(&m.provider_id, 160, "Unknown provider"));
        let provider_redacted = provider.as_ref().is_some_and(|(_, redacted, _)| *redacted);
        let mut notices = Vec::new();
        if task_truncated {
            notices.push(SubagentProjectionNoticeKind::TaskTruncated);
        }
        if label_redacted || task_redacted || model_redacted || provider_redacted {
            notices.push(SubagentProjectionNoticeKind::DisplayFiltered);
        }
        let snapshot = SubagentRunSnapshotV1 {
            version: SUBAGENT_RUN_SNAPSHOT_VERSION,
            run_id: input.run_id.clone(),
            group_id: input.group_id,
            generation_id: input.generation_id,
            child_id: input.child_id,
            chat_id: input.chat_id,
            workspace_id: input.workspace_id,
            revision: 1,
            role: input.role,
            label,
            task_preview,
            state: SubagentRunState::Queued,
            started_at: now,
            updated_at: now,
            finished_at: None,
            model_id,
            thinking_level: model.as_ref().map(|m| m.thinking_level.clone()),
            provider_id: provider.map(|(text, _, _)| text),
            model_selection: input.model_selection_source,
            turns: 0,
            tools: 0,
            tokens: 0,
            activity: Some("Queued".to_owned()),
            latest_text: None,
            milestones: None,
            terminal_markdown: None,
            error: None,
            warnings: Vec::new(),
            projection_notices: (!notices.is_empty()).then_some(notices),
        };
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.order.push(input.run_id.clone());
        st.runs.insert(
            input.run_id,
            RunEntry {
                snapshot: snapshot.clone(),
                telemetry_writes: 0,
                context_window: input.context_window,
                control_fenced: false,
                buffered_text: String::new(),
            },
        );
        self.emit_and_persist(&mut st, &snapshot, true);
        Ok(snapshot)
    }

    pub fn mark_starting(&self, run_id: &str) -> Option<SubagentRunSnapshotV1> {
        let now = self.current_time();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.runs.get_mut(run_id)?;
        if entry.control_fenced || entry.snapshot.state.is_terminal() {
            return None;
        }
        if entry.snapshot.state != SubagentRunState::Queued {
            return Some(entry.snapshot.clone());
        }
        entry.snapshot.revision += 1;
        entry.snapshot.state = SubagentRunState::Starting;
        entry.snapshot.updated_at = entry.snapshot.updated_at.max(now);
        entry.snapshot.activity = Some("Starting".to_owned());
        let snap = entry.snapshot.clone();
        self.emit_and_persist(&mut st, &snap, true);
        Some(snap)
    }

    pub fn mark_running(&self, run_id: &str) -> Option<SubagentRunSnapshotV1> {
        let now = self.current_time();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.runs.get_mut(run_id)?;
        if entry.control_fenced || entry.snapshot.state.is_terminal() {
            return None;
        }
        if entry.snapshot.state == SubagentRunState::Running {
            return Some(entry.snapshot.clone());
        }
        entry.snapshot.revision += 1;
        entry.snapshot.state = SubagentRunState::Running;
        entry.snapshot.updated_at = entry.snapshot.updated_at.max(now);
        entry.snapshot.activity = Some("Working".to_owned());
        let snap = entry.snapshot.clone();
        self.emit_and_persist(&mut st, &snap, true);
        Some(snap)
    }

    /// Records streamed text chunks internally without exposing unsanitized fragments across
    /// stream boundaries; only publishes the closed `"Composing response"` activity on transition.
    pub fn record_text_delta(&self, run_id: &str, delta: &str) -> Option<SubagentRunSnapshotV1> {
        let now = self.current_time();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.runs.get_mut(run_id)?;
        if entry.control_fenced || entry.snapshot.state.is_terminal() {
            return None;
        }
        entry.buffered_text.push_str(delta);
        let already_composing = entry.snapshot.state == SubagentRunState::Running
            && entry.snapshot.activity.as_deref() == Some("Composing response");
        if already_composing {
            return None;
        }
        entry.snapshot.revision += 1;
        entry.snapshot.state = SubagentRunState::Running;
        entry.snapshot.updated_at = entry.snapshot.updated_at.max(now);
        entry.snapshot.activity = Some("Composing response".to_owned());
        push_milestone(&mut entry.snapshot, SubagentMilestoneKind::Composing);
        let do_persist = entry.telemetry_writes < MAX_SUBAGENT_TELEMETRY_WRITES_PER_RUN;
        if do_persist {
            entry.telemetry_writes += 1;
        }
        let snap = entry.snapshot.clone();
        self.emit_and_persist(&mut st, &snap, do_persist);
        Some(snap)
    }

    /// Records a tool call using closed activity classes and bounded milestone enums.
    pub fn record_tool_start(&self, run_id: &str, tool_name: &str) -> Option<SubagentRunSnapshotV1> {
        let now = self.current_time();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.runs.get_mut(run_id)?;
        if entry.control_fenced || entry.snapshot.state.is_terminal() {
            return None;
        }
        let (activity, milestone) = closed_activity_for_tool(tool_name);
        entry.snapshot.revision += 1;
        entry.snapshot.state = SubagentRunState::Running;
        entry.snapshot.updated_at = entry.snapshot.updated_at.max(now);
        entry.snapshot.tools += 1;
        entry.snapshot.activity = Some(activity.to_owned());
        if let Some(m) = milestone {
            push_milestone(&mut entry.snapshot, m);
        }
        let do_persist = entry.telemetry_writes < MAX_SUBAGENT_TELEMETRY_WRITES_PER_RUN;
        if do_persist {
            entry.telemetry_writes += 1;
        }
        let snap = entry.snapshot.clone();
        self.emit_and_persist(&mut st, &snap, do_persist);
        Some(snap)
    }

    /// Records turn/usage counters respecting the per-run durable telemetry write bound.
    pub fn record_turn_usage(
        &self,
        run_id: &str,
        turns_delta: u32,
        tokens_delta: u64,
    ) -> Option<SubagentRunSnapshotV1> {
        let now = self.current_time();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.runs.get_mut(run_id)?;
        if entry.control_fenced || entry.snapshot.state.is_terminal() {
            return None;
        }
        entry.snapshot.turns = entry.snapshot.turns.saturating_add(turns_delta);
        entry.snapshot.tokens = entry.snapshot.tokens.saturating_add(tokens_delta);
        entry.snapshot.updated_at = entry.snapshot.updated_at.max(now);
        if entry.telemetry_writes < MAX_SUBAGENT_TELEMETRY_WRITES_PER_RUN {
            entry.snapshot.revision += 1;
            entry.telemetry_writes += 1;
            let snap = entry.snapshot.clone();
            self.emit_and_persist(&mut st, &snap, true);
            return Some(snap);
        }
        Some(entry.snapshot.clone())
    }

    /// Emits live context usage without incrementing snapshot revision or performing durable writes.
    pub fn record_live_context_usage(&self, run_id: &str, context_tokens: u64) {
        if context_tokens == 0 {
            return;
        }
        let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = st.runs.get(run_id) else {
            return;
        };
        if entry.control_fenced || entry.snapshot.state.is_terminal() {
            return;
        }
        let Some(window) = entry.context_window.filter(|&w| w > 0) else {
            return;
        };
        if let Some(ref cb) = self.publish_context_usage {
            let pct = ((context_tokens.saturating_mul(100)) / window).min(100) as u8;
            let payload = LiveSubagentContextUsage {
                run_id: run_id.to_owned(),
                context_tokens,
                context_window: window,
                percent: pct,
            };
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(payload))));
        }
    }

    /// TS `usage(runId, message)`: one child response's reported total. Publishes the live
    /// context reading (latest, not a sum), accrues the cumulative `tokens` on the snapshot and
    /// bumps its revision in memory only (TS `update(..., durable = false)`: no durable write and
    /// no snapshot emission). A finished run ignores it.
    pub fn usage(&self, run_id: &str, total_tokens: u64) {
        self.record_live_context_usage(run_id, total_tokens);
        let now = self.current_time();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = st.runs.get_mut(run_id) else {
            return;
        };
        if entry.control_fenced || entry.snapshot.state.is_terminal() || entry.snapshot.finished_at.is_some() {
            return;
        }
        entry.snapshot.tokens = entry.snapshot.tokens.saturating_add(total_tokens);
        entry.snapshot.revision += 1;
        entry.snapshot.updated_at = entry.snapshot.updated_at.max(now);
    }

    /// TS `activityUpdated(runId, activity)`: a non-blocking `contact_supervisor` progress update
    /// shows as the running run's activity (not a durable milestone).
    pub fn activity_updated(&self, run_id: &str, activity: &str) -> Option<SubagentRunSnapshotV1> {
        let now = self.current_time();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.runs.get_mut(run_id)?;
        if entry.control_fenced
            || entry.snapshot.finished_at.is_some()
            || entry.snapshot.state != SubagentRunState::Running
        {
            return None;
        }
        let safe_activity = crate::wire::subagent_pending_question_activity(Some(activity));
        if entry.snapshot.activity.as_deref() == Some(safe_activity.as_str()) {
            return None;
        }
        entry.snapshot.revision += 1;
        entry.snapshot.updated_at = entry.snapshot.updated_at.max(now);
        entry.snapshot.activity = Some(safe_activity);
        let snap = entry.snapshot.clone();
        self.emit_and_persist(&mut st, &snap, false);
        Some(snap)
    }

    /// TS `verifying(runId, activity = "Verifying acceptance checks")`: an unfinished run's
    /// activity shows the acceptance gate at work.
    pub fn verifying(&self, run_id: &str, activity: Option<&str>) -> Option<SubagentRunSnapshotV1> {
        const VERIFYING: &str = "Verifying acceptance checks";
        let now = self.current_time();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.runs.get_mut(run_id)?;
        if entry.control_fenced || entry.snapshot.finished_at.is_some() {
            return None;
        }
        let (safe_activity, _, _) =
            sanitize_single_line_bounded(activity.unwrap_or(VERIFYING), MAX_SUBAGENT_ACTIVITY_CHARS, VERIFYING);
        entry.snapshot.revision += 1;
        entry.snapshot.updated_at = entry.snapshot.updated_at.max(now);
        entry.snapshot.activity = Some(safe_activity);
        let snap = entry.snapshot.clone();
        self.emit_and_persist(&mut st, &snap, true);
        Some(snap)
    }

    /// Marks an active run as needing user/supervisor attention with a closed safe activity string.
    pub fn needs_attention(&self, run_id: &str, activity: Option<&str>) -> Option<SubagentRunSnapshotV1> {
        let now = self.current_time();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.runs.get_mut(run_id)?;
        if entry.control_fenced || entry.snapshot.state.is_terminal() {
            return None;
        }
        let (safe_activity, _, _) = sanitize_single_line_bounded(
            activity.unwrap_or(SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY),
            MAX_SUBAGENT_ACTIVITY_CHARS,
            SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY,
        );
        entry.snapshot.revision += 1;
        entry.snapshot.state = SubagentRunState::Running;
        entry.snapshot.updated_at = entry.snapshot.updated_at.max(now);
        entry.snapshot.activity = Some(safe_activity);
        let snap = entry.snapshot.clone();
        self.emit_and_persist(&mut st, &snap, true);
        Some(snap)
    }

    /// Resumes an active run after attention has been resolved.
    pub fn resumed_from_attention(&self, run_id: &str) -> Option<SubagentRunSnapshotV1> {
        self.resumed_from_attention_with_activity(run_id, None)
    }

    /// Resumes an active run after attention has been resolved, with an optional activity label.
    pub fn resumed_from_attention_with_activity(
        &self,
        run_id: &str,
        activity: Option<&str>,
    ) -> Option<SubagentRunSnapshotV1> {
        let now = self.current_time();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.runs.get_mut(run_id)?;
        if entry.control_fenced || entry.snapshot.state.is_terminal() {
            return None;
        }
        let (safe_activity, _, _) =
            sanitize_single_line_bounded(activity.unwrap_or("Working"), MAX_SUBAGENT_ACTIVITY_CHARS, "Working");
        entry.snapshot.revision += 1;
        entry.snapshot.state = SubagentRunState::Running;
        entry.snapshot.updated_at = entry.snapshot.updated_at.max(now);
        entry.snapshot.activity = Some(safe_activity);
        let snap = entry.snapshot.clone();
        self.emit_and_persist(&mut st, &snap, true);
        Some(snap)
    }

    /// Applies a control-plane stop snapshot (V2 `stopped`), fencing all late telemetry & finish
    /// callbacks. Rejects stale, non-stop, foreign, or post-terminal transitions.
    pub fn apply_control_snapshot(&self, control: &SubagentRunSnapshotV2) -> bool {
        if control.state != SubagentRunStateV2::Stopped {
            return false;
        }
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if control.generation_id != st.generation_id
            || control.chat_id != st.chat_id
            || control.workspace_id != st.workspace_id
        {
            return false;
        }
        let Some(entry) = st.runs.get_mut(&control.run_id) else {
            return false;
        };
        if entry.snapshot.state.is_terminal() || control.revision <= entry.snapshot.revision {
            return false;
        }
        if control.child_id != entry.snapshot.child_id
            || control.group_id != entry.snapshot.group_id
            || control.started_at != entry.snapshot.started_at
        {
            return false;
        }
        let mut projected = project_subagent_run_snapshot_to_v1(control);
        projected.updated_at = projected.updated_at.max(entry.snapshot.updated_at);
        if let Some(fin) = projected.finished_at {
            projected.finished_at = Some(fin.max(entry.snapshot.started_at).min(projected.updated_at));
        }
        entry.snapshot = projected.clone();
        entry.control_fenced = true;
        self.emit_and_persist(&mut st, &projected, false);
        true
    }

    /// Configures a synthetic finish error (used to test fail-closed terminal projection).
    pub fn set_finish_error(&self, err: Option<String>) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).finish_error = err;
    }

    /// Sets provider and thinking-level metadata on an already registered run snapshot.
    pub fn set_run_model_meta(
        &self,
        run_id: &str,
        provider_id: Option<String>,
        thinking_level: Option<String>,
        model_selection: Option<SubagentModelSelectionSource>,
    ) {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = st.runs.get_mut(run_id) {
            entry.snapshot.provider_id = provider_id;
            entry.snapshot.thinking_level = thinking_level;
            if model_selection.is_some() {
                entry.snapshot.model_selection = model_selection;
            }
        }
    }

    /// Fallible variant of [`finish`] that returns `Err` when projection fails.
    pub fn finish_result(&self, input: FinishSubagentRunInput) -> Result<Option<SubagentRunSnapshotV1>, String> {
        {
            let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(ref err) = st.finish_error {
                return Err(err.clone());
            }
        }
        Ok(self.finish(input))
    }

    /// Settles a run into its terminal snapshot (preserving partial report & separate warnings for
    /// stopped/interrupted helpers, sanitizing terminal markdown, and updating `projection_notices`).
    pub fn finish(&self, input: FinishSubagentRunInput) -> Option<SubagentRunSnapshotV1> {
        if !input.state.is_terminal() {
            return None;
        }
        let now = self.current_time();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.runs.get_mut(&input.run_id)?;
        if entry.control_fenced || entry.snapshot.state.is_terminal() {
            return None;
        }
        let finished_at = entry.snapshot.updated_at.max(now);
        entry.snapshot.revision += 1;
        entry.snapshot.state = input.state;
        entry.snapshot.updated_at = finished_at;
        entry.snapshot.finished_at = Some(finished_at);
        if let Some(turns) = input.turns {
            entry.snapshot.turns = entry.snapshot.turns.max(turns);
        }
        if let Some(tools) = input.tools {
            entry.snapshot.tools = entry.snapshot.tools.max(tools);
        }
        if let Some(tokens) = input.tokens {
            entry.snapshot.tokens = entry.snapshot.tokens.max(tokens);
        }
        entry.snapshot.activity = Some(match input.state {
            SubagentRunState::Completed => "Completed".to_owned(),
            SubagentRunState::Failed => "Failed".to_owned(),
            SubagentRunState::TimedOut => "Timed out".to_owned(),
            SubagentRunState::Interrupted => "Stopped".to_owned(),
            _ => "Finished".to_owned(),
        });

        let mut notices: HashSet<SubagentProjectionNoticeKind> =
            entry.snapshot.projection_notices.clone().unwrap_or_default().into_iter().collect();

        let report_source = input
            .report
            .as_deref()
            .or_else(|| (!entry.buffered_text.is_empty()).then_some(entry.buffered_text.as_str()));
        if let Some(raw_report) = report_source {
            let (md, redacted, cut) = sanitize_terminal_markdown(raw_report);
            if md.is_some() {
                entry.snapshot.terminal_markdown = md;
                let (lt, lt_redacted) = sanitize_latest_text(raw_report);
                entry.snapshot.latest_text = lt;
                if lt_redacted {
                    notices.insert(SubagentProjectionNoticeKind::DisplayFiltered);
                }
            } else if input.state == SubagentRunState::Completed {
                entry.snapshot.terminal_markdown = Some("[No textual result.]".to_owned());
                entry.snapshot.latest_text = None;
            }
            if redacted {
                notices.insert(SubagentProjectionNoticeKind::DisplayFiltered);
            }
            if (cut || input.report_truncated) && entry.snapshot.terminal_markdown.is_some() {
                notices.insert(SubagentProjectionNoticeKind::ReportTruncated);
            }
        } else if input.state == SubagentRunState::Completed {
            entry.snapshot.terminal_markdown = Some("[No textual result.]".to_owned());
            entry.snapshot.latest_text = None;
        }

        let mut warnings = Vec::new();
        for w in input.warnings.into_iter().take(MAX_SUBAGENT_WARNINGS) {
            let (safe_w, redacted, _) =
                sanitize_single_line_bounded(&w, MAX_SUBAGENT_WARNING_CHARS, "Warning recorded.");
            if redacted {
                notices.insert(SubagentProjectionNoticeKind::DisplayFiltered);
            }
            warnings.push(safe_w);
        }

        if let Some(raw_err) = input.error.as_deref() {
            let (safe_err, redacted, _) =
                sanitize_single_line_bounded(raw_err, MAX_SUBAGENT_ERROR_CHARS, "Subagent failed.");
            entry.snapshot.error = Some(safe_err);
            if redacted {
                notices.insert(SubagentProjectionNoticeKind::DisplayFiltered);
            }
        } else if input.state == SubagentRunState::Failed
            && let Some(first_w) = warnings.first()
        {
            entry.snapshot.error = Some(first_w.clone());
        }

        entry.snapshot.warnings = warnings;

        if !notices.is_empty() {
            let mut ordered = Vec::new();
            for kind in [
                SubagentProjectionNoticeKind::TaskTruncated,
                SubagentProjectionNoticeKind::ReportTruncated,
                SubagentProjectionNoticeKind::DisplayFiltered,
            ] {
                if notices.contains(&kind) {
                    ordered.push(kind);
                }
            }
            entry.snapshot.projection_notices = Some(ordered);
        }

        // Verify the final snapshot passes the strict wire parser.
        let encoded = serde_json::to_value(&entry.snapshot).ok()?;
        let verified = parse_subagent_run_snapshot_v1(&encoded)?;
        entry.snapshot = verified.clone();
        self.emit_and_persist(&mut st, &verified, true);
        Some(verified)
    }

    pub fn get(&self, run_id: &str) -> Option<SubagentRunSnapshotV1> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .runs
            .get(run_id)
            .map(|e| e.snapshot.clone())
    }

    pub fn snapshots(&self) -> Vec<SubagentRunSnapshotV1> {
        let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.order.iter().filter_map(|id| st.runs.get(id).map(|e| e.snapshot.clone())).collect()
    }

    /// Builds the bounded terminal assistant message reference (`SubagentMessageReferenceV1`).
    pub fn message_reference(&self) -> Option<SubagentMessageReferenceV1> {
        let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let list: Vec<SubagentRunSnapshotV1> =
            st.order.iter().filter_map(|id| st.runs.get(id).map(|e| e.snapshot.clone())).collect();
        subagent_message_reference(&st.generation_id, &list)
    }

    /// Waits for all queued async persistence callbacks to finish, returning the first error if any.
    pub async fn flush_result(&self) -> Result<(), String> {
        let mut first_err: Option<String> = None;
        loop {
            let handles = {
                let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                std::mem::take(&mut st.pending_writes)
            };
            if handles.is_empty() {
                break;
            }
            for h in handles {
                match h.await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                    Err(join_err) => {
                        if first_err.is_none() {
                            first_err = Some(join_err.to_string());
                        }
                    }
                }
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Waits for all queued async persistence callbacks to finish.
    pub async fn flush(&self) {
        drop(self.flush_result().await);
    }
}

fn push_milestone(snapshot: &mut SubagentRunSnapshotV1, kind: SubagentMilestoneKind) {
    let list = snapshot.milestones.get_or_insert_with(Vec::new);
    if list.last() == Some(&kind) || list.len() >= MAX_SUBAGENT_MILESTONES {
        return;
    }
    list.push(kind);
}
