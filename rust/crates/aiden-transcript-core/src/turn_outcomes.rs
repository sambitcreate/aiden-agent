//! Pure turn outcome distillation, calm working-bubble phase resolution, and final-answer
//! prose extraction (`renderer/lib/turn-outcomes.ts`, `origin/main` `#1128`).
//!
//! Reads only host-confirmed `GenerationTimeline` steps, attachments, and subagent references;
//! never parses prose to guess file changes or tool results.
//!
//! port-of: renderer/lib/turn-outcomes.test.ts

use std::collections::{BTreeMap, BTreeSet};

use aiden_protocol::{AgentStep, AgentStepStatus, AgentToolStep, Attachment, AttachmentKind, GenerationTimeline};

use crate::activity::{ActivityMark, AgentActivity, AgentActivityPhase};
use crate::presentation::{PresentationRow, assistant_presentation_rows, live_assistant_presentation_rows};
use crate::steps::{activity_issue_count, is_stopped_by_user};
use crate::subagent_view::{SubagentViewState, snapshot_fields};
use crate::timeline::latest_active_agent_step;
use aiden_subagents::wire::{SubagentMessageReferenceV1, SubagentRunSnapshot};

/// Tools whose completed executions represent workspace file mutations.
pub const FILE_MUTATION_TOOLS: &[&str] = &["write_file", "edit_file", "delete_file", "move_file"];

/// Read-only tools excluded from file-diff aggregation.
pub const READ_ONLY_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "glob",
    "grep",
    "web_search",
    "vcc_recall",
    "compact_context",
    "todo",
    "browser_status",
    "browser_snapshot",
    "browser_scroll",
    "browser_wait_for",
    "browser_resize",
    "device_list",
];

const ASK_USER_QUESTION_TOOL_NAME: &str = "ask_user_question";
const RENDER_ARTIFACT_TOOL_NAME: &str = "render_artifact";
const RENDER_UI_TOOL_NAME: &str = "render_ui";
const BRIEF_PRE_TOOL_FILLER_MAX_CHARS: usize = 160;

/// Normalizes a workspace-relative path (`./foo/bar.ts` → `foo/bar.ts`, backslash → `/`).
#[must_use]
pub fn normalize_workspace_relative_path(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let replaced = raw.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        parts.push(seg);
    }
    if parts.is_empty() { None } else { Some(parts.join("/")) }
}

/// File operation recorded on a turn diff outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnDiffOperation {
    Written,
    Edited,
    Deleted,
    Moved,
}

/// One file touched by a turn's completed mutations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnDiffFile {
    pub path: String,
    pub operation: Option<TurnDiffOperation>,
    pub additions: u32,
    pub deletions: u32,
}

/// Priority-ordered outcome distilled from one turn (`TurnOutcome`).
#[derive(Clone, Debug, PartialEq)]
pub enum TurnOutcome {
    Issue { count: usize, label: String, step_ids: Vec<String> },
    Diff { files: Vec<TurnDiffFile>, total_additions: u32, total_deletions: u32 },
    Image { attachment: Attachment, index: usize },
    File { attachment: Attachment },
    Recording { recording_id: String, duration_ms: Option<f64>, step_id: String },
    Artifact { title: String, step_id: String },
    Subagent { count: usize, needs_attention: usize, run_ids: Vec<String>, label: String },
    Check { count: usize, title: String, duration_ms: Option<f64> },
}

/// Tone of the single calm AI working bubble.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkingBubbleTone {
    Default,
    Warning,
}

/// Coalesced human phase for `WorkingBubble` (`WorkingBubblePhase`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkingBubblePhase {
    pub label: String,
    pub mark: ActivityMark,
    pub tone: WorkingBubbleTone,
    pub counter: Option<String>,
    pub can_retry_now: bool,
}

/// Result of separating brief transitional pre-tool narration from visible answer prose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedFinalAnswer {
    pub final_content: String,
    pub start_offset: usize,
    pub suppressed_narration: Vec<String>,
    pub working_before_final_answer: bool,
}

fn clamp_non_negative_u32(v: f64) -> u32 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    v.trunc().min(f64::from(u32::MAX)) as u32
}

pub(crate) fn is_file_mutation_tool(name: &str) -> bool {
    FILE_MUTATION_TOOLS.contains(&name)
}

pub(crate) fn is_read_only_tool(name: &str) -> bool {
    READ_ONLY_TOOLS.contains(&name)
}

pub(crate) fn step_produced_file_path(step: &AgentToolStep) -> Option<&str> {
    step.extra.get("producedFile").and_then(|v| v.get("relativePath")).and_then(|v| v.as_str())
}

fn step_produced_file_operation(step: &AgentToolStep) -> Option<TurnDiffOperation> {
    if let Some(op) = step.extra.get("producedFile").and_then(|v| v.get("operation")).and_then(|v| v.as_str()) {
        return match op {
            "written" => Some(TurnDiffOperation::Written),
            "edited" => Some(TurnDiffOperation::Edited),
            "deleted" => Some(TurnDiffOperation::Deleted),
            "moved" => Some(TurnDiffOperation::Moved),
            _ => None,
        };
    }
    match step.tool_name.as_str() {
        "delete_file" => Some(TurnDiffOperation::Deleted),
        "move_file" => Some(TurnDiffOperation::Moved),
        "write_file" => Some(TurnDiffOperation::Written),
        "edit_file" => Some(TurnDiffOperation::Edited),
        _ => None,
    }
}

pub(crate) fn is_inline_raster_image(att: &Attachment) -> bool {
    if att.kind != AttachmentKind::Image {
        return false;
    }
    if !aiden_shared::attachment_contract::is_canonical_raster_image_mime_type(&att.mime_type) {
        return false;
    }
    att.data.as_deref().is_some_and(|d| !d.is_empty())
        || att.url.as_deref().is_some_and(|u| u.starts_with("aiden-attachment:"))
}

fn is_verification_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    for token in [
        "test",
        "tests",
        "lint",
        "type-check",
        "typecheck",
        "format:check",
        "build",
        "verify",
        "checks",
        "vitest",
        "jest",
        "playwright",
        "pytest",
        "cargo test",
        "go test",
        "tsc",
    ] {
        if contains_word(&lower, token) {
            return true;
        }
    }
    false
}

/// `\b(needle)\b`: `run_tests` is one word, so it holds no `tests`.
fn contains_word(haystack: &str, needle: &str) -> bool {
    let in_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        let before_ok = idx == 0 || !in_word(bytes[idx - 1]);
        let after_ok = end == bytes.len() || !in_word(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn is_verification_command(step: &AgentToolStep) -> bool {
    if step.status != AgentStepStatus::Completed {
        return false;
    }
    if step.tool_name != "run_command" && step.tool_name != "computer_shell" {
        return false;
    }
    let detail = step.detail.as_deref().unwrap_or("");
    let combined = format!("{} {detail}", step.label.as_str());
    is_verification_text(&combined)
}

fn is_workspace_artifact_mutation(step: &AgentToolStep) -> bool {
    if step.tool_name != "workspace_artifact" || step.status != AgentStepStatus::Completed {
        return false;
    }
    let lower = step.label.as_str().to_ascii_lowercase();
    ["creat", "updat", "sav", "writ", "restor"].iter().any(|k| lower.contains(k))
}

fn is_image_tool(name: &str) -> bool {
    matches!(name, "generate_image" | "display_image" | "share_image")
}

fn is_search_read_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    for part in lower.split(['_', ':', '-']) {
        if matches!(part, "find" | "glob" | "grep" | "list" | "read" | "search" | "web" | "vcc") {
            return true;
        }
    }
    lower.contains("web_fetch") || lower.contains("vcc_recall")
}

/// Distills a turn's timeline, attachments, helper runs and subagent reference into a compact,
/// priority-ordered list of [`TurnOutcome`] items in a single pass. `subagents` are the runs whose
/// state this computer still knows; `subagent_reference` is what the reply stored.
#[must_use]
pub fn derive_turn_outcomes(
    timeline: Option<&GenerationTimeline>,
    attachments: &[Attachment],
    subagents: &[SubagentRunSnapshot],
    subagent_reference: Option<&SubagentMessageReferenceV1>,
) -> Vec<TurnOutcome> {
    let mut outcomes = Vec::new();
    let claim_check = timeline.and_then(|tl| tl.claim_check.as_ref());
    let mut issue_ids: Vec<String> = Vec::new();
    for id in claim_check.map(|check| check.step_ids.as_slice()).unwrap_or_default() {
        if !issue_ids.contains(id) {
            issue_ids.push(id.clone());
        }
    }
    let mut diff_order: Vec<String> = Vec::new();
    let mut diff_map: BTreeMap<String, TurnDiffFile> = BTreeMap::new();
    let mut recordings: Vec<(String, Option<f64>, String)> = Vec::new();
    let mut artifacts: Vec<(String, String)> = Vec::new();
    let mut seen_artifacts: BTreeSet<String> = BTreeSet::new();
    let mut checks: Vec<(String, Option<f64>)> = Vec::new();

    if let Some(tl) = timeline {
        for step in &tl.steps {
            let AgentStep::Tool(tool) = step else { continue };
            // A cancel the person did not ask for is as much an issue as a failure.
            let unexpected_cancel = tool.status == AgentStepStatus::Cancelled && !is_stopped_by_user(tl, step);
            if (matches!(tool.status, AgentStepStatus::Failed | AgentStepStatus::Blocked) || unexpected_cancel)
                && !issue_ids.contains(&tool.id)
            {
                issue_ids.push(tool.id.clone());
            }

            if tool.status == AgentStepStatus::Completed
                && !is_read_only_tool(&tool.tool_name)
                && (is_file_mutation_tool(&tool.tool_name)
                    || step_produced_file_path(tool).is_some()
                    || tool.line_changes.is_some())
            {
                let raw_path = step_produced_file_path(tool).or(tool.target.as_deref());
                if let Some(path) = normalize_workspace_relative_path(raw_path) {
                    let add = tool.line_changes.as_ref().map_or(0, |lc| clamp_non_negative_u32(lc.additions));
                    let del = tool.line_changes.as_ref().map_or(0, |lc| clamp_non_negative_u32(lc.deletions));
                    let op = step_produced_file_operation(tool);
                    if !diff_map.contains_key(&path) {
                        diff_order.push(path.clone());
                    }
                    diff_map
                        .entry(path.clone())
                        .and_modify(|entry| {
                            entry.additions = entry.additions.saturating_add(add);
                            entry.deletions = entry.deletions.saturating_add(del);
                            if op.is_some() {
                                entry.operation = op;
                            }
                        })
                        .or_insert(TurnDiffFile { path, operation: op, additions: add, deletions: del });
                }
            }

            if let Some(rec) = tool.extra.get("recording")
                && let Some(rec_id) = rec.get("id").and_then(|v| v.as_str())
            {
                let duration_ms = rec.get("durationMs").and_then(|v| v.as_f64());
                recordings.push((rec_id.to_owned(), duration_ms, tool.id.clone()));
            }

            if is_workspace_artifact_mutation(tool) {
                let detail = tool.detail.as_deref().map(str::trim).filter(|d| !d.is_empty());
                let title = detail.unwrap_or(tool.label.as_str());
                if seen_artifacts.insert(title.to_lowercase()) {
                    artifacts.push((title.to_owned(), tool.id.clone()));
                }
            }

            if is_verification_command(tool) {
                let title = tool
                    .detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Checks passed")
                    .to_owned();
                let duration = tool.finished_at.map(|end| (end - tool.started_at).max(0.0));
                checks.push((title, duration));
            }
        }
    }

    // Priority 0 — Issues (failed/blocked steps or claim check).
    let issue_count = timeline.map_or(issue_ids.len(), |tl| activity_issue_count(tl).max(issue_ids.len()));
    if issue_count > 0 || claim_check.is_some() {
        let issue_count = issue_count.max(1);
        let label = if issue_count == 1 { "1 issue".to_owned() } else { format!("{issue_count} issues") };
        outcomes.push(TurnOutcome::Issue { count: issue_count, label, step_ids: issue_ids });
    }

    // Priority 1 — Aggregated file diff card (preserving first-touch order).
    if !diff_map.is_empty() {
        let files: Vec<TurnDiffFile> = diff_order.into_iter().filter_map(|p| diff_map.remove(&p)).collect();
        let total_additions = files.iter().map(|f| f.additions).sum();
        let total_deletions = files.iter().map(|f| f.deletions).sum();
        outcomes.push(TurnOutcome::Diff { files, total_additions, total_deletions });
    }

    // Priority 2 — Images & other files in the order they were attached (excluding grabbed element
    // thumbnails).
    let mut image_index = 0usize;
    for att in attachments {
        if aiden_shared::browser_element_grab::is_grabbed_element_thumbnail_id(&att.id) {
            continue;
        }
        if is_inline_raster_image(att) {
            outcomes.push(TurnOutcome::Image { attachment: att.clone(), index: image_index });
            image_index += 1;
        } else {
            outcomes.push(TurnOutcome::File { attachment: att.clone() });
        }
    }

    // Priority 3 — Browser recordings.
    for (recording_id, duration_ms, step_id) in recordings {
        outcomes.push(TurnOutcome::Recording { recording_id, duration_ms, step_id });
    }

    // Priority 4 — Workspace artifacts.
    for (title, step_id) in artifacts {
        outcomes.push(TurnOutcome::Artifact { title, step_id });
    }

    // Priority 5 — Helper runs: the known runs, then the ones only the reply remembers.
    let live_runs = subagents.iter().map(snapshot_fields);
    let needs_attention = live_runs.clone().filter(|run| run.state == SubagentViewState::NeedsAttention).count();
    let stored_ids = subagent_reference.map(|reference| reference.run_ids.as_slice()).unwrap_or_default();
    let mut seen_runs = BTreeSet::new();
    let run_ids: Vec<String> = live_runs
        .map(|run| run.run_id)
        .chain(stored_ids.iter().map(String::as_str))
        .filter(|id| seen_runs.insert(*id))
        .map(str::to_owned)
        .collect();
    if !run_ids.is_empty() {
        let label = if run_ids.len() == 1 {
            let live = subagents.first().map(|run| snapshot_fields(run).label);
            let stored = || Some(subagent_reference?.items.as_deref()?.first()?.label.as_str());
            live.or_else(stored).unwrap_or("1 scout").to_owned()
        } else {
            format!("{} scouts", run_ids.len())
        };
        outcomes.push(TurnOutcome::Subagent { count: run_ids.len(), needs_attention, run_ids, label });
    }

    // Priority 6 — Passing verification commands (collapsed to 1 outcome).
    if !checks.is_empty() {
        let mut total_ms = 0.0;
        let mut has_duration = false;
        for (_, dur) in &checks {
            if let Some(ms) = dur {
                total_ms += *ms;
                has_duration = true;
            }
        }
        let title = if checks.len() == 1 { checks[0].0.clone() } else { format!("{} checks passed", checks.len()) };
        outcomes.push(TurnOutcome::Check { count: checks.len(), title, duration_ms: has_duration.then_some(total_ms) });
    }

    outcomes
}

/// Coalesces raw tool/activity signals into one calm human phase for `WorkingBubble`,
/// never leaking raw tool names, file paths, or shell commands.
#[must_use]
pub fn resolve_working_bubble_phase(
    activity: Option<&AgentActivity>,
    timeline: Option<&GenerationTimeline>,
) -> WorkingBubblePhase {
    if let Some(act) = activity {
        match act.phase {
            AgentActivityPhase::Stopping => {
                return WorkingBubblePhase {
                    label: "Stopping…".to_owned(),
                    mark: ActivityMark::Bounce,
                    tone: WorkingBubbleTone::Default,
                    counter: None,
                    can_retry_now: false,
                };
            }
            AgentActivityPhase::Waiting => {
                return WorkingBubblePhase {
                    label: "Waiting on your approval".to_owned(),
                    mark: ActivityMark::Glance,
                    tone: WorkingBubbleTone::Warning,
                    counter: None,
                    can_retry_now: false,
                };
            }
            AgentActivityPhase::Limited | AgentActivityPhase::Retrying => {
                return WorkingBubblePhase {
                    label: act.label.clone(),
                    mark: ActivityMark::Glance,
                    tone: WorkingBubbleTone::Warning,
                    counter: None,
                    can_retry_now: act.can_retry_now.unwrap_or(false),
                };
            }
            _ => {}
        }
    }

    let active_step = latest_active_agent_step(timeline);
    if let Some(step) = active_step
        && step.status == AgentStepStatus::AwaitingApproval
    {
        return WorkingBubblePhase {
            label: "Waiting on your approval".to_owned(),
            mark: ActivityMark::Glance,
            tone: WorkingBubbleTone::Warning,
            counter: None,
            can_retry_now: false,
        };
    }

    let mut edited_paths = BTreeSet::new();
    if let Some(tl) = timeline {
        for step in &tl.steps {
            let AgentStep::Tool(tool) = step else { continue };
            if is_read_only_tool(&tool.tool_name) {
                continue;
            }
            if !matches!(tool.status, AgentStepStatus::Completed | AgentStepStatus::Running) {
                continue;
            }
            if is_file_mutation_tool(&tool.tool_name)
                || step_produced_file_path(tool).is_some()
                || tool.line_changes.is_some()
            {
                let raw = step_produced_file_path(tool).or(tool.target.as_deref());
                if let Some(path) = normalize_workspace_relative_path(raw) {
                    edited_paths.insert(path);
                }
            }
        }
    }
    let counter = match edited_paths.len() {
        0 => None,
        1 => Some("1 file".to_owned()),
        n => Some(format!("{n} files")),
    };

    if let Some(step) = active_step {
        let name = step.tool_name.as_str();
        if name == ASK_USER_QUESTION_TOOL_NAME {
            return WorkingBubblePhase {
                label: "Waiting for your answer".to_owned(),
                mark: ActivityMark::Glance,
                tone: WorkingBubbleTone::Warning,
                counter: None,
                can_retry_now: false,
            };
        }
        if name == RENDER_ARTIFACT_TOOL_NAME || name == RENDER_UI_TOOL_NAME || is_image_tool(name) {
            return WorkingBubblePhase {
                label: "Creating visual…".to_owned(),
                mark: ActivityMark::ScanGrid,
                tone: WorkingBubbleTone::Default,
                counter: None,
                can_retry_now: false,
            };
        }
        if is_file_mutation_tool(name) {
            return WorkingBubblePhase {
                label: "Making changes…".to_owned(),
                mark: ActivityMark::QuadShuffle,
                tone: WorkingBubbleTone::Default,
                counter,
                can_retry_now: false,
            };
        }
        if name == "run_command" || name == "computer_shell" {
            let combined = format!("{} {}", step.label.as_str(), step.detail.as_deref().unwrap_or(""));
            let label = if is_verification_text(&combined) { "Running checks…" } else { "Working on it…" };
            return WorkingBubblePhase {
                label: label.to_owned(),
                mark: ActivityMark::QuadShuffle,
                tone: WorkingBubbleTone::Default,
                counter,
                can_retry_now: false,
            };
        }
        if name.starts_with("subagent") || name.starts_with("agent_subagent") {
            return WorkingBubblePhase {
                label: "Coordinating scouts…".to_owned(),
                mark: ActivityMark::QuadShuffle,
                tone: WorkingBubbleTone::Default,
                counter: None,
                can_retry_now: false,
            };
        }
        if name != "device_list" && is_search_read_tool(name) {
            let label =
                if name.contains("web") || name.contains("search") { "Searching…" } else { "Reading files…" };
            return WorkingBubblePhase {
                label: label.to_owned(),
                mark: ActivityMark::ScanGrid,
                tone: WorkingBubbleTone::Default,
                counter: None,
                can_retry_now: false,
            };
        }
        return WorkingBubblePhase {
            label: "Working on it…".to_owned(),
            mark: ActivityMark::QuadShuffle,
            tone: WorkingBubbleTone::Default,
            counter,
            can_retry_now: false,
        };
    }

    if let Some(act) = activity {
        match act.phase {
            AgentActivityPhase::Visualizing => {
                return WorkingBubblePhase {
                    label: "Creating visual…".to_owned(),
                    mark: ActivityMark::ScanGrid,
                    tone: WorkingBubbleTone::Default,
                    counter: None,
                    can_retry_now: false,
                };
            }
            AgentActivityPhase::Searching => {
                return WorkingBubblePhase {
                    label: "Reading files…".to_owned(),
                    mark: ActivityMark::ScanGrid,
                    tone: WorkingBubbleTone::Default,
                    counter: None,
                    can_retry_now: false,
                };
            }
            AgentActivityPhase::Responding => {
                return WorkingBubblePhase {
                    label: "Writing reply…".to_owned(),
                    mark: ActivityMark::Compose,
                    tone: WorkingBubbleTone::Default,
                    counter,
                    can_retry_now: false,
                };
            }
            _ => {}
        }
    }

    WorkingBubblePhase {
        label: "Working on it…".to_owned(),
        mark: activity.map_or(ActivityMark::TriStep, |a| a.mark),
        tone: WorkingBubbleTone::Default,
        counter,
        can_retry_now: false,
    }
}

fn has_markdown_structure(s: &str) -> bool {
    if s.contains("```") || s.contains("~~~") || s.contains("![") {
        return true;
    }
    if s.contains("](") && s.contains('[') {
        return true;
    }
    for line in s.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#')
            || trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.starts_with("+ ")
            || trimmed.starts_with("> ")
            || (trimmed.starts_with('|') && trimmed.matches('|').count() >= 3)
        {
            return true;
        }
        // Ordered list prefix like "1. "
        let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && trimmed.as_bytes().get(digits..digits + 2) == Some(b". ") {
            return true;
        }
    }
    false
}

/// Only short, single-paragraph transitional tool narration ("Let me check styles.css.") may
/// tuck into Work Trace; substantive prose or markdown stays visible in the answer bubble.
fn is_brief_pre_tool_filler(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > BRIEF_PRE_TOOL_FILLER_MAX_CHARS {
        return false;
    }
    if trimmed.contains("\n\n") || trimmed.lines().count() > 2 || has_markdown_structure(trimmed) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let mut rest = lower.as_str();
    for lead in ["sure", "okay", "ok", "got it", "alright", "right", "great", "first", "next", "now", "then"] {
        if let Some(after) = rest.strip_prefix(lead)
            && after.starts_with([',', '!', '.', ' ', '\t'])
        {
            rest = after.trim_start_matches([',', '!', '.', ' ', '\t']);
            break;
        }
    }
    const PREFIXES: &[&str] = &[
        "let me",
        "i'll",
        "i will",
        "i'm going to",
        "i am going to",
        "checking",
        "looking",
        "reading",
        "searching",
        "inspecting",
        "exploring",
        "running",
        "fetching",
        "opening",
        "reviewing",
        "verifying",
        "investigating",
        "updating",
        "editing",
        "fixing",
        "creating",
        "writing",
        "building",
        "testing",
        "taking a look",
        "hold on",
        "one moment",
    ];
    PREFIXES.iter().any(|p| {
        rest.strip_prefix(p).is_some_and(|after| after.is_empty() || !after.as_bytes()[0].is_ascii_alphanumeric())
    })
}

/// Separates visible answer prose from brief transitional pre-tool narration.
#[must_use]
pub fn extract_final_answer(
    content: &str,
    timeline: Option<&GenerationTimeline>,
    reasoning: &str,
    streaming: bool,
) -> ExtractedFinalAnswer {
    let Some(tl) = timeline.filter(|t| !t.steps.is_empty()) else {
        return ExtractedFinalAnswer {
            final_content: content.to_owned(),
            start_offset: 0,
            suppressed_narration: Vec::new(),
            working_before_final_answer: streaming && content.trim().is_empty(),
        };
    };

    let rows = if streaming {
        live_assistant_presentation_rows(content, Some(tl), reasoning)
    } else {
        assistant_presentation_rows(content, Some(tl), reasoning)
    };
    let Some(rows) = rows else {
        return ExtractedFinalAnswer {
            final_content: content.to_owned(),
            start_offset: 0,
            suppressed_narration: Vec::new(),
            working_before_final_answer: streaming && content.trim().is_empty(),
        };
    };

    let last_activity_idx = rows.iter().rposition(|r| matches!(r, PresentationRow::Activity { .. }));
    let Some(last_activity_idx) = last_activity_idx else {
        return ExtractedFinalAnswer {
            final_content: content.to_owned(),
            start_offset: 0,
            suppressed_narration: Vec::new(),
            working_before_final_answer: streaming && content.trim().is_empty(),
        };
    };

    let mut kept_segments: Vec<String> = Vec::new();
    let mut suppressed: Vec<String> = Vec::new();
    let mut first_kept_offset: Option<usize> = None;

    for (idx, row) in rows.iter().enumerate() {
        let PresentationRow::Text { content: seg, .. } = row else { continue };
        let trimmed = seg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if idx < last_activity_idx && is_brief_pre_tool_filler(seg) {
            suppressed.push(trimmed.to_owned());
        } else {
            if first_kept_offset.is_none() {
                first_kept_offset = content.find(trimmed);
            }
            kept_segments.push(trimmed.to_owned());
        }
    }

    let final_content = kept_segments.join("\n\n");
    let working_before_final_answer = streaming && final_content.trim().is_empty();
    ExtractedFinalAnswer {
        final_content,
        start_offset: first_kept_offset.unwrap_or(0),
        suppressed_narration: suppressed,
        working_before_final_answer,
    }
}

#[cfg(test)]
mod outcome_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_protocol::{GenerationTimelineStatus, JsString, LineChanges};
    use serde_json::json;

    fn tool_step(id: &str, name: &str, status: AgentStepStatus) -> AgentToolStep {
        AgentToolStep {
            id: id.to_owned(),
            order: 1.0,
            tool_call_id: format!("call-{id}"),
            tool_name: name.to_owned(),
            label: JsString::from(name),
            status,
            started_at: 100.0,
            updated_at: 200.0,
            finished_at: Some(350.0),
            content_offset: Some(25.0),
            line_changes: None,
            target: None,
            detail: None,
            stopped_by_user: None,
            extra: Default::default(),
        }
    }

    fn timeline(steps: Vec<AgentStep>) -> GenerationTimeline {
        GenerationTimeline {
            version: 3,
            generation_id: "gen-1".to_owned(),
            status: GenerationTimelineStatus::Completed,
            started_at: 100.0,
            finished_at: Some(500.0),
            steps,
            cancellation_origin: None,
            claim_check: None,
            extra: Default::default(),
        }
    }

    /// ts: normalizes leading ./, backslashes, duplicate slashes, and trailing slashes
    #[test]
    fn normalizes_workspace_relative_paths() {
        assert_eq!(normalize_workspace_relative_path(Some("./src\\main.rs")), Some("src/main.rs".to_owned()));
        assert_eq!(normalize_workspace_relative_path(Some("   ")), None);
        assert_eq!(normalize_workspace_relative_path(Some("a//b/./c.ts")), Some("a/b/c.ts".to_owned()));
    }

    /// ts: suppresses read-only exploration, thinking steps, and non-verification commands
    #[test]
    fn derives_priority_ordered_outcomes_without_parsing_prose() {
        let mut edit_z = tool_step("s1", "edit_file", AgentStepStatus::Completed);
        edit_z.target = Some(JsString::from("./src/z_first.rs"));
        edit_z.line_changes = Some(LineChanges { additions: 12.0, deletions: 3.0 });

        let mut edit_a = tool_step("s1b", "edit_file", AgentStepStatus::Completed);
        edit_a.target = Some(JsString::from("./src/a_second.rs"));
        edit_a.line_changes = Some(LineChanges { additions: 2.0, deletions: 1.0 });

        let mut check = tool_step("s2", "run_command", AgentStepStatus::Completed);
        check.label = JsString::from("Run command");
        check.detail = Some(JsString::from("cargo test -p aiden-ui"));

        let mut fail = tool_step("s3", "run_command", AgentStepStatus::Failed);
        fail.label = JsString::from("Run command");

        let mut read = tool_step("s4", "read_file", AgentStepStatus::Completed);
        read.target = Some(JsString::from("README.md"));

        let tl = timeline(vec![
            AgentStep::Tool(read),
            AgentStep::Tool(check),
            AgentStep::Tool(edit_z),
            AgentStep::Tool(edit_a),
            AgentStep::Tool(fail),
        ]);
        let outcomes = derive_turn_outcomes(Some(&tl), &[], &[], None);
        assert!(matches!(outcomes[0], TurnOutcome::Issue { count: 1, .. }));
        match &outcomes[1] {
            TurnOutcome::Diff { files, total_additions, total_deletions } => {
                assert_eq!(files.len(), 2);
                assert_eq!(files[0].path, "src/z_first.rs", "preserves first-touch order over alphabetical");
                assert_eq!(files[1].path, "src/a_second.rs");
                assert_eq!(*total_additions, 14);
                assert_eq!(*total_deletions, 4);
            }
            other => panic!("expected Diff, got {other:?}"),
        }
        assert!(matches!(outcomes[2], TurnOutcome::Check { count: 1, .. }));
    }

    /// ts: coalesces tool calls into calm coarse phases without leaking raw tool names or counting failed edits
    #[test]
    fn resolves_calm_human_working_bubble_phases() {
        let mut edit = tool_step("e1", "edit_file", AgentStepStatus::Running);
        edit.target = Some(JsString::from("src/lib.rs"));
        edit.finished_at = None;
        let tl = timeline(vec![AgentStep::Tool(edit)]);
        let phase = resolve_working_bubble_phase(None, Some(&tl));
        assert_eq!(phase.label, "Making changes…");
        assert_eq!(phase.counter.as_deref(), Some("1 file"));
        assert_eq!(phase.tone, WorkingBubbleTone::Default);

        let mut wait = tool_step("w1", "run_command", AgentStepStatus::AwaitingApproval);
        wait.finished_at = None;
        let tl_wait = timeline(vec![AgentStep::Tool(wait)]);
        let phase_wait = resolve_working_bubble_phase(None, Some(&tl_wait));
        assert_eq!(phase_wait.label, "Waiting on your approval");
        assert_eq!(phase_wait.tone, WorkingBubbleTone::Warning);
    }

    /// ts: keeps substantive pre-tool/pre-visual prose visible while suppressing brief filler
    #[test]
    fn extracts_final_answer_and_tucks_brief_pre_tool_filler() {
        let filler = "Let me check composer.rs first.";
        let answer = "Updated the composer border radius to 32px.";
        let content = format!("{filler}\n\n{answer}");
        let mut step = tool_step("s1", "read_file", AgentStepStatus::Completed);
        step.content_offset = Some((filler.len() + 2) as f64);
        let tl = timeline(vec![AgentStep::Tool(step)]);

        let extracted = extract_final_answer(&content, Some(&tl), "", false);
        assert_eq!(extracted.suppressed_narration, vec![filler]);
        assert_eq!(extracted.final_content, answer);
        assert!(!extracted.working_before_final_answer);

        // Substantive markdown before a tool stays visible.
        let substantive = "### Summary\n- Checked both files.\n- Kept tokens intact.";
        let content2 = format!("{substantive}\n\nDone.");
        let mut step2 = tool_step("s2", "read_file", AgentStepStatus::Completed);
        step2.content_offset = Some((substantive.len() + 2) as f64);
        let tl2 = timeline(vec![AgentStep::Tool(step2)]);
        let extracted2 = extract_final_answer(&content2, Some(&tl2), "", false);
        assert!(extracted2.suppressed_narration.is_empty());
        assert!(extracted2.final_content.contains("### Summary"));
        let _ = json!({});
    }
}
