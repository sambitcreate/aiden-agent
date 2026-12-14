//! Pure subagent view, status, summary, elapsed-time, grouping, pill-batch, and failure-copy
//! helpers (`renderer/lib/subagent-view-state.ts`, `renderer/lib/subagent-panel-state.ts`,
//! `renderer/lib/subagent-helper-chat-state.ts`).

use std::collections::{BTreeMap, BTreeSet};

use aiden_subagents::wire::{
    SubagentExecutionModeV2, SubagentMessageReferenceV1, SubagentMilestoneKind, SubagentModelSelectionSource,
    SubagentRole, SubagentRunSnapshot, SubagentRunState, SubagentRunStateV2, SubagentWorkflowMetaV1,
    SubagentWorktreeSummary, parse_subagent_message_reference_v1,
};

use crate::activity::ActivityMark;

/// Renderer-level run state (V2 states plus `"finished"` for legacy references without per-item state).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubagentViewState {
    Queued,
    Starting,
    Running,
    NeedsAttention,
    Completed,
    Failed,
    TimedOut,
    Interrupted,
    Stopped,
    Unknown,
    Finished,
}

impl From<SubagentRunState> for SubagentViewState {
    fn from(state: SubagentRunState) -> Self {
        match state {
            SubagentRunState::Queued => Self::Queued,
            SubagentRunState::Starting => Self::Starting,
            SubagentRunState::Running => Self::Running,
            SubagentRunState::Completed => Self::Completed,
            SubagentRunState::Failed => Self::Failed,
            SubagentRunState::TimedOut => Self::TimedOut,
            SubagentRunState::Interrupted => Self::Interrupted,
        }
    }
}

impl From<SubagentRunStateV2> for SubagentViewState {
    fn from(state: SubagentRunStateV2) -> Self {
        match state {
            SubagentRunStateV2::Queued => Self::Queued,
            SubagentRunStateV2::Starting => Self::Starting,
            SubagentRunStateV2::Running => Self::Running,
            SubagentRunStateV2::NeedsAttention => Self::NeedsAttention,
            SubagentRunStateV2::Completed => Self::Completed,
            SubagentRunStateV2::Failed => Self::Failed,
            SubagentRunStateV2::TimedOut => Self::TimedOut,
            SubagentRunStateV2::Interrupted => Self::Interrupted,
            SubagentRunStateV2::Stopped => Self::Stopped,
            SubagentRunStateV2::Unknown => Self::Unknown,
        }
    }
}

impl SubagentViewState {
    /// Whether this run is still active.
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Starting | Self::Running | Self::NeedsAttention)
    }

    /// One of the six status words shown everywhere in the UI (`STATUS_LABELS`).
    pub const fn status_word(self) -> SubagentStatusWord {
        match self {
            Self::Queued | Self::Starting => SubagentStatusWord::Queued,
            Self::Running => SubagentStatusWord::Running,
            Self::NeedsAttention => SubagentStatusWord::WaitingOnYou,
            Self::Completed | Self::Finished => SubagentStatusWord::Done,
            Self::Failed | Self::TimedOut => SubagentStatusWord::Failed,
            Self::Interrupted | Self::Stopped | Self::Unknown => SubagentStatusWord::Stopped,
        }
    }

    /// The wire name (`SubagentRunViewState`); a legacy `finished` reads as `completed`.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::NeedsAttention => "needs_attention",
            Self::Completed | Self::Finished => "completed",
            Self::Failed => "failed",
            Self::TimedOut => "timed_out",
            Self::Interrupted => "interrupted",
            Self::Stopped => "stopped",
            Self::Unknown => "unknown",
        }
    }

    /// Plain status label (`subagentStateLabel`).
    pub const fn label(self) -> &'static str {
        self.status_word().as_str()
    }
}

/// The six status words in urgency order (`STATUS_SUMMARY_ORDER`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubagentStatusWord {
    WaitingOnYou,
    Running,
    Queued,
    Failed,
    Stopped,
    Done,
}

impl SubagentStatusWord {
    pub const ORDER: [Self; 6] =
        [Self::WaitingOnYou, Self::Running, Self::Queued, Self::Failed, Self::Stopped, Self::Done];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WaitingOnYou => "Waiting on you",
            Self::Running => "Running",
            Self::Queued => "Queued",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
            Self::Done => "Done",
        }
    }

    pub const fn lower(self) -> &'static str {
        match self {
            Self::WaitingOnYou => "waiting on you",
            Self::Running => "running",
            Self::Queued => "queued",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Done => "done",
        }
    }
}

/// Accessors over `SubagentRunSnapshot` (V1 or V2) without repeating pattern matches.
#[derive(Debug, Clone, Copy)]
pub struct SnapshotFields<'a> {
    pub version: u8,
    pub run_id: &'a str,
    pub group_id: &'a str,
    pub generation_id: &'a str,
    pub chat_id: &'a str,
    pub workspace_id: &'a str,
    pub revision: u64,
    pub role: SubagentRole,
    pub label: &'a str,
    pub task_preview: &'a str,
    pub state: SubagentViewState,
    pub activity: Option<&'a str>,
    pub started_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
    pub model_id: &'a str,
    pub provider_id: Option<&'a str>,
    pub thinking_level: Option<&'a str>,
    pub model_selection: Option<SubagentModelSelectionSource>,
    pub turns: u32,
    pub tools: u32,
    pub tokens: u64,
    pub milestones: Option<&'a [SubagentMilestoneKind]>,
    pub latest_text: Option<&'a str>,
    pub terminal_markdown: Option<&'a str>,
    pub error: Option<&'a str>,
    pub warnings: &'a [String],
    pub depth: u32,
    pub is_background: bool,
    pub parent_run_id: Option<&'a str>,
    pub worktree_summary: Option<&'a SubagentWorktreeSummary>,
    pub workflow: Option<&'a SubagentWorkflowMetaV1>,
}

/// Extracts common fields from a V1 or V2 snapshot.
pub fn snapshot_fields(snapshot: &SubagentRunSnapshot) -> SnapshotFields<'_> {
    match snapshot {
        SubagentRunSnapshot::V1(s) => SnapshotFields {
            version: s.version,
            run_id: &s.run_id,
            group_id: &s.group_id,
            generation_id: &s.generation_id,
            chat_id: &s.chat_id,
            workspace_id: &s.workspace_id,
            revision: s.revision,
            role: s.role,
            label: &s.label,
            task_preview: &s.task_preview,
            state: SubagentViewState::from(s.state),
            activity: s.activity.as_deref(),
            started_at: s.started_at,
            updated_at: s.updated_at,
            finished_at: s.finished_at,
            model_id: &s.model_id,
            provider_id: s.provider_id.as_deref(),
            thinking_level: s.thinking_level.as_deref(),
            model_selection: s.model_selection,
            turns: s.turns,
            tools: s.tools,
            tokens: s.tokens,
            milestones: s.milestones.as_deref(),
            latest_text: s.latest_text.as_deref(),
            terminal_markdown: s.terminal_markdown.as_deref(),
            error: s.error.as_deref(),
            warnings: &s.warnings,
            depth: 1,
            is_background: false,
            parent_run_id: None,
            worktree_summary: None,
            workflow: None,
        },
        SubagentRunSnapshot::V2(s) => SnapshotFields {
            version: s.version,
            run_id: &s.run_id,
            group_id: &s.group_id,
            generation_id: &s.generation_id,
            chat_id: &s.chat_id,
            workspace_id: &s.workspace_id,
            revision: s.revision,
            role: s.role,
            label: &s.label,
            task_preview: &s.task_preview,
            state: SubagentViewState::from(s.state),
            activity: s.activity.as_deref(),
            started_at: s.started_at,
            updated_at: s.updated_at,
            finished_at: s.finished_at,
            model_id: &s.model_id,
            provider_id: s.provider_id.as_deref(),
            thinking_level: s.thinking_level.as_deref(),
            model_selection: s.model_selection,
            turns: s.turns,
            tools: s.tools,
            tokens: s.tokens,
            milestones: s.milestones.as_deref(),
            latest_text: s.latest_text.as_deref(),
            terminal_markdown: s.terminal_markdown.as_deref(),
            error: s.error.as_deref(),
            warnings: &s.warnings,
            depth: s.depth,
            is_background: s.execution == SubagentExecutionModeV2::Background,
            parent_run_id: s.parent_run_id.as_deref(),
            worktree_summary: s.worktree_summary.as_ref(),
            workflow: s.workflow.as_ref(),
        },
    }
}

/// Counts states by urgency word (`subagentStatusCounts`).
pub fn subagent_status_counts(states: &[SubagentViewState]) -> Vec<(SubagentStatusWord, usize)> {
    let mut counts = [0usize; 6];
    for state in states {
        let idx = match state.status_word() {
            SubagentStatusWord::WaitingOnYou => 0,
            SubagentStatusWord::Running => 1,
            SubagentStatusWord::Queued => 2,
            SubagentStatusWord::Failed => 3,
            SubagentStatusWord::Stopped => 4,
            SubagentStatusWord::Done => 5,
        };
        counts[idx] += 1;
    }
    SubagentStatusWord::ORDER
        .into_iter()
        .enumerate()
        .filter_map(|(i, word)| (counts[i] > 0).then_some((word, counts[i])))
        .collect()
}

/// `"1 waiting on you · 2 running · 1 done"`, most urgent first (`subagentGroupSummary`).
pub fn subagent_group_summary(states: &[SubagentViewState]) -> String {
    subagent_status_counts(states)
        .into_iter()
        .map(|(word, count)| format!("{count} {}", word.lower()))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The shared role across a group, or `None` when mixed or unknown (`subagentGroupSharedRole`).
pub fn subagent_group_shared_role(roles: &[Option<SubagentRole>]) -> Option<SubagentRole> {
    let first = (*roles.first()?)?;
    roles.iter().all(|r| *r == Some(first)).then_some(first)
}

/// `"3 implementers"` when every run shares a role, otherwise `"3 subagents"` (`subagentGroupCountLabel`).
pub fn subagent_group_count_label(count: usize, role: Option<SubagentRole>) -> String {
    let noun = role.map_or("subagent", SubagentRole::as_str);
    if count == 1 { format!("1 {noun}") } else { format!("{count} {noun}s") }
}

/// `"Scout"`, `"Reviewer"`, etc. (`subagentRoleLabel`).
pub fn subagent_role_label(role: Option<SubagentRole>) -> Option<&'static str> {
    role.map(|r| match r {
        SubagentRole::Scout => "Scout",
        SubagentRole::Planner => "Planner",
        SubagentRole::Reviewer => "Reviewer",
        SubagentRole::Implementer => "Implementer",
    })
}

/// Progress label shown on a chip or tray row (`subagentRunProgressLabel`).
pub fn subagent_run_progress_label(state: SubagentViewState, activity: Option<&str>) -> String {
    if state == SubagentViewState::Running
        && let Some(act) = activity.map(str::trim).filter(|s| !s.is_empty())
    {
        return act.to_owned();
    }
    if state == SubagentViewState::NeedsAttention {
        return match aiden_subagents::wire::subagent_pending_question(state.wire_name(), activity) {
            Some(question) => format!("Waiting on you: {question}"),
            None => "Waiting on you".to_owned(),
        };
    }
    state.label().to_owned()
}

/// Activity mark glyph for a subagent (`subagentActivityMark`).
pub fn subagent_activity_mark(
    state: SubagentViewState,
    role: Option<SubagentRole>,
    activity: Option<&str>,
) -> ActivityMark {
    if matches!(state, SubagentViewState::Queued | SubagentViewState::Starting) {
        return ActivityMark::Bounce;
    }
    if state == SubagentViewState::NeedsAttention {
        return ActivityMark::Glance;
    }
    let act = activity.unwrap_or("");
    if ["Reading", "Listing", "Matching", "Searching"].iter().any(|prefix| {
        act.starts_with(prefix) && act[prefix.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric())
    }) {
        return ActivityMark::ScanGrid;
    }
    if act == "Reviewing workspace context" {
        return ActivityMark::TriStep;
    }
    if act == "Writing its report" || act == "Writing a bounded report" {
        return ActivityMark::Compose;
    }
    match role {
        Some(SubagentRole::Scout) => ActivityMark::ScanGrid,
        Some(SubagentRole::Planner) => ActivityMark::TriStep,
        _ => ActivityMark::QuadShuffle,
    }
}

/// How long a snapshot has worked (`subagentSnapshotElapsedMilliseconds`).
pub fn subagent_snapshot_elapsed_ms(snapshot: &SubagentRunSnapshot, now_ms: i64) -> u64 {
    let f = snapshot_fields(snapshot);
    let end = if f.state.is_active() { now_ms.max(f.started_at) } else { f.finished_at.unwrap_or(f.updated_at) };
    (end - f.started_at).max(0) as u64
}

/// Formats elapsed duration (`formatSubagentElapsed`): `5s`, `1m 5s`, `2h 3m 4s`, `1d 2h 3m`.
pub fn format_subagent_elapsed(milliseconds: u64) -> String {
    let total_seconds = milliseconds / 1_000;
    let days = total_seconds / 86_400;
    let hours = (total_seconds % 86_400) / 3_600;
    let minutes = (total_seconds % 3_600) / 60;
    let seconds = total_seconds % 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

/// Longest elapsed time across a batch of snapshots (`longestSubagentElapsedLabel`).
pub fn longest_subagent_elapsed_label<'a>(
    snapshots: impl IntoIterator<Item = Option<&'a SubagentRunSnapshot>>,
    now_ms: i64,
) -> Option<String> {
    snapshots.into_iter().flatten().map(|s| subagent_snapshot_elapsed_ms(s, now_ms)).max().map(format_subagent_elapsed)
}

/// Formatted model details for tooltips/cards (`subagentModelDisplay`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentModelDisplay {
    pub model: String,
    pub effort: Option<&'static str>,
    pub selection: Option<&'static str>,
    pub child_specific: bool,
    pub spoken: String,
}

pub fn subagent_model_display(snapshot: &SubagentRunSnapshot) -> SubagentModelDisplay {
    let f = snapshot_fields(snapshot);
    let model = match f.provider_id {
        Some(provider) => format!("{provider}/{}", f.model_id),
        None => f.model_id.to_owned(),
    };
    let effort = f.thinking_level.and_then(|l| match l {
        "off" => Some("Off"),
        "low" => Some("Low"),
        "medium" => Some("Medium"),
        "high" => Some("High"),
        "xhigh" => Some("Extra high"),
        "max" => Some("Max"),
        _ => None,
    });
    let selection = f.model_selection.map(|sel| match sel {
        SubagentModelSelectionSource::Inherited if f.depth <= 1 => "Same as main chat",
        SubagentModelSelectionSource::Inherited => "Same as the helper that started it",
        SubagentModelSelectionSource::Requested => "Chosen by the agent",
        SubagentModelSelectionSource::Configured => "From subagent settings",
        SubagentModelSelectionSource::RoleLocked => "Locked by role setting",
    });
    let child_specific = f.model_selection.is_some_and(|s| s != SubagentModelSelectionSource::Inherited);
    let spoken = match effort {
        Some(e) => format!("Model {model}, effort {}", e.to_lowercase()),
        None => format!("Model {model}"),
    };
    SubagentModelDisplay { model, effort, selection, child_specific, spoken }
}

/// Plain-English milestone label (`subagentMilestoneLabel`).
pub fn subagent_milestone_label(kind: SubagentMilestoneKind, in_progress: bool) -> &'static str {
    match (kind, in_progress) {
        (SubagentMilestoneKind::Reading, _) => "Read a file",
        (SubagentMilestoneKind::Listing, _) => "Looked in a folder",
        (SubagentMilestoneKind::Matching, _) => "Found files by name",
        (SubagentMilestoneKind::Searching, _) => "Searched the files",
        (SubagentMilestoneKind::Inspecting, _) => "Used a tool",
        (SubagentMilestoneKind::Composing, true) => "Writing its report",
        (SubagentMilestoneKind::Composing, false) => "Wrote its report",
        (SubagentMilestoneKind::Verifying, true) => "Verifying the work",
        (SubagentMilestoneKind::Verifying, false) => "Verified the work",
        (SubagentMilestoneKind::WorkflowStarted, _) => "Started workflow lane",
        (SubagentMilestoneKind::StageCompleted, _) => "Completed stage",
        (SubagentMilestoneKind::LaneBlocked, _) => "Blocked lane",
        (SubagentMilestoneKind::StageSkipped, _) => "Skipped stage",
        (SubagentMilestoneKind::StageReused, _) => "Reused verified stage",
    }
}

/// Humanized display name for a helper's model id (`subagentModelName`).
pub fn subagent_model_name(model_id: &str) -> String {
    let tail = model_id.rsplit('/').next().unwrap_or(model_id);
    let tail = tail.rsplit(':').next().unwrap_or(tail);
    tail.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let lower = part.to_lowercase();
            match lower.as_str() {
                "gpt" => "GPT".to_owned(),
                "glm" => "GLM".to_owned(),
                "llm" => "LLM".to_owned(),
                "api" => "API".to_owned(),
                "ai" => "AI".to_owned(),
                _ => {
                    let mut chars = lower.chars();
                    match chars.next() {
                        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                        None => String::new(),
                    }
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `"Claude Haiku · Extra high"` — effort omitted when off or absent (`subagentModelLine`).
pub fn subagent_model_line(snapshot: &SubagentRunSnapshot) -> String {
    let f = snapshot_fields(snapshot);
    let name = subagent_model_name(f.model_id);
    let effort = f.thinking_level.and_then(|lvl| match lvl {
        "off" => None,
        "low" => Some("Low"),
        "medium" => Some("Medium"),
        "high" => Some("High"),
        "xhigh" => Some("Extra high"),
        "max" => Some("Max"),
        _ => None,
    });
    match effort {
        Some(e) => format!("{name} · {e}"),
        None => name,
    }
}

/// Returns the snapshot if the run is active and stoppable (V2 runs, foreground or background).
pub fn subagent_stoppable_snapshot(view: &SubagentRunView) -> Option<&SubagentRunSnapshot> {
    if !view.state.is_active() {
        return None;
    }
    let snap = view.snapshot.as_ref()?;
    matches!(snap, SubagentRunSnapshot::V2(_)).then_some(snap)
}

/// One deduplicated subagent row in a chat (`SubagentRunView`).
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentRunView {
    pub run_id: String,
    pub generation_id: String,
    pub label: String,
    pub role: Option<SubagentRole>,
    pub state: SubagentViewState,
    pub terminal: bool,
    pub sort_key: String,
    pub reference_message_id: Option<String>,
    pub snapshot: Option<SubagentRunSnapshot>,
}

/// `SubagentOverviewSummary` (`renderer/lib/subagent-panel-state.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentOverviewSummary {
    pub primary: String,
    pub secondary: String,
    pub aria_label: String,
}

/// `subagentOverviewSummary`: "1 waiting on you · 2 running", most urgent first.
pub fn subagent_overview_summary(runs: &[SubagentRunView]) -> SubagentOverviewSummary {
    let states: Vec<SubagentViewState> = runs.iter().map(|r| r.state).collect();
    let parts: Vec<String> =
        subagent_status_counts(&states).into_iter().map(|(word, count)| format!("{count} {}", word.lower())).collect();
    let secondary = if parts.len() > 1 { parts[1..].join(" · ") } else { String::new() };
    SubagentOverviewSummary {
        primary: parts.first().cloned().unwrap_or_else(|| "No subagents".to_owned()),
        secondary: if secondary.is_empty() { format!("{} total", runs.len()) } else { secondary },
        aria_label: if parts.is_empty() { "No subagents".to_owned() } else { parts.join(", ") },
    }
}

/// Status grouping id (`SubagentRunStatusGroupId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubagentRunStatusGroupId {
    Running,
    NeedsAttention,
    Failed,
    Stopped,
    Completed,
}

impl SubagentRunStatusGroupId {
    pub const ALL: [Self; 5] = [Self::Running, Self::NeedsAttention, Self::Failed, Self::Stopped, Self::Completed];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::NeedsAttention => "Waiting on you",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
            Self::Completed => "Done",
        }
    }

    pub const fn from_state(state: SubagentViewState) -> Self {
        match state {
            SubagentViewState::Queued | SubagentViewState::Starting | SubagentViewState::Running => Self::Running,
            SubagentViewState::NeedsAttention => Self::NeedsAttention,
            SubagentViewState::Failed | SubagentViewState::TimedOut => Self::Failed,
            SubagentViewState::Unknown | SubagentViewState::Stopped | SubagentViewState::Interrupted => Self::Stopped,
            SubagentViewState::Completed | SubagentViewState::Finished => Self::Completed,
        }
    }
}

/// One status group for Quick View (`SubagentRunStatusGroup`).
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentRunStatusGroup {
    pub id: SubagentRunStatusGroupId,
    pub title: &'static str,
    pub runs: Vec<SubagentRunView>,
}

/// Groups runs by outcome in display order, omitting empty groups (`groupSubagentRunsByStatus`).
pub fn group_subagent_runs_by_status(runs: &[SubagentRunView]) -> Vec<SubagentRunStatusGroup> {
    let mut buckets: [Vec<SubagentRunView>; 5] = Default::default();
    for run in runs {
        let idx = match SubagentRunStatusGroupId::from_state(run.state) {
            SubagentRunStatusGroupId::Running => 0,
            SubagentRunStatusGroupId::NeedsAttention => 1,
            SubagentRunStatusGroupId::Failed => 2,
            SubagentRunStatusGroupId::Stopped => 3,
            SubagentRunStatusGroupId::Completed => 4,
        };
        buckets[idx].push(run.clone());
    }
    SubagentRunStatusGroupId::ALL
        .into_iter()
        .zip(buckets)
        .filter_map(|(id, runs)| (!runs.is_empty()).then_some(SubagentRunStatusGroup { id, title: id.title(), runs }))
        .collect()
}

/// Combines persisted message references and live snapshots into deduplicated run views
/// (`buildSubagentRunViews`; see [`crate::subagent_view_state::build_subagent_run_views_from_references`]).
pub fn build_subagent_run_views(
    chat_id: &str,
    messages: &[aiden_protocol::ChatMessage],
    snapshots: &[SubagentRunSnapshot],
    workspace_id: Option<&str>,
) -> Vec<SubagentRunView> {
    let references: Vec<crate::subagent_view_state::SubagentReferenceMessage> =
        messages.iter().map(crate::subagent_view_state::SubagentReferenceMessage::from_chat_message).collect();
    crate::subagent_view_state::build_subagent_run_views_from_references(
        chat_id,
        &references,
        snapshots.iter().map(crate::subagent_view_state::SubagentSnapshotArg::Unchecked),
        workspace_id,
    )
}

/// Parses `message.extra["subagents"]` as a validated `SubagentMessageReferenceV1`.
pub fn parse_message_subagent_reference(message: &aiden_protocol::ChatMessage) -> Option<SubagentMessageReferenceV1> {
    let raw = message.extra.get("subagents")?;
    let val = serde_json::to_value(raw).ok()?;
    parse_subagent_message_reference_v1(&val)
}

pub use crate::subagent_helper_chat::subagent_failure_reason;

/// Composer floating pill batch model (`SubagentPillModel`).
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentPillModel {
    pub runs: Vec<SubagentRunView>,
    pub active_count: usize,
    pub attention: Option<SubagentRunView>,
    pub latest: Option<SubagentRunView>,
}

/// Picks the runs shown in the composer floating pill (`subagentPillModel`).
pub fn subagent_pill_model(
    views: &[SubagentRunView],
    latched_generation_ids: &[String],
    dismissed_run_ids: &[String],
) -> Option<SubagentPillModel> {
    let dismissed: BTreeSet<&str> = dismissed_run_ids.iter().map(String::as_str).collect();
    let visible: Vec<&SubagentRunView> = views
        .iter()
        .filter(|v| !dismissed.contains(v.run_id.as_str()) || v.state == SubagentViewState::NeedsAttention)
        .collect();
    let mut generations: BTreeSet<&str> = latched_generation_ids.iter().map(String::as_str).collect();
    for v in &visible {
        if v.state.is_active() {
            generations.insert(v.generation_id.as_str());
        }
    }
    if generations.is_empty() {
        return None;
    }
    let runs: Vec<SubagentRunView> =
        visible.into_iter().filter(|v| generations.contains(v.generation_id.as_str())).cloned().collect();
    if runs.is_empty() {
        return None;
    }
    let active: Vec<&SubagentRunView> = runs.iter().filter(|r| r.state.is_active()).collect();
    let active_count = active.len();
    let attention = runs.iter().find(|r| r.state == SubagentViewState::NeedsAttention).cloned();
    let latest = active
        .iter()
        .filter(|r| r.state == SubagentViewState::Running)
        .max_by_key(|r| r.snapshot.as_ref().map_or(0, |s| snapshot_fields(s).updated_at))
        .copied()
        .or_else(|| active.first().copied())
        .cloned();
    Some(SubagentPillModel { runs, active_count, attention, latest })
}

const MAX_DISMISSED_RUN_IDS: usize = 200;

#[derive(Debug, Clone, Default)]
struct BatchLatch {
    generation_ids: Vec<String>,
    ongoing: bool,
    dismissed_run_ids: Vec<String>,
}

/// Stateful per-chat batch latch mirroring `useSubagentComposerPill`.
#[derive(Debug, Clone, Default)]
pub struct SubagentPillController {
    latches: BTreeMap<String, BatchLatch>,
    visit_chat_id: Option<String>,
    visit_generations: BTreeSet<String>,
    visit_saw_active: bool,
}

impl SubagentPillController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Syncs the controller with the current chat's views (`None` while panel holds another chat's views)
    /// and returns the resulting `SubagentPillModel`.
    pub fn sync(
        &mut self,
        chat_id: &str,
        views: Option<&[SubagentRunView]>,
        enabled: bool,
    ) -> Option<SubagentPillModel> {
        let Some(chat_views) = views else {
            self.visit_chat_id = None;
            self.visit_generations.clear();
            self.visit_saw_active = false;
            return None;
        };
        if self.visit_chat_id.as_deref() != Some(chat_id) {
            self.visit_chat_id = Some(chat_id.to_owned());
            self.visit_generations.clear();
            self.visit_saw_active = false;
        }
        for v in chat_views {
            self.visit_generations.insert(v.generation_id.clone());
            if v.state.is_active() {
                self.visit_saw_active = true;
            }
        }

        let latch = self.latches.entry(chat_id.to_owned()).or_default();
        let dismissed: BTreeSet<&str> = latch.dismissed_run_ids.iter().map(String::as_str).collect();
        let mut active_gens: Vec<String> = Vec::new();
        for v in chat_views {
            if v.state.is_active()
                && (!dismissed.contains(v.run_id.as_str()) || v.state == SubagentViewState::NeedsAttention)
                && !active_gens.contains(&v.generation_id)
            {
                active_gens.push(v.generation_id.clone());
            }
        }

        if active_gens.is_empty() {
            if latch.ongoing {
                let all_seen = latch.generation_ids.iter().all(|g| self.visit_generations.contains(g));
                if self.visit_saw_active || all_seen {
                    latch.ongoing = false;
                }
            }
        } else if latch.ongoing {
            for g in active_gens {
                if !latch.generation_ids.contains(&g) {
                    latch.generation_ids.push(g);
                }
            }
        } else {
            latch.generation_ids = active_gens;
            latch.ongoing = true;
        }

        if !enabled {
            return None;
        }
        subagent_pill_model(chat_views, &latch.generation_ids, &latch.dismissed_run_ids)
    }

    /// Dismisses/hides the currently shown batch runs for `chat_id`.
    pub fn dismiss(&mut self, chat_id: &str, shown_run_ids: &[String]) {
        let latch = self.latches.entry(chat_id.to_owned()).or_default();
        for id in shown_run_ids {
            if !latch.dismissed_run_ids.contains(id) {
                latch.dismissed_run_ids.push(id.clone());
            }
        }
        if latch.dismissed_run_ids.len() > MAX_DISMISSED_RUN_IDS {
            let excess = latch.dismissed_run_ids.len() - MAX_DISMISSED_RUN_IDS;
            latch.dismissed_run_ids.drain(0..excess);
        }
        latch.generation_ids.clear();
        latch.ongoing = false;
    }
}
