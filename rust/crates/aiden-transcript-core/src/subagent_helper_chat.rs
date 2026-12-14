//! Helper chat state and store (`renderer/lib/subagent-helper-chat-state.ts` and
//! `renderer/lib/subagent-helper-chat-store.ts`): what one window knows about the presented chat's
//! helper conversations, and the pure helpers the Subagents panel and helper chat draw from.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use aiden_protocol::{
    AgentStep, AgentStepStatus, GENERATION_TIMELINE_VERSION, GenerationTimeline, GenerationTimelineStatus,
};
use aiden_subagents::wire::{SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY, SubagentRunSnapshot, SubagentRunStateV2};
use indexmap::IndexMap;

use crate::presentation::{is_extraction_step, is_questionnaire_step, is_recording_step};
use crate::subagent_transcript::{
    LiveSubagentTranscripts, MergedSubagentTranscript, SubagentTranscriptEntry, SubagentTranscriptUpdateV1,
    SubagentTranscriptV1, merge_subagent_transcript,
};
use crate::subagent_view::{SubagentRunView, SubagentViewState, snapshot_fields};

// ---------------------------------------------------------------------------------------------
// subagent-helper-chat-state.ts
// ---------------------------------------------------------------------------------------------

/// The status dot's colour family (`SubagentHelperTone`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentHelperTone {
    Queued,
    Running,
    Waiting,
    Done,
    Failed,
    Stopped,
}

/// `subagentHelperTone`.
pub fn subagent_helper_tone(state: SubagentViewState) -> SubagentHelperTone {
    match state {
        SubagentViewState::Queued | SubagentViewState::Starting => SubagentHelperTone::Queued,
        SubagentViewState::Running => SubagentHelperTone::Running,
        SubagentViewState::NeedsAttention => SubagentHelperTone::Waiting,
        SubagentViewState::Completed => SubagentHelperTone::Done,
        SubagentViewState::Failed | SubagentViewState::TimedOut => SubagentHelperTone::Failed,
        _ => SubagentHelperTone::Stopped,
    }
}

/// `subagentHelperIsActive`.
pub fn subagent_helper_is_active(state: SubagentViewState) -> bool {
    state.is_active()
}

/// `MAX_SAVED_SUBAGENT_HELPER_TRANSCRIPTS`.
pub const MAX_SAVED_SUBAGENT_HELPER_TRANSCRIPTS: usize = 32;

/// `SavedSubagentHelperTranscripts`: shared so "the same map" can be checked with `Arc::ptr_eq`.
pub type SavedSubagentHelperTranscripts = Arc<IndexMap<String, SubagentTranscriptV1>>;

/// `rememberSubagentHelperTranscript`: keeps the newest copy; returns the same map when the copy
/// is not newer, and drops the oldest helpers past the cap.
pub fn remember_subagent_helper_transcript(
    saved: &SavedSubagentHelperTranscripts,
    transcript: SubagentTranscriptV1,
) -> SavedSubagentHelperTranscripts {
    if saved.get(&transcript.run_id).is_some_and(|current| current.revision >= transcript.revision) {
        return Arc::clone(saved);
    }
    let mut next = (**saved).clone();
    next.shift_remove(&transcript.run_id);
    next.insert(transcript.run_id.clone(), transcript);
    while next.len() > MAX_SAVED_SUBAGENT_HELPER_TRANSCRIPTS {
        next.shift_remove_index(0);
    }
    Arc::new(next)
}

/// `subagentHelperTranscript`.
pub fn subagent_helper_transcript(
    run_id: &str,
    saved: &SavedSubagentHelperTranscripts,
    live: Option<&LiveSubagentTranscripts>,
) -> MergedSubagentTranscript {
    merge_subagent_transcript(saved.get(run_id), live.and_then(|l| l.get(run_id)))
}

/// `SubagentHelperWorkSummary`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentHelperWorkSummary {
    pub steps: usize,
    pub changed_files: Vec<String>,
}

/// `subagentHelperWorkSummary`.
pub fn subagent_helper_work_summary(transcript: Option<&SubagentTranscriptV1>) -> SubagentHelperWorkSummary {
    let mut steps = 0usize;
    let mut changed: Vec<String> = Vec::new();
    for entry in transcript.map(|t| t.entries.as_slice()).unwrap_or(&[]) {
        let SubagentTranscriptEntry::Message { steps: entry_steps, .. } = entry else { continue };
        for step in entry_steps {
            let AgentStep::Tool(tool) = step else { continue };
            steps += 1;
            if tool.line_changes.is_some()
                && let Some(target) = tool.target.as_ref().map(ToString::to_string).filter(|t| !t.is_empty())
                && !changed.contains(&target)
            {
                changed.push(target);
            }
        }
    }
    SubagentHelperWorkSummary { steps, changed_files: changed }
}

fn step_count(steps: usize) -> String {
    format!("{steps} {}", if steps == 1 { "step" } else { "steps" })
}

fn file_list(files: &[String]) -> String {
    match files.len() {
        1 => files[0].clone(),
        2 => format!("{} and {}", files[0], files[1]),
        n => format!("{}, {} and {} more", files[0], files[1], n - 2),
    }
}

const GENERIC_FAILURES: &[&str] = &[
    "this helper couldn't finish.",
    "the child could not complete this task.",
    "the child model could not complete this task.",
];

/// `RUNNER_REASONS`: (runner sentence, regex, plain sentence).
const RUNNER_REASONS: &[(&str, &str, &str)] = &[
    ("The child reached its turn limit.", r"(?i)the child reached its turn limit\.", "It ran out of turns."),
    (
        "The child reached its tool-call limit.",
        r"(?i)the child reached its tool-call limit\.",
        "It used all of its allowed steps.",
    ),
    (
        "The child reserved its remaining deadline for reporting.",
        r"(?i)the child reserved its remaining deadline for reporting\.",
        "It ran short of time and stopped to write its report.",
    ),
    ("The child reached its output limit.", r"(?i)the child reached its output limit\.", "Its reply grew too long."),
    (
        "The child reached its event limit.",
        r"(?i)the child reached its event limit\.",
        "It did more work than one helper is allowed.",
    ),
    (
        "The child reached its protocol limit.",
        r"(?i)the child reached its protocol limit\.",
        "It sent more than one helper is allowed.",
    ),
    (
        "The child did not provide a final text report.",
        r"(?i)the child did not provide a final text report\.",
        "It stopped without writing a report.",
    ),
    (
        "The child completed without a textual assistant result.",
        r"(?i)the child completed without a textual assistant result\.",
        "It stopped without writing a report.",
    ),
    (
        "The child model returned no successful final answer.",
        r"(?i)the child model returned no successful final answer\.",
        "Its model stopped without a final answer.",
    ),
    (
        "The child tool result exceeds its transport budget.",
        r"(?i)the child tool result exceeds its transport budget\.",
        "One of its tools returned more than a helper can pass on.",
    ),
    (
        "The child was interrupted before completion.",
        r"(?i)the child was interrupted before completion\.",
        "It was interrupted before it finished.",
    ),
    (
        "The child was stopped because the user sent new guidance. Read it before relaunching this task.",
        r"(?i)the child was stopped because the user sent new guidance\.(?: read it before relaunching this task\.)?",
        "It was stopped because you sent new guidance.",
    ),
    (
        "These are incomplete, unverified partial findings.",
        r"(?i)these are incomplete, unverified partial findings\.",
        "Its findings so far may be incomplete.",
    ),
    ("The child could not complete this task.", r"(?i)the child (?:model )?could not complete this task\.", ""),
    ("This helper couldn't finish.", r"(?i)this helper couldn't finish\.", ""),
];

const MIN_RUNNER_PREFIX: usize = 16;

/// A fixed pattern; `None` only if it fails to compile, which the parity tests rule out.
fn re(pattern: &str) -> Option<regex::Regex> {
    regex::Regex::new(pattern).ok()
}

fn plain_truncated_runner_reason(text: &str) -> String {
    let Some(caps) = re(r"(^|[.!?]\s+)([^.!?]*?)(?:\x{2026}|\.\.\.)?\s*$").and_then(|re| re.captures(text)) else {
        return text.to_owned();
    };
    let Some(whole) = caps.get(0) else { return text.to_owned() };
    let fragment = caps.get(2).map_or("", |m| m.as_str()).trim().to_lowercase();
    if fragment.chars().count() < MIN_RUNNER_PREFIX {
        return text.to_owned();
    }
    for (sentence, _, plain) in RUNNER_REASONS {
        if sentence.to_lowercase().starts_with(&fragment) {
            let lead = caps.get(1).map_or("", |m| m.as_str());
            return format!("{}{lead} {plain} ", &text[..whole.start()]);
        }
    }
    text.to_owned()
}

/// `subagentFailureReason`: a failed helper's reason in plain words, or `None` when it only says
/// the helper did not finish. Text the runner did not write passes through.
pub fn subagent_failure_reason(error: Option<&str>) -> Option<String> {
    let mut text = error.map(|e| e.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    if text.is_empty() || GENERIC_FAILURES.contains(&text.to_lowercase().as_str()) {
        return None;
    }
    for (_, pattern, plain) in RUNNER_REASONS {
        if let Some(re) = re(pattern) {
            text = re.replace_all(&text, format!(" {plain} ").as_str()).into_owned();
        }
    }
    text = plain_truncated_runner_reason(text.trim());
    let mut seen = HashSet::new();
    let splitter = re(r"[.!?]\s+");
    let mut sentences = Vec::new();
    let mut start = 0;
    for m in splitter.iter().flat_map(|splitter| splitter.find_iter(&text)) {
        sentences.push(&text[start..m.start() + 1]);
        start = m.end();
    }
    sentences.push(&text[start..]);
    let text = sentences
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty() && seen.insert(s.to_string()))
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() {
        return None;
    }
    Some(if text.ends_with(['.', '!', '?']) { text } else { format!("{text}.") })
}

/// `SubagentHelperProblem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentHelperProblem {
    pub tone: SubagentHelperTone,
    pub text: String,
    pub retry_text: String,
}

/// The run fields `subagentHelperProblem` reads.
#[derive(Debug, Clone, Default)]
pub struct HelperProblemRun<'a> {
    pub state: Option<SubagentViewState>,
    pub label: &'a str,
    pub error: Option<&'a str>,
    pub tools: u32,
    pub warnings: &'a [String],
}

impl<'a> HelperProblemRun<'a> {
    pub fn from_snapshot(run: &'a SubagentRunSnapshot) -> Self {
        let f = snapshot_fields(run);
        Self { state: Some(f.state), label: f.label, error: f.error, tools: f.tools, warnings: f.warnings }
    }
}

/// `subagentHelperProblem`: one plain explanation for a helper that ended without finishing.
pub fn subagent_helper_problem(
    run: &HelperProblemRun<'_>,
    summary: &SubagentHelperWorkSummary,
    trimmed: bool,
) -> Option<SubagentHelperProblem> {
    let state = run.state?;
    let tone = subagent_helper_tone(state);
    if !matches!(tone, SubagentHelperTone::Stopped | SubagentHelperTone::Failed) {
        return None;
    }
    let steps = if trimmed { summary.steps.max(run.tools as usize) } else { summary.steps };
    let after = if steps > 0 { format!(" after {}", step_count(steps)) } else { String::new() };
    let files = &summary.changed_files;
    let changed_sentence = if !files.is_empty() {
        format!(" It changed {}.", file_list(files))
    } else if trimmed {
        String::new()
    } else {
        " It didn't change any files.".to_owned()
    };
    let changed_clause = if !files.is_empty() {
        format!(" and changed {}", file_list(files))
    } else if trimmed {
        String::new()
    } else {
        " and didn't change any files".to_owned()
    };
    let allowance_re = re(
        r"^(This helper reached its token allowance|The helper reserved its remaining token allowance for this report|The shared [a-z ]+ allowance was exhausted|This helper never started because the shared [a-z ]+ allowance was exhausted)\.",
    );
    let allowance = run
        .warnings
        .first()
        .and_then(|w| allowance_re.as_ref()?.captures(w))
        .and_then(|caps| Some((caps.get(0)?.as_str().to_owned(), caps.get(1)?.as_str().to_owned())));
    let (text, outcome) = if let Some(found) = allowance {
        found
    } else if state == SubagentViewState::Stopped {
        (format!("You stopped this helper{after}."), "It was stopped".to_owned())
    } else if state == SubagentViewState::TimedOut {
        (format!("This helper ran out of time{after}."), "It timed out".to_owned())
    } else if tone == SubagentHelperTone::Failed {
        let text = match subagent_failure_reason(run.error) {
            Some(reason) => format!("This helper couldn't finish. {reason}"),
            None => "This helper couldn't finish.".to_owned(),
        };
        (text, "It failed".to_owned())
    } else {
        (format!("This helper stopped early{after}."), "It was stopped".to_owned())
    };
    Some(SubagentHelperProblem {
        tone,
        text: format!("{text}{changed_sentence}"),
        retry_text: format!("Please retry the helper \u{201c}{}\u{201d}. {outcome}{after}{changed_clause}.", run.label),
    })
}

/// The approval detail kinds a helper can own (`isSubagent*ApprovalDetails`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperApprovalDetails {
    /// `subagent-run-grant`: names its run.
    RunGrant { run_id: String, child_label: String },
    /// `subagent-workspace-write`, `subagent-shell`, `subagent-mcp-mutation`: name only the label.
    LabelOwned { child_label: String },
    /// Anything else (not a helper's).
    Other,
}

impl HelperApprovalDetails {
    /// Reads `ToolApprovalDetails` JSON.
    pub fn from_json(details: Option<&serde_json::Value>) -> Self {
        let Some(obj) = details.and_then(serde_json::Value::as_object) else { return Self::Other };
        let label = obj.get("childLabel").and_then(serde_json::Value::as_str).map(str::to_owned);
        match (obj.get("kind").and_then(serde_json::Value::as_str), label) {
            (Some("subagent-run-grant"), Some(child_label)) => {
                match obj.get("runId").and_then(serde_json::Value::as_str) {
                    Some(run_id) => Self::RunGrant { run_id: run_id.to_owned(), child_label },
                    None => Self::Other,
                }
            }
            (Some("subagent-workspace-write" | "subagent-shell" | "subagent-mcp-mutation"), Some(child_label)) => {
                Self::LabelOwned { child_label }
            }
            _ => Self::Other,
        }
    }
}

/// A pending approval as the helper chat needs it (`ApprovalPrompt`).
pub trait HelperApproval {
    fn approval_id(&self) -> &str;
    fn helper_details(&self) -> HelperApprovalDetails;
}

/// A helper in this chat, as far as matching an approval to it needs (`SubagentHelperPeer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentHelperPeer {
    pub run_id: String,
    pub label: String,
    pub state: SubagentViewState,
}

impl SubagentHelperPeer {
    pub fn new(run_id: &str, label: &str, state: SubagentViewState) -> Self {
        Self { run_id: run_id.to_owned(), label: label.to_owned(), state }
    }

    pub fn from_snapshot(run: &SubagentRunSnapshot) -> Self {
        let f = snapshot_fields(run);
        Self::new(f.run_id, f.label, f.state)
    }
}

/// `subagentHelperApprovalsFor`: every pending approval that belongs to this helper, in order.
pub fn subagent_helper_approvals_for<'a, A: HelperApproval>(
    run: &SubagentHelperPeer,
    approvals: &'a [A],
    helpers: &[SubagentHelperPeer],
) -> Vec<&'a A> {
    let label_owned = run.state.is_active()
        && !helpers.iter().any(|o| o.run_id != run.run_id && o.label == run.label && o.state.is_active());
    approvals
        .iter()
        .filter(|approval| match approval.helper_details() {
            HelperApprovalDetails::RunGrant { run_id, .. } => run_id == run.run_id,
            HelperApprovalDetails::LabelOwned { child_label } => label_owned && child_label == run.label,
            HelperApprovalDetails::Other => false,
        })
        .collect()
}

/// `subagentHelperApprovalFor`.
pub fn subagent_helper_approval_for<'a, A: HelperApproval>(
    run: &SubagentHelperPeer,
    approvals: &'a [A],
    helpers: &[SubagentHelperPeer],
) -> Option<&'a A> {
    subagent_helper_approvals_for(run, approvals, helpers).into_iter().next()
}

/// A pending escalation shown as "waiting on you" (`{ runId, activity }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSubagentEscalation {
    pub run_id: String,
    pub activity: String,
}

/// `withSubagentApprovalWaitSnapshots`: running V2 helpers waiting on an approval (or an
/// escalation) show as `needs_attention`. Borrowed when nothing changes.
pub fn with_subagent_approval_wait_snapshots<'r, A: HelperApproval>(
    runs: &'r [SubagentRunSnapshot],
    approvals: &[A],
    helpers: Option<&[SubagentHelperPeer]>,
    pending_escalations: &[PendingSubagentEscalation],
) -> Cow<'r, [SubagentRunSnapshot]> {
    if approvals.is_empty() && pending_escalations.is_empty() {
        return Cow::Borrowed(runs);
    }
    let owned_helpers: Vec<SubagentHelperPeer>;
    let helpers = match helpers {
        Some(h) => h,
        None => {
            owned_helpers = runs.iter().map(SubagentHelperPeer::from_snapshot).collect();
            &owned_helpers
        }
    };
    let mut changed = false;
    let next: Vec<SubagentRunSnapshot> = runs
        .iter()
        .map(|run| {
            let SubagentRunSnapshot::V2(v2) = run else { return run.clone() };
            if v2.state != SubagentRunStateV2::Running {
                return run.clone();
            }
            let activity = if let Some(escalation) = pending_escalations.iter().find(|e| e.run_id == v2.run_id) {
                Some(if escalation.activity.is_empty() {
                    SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY.to_owned()
                } else {
                    escalation.activity.clone()
                })
            } else if !subagent_helper_approvals_for(&SubagentHelperPeer::from_snapshot(run), approvals, helpers)
                .is_empty()
            {
                Some(SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY.to_owned())
            } else {
                None
            };
            match activity {
                Some(activity) => {
                    changed = true;
                    let mut next = (**v2).clone();
                    next.state = SubagentRunStateV2::NeedsAttention;
                    next.activity = Some(activity);
                    SubagentRunSnapshot::V2(Box::new(next))
                }
                None => run.clone(),
            }
        })
        .collect();
    if changed { Cow::Owned(next) } else { Cow::Borrowed(runs) }
}

/// `withSubagentApprovalWaitViews`: the same overlay for run views that carry a snapshot.
pub fn with_subagent_approval_wait_views<'v, A: HelperApproval>(
    views: &'v [SubagentRunView],
    approvals: &[A],
    pending_escalations: &[PendingSubagentEscalation],
) -> Cow<'v, [SubagentRunView]> {
    if approvals.is_empty() && pending_escalations.is_empty() {
        return Cow::Borrowed(views);
    }
    let snapshots: Vec<SubagentRunSnapshot> = views.iter().filter_map(|v| v.snapshot.clone()).collect();
    let overlaid = with_subagent_approval_wait_snapshots(&snapshots, approvals, None, pending_escalations);
    let Cow::Owned(overlaid) = overlaid else { return Cow::Borrowed(views) };
    let mut changed = false;
    let next: Vec<SubagentRunView> = views
        .iter()
        .map(|view| {
            let Some(snap) = view.snapshot.as_ref() else { return view.clone() };
            let run_id = snapshot_fields(snap).run_id;
            match overlaid.iter().find(|s| snapshot_fields(s).run_id == run_id) {
                Some(next_snap) if next_snap != snap => {
                    changed = true;
                    let mut v = view.clone();
                    v.state = snapshot_fields(next_snap).state;
                    v.snapshot = Some(next_snap.clone());
                    v
                }
                _ => view.clone(),
            }
        })
        .collect();
    if changed { Cow::Owned(next) } else { Cow::Borrowed(views) }
}

/// `subagentHelperHasActiveHelpers`: a helper this one started is still active.
pub fn subagent_helper_has_active_helpers(run_id: &str, views: &[(bool, Option<&SubagentRunSnapshot>)]) -> bool {
    views.iter().any(|(terminal, snapshot)| {
        !terminal
            && matches!(snapshot, Some(SubagentRunSnapshot::V2(v2)) if v2.parent_run_id.as_deref() == Some(run_id))
    })
}

/// `SUBAGENT_TRANSCRIPT_REFRESH_ERROR`.
pub const SUBAGENT_TRANSCRIPT_REFRESH_ERROR: &str = "Couldn't load this helper's conversation.";

fn state_wire_name(state: SubagentViewState) -> &'static str {
    match state {
        SubagentViewState::Queued => "queued",
        SubagentViewState::Starting => "starting",
        SubagentViewState::Running => "running",
        SubagentViewState::NeedsAttention => "needs_attention",
        SubagentViewState::Completed => "completed",
        SubagentViewState::Failed => "failed",
        SubagentViewState::TimedOut => "timed_out",
        SubagentViewState::Interrupted => "interrupted",
        SubagentViewState::Stopped => "stopped",
        SubagentViewState::Unknown | SubagentViewState::Finished => "unknown",
    }
}

/// `subagentHelperTranscriptRefetchReason`.
pub fn subagent_helper_transcript_refetch_reason(
    state: SubagentViewState,
    revision: u64,
    merged: &MergedSubagentTranscript,
    streaming_here: bool,
) -> Option<String> {
    if !merged.complete {
        return Some(format!("gap:{}", merged.transcript.as_ref().map_or(0, |t| t.revision)));
    }
    if merged.transcript.is_none() {
        if !state.is_active() {
            return (!streaming_here).then(|| format!("final:{revision}"));
        }
        return Some(if streaming_here { "join".to_owned() } else { format!("join:{revision}") });
    }
    if streaming_here {
        return None;
    }
    Some(format!("run:{}:{revision}", state_wire_name(state)))
}

/// `subagentHelperRefetchSkipRevision`.
pub fn subagent_helper_refetch_skip_revision(reason: &str) -> Option<u64> {
    re(r"^(?:run:[a-z_]+|join|final):(\d+)$")?.captures(reason).and_then(|c| c[1].parse().ok())
}

/// `subagentHelperRefetchAwaitsFinal`.
pub fn subagent_helper_refetch_awaits_final(reason: &str) -> bool {
    if reason.starts_with("final:") {
        return true;
    }
    re(r"^run:([a-z_]+):\d+$")
        .and_then(|re| re.captures(reason))
        .is_some_and(|c| !matches!(&c[1], "queued" | "starting" | "running" | "needs_attention"))
}

/// `subagentTranscriptIsFinal`.
pub fn subagent_transcript_is_final(transcript: &SubagentTranscriptV1) -> bool {
    if !transcript.entries.iter().any(|e| matches!(e, SubagentTranscriptEntry::Message { .. })) {
        return false;
    }
    transcript.entries.iter().all(|entry| match entry {
        SubagentTranscriptEntry::Task { .. } => true,
        SubagentTranscriptEntry::Message { steps, finished_at, .. } => {
            finished_at.is_some()
                && steps.iter().all(|step| match step {
                    AgentStep::Tool(tool) => !matches!(
                        tool.status,
                        AgentStepStatus::Pending | AgentStepStatus::AwaitingApproval | AgentStepStatus::Running
                    ),
                    AgentStep::Thinking(_) => true,
                })
        }
    })
}

/// `subagentHelperTimeline`: a timeline for one helper message so the step rows can draw it.
pub fn subagent_helper_timeline(
    run_id: &str,
    index: usize,
    text_entry: &SubagentTranscriptEntry,
    run_state: SubagentViewState,
) -> GenerationTimeline {
    let (steps, started_at, finished_at) = match text_entry {
        SubagentTranscriptEntry::Message { steps, started_at, finished_at, .. } => {
            (steps.as_slice(), *started_at, *finished_at)
        }
        SubagentTranscriptEntry::Task { .. } => (&[][..], 0.0, None),
    };
    let status = if finished_at.is_none() && run_state.is_active() {
        GenerationTimelineStatus::Running
    } else if finished_at.is_some() {
        GenerationTimelineStatus::Completed
    } else {
        match subagent_helper_tone(run_state) {
            SubagentHelperTone::Failed => GenerationTimelineStatus::Failed,
            SubagentHelperTone::Stopped => GenerationTimelineStatus::Cancelled,
            _ => GenerationTimelineStatus::Completed,
        }
    };
    GenerationTimeline {
        version: GENERATION_TIMELINE_VERSION,
        generation_id: format!("{run_id}:{index}"),
        status,
        started_at,
        finished_at,
        steps: steps.iter().filter(|s| matches!(s, AgentStep::Tool(_))).cloned().collect(),
        cancellation_origin: None,
        claim_check: None,
        extra: aiden_protocol::Extra::default(),
    }
}

/// One row of a helper chat (`SubagentHelperBlock`).
#[derive(Debug, Clone, PartialEq)]
pub enum SubagentHelperBlock {
    Task {
        key: String,
        text: String,
    },
    /// `index`: the first transcript entry this block stands for.
    Message {
        key: String,
        index: usize,
        entry: SubagentTranscriptEntry,
    },
}

fn is_tool_only_message(entry: &SubagentTranscriptEntry) -> bool {
    let SubagentTranscriptEntry::Message { text, steps, .. } = entry else { return false };
    if !text.trim().is_empty() {
        return false;
    }
    let tools: Vec<&AgentStep> = steps.iter().filter(|s| matches!(s, AgentStep::Tool(_))).collect();
    !tools.is_empty()
        && !tools.iter().any(|s| is_extraction_step(s) || is_recording_step(s) || is_questionnaire_step(s))
}

/// `subagentHelperBlocks`: back-to-back tool-only messages become one message block.
pub fn subagent_helper_blocks(transcript: &SubagentTranscriptV1) -> Vec<SubagentHelperBlock> {
    let mut blocks = Vec::new();
    let mut group: Option<(usize, Vec<&SubagentTranscriptEntry>)> = None;
    let flush = |group: &mut Option<(usize, Vec<&SubagentTranscriptEntry>)>, blocks: &mut Vec<SubagentHelperBlock>| {
        let Some((index, parts)) = group.take() else { return };
        let entry = if parts.len() == 1 {
            parts[0].clone()
        } else {
            let mut steps = Vec::new();
            let mut started = 0.0;
            for (i, part) in parts.iter().enumerate() {
                if let SubagentTranscriptEntry::Message { steps: s, started_at, .. } = part {
                    steps.extend(s.iter().cloned());
                    if i == 0 {
                        started = *started_at;
                    }
                }
            }
            let finished_at = match parts.last() {
                Some(SubagentTranscriptEntry::Message { finished_at, .. }) => *finished_at,
                _ => None,
            };
            SubagentTranscriptEntry::Message { text: String::new(), steps, started_at: started, finished_at }
        };
        blocks.push(SubagentHelperBlock::Message { key: format!("message-{index}"), index, entry });
    };
    for (index, entry) in transcript.entries.iter().enumerate() {
        match entry {
            SubagentTranscriptEntry::Task { text, .. } => {
                flush(&mut group, &mut blocks);
                blocks.push(SubagentHelperBlock::Task { key: format!("task-{index}"), text: text.clone() });
            }
            _ if is_tool_only_message(entry) => match group.as_mut() {
                Some((_, parts)) => parts.push(entry),
                None => group = Some((index, vec![entry])),
            },
            _ => {
                flush(&mut group, &mut blocks);
                blocks.push(SubagentHelperBlock::Message {
                    key: format!("message-{index}"),
                    index,
                    entry: entry.clone(),
                });
            }
        }
    }
    flush(&mut group, &mut blocks);
    blocks
}

// ---------------------------------------------------------------------------------------------
// subagent-helper-chat-store.ts
// ---------------------------------------------------------------------------------------------

/// What the main chat waits on that this helper's chat cannot answer (`MainChatWaitingKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainChatWaitingKind {
    Approval,
    Question,
}

impl MainChatWaitingKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Question => "question",
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::Approval => "The main chat needs your approval.",
            Self::Question => "The main chat has a question for you.",
        }
    }

    pub const fn action_label(self) -> &'static str {
        match self {
            Self::Approval => "Go to approval",
            Self::Question => "Answer question",
        }
    }
}

/// `combineLiveSubagentTranscripts`: per run, the update with the newer revision.
pub fn combine_live_subagent_transcripts(
    first: Option<&Arc<LiveSubagentTranscripts>>,
    second: Option<&Arc<LiveSubagentTranscripts>>,
) -> Arc<LiveSubagentTranscripts> {
    let Some(second) = second.filter(|s| !s.is_empty()) else {
        return first.cloned().unwrap_or_default();
    };
    let Some(first) = first.filter(|f| !f.is_empty()) else { return Arc::clone(second) };
    let mut next = (**first).clone();
    for (run_id, update) in second.iter() {
        if next.get(run_id).is_none_or(|current| update.revision > current.revision) {
            next.insert(run_id.clone(), update.clone());
        }
    }
    Arc::new(next)
}

/// `mainChatWaitingFor`: what the main chat waits on beyond this helper's own approvals.
pub fn main_chat_waiting_for(
    approval_ids: &[&str],
    question_pending: bool,
    own_approval_ids: &BTreeSet<String>,
) -> Option<MainChatWaitingKind> {
    if let Some(first) = approval_ids.first()
        && !own_approval_ids.contains(*first)
    {
        return Some(MainChatWaitingKind::Approval);
    }
    if question_pending {
        return Some(MainChatWaitingKind::Question);
    }
    approval_ids.iter().any(|id| !own_approval_ids.contains(*id)).then_some(MainChatWaitingKind::Approval)
}

/// A pending approval held by the store (`ApprovalPrompt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperChatApproval {
    pub approval_id: String,
    pub details: HelperApprovalDetails,
}

impl HelperApproval for HelperChatApproval {
    fn approval_id(&self) -> &str {
        &self.approval_id
    }
    fn helper_details(&self) -> HelperApprovalDetails {
        self.details.clone()
    }
}

/// `SubagentHelperChatState`: everything is shared so unchanged parts stay reference-equal.
#[derive(Debug, Clone, Default)]
pub struct SubagentHelperChatState {
    pub chat_id: Option<String>,
    pub saved: SavedSubagentHelperTranscripts,
    pub live: Arc<LiveSubagentTranscripts>,
    pub approvals: Arc<Vec<HelperChatApproval>>,
    pub deciding_approval_id: Option<String>,
    pub expanded_run_id: Option<String>,
    pub question_pending: bool,
}

/// `subagentHelperChatTranscript`: the saved copy merged with what has streamed since.
pub fn subagent_helper_chat_transcript(state: &SubagentHelperChatState, run_id: &str) -> MergedSubagentTranscript {
    merge_subagent_transcript(state.saved.get(run_id), state.live.get(run_id))
}

/// `subagentHelperTranscriptsRecovered`: runs whose conversation just arrived whole.
pub fn subagent_helper_transcripts_recovered(
    previous: &SubagentHelperChatState,
    next: &SubagentHelperChatState,
    run_ids: &[&str],
) -> Vec<String> {
    if previous.chat_id != next.chat_id {
        return Vec::new();
    }
    run_ids
        .iter()
        .filter(|run_id| {
            let changed = previous.saved.get(**run_id) != next.saved.get(**run_id)
                || previous.live.get(**run_id) != next.live.get(**run_id);
            if !changed {
                return false;
            }
            let merged = subagent_helper_chat_transcript(next, run_id);
            merged.complete && merged.transcript.is_some()
        })
        .map(|s| (*s).to_owned())
        .collect()
}

/// Side effects the store asks the window for (focus moves, the composer draft).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperChatEffect {
    /// Focus this element key now (`target.focus()` on a connected opener).
    FocusNow(String),
    /// After the next paint, focus the side panel's Expand button for this run, or the composer
    /// when none is on screen (`requestAnimationFrame` in `collapse`).
    FocusExpandOrComposerNextFrame { run_id: Option<String> },
    /// After the next paint, focus what waits in the main chat.
    FocusMainWaitingNextFrame(MainChatWaitingKind),
    /// Focus what waits in the main chat now (`focusMainWaiting`).
    FocusMainWaitingNow(MainChatWaitingKind),
    /// Decide this approval in the main chat (`decide` handler).
    Decide { approval_id: String, allow: bool },
    /// Stage this text in the chat's composer without sending it; then focus the composer.
    StageComposer { chat_id: String, text: String },
}

/// Resolves [`HelperChatEffect::FocusExpandOrComposerNextFrame`] after the next paint: the side
/// panel's Expand button for the same helper (`[data-subagent-helper-expand="run"]`), or else the
/// composer's entry. `panel_buttons` is `(element key, run id)` in document order.
pub fn resolve_collapse_focus<'a>(
    run_id: Option<&str>,
    panel_buttons: &'a [(String, String)],
    composer_key: Option<&'a str>,
) -> Option<&'a str> {
    run_id
        .and_then(|run_id| panel_buttons.iter().find(|(_, owner)| owner == run_id).map(|(key, _)| key.as_str()))
        .or(composer_key)
}

/// The opener that gets focus back on collapse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperChatOpener {
    pub key: String,
    /// The run whose Expand button this is (`data-subagent-helper-expand`), if any.
    pub expand_run_id: Option<String>,
    /// Whether it is still in the tree.
    pub connected: bool,
}

/// `createSubagentHelperChatStore`.
#[derive(Debug, Clone, Default)]
pub struct SubagentHelperChatStore {
    state: SubagentHelperChatState,
    has_decide_handler: bool,
    has_focus_waiting_handler: bool,
    opener: Option<HelperChatOpener>,
    stale_live: Option<Arc<LiveSubagentTranscripts>>,
    stale_approvals: Option<Arc<Vec<HelperChatApproval>>>,
    notifications: u64,
    effects: Vec<HelperChatEffect>,
    /// Runs whose saved conversation could not be read (shown with a Retry).
    pub refresh_errors: IndexMap<String, String>,
}

impl SubagentHelperChatStore {
    pub fn state(&self) -> &SubagentHelperChatState {
        &self.state
    }

    /// Number of commits listeners saw (one per changed state).
    pub fn notifications(&self) -> u64 {
        self.notifications
    }

    /// Takes the effects queued for the window since the last call.
    pub fn take_effects(&mut self) -> Vec<HelperChatEffect> {
        std::mem::take(&mut self.effects)
    }

    fn commit(&mut self, next: SubagentHelperChatState) {
        self.state = next;
        self.notifications += 1;
    }

    fn forget_chat(&mut self) {
        self.stale_live = (!self.state.live.is_empty()).then(|| Arc::clone(&self.state.live));
        self.stale_approvals = (!self.state.approvals.is_empty()).then(|| Arc::clone(&self.state.approvals));
        self.has_decide_handler = false;
        self.has_focus_waiting_handler = false;
        self.opener = None;
        self.refresh_errors.clear();
    }

    /// `scoped`: the state for this chat, forgetting another chat's.
    fn scoped(&mut self, chat_id: &str) -> (SubagentHelperChatState, bool) {
        if self.state.chat_id.as_deref() == Some(chat_id) {
            return (self.state.clone(), true);
        }
        self.forget_chat();
        (SubagentHelperChatState { chat_id: Some(chat_id.to_owned()), ..Default::default() }, false)
    }

    fn absorb(
        saved: &SavedSubagentHelperTranscripts,
        live: &LiveSubagentTranscripts,
    ) -> SavedSubagentHelperTranscripts {
        let mut next = Arc::clone(saved);
        for (run_id, update) in live {
            let merged = merge_subagent_transcript(next.get(run_id), Some(update));
            if merged.complete
                && let Some(transcript) = merged.transcript
            {
                next = remember_subagent_helper_transcript(&next, transcript);
            }
        }
        next
    }

    /// `reset`: forget everything when the presented chat changes.
    pub fn reset(&mut self, chat_id: Option<&str>) {
        if self.state.chat_id.as_deref() == chat_id {
            return;
        }
        self.forget_chat();
        self.commit(SubagentHelperChatState { chat_id: chat_id.map(str::to_owned), ..Default::default() });
    }

    /// `rememberSaved`: a late answer for a chat that is no longer presented is dropped.
    pub fn remember_saved(&mut self, chat_id: &str, transcript: SubagentTranscriptV1) {
        if self.state.chat_id.as_deref().is_some_and(|c| c != chat_id) {
            return;
        }
        let run_id = transcript.run_id.clone();
        let (base, same) = self.scoped(chat_id);
        let saved = remember_subagent_helper_transcript(&base.saved, transcript);
        if same && Arc::ptr_eq(&saved, &base.saved) {
            return;
        }
        self.refresh_errors.shift_remove(&run_id);
        self.commit(SubagentHelperChatState { saved, ..base });
    }

    /// `syncLive`: the chat's current live updates (already combined across sources).
    pub fn sync_live(&mut self, chat_id: &str, next_live: Arc<LiveSubagentTranscripts>) {
        let (base, same) = self.scoped(chat_id);
        let live = if self.stale_live.as_ref().is_some_and(|s| Arc::ptr_eq(s, &next_live)) {
            Arc::new(LiveSubagentTranscripts::new())
        } else {
            next_live
        };
        let saved = Self::absorb(&base.saved, &live);
        if same
            && Arc::ptr_eq(&saved, &base.saved)
            && (Arc::ptr_eq(&live, &base.live) || (live.is_empty() && base.live.is_empty()))
        {
            return;
        }
        self.commit(SubagentHelperChatState { saved, live, ..base });
    }

    /// Folds one streamed update into the chat's live map, then syncs (`foldLiveSubagentTranscript`
    /// in the generation stream followed by `syncLive`).
    pub fn apply_live_update(&mut self, chat_id: &str, update: SubagentTranscriptUpdateV1) {
        let base_live = if self.state.chat_id.as_deref() == Some(chat_id) {
            (*self.state.live).clone()
        } else {
            LiveSubagentTranscripts::new()
        };
        let mut live = base_live;
        crate::subagent_transcript::fold_live_subagent_transcript(&mut live, update);
        self.sync_live(chat_id, Arc::new(live));
    }

    /// `syncApprovals`.
    pub fn sync_approvals(
        &mut self,
        chat_id: &str,
        next_approvals: Arc<Vec<HelperChatApproval>>,
        deciding_approval_id: Option<String>,
        has_decide: bool,
    ) {
        let (base, same) = self.scoped(chat_id);
        let approvals = if self.stale_approvals.as_ref().is_some_and(|s| Arc::ptr_eq(s, &next_approvals)) {
            Arc::new(Vec::new())
        } else {
            next_approvals
        };
        self.has_decide_handler = has_decide;
        if same
            && (Arc::ptr_eq(&approvals, &base.approvals) || (approvals.is_empty() && base.approvals.is_empty()))
            && deciding_approval_id == base.deciding_approval_id
        {
            return;
        }
        self.commit(SubagentHelperChatState { approvals, deciding_approval_id, ..base });
    }

    /// `decide`: an answer from inside a helper chat goes to the main chat's approval handler.
    pub fn decide(&mut self, approval_id: &str, allow: bool) {
        if self.has_decide_handler {
            self.effects.push(HelperChatEffect::Decide { approval_id: approval_id.to_owned(), allow });
        }
    }

    /// `expand`: fill the main pane with this helper's chat; `opener` gets focus back on collapse.
    pub fn expand(&mut self, run_id: &str, opener: Option<HelperChatOpener>) {
        if self.state.chat_id.is_none() {
            return;
        }
        if self.state.expanded_run_id.as_deref() != Some(run_id) || opener.is_some() {
            self.opener = opener;
        }
        if self.state.expanded_run_id.as_deref() == Some(run_id) {
            return;
        }
        let next = SubagentHelperChatState { expanded_run_id: Some(run_id.to_owned()), ..self.state.clone() };
        self.commit(next);
    }

    /// `collapse`: return to the main chat; focus goes back to whatever opened the expanded chat.
    pub fn collapse(&mut self, restore_focus: bool) {
        let target = self.opener.take();
        let run_id = self.state.expanded_run_id.clone();
        if run_id.is_some() {
            let next = SubagentHelperChatState { expanded_run_id: None, ..self.state.clone() };
            self.commit(next);
        }
        let Some(target) = target.filter(|_| restore_focus) else { return };
        if target.connected {
            self.effects.push(HelperChatEffect::FocusNow(target.key));
            return;
        }
        let replaceable = run_id.is_some() && target.expand_run_id == run_id;
        self.effects
            .push(HelperChatEffect::FocusExpandOrComposerNextFrame { run_id: replaceable.then_some(run_id).flatten() });
    }

    /// `syncMainWaiting`.
    pub fn sync_main_waiting(&mut self, chat_id: &str, question_pending: bool, has_focus_waiting: bool) {
        let (base, same) = self.scoped(chat_id);
        self.has_focus_waiting_handler = has_focus_waiting;
        if same && question_pending == base.question_pending {
            return;
        }
        self.commit(SubagentHelperChatState { question_pending, ..base });
    }

    /// `returnToMainWaiting`: collapse, then focus what waits after the main chat renders.
    pub fn return_to_main_waiting(&mut self, kind: MainChatWaitingKind) {
        let focus = self.has_focus_waiting_handler;
        self.collapse(false);
        if focus {
            self.effects.push(HelperChatEffect::FocusMainWaitingNextFrame(kind));
        }
    }

    /// `focusMainWaiting`: focus without collapsing anything.
    pub fn focus_main_waiting(&mut self, kind: MainChatWaitingKind) {
        if self.has_focus_waiting_handler {
            self.effects.push(HelperChatEffect::FocusMainWaitingNow(kind));
        }
    }

    /// `askMainChatToRetrySubagent`: back to the main chat with the request in its message box.
    pub fn ask_main_chat_to_retry(&mut self, chat_id: &str, text: &str) {
        self.collapse(false);
        self.effects.push(HelperChatEffect::StageComposer { chat_id: chat_id.to_owned(), text: text.to_owned() });
    }

    // Convenience accessors the desktop reads.
    pub fn chat_id(&self) -> Option<&str> {
        self.state.chat_id.as_deref()
    }

    pub fn expanded_run_id(&self) -> Option<&str> {
        self.state.expanded_run_id.as_deref()
    }

    pub fn merged_transcript(&self, run_id: &str) -> MergedSubagentTranscript {
        subagent_helper_chat_transcript(&self.state, run_id)
    }
}
