//! Serde-compatible wire shapes matching `renderer/shared/subagent-runs.ts` and
//! `renderer/shared/subagent-transcript.ts`.
//!
//! Shared directly with `G-subui`, `G-subtools`, `aiden-desktop`, and `aiden-server`.

use aiden_json::Value;
use serde::{Deserialize, Serialize};

pub const SUBAGENT_RUN_SNAPSHOT_VERSION: u8 = 1;
pub const SUBAGENT_RUN_SNAPSHOT_VERSION_V2: u8 = 2;
pub const SUBAGENT_TRANSCRIPT_VERSION: u8 = 1;
pub const MAX_SUBAGENT_RUNS_PER_GENERATION: usize = 8;
pub const MAX_SUBAGENT_LABEL_CHARS: usize = 120;
pub const MAX_SUBAGENT_TASK_PREVIEW_CHARS: usize = 240;
pub const MAX_SUBAGENT_ACTIVITY_CHARS: usize = 160;
pub const MAX_SUBAGENT_LATEST_TEXT_CHARS: usize = 2_000;
pub const MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS: usize = 12_000;
pub const MAX_SUBAGENT_ERROR_CHARS: usize = 240;
pub const MAX_SUBAGENT_WARNINGS: usize = 5;
pub const MAX_SUBAGENT_WARNING_CHARS: usize = 240;
pub const MAX_SUBAGENT_MILESTONES: usize = 12;
pub const MAX_SUBAGENT_TRANSCRIPT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_SUBAGENT_TRANSCRIPT_ENTRIES: usize = 600;
pub const MAX_SUBAGENT_TRANSCRIPT_TEXT_CHARS: usize = 200_000;

/// Built-in subagent role (`SubagentSnapshotRole`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentRole {
    Scout,
    Planner,
    Reviewer,
    Implementer,
}

impl SubagentRole {
    pub const ALL: [Self; 4] = [Self::Scout, Self::Planner, Self::Reviewer, Self::Implementer];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scout => "scout",
            Self::Planner => "planner",
            Self::Reviewer => "reviewer",
            Self::Implementer => "implementer",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "scout" => Some(Self::Scout),
            "planner" => Some(Self::Planner),
            "reviewer" => Some(Self::Reviewer),
            "implementer" => Some(Self::Implementer),
            _ => None,
        }
    }
}

/// Execution mode (`SubagentExecutionModeV2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentExecutionModeV2 {
    Foreground,
    Background,
}

/// Context mode (`SubagentContextModeV2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentContextModeV2 {
    Fresh,
    Fork,
}

/// V1 run state (`SubagentRunState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentRunState {
    Queued,
    Starting,
    Running,
    Completed,
    Failed,
    TimedOut,
    Interrupted,
}

impl SubagentRunState {
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Starting | Self::Running)
    }

    pub const fn is_terminal(self) -> bool {
        !self.is_active()
    }
}

/// V2 run state (`SubagentRunStateV2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentRunStateV2 {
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
}

impl SubagentRunStateV2 {
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Starting | Self::Running | Self::NeedsAttention)
    }

    pub const fn is_terminal(self) -> bool {
        !self.is_active()
    }

    pub const fn as_v1(self) -> SubagentRunState {
        match self {
            Self::Queued => SubagentRunState::Queued,
            Self::Starting => SubagentRunState::Starting,
            Self::Running | Self::NeedsAttention => SubagentRunState::Running,
            Self::Completed => SubagentRunState::Completed,
            Self::Failed | Self::Unknown => SubagentRunState::Failed,
            Self::TimedOut => SubagentRunState::TimedOut,
            Self::Interrupted | Self::Stopped => SubagentRunState::Interrupted,
        }
    }
}

/// Renderer-safe milestone kind (`SubagentMilestoneKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentMilestoneKind {
    Reading,
    Listing,
    Matching,
    Searching,
    Inspecting,
    Composing,
    Verifying,
    WorkflowStarted,
    StageCompleted,
    LaneBlocked,
    StageSkipped,
    StageReused,
}

/// Projection notice kind (`SubagentProjectionNoticeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentProjectionNoticeKind {
    TaskTruncated,
    ReportTruncated,
    DisplayFiltered,
}

/// How a child's model was chosen (`SubagentModelSelectionSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentModelSelectionSource {
    Inherited,
    Requested,
    Configured,
    RoleLocked,
}

/// Closed acceptance status (`SubagentAcceptanceStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentAcceptanceStatus {
    Pending,
    PendingReview,
    Accepted,
    Rejected,
}

/// Closed watchdog status (`SubagentWatchdogStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentWatchdogStatus {
    Passed,
    Concern,
    Blocked,
    Unavailable,
}

/// Workflow lane status (`SubagentWorkflowLaneStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentWorkflowLaneStatus {
    Running,
    Completed,
    Blocked,
    Failed,
    Skipped,
}

/// Workflow isolation (`SubagentWorkflowIsolation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubagentWorkflowIsolation {
    Shared,
    LaneWorktree,
}

/// Declarative workflow metadata on V2 snapshots (`SubagentWorkflowMetaV1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubagentWorkflowMetaV1 {
    pub workflow_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_label: Option<String>,
    pub lane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane_label: Option<String>,
    pub lane_index: u32,
    pub stage_key: String,
    pub stage_index: u32,
    pub stage_count: u32,
    pub lane_status: SubagentWorkflowLaneStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by_stage_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<SubagentWorkflowIsolation>,
}

/// Disposition of a managed Git worktree (`SubagentWorktreeDisposition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentWorktreeDisposition {
    Active,
    Cleaned,
    RetainedDirty,
    RetainedCommits,
    Discarded,
}

/// Renderer- and Remote-safe summary of a subagent's managed Git worktree (`SubagentWorktreeSummary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentWorktreeSummary {
    pub branch: String,
    pub disposition: SubagentWorktreeDisposition,
    pub changed_file_count: u32,
    pub ahead_commit_count: u32,
    pub changed_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat_line: Option<String>,
}

/// Numeric-only usage breakdown (`SubagentRunUsageSummaryV2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubagentRunUsageSummaryV2 {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    pub turns: u32,
    #[serde(default, alias = "estimatedCostUsd", skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// Monotonically merge two numeric usage summaries (`mergeMonotonicSubagentRunUsage`).
/// Keeps the element-wise maximum so stale/partial completions never regress recorded usage,
/// and preserves a prior non-null cost when the incoming update omits it.
#[must_use]
pub fn merge_monotonic_subagent_run_usage(
    prev: Option<&SubagentRunUsageSummaryV2>,
    next: Option<&SubagentRunUsageSummaryV2>,
) -> Option<SubagentRunUsageSummaryV2> {
    match (prev, next) {
        (None, None) => None,
        (Some(p), None) => Some(p.clone()),
        (None, Some(n)) => Some(n.clone()),
        (Some(p), Some(n)) => {
            let input_tokens = p.input_tokens.max(n.input_tokens);
            let output_tokens = p.output_tokens.max(n.output_tokens);
            let cache_read_tokens = p.cache_read_tokens.max(n.cache_read_tokens);
            let cache_write_tokens = p.cache_write_tokens.max(n.cache_write_tokens);
            let computed_total = input_tokens
                .saturating_add(output_tokens)
                .saturating_add(cache_read_tokens)
                .saturating_add(cache_write_tokens);
            let total_tokens = p.total_tokens.max(n.total_tokens).max(computed_total);
            let cost_usd = match (p.cost_usd, n.cost_usd) {
                (Some(a), Some(b)) if a.is_finite() && b.is_finite() => Some(a.max(b)),
                (Some(a), _) if a.is_finite() => Some(a),
                (_, Some(b)) if b.is_finite() => Some(b),
                _ => None,
            };
            Some(SubagentRunUsageSummaryV2 {
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
                total_tokens,
                turns: p.turns.max(n.turns),
                cost_usd,
            })
        }
    }
}

/// TS `MAX_SUBAGENT_USAGE_TOKEN_COUNT`.
pub const MAX_SUBAGENT_USAGE_TOKEN_COUNT: u64 = 1_000_000_000_000;
/// TS `MAX_SUBAGENT_USAGE_TURNS`.
pub const MAX_SUBAGENT_USAGE_TURNS: u32 = 10_000;
/// TS `MAX_SUBAGENT_USAGE_COST_USD`.
pub const MAX_SUBAGENT_USAGE_COST_USD: f64 = 100_000.0;

/// One usage increment for [`accumulate_subagent_run_usage`] (TS `delta`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SubagentRunUsageDelta {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub turns: u32,
    pub estimated_cost_usd: Option<f64>,
}

/// 1:1 port of TS `accumulateSubagentRunUsage`: clamped integer sums; the cost is added only
/// when positive and finite and is rounded to six decimals.
#[must_use]
pub fn accumulate_subagent_run_usage(
    current: Option<&SubagentRunUsageSummaryV2>,
    delta: SubagentRunUsageDelta,
) -> SubagentRunUsageSummaryV2 {
    let clamp = |prev: u64, add: u64| prev.saturating_add(add).min(MAX_SUBAGENT_USAGE_TOKEN_COUNT);
    let input_tokens = clamp(current.map_or(0, |c| c.input_tokens), delta.input_tokens);
    let output_tokens = clamp(current.map_or(0, |c| c.output_tokens), delta.output_tokens);
    let cache_read_tokens = clamp(current.map_or(0, |c| c.cache_read_tokens), delta.cache_read_tokens);
    let cache_write_tokens = clamp(current.map_or(0, |c| c.cache_write_tokens), delta.cache_write_tokens);
    let turns = current.map_or(0, |c| c.turns).saturating_add(delta.turns).min(MAX_SUBAGENT_USAGE_TURNS);
    let cost_add = delta.estimated_cost_usd.filter(|c| c.is_finite() && *c > 0.0);
    let prior_cost = current.and_then(|c| c.cost_usd);
    let cost_usd = (prior_cost.is_some() || cost_add.is_some()).then(|| {
        let raw = (prior_cost.unwrap_or(0.0) + cost_add.unwrap_or(0.0)).min(MAX_SUBAGENT_USAGE_COST_USD);
        (raw * 1_000_000.0).round() / 1_000_000.0
    });
    SubagentRunUsageSummaryV2 {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        total_tokens: input_tokens
            .saturating_add(output_tokens)
            .saturating_add(cache_read_tokens)
            .saturating_add(cache_write_tokens),
        turns,
        cost_usd,
    }
}

/// 1:1 port of TS `parseSubagentRunUsageSummaryV2`: exact keys, non-negative integers within the
/// caps, and an optional finite non-negative (not `-0`) cost rounded to six decimals.
#[must_use]
pub fn parse_subagent_run_usage_summary_v2(value: &serde_json::Value) -> Option<SubagentRunUsageSummaryV2> {
    const REQUIRED: [&str; 5] = ["inputTokens", "outputTokens", "cacheReadTokens", "cacheWriteTokens", "turns"];
    let record = value.as_object()?;
    if !REQUIRED.iter().all(|k| record.contains_key(*k))
        || record.keys().any(|k| !REQUIRED.contains(&k.as_str()) && k != "estimatedCostUsd")
    {
        return None;
    }
    let int = |key: &str, max: u64| -> Option<u64> {
        let v = record.get(key)?;
        let n = v.as_u64().or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0).map(|f| f as u64))?;
        (n <= max).then_some(n)
    };
    let input_tokens = int("inputTokens", MAX_SUBAGENT_USAGE_TOKEN_COUNT)?;
    let output_tokens = int("outputTokens", MAX_SUBAGENT_USAGE_TOKEN_COUNT)?;
    let cache_read_tokens = int("cacheReadTokens", MAX_SUBAGENT_USAGE_TOKEN_COUNT)?;
    let cache_write_tokens = int("cacheWriteTokens", MAX_SUBAGENT_USAGE_TOKEN_COUNT)?;
    let turns = u32::try_from(int("turns", u64::from(MAX_SUBAGENT_USAGE_TURNS))?).ok()?;
    let cost_usd = match record.get("estimatedCostUsd") {
        None => None,
        Some(v) => {
            let c = v.as_f64()?;
            if !c.is_finite() || c < 0.0 || (c == 0.0 && c.is_sign_negative()) || c > MAX_SUBAGENT_USAGE_COST_USD {
                return None;
            }
            Some((c * 1_000_000.0).round() / 1_000_000.0)
        }
    };
    Some(SubagentRunUsageSummaryV2 {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        total_tokens: input_tokens + output_tokens + cache_read_tokens + cache_write_tokens,
        turns,
        cost_usd,
    })
}

/// 1:1 port of TS `subagentRunUsageDeltaFromAssistantMessage` (a pi `AssistantMessage` value).
#[must_use]
pub fn subagent_run_usage_delta_from_assistant_message(message: &serde_json::Value) -> Option<SubagentRunUsageDelta> {
    let usage = message.as_object()?.get("usage")?.as_object()?;
    let positive = |key: &str| {
        usage
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .filter(|f| f.is_finite() && *f > 0.0)
            .map_or(0, |f| f.floor() as u64)
    };
    Some(SubagentRunUsageDelta {
        input_tokens: positive("input"),
        output_tokens: positive("output"),
        cache_read_tokens: positive("cacheRead"),
        cache_write_tokens: positive("cacheWrite"),
        turns: 1,
        estimated_cost_usd: usage.get("cost").and_then(|c| c.get("total")).and_then(serde_json::Value::as_f64),
    })
}

/// 1:1 port of TS `subagentRunUsageProgresses`.
#[must_use]
pub fn subagent_run_usage_progresses(
    current: Option<&SubagentRunUsageSummaryV2>,
    next: Option<&SubagentRunUsageSummaryV2>,
) -> bool {
    usage_progresses(current, next)
}

/// Renderer-safe effect activity (`SubagentEffectActivityV1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentEffectActivityV1 {
    pub version: u8,
    pub kind: String,
    pub state: String,
    pub label: String,
    pub updated_at: i64,
}

/// V1 run snapshot (`SubagentRunSnapshotV1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRunSnapshotV1 {
    pub version: u8,
    pub run_id: String,
    pub group_id: String,
    pub generation_id: String,
    pub child_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub revision: u64,
    pub role: SubagentRole,
    pub label: String,
    pub task_preview: String,
    pub state: SubagentRunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    pub started_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_selection: Option<SubagentModelSelectionSource>,
    pub turns: u32,
    pub tools: u32,
    pub tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestones: Option<Vec<SubagentMilestoneKind>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection_notices: Option<Vec<SubagentProjectionNoticeKind>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_markdown: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub warnings: Vec<String>,
}

/// V2 run snapshot (`SubagentRunSnapshotV2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRunSnapshotV2 {
    pub version: u8,
    pub run_id: String,
    pub group_id: String,
    pub generation_id: String,
    pub child_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub revision: u64,
    pub role: SubagentRole,
    pub label: String,
    pub task_preview: String,
    pub state: SubagentRunStateV2,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    pub started_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_selection: Option<SubagentModelSelectionSource>,
    pub turns: u32,
    pub tools: u32,
    pub tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestones: Option<Vec<SubagentMilestoneKind>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection_notices: Option<Vec<SubagentProjectionNoticeKind>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_markdown: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of_run_id: Option<String>,
    pub depth: u32,
    pub execution: SubagentExecutionModeV2,
    pub context: SubagentContextModeV2,
    pub authority_revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_summary: Option<SubagentWorktreeSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance_status: Option<SubagentAcceptanceStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watchdog_status: Option<SubagentWatchdogStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<SubagentRunUsageSummaryV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<SubagentWorkflowMetaV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_resume_workflow: Option<bool>,
}

/// Union of V1 and V2 run snapshots (`SubagentRunSnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SubagentRunSnapshot {
    V2(Box<SubagentRunSnapshotV2>),
    V1(Box<SubagentRunSnapshotV1>),
}

/// Bounded item inside [`SubagentMessageReferenceV1`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentMessageReferenceItemV1 {
    pub run_id: String,
    pub label: String,
    pub role: SubagentRole,
    pub state: SubagentRunState,
}

/// Bounded reference copied onto a terminal assistant message (`SubagentMessageReferenceV1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentMessageReferenceV1 {
    pub version: u8,
    pub generation_id: String,
    pub run_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<SubagentMessageReferenceItemV1>>,
    pub total: usize,
    pub completed: usize,
    pub failed: usize,
    pub timed_out: usize,
    pub interrupted: usize,
}

/// One entry in a helper transcript (`SubagentTranscriptEntry`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubagentTranscriptEntry {
    Task {
        text: String,
        #[serde(rename = "previousRunId", default, skip_serializing_if = "Option::is_none")]
        previous_run_id: Option<String>,
    },
    Message {
        text: String,
        steps: Vec<Value>,
        #[serde(rename = "startedAt")]
        started_at: i64,
        #[serde(rename = "finishedAt", default, skip_serializing_if = "Option::is_none")]
        finished_at: Option<i64>,
    },
}

/// Full saved transcript for one helper run (`SubagentTranscriptV1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentTranscriptV1 {
    pub version: u8,
    pub run_id: String,
    pub revision: u64,
    pub trimmed: bool,
    pub entries: Vec<SubagentTranscriptEntry>,
}

/// One changed entry inside a live transcript update (`SubagentTranscriptChange`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentTranscriptChange {
    pub index: usize,
    pub entry: SubagentTranscriptEntry,
}

/// Live incremental transcript update (`SubagentTranscriptUpdateV1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentTranscriptUpdateV1 {
    pub version: u8,
    pub run_id: String,
    pub base_revision: u64,
    pub revision: u64,
    pub trimmed: bool,
    pub entry_count: usize,
    pub changes: Vec<SubagentTranscriptChange>,
}

/// Stream notification for `chat:subagent-transcript` (`SubagentTranscriptNotification`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentTranscriptNotification {
    pub stream_id: String,
    pub update: SubagentTranscriptUpdateV1,
}

pub const SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY: &str = "Needs attention.";

fn has_control(value: &str, allow_newlines: bool) -> bool {
    value.chars().any(|ch| {
        let code = ch as u32;
        if allow_newlines && (code == 10 || code == 13) {
            return false;
        }
        code <= 31 || (127..=159).contains(&code) || code == 0x2028 || code == 0x2029
    })
}

fn is_safe_wire_text(value: &str, max_chars: usize, allow_newlines: bool) -> bool {
    !value.trim().is_empty()
        && value.encode_utf16().count() <= max_chars
        && !has_control(value, allow_newlines)
        && crate::safe_text::sanitize_subagent_snapshot_text(value) == value
}

fn is_v1_milestone(kind: SubagentMilestoneKind) -> bool {
    matches!(
        kind,
        SubagentMilestoneKind::Reading
            | SubagentMilestoneKind::Listing
            | SubagentMilestoneKind::Matching
            | SubagentMilestoneKind::Searching
            | SubagentMilestoneKind::Inspecting
            | SubagentMilestoneKind::Composing
    )
}

fn is_valid_thinking_level(level: &str) -> bool {
    aiden_shared::generation_thinking::GENERATION_THINKING_LEVELS.contains(&level)
}

/// Strict boundary parser matching `parseSubagentRunSnapshotV1` in `renderer/shared/subagent-runs.ts`.
pub fn parse_subagent_run_snapshot_v1(value: &serde_json::Value) -> Option<SubagentRunSnapshotV1> {
    let obj = value.as_object()?;
    const REQUIRED: &[&str] = &[
        "version",
        "runId",
        "groupId",
        "generationId",
        "childId",
        "chatId",
        "workspaceId",
        "revision",
        "role",
        "label",
        "taskPreview",
        "state",
        "startedAt",
        "updatedAt",
        "modelId",
        "turns",
        "tools",
        "tokens",
        "warnings",
    ];
    const OPTIONAL: &[&str] = &[
        "activity",
        "finishedAt",
        "milestones",
        "projectionNotices",
        "latestText",
        "terminalMarkdown",
        "error",
        "providerId",
        "thinkingLevel",
        "modelSelection",
    ];
    for req in REQUIRED {
        if !obj.contains_key(*req) {
            return None;
        }
    }
    for key in obj.keys() {
        if !REQUIRED.contains(&key.as_str()) && !OPTIONAL.contains(&key.as_str()) {
            return None;
        }
    }
    let parsed: SubagentRunSnapshotV1 = serde_json::from_value(value.clone()).ok()?;
    if parsed.version != SUBAGENT_RUN_SNAPSHOT_VERSION
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.run_id)
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.group_id)
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.generation_id)
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.child_id)
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.chat_id)
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.workspace_id)
        || parsed.revision < 1
        || !is_safe_wire_text(&parsed.label, MAX_SUBAGENT_LABEL_CHARS, false)
        || !is_safe_wire_text(&parsed.task_preview, MAX_SUBAGENT_TASK_PREVIEW_CHARS, false)
        || parsed.started_at < 0
        || parsed.updated_at < parsed.started_at
        || !is_safe_wire_text(&parsed.model_id, 160, false)
        || parsed.warnings.len() > MAX_SUBAGENT_WARNINGS
        || parsed.warnings.iter().any(|w| !is_safe_wire_text(w, MAX_SUBAGENT_WARNING_CHARS, false))
    {
        return None;
    }
    if let Some(ref provider_id) = parsed.provider_id
        && !is_safe_wire_text(provider_id, 160, false)
    {
        return None;
    }
    if let Some(ref level) = parsed.thinking_level
        && !is_valid_thinking_level(level)
    {
        return None;
    }
    if let Some(ref milestones) = parsed.milestones
        && (milestones.len() > MAX_SUBAGENT_MILESTONES || milestones.iter().any(|m| !is_v1_milestone(*m)))
    {
        return None;
    }
    if let Some(ref notices) = parsed.projection_notices {
        let unique: std::collections::HashSet<_> = notices.iter().copied().collect();
        if notices.len() > 3 || unique.len() != notices.len() {
            return None;
        }
    }
    if let Some(ref activity) = parsed.activity
        && !is_safe_wire_text(activity, MAX_SUBAGENT_ACTIVITY_CHARS, false)
    {
        return None;
    }
    if let Some(ref latest) = parsed.latest_text
        && !is_safe_wire_text(latest, MAX_SUBAGENT_LATEST_TEXT_CHARS, true)
    {
        return None;
    }
    if let Some(ref md) = parsed.terminal_markdown
        && !is_safe_wire_text(md, MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS, true)
    {
        return None;
    }
    if let Some(ref err) = parsed.error
        && !is_safe_wire_text(err, MAX_SUBAGENT_ERROR_CHARS, false)
    {
        return None;
    }
    if let Some(finished_at) = parsed.finished_at
        && (finished_at < 0 || finished_at < parsed.updated_at)
    {
        return None;
    }
    let has_report_truncated =
        parsed.projection_notices.as_ref().is_some_and(|n| n.contains(&SubagentProjectionNoticeKind::ReportTruncated));
    if has_report_truncated && parsed.terminal_markdown.is_none() {
        return None;
    }
    if parsed.state.is_active() {
        if parsed.latest_text.is_some()
            || parsed.terminal_markdown.is_some()
            || parsed.error.is_some()
            || !parsed.warnings.is_empty()
            || parsed.finished_at.is_some()
            || has_report_truncated
        {
            return None;
        }
    } else if parsed.finished_at.is_none() {
        return None;
    }
    Some(parsed)
}

/// Builds a bounded terminal message reference matching `subagentMessageReference`.
pub fn subagent_message_reference(
    generation_id: &str,
    snapshots: &[SubagentRunSnapshotV1],
) -> Option<SubagentMessageReferenceV1> {
    if !crate::safe_text::is_safe_subagent_identifier(generation_id) || snapshots.is_empty() {
        return None;
    }
    let mut runs = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for snapshot in snapshots {
        let val = serde_json::to_value(snapshot).ok()?;
        let Some(parsed) = parse_subagent_run_snapshot_v1(&val) else {
            continue;
        };
        if parsed.generation_id != generation_id || !parsed.state.is_terminal() || !seen.insert(parsed.run_id.clone()) {
            continue;
        }
        runs.push(parsed);
        if runs.len() == MAX_SUBAGENT_RUNS_PER_GENERATION {
            break;
        }
    }
    if runs.is_empty() {
        return None;
    }
    let run_ids = runs.iter().map(|r| r.run_id.clone()).collect();
    let items = runs
        .iter()
        .map(|r| SubagentMessageReferenceItemV1 {
            run_id: r.run_id.clone(),
            label: r.label.clone(),
            role: r.role,
            state: r.state,
        })
        .collect();
    let completed = runs.iter().filter(|r| r.state == SubagentRunState::Completed).count();
    let failed = runs.iter().filter(|r| r.state == SubagentRunState::Failed).count();
    let timed_out = runs.iter().filter(|r| r.state == SubagentRunState::TimedOut).count();
    let interrupted = runs.iter().filter(|r| r.state == SubagentRunState::Interrupted).count();
    Some(SubagentMessageReferenceV1 {
        version: SUBAGENT_RUN_SNAPSHOT_VERSION,
        generation_id: generation_id.to_owned(),
        run_ids,
        items: Some(items),
        total: runs.len(),
        completed,
        failed,
        timed_out,
        interrupted,
    })
}

/// Strict parser matching `parseSubagentMessageReferenceV1`.
pub fn parse_subagent_message_reference_v1(value: &serde_json::Value) -> Option<SubagentMessageReferenceV1> {
    let obj = value.as_object()?;
    const LEGACY_KEYS: &[&str] =
        &["version", "generationId", "runIds", "total", "completed", "failed", "timedOut", "interrupted"];
    let enriched = obj.len() == LEGACY_KEYS.len() + 1 && obj.contains_key("items");
    if obj.len() != LEGACY_KEYS.len() && !enriched {
        return None;
    }
    for key in LEGACY_KEYS {
        if !obj.contains_key(*key) {
            return None;
        }
    }
    for key in obj.keys() {
        if !LEGACY_KEYS.contains(&key.as_str()) && key != "items" {
            return None;
        }
    }
    if enriched {
        let raw_items = obj.get("items")?.as_array()?;
        for raw_item in raw_items {
            let item_obj = raw_item.as_object()?;
            if item_obj.len() != 4
                || !item_obj.contains_key("runId")
                || !item_obj.contains_key("label")
                || !item_obj.contains_key("role")
                || !item_obj.contains_key("state")
            {
                return None;
            }
        }
    }
    let parsed: SubagentMessageReferenceV1 = serde_json::from_value(value.clone()).ok()?;
    if parsed.version != SUBAGENT_RUN_SNAPSHOT_VERSION
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.generation_id)
        || parsed.run_ids.is_empty()
        || parsed.run_ids.len() > MAX_SUBAGENT_RUNS_PER_GENERATION
        || parsed.run_ids.iter().any(|id| !crate::safe_text::is_safe_subagent_identifier(id))
    {
        return None;
    }
    let unique_ids: std::collections::HashSet<&str> = parsed.run_ids.iter().map(String::as_str).collect();
    if unique_ids.len() != parsed.run_ids.len() {
        return None;
    }
    let sum =
        parsed.completed.checked_add(parsed.failed)?.checked_add(parsed.timed_out)?.checked_add(parsed.interrupted)?;
    if parsed.total != parsed.run_ids.len() || sum != parsed.total {
        return None;
    }
    if let Some(ref items) = parsed.items {
        if items.len() != parsed.run_ids.len() {
            return None;
        }
        let mut c = 0usize;
        let mut f = 0usize;
        let mut t = 0usize;
        let mut i = 0usize;
        for (idx, item) in items.iter().enumerate() {
            if !crate::safe_text::is_safe_subagent_identifier(&item.run_id)
                || item.run_id != parsed.run_ids[idx]
                || !is_safe_wire_text(&item.label, MAX_SUBAGENT_LABEL_CHARS, false)
                || !item.state.is_terminal()
            {
                return None;
            }
            match item.state {
                SubagentRunState::Completed => c += 1,
                SubagentRunState::Failed => f += 1,
                SubagentRunState::TimedOut => t += 1,
                SubagentRunState::Interrupted => i += 1,
                _ => return None,
            }
        }
        if c != parsed.completed || f != parsed.failed || t != parsed.timed_out || i != parsed.interrupted {
            return None;
        }
    }
    Some(parsed)
}

/// Monotonic lifecycle check for `acceptanceStatus` (`subagentAcceptanceStatusProgresses`).
pub fn subagent_acceptance_status_progresses(
    current: Option<SubagentAcceptanceStatus>,
    next: Option<SubagentAcceptanceStatus>,
) -> bool {
    match (current, next) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(c), Some(n)) if c == n => true,
        (
            Some(SubagentAcceptanceStatus::Pending),
            Some(
                SubagentAcceptanceStatus::PendingReview
                | SubagentAcceptanceStatus::Accepted
                | SubagentAcceptanceStatus::Rejected,
            ),
        ) => true,
        (
            Some(SubagentAcceptanceStatus::PendingReview),
            Some(SubagentAcceptanceStatus::Accepted | SubagentAcceptanceStatus::Rejected),
        ) => true,
        _ => false,
    }
}

/// Monotonic check for `watchdogStatus` (`subagentWatchdogStatusProgresses`).
pub fn subagent_watchdog_status_progresses(
    current: Option<SubagentWatchdogStatus>,
    next: Option<SubagentWatchdogStatus>,
) -> bool {
    current.is_none() || next.is_some()
}

/// Monotonic check for `projectionNotices` (`subagentProjectionNoticesAreMonotonic`).
pub fn subagent_projection_notices_are_monotonic(
    current: Option<&[SubagentProjectionNoticeKind]>,
    next: Option<&[SubagentProjectionNoticeKind]>,
    allow_terminal_additions: bool,
) -> bool {
    let curr_set: std::collections::HashSet<_> = current.unwrap_or(&[]).iter().copied().collect();
    let next_set: std::collections::HashSet<_> = next.unwrap_or(&[]).iter().copied().collect();
    if curr_set.contains(&SubagentProjectionNoticeKind::TaskTruncated)
        != next_set.contains(&SubagentProjectionNoticeKind::TaskTruncated)
    {
        return false;
    }
    if curr_set.iter().any(|n| !next_set.contains(n)) {
        return false;
    }
    allow_terminal_additions || next_set.iter().all(|n| curr_set.contains(n))
}

/// Exact V2 snapshot parser (`parseSubagentRunSnapshotV2`).
pub fn parse_subagent_run_snapshot_v2(value: &serde_json::Value) -> Option<SubagentRunSnapshotV2> {
    let obj = value.as_object()?;
    const ALLOWED_V2_KEYS: &[&str] = &[
        "version",
        "runId",
        "groupId",
        "generationId",
        "childId",
        "chatId",
        "workspaceId",
        "revision",
        "role",
        "label",
        "taskPreview",
        "state",
        "startedAt",
        "updatedAt",
        "finishedAt",
        "modelId",
        "providerId",
        "thinkingLevel",
        "modelSelection",
        "turns",
        "tools",
        "tokens",
        "activity",
        "latestText",
        "milestones",
        "terminalMarkdown",
        "error",
        "warnings",
        "projectionNotices",
        "depth",
        "parentRunId",
        "retryOfRunId",
        "execution",
        "context",
        "authorityRevision",
        "worktreeSummary",
        "usage",
        "acceptanceStatus",
        "watchdogStatus",
        "agentName",
        "workflow",
        "canResumeWorkflow",
    ];
    for key in obj.keys() {
        if !ALLOWED_V2_KEYS.contains(&key.as_str()) {
            return None;
        }
    }
    let parsed: SubagentRunSnapshotV2 = serde_json::from_value(value.clone()).ok()?;
    validate_subagent_run_snapshot_v2(&parsed)?;
    v2_projection_v1(value, &parsed)?;
    Some(parsed)
}

/// Validates an already-constructed `SubagentRunSnapshotV2`.
pub fn validate_subagent_run_snapshot_v2(parsed: &SubagentRunSnapshotV2) -> Option<()> {
    if parsed.version != SUBAGENT_RUN_SNAPSHOT_VERSION_V2
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.run_id)
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.group_id)
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.generation_id)
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.child_id)
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.chat_id)
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.workspace_id)
        || !crate::safe_text::is_safe_subagent_identifier(&parsed.model_id)
        || parsed.revision == 0
        || parsed.updated_at < parsed.started_at
        || parsed.depth == 0
        || parsed.depth > 2
        || !is_safe_wire_text(&parsed.label, MAX_SUBAGENT_LABEL_CHARS, false)
        || !is_safe_wire_text(&parsed.task_preview, MAX_SUBAGENT_TASK_PREVIEW_CHARS, false)
        || parsed.warnings.len() > MAX_SUBAGENT_WARNINGS
    {
        return None;
    }
    if let Some(ref parent_run_id) = parsed.parent_run_id {
        if parsed.depth < 2
            || !crate::safe_text::is_safe_subagent_identifier(parent_run_id)
            || parent_run_id == &parsed.run_id
        {
            return None;
        }
    } else if parsed.depth > 1 {
        return None;
    }
    if parsed.state.is_terminal() {
        // TS checks this through the V1 projection: `finishedAt < updatedAt` is invalid.
        let finished = parsed.finished_at?;
        if finished < parsed.updated_at {
            return None;
        }
    } else if parsed.finished_at.is_some() {
        return None;
    }
    if let Some(ref activity) = parsed.activity
        && !is_safe_wire_text(activity, MAX_SUBAGENT_ACTIVITY_CHARS, false)
    {
        return None;
    }
    if let Some(ref latest) = parsed.latest_text
        && !is_safe_wire_text(latest, MAX_SUBAGENT_LATEST_TEXT_CHARS, true)
    {
        return None;
    }
    if let Some(ref milestones) = parsed.milestones
        && milestones.len() > MAX_SUBAGENT_MILESTONES
    {
        return None;
    }
    if let Some(ref md) = parsed.terminal_markdown
        && (!parsed.state.is_terminal() || !is_safe_wire_text(md, MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS, true))
    {
        return None;
    }
    if let Some(ref err) = parsed.error
        && (!parsed.state.is_terminal() || !is_safe_wire_text(err, MAX_SUBAGENT_ERROR_CHARS, false))
    {
        return None;
    }
    for w in &parsed.warnings {
        if !is_safe_wire_text(w, MAX_SUBAGENT_WARNING_CHARS, false) {
            return None;
        }
    }
    if let Some(ref notices) = parsed.projection_notices {
        let unique: std::collections::HashSet<_> = notices.iter().copied().collect();
        if notices.is_empty() || unique.len() != notices.len() {
            return None;
        }
    }
    if let Some(ref custom) = parsed.agent_name
        && (custom.is_empty()
            || custom.len() > 64
            || !custom.as_bytes()[0].is_ascii_lowercase() && !custom.as_bytes()[0].is_ascii_digit()
            || !custom.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'))
    {
        return None;
    }
    if let Some(ref wf) = parsed.workflow
        && (wf.stage_count == 0 || wf.stage_index >= wf.stage_count)
    {
        return None;
    }
    Some(())
}

/// Parses either a V1 or V2 subagent run snapshot.
pub fn parse_subagent_run_snapshot(value: &serde_json::Value) -> Option<SubagentRunSnapshot> {
    match value.get("version").and_then(serde_json::Value::as_u64) {
        Some(1) => parse_subagent_run_snapshot_v1(value).map(|s| SubagentRunSnapshot::V1(Box::new(s))),
        Some(2) => parse_subagent_run_snapshot_v2(value).map(|s| SubagentRunSnapshot::V2(Box::new(s))),
        _ => None,
    }
}

/// Projects a V2 snapshot to exact V1 wire representation (matching `projectSubagentRunSnapshotToV1`).
pub fn project_subagent_run_snapshot_to_v1(v2: &SubagentRunSnapshotV2) -> SubagentRunSnapshotV1 {
    let state = match v2.state {
        SubagentRunStateV2::Queued => SubagentRunState::Queued,
        SubagentRunStateV2::Starting => SubagentRunState::Starting,
        SubagentRunStateV2::Running | SubagentRunStateV2::NeedsAttention => SubagentRunState::Running,
        SubagentRunStateV2::Completed => SubagentRunState::Completed,
        SubagentRunStateV2::Failed => SubagentRunState::Failed,
        SubagentRunStateV2::TimedOut => SubagentRunState::TimedOut,
        SubagentRunStateV2::Stopped | SubagentRunStateV2::Interrupted | SubagentRunStateV2::Unknown => {
            SubagentRunState::Interrupted
        }
    };
    let activity = if v2.state == SubagentRunStateV2::NeedsAttention {
        v2.activity.clone().or_else(|| Some(SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY.to_owned()))
    } else {
        v2.activity.clone()
    };
    SubagentRunSnapshotV1 {
        version: SUBAGENT_RUN_SNAPSHOT_VERSION,
        run_id: v2.run_id.clone(),
        group_id: v2.group_id.clone(),
        generation_id: v2.generation_id.clone(),
        child_id: v2.child_id.clone(),
        chat_id: v2.chat_id.clone(),
        workspace_id: v2.workspace_id.clone(),
        revision: v2.revision,
        role: v2.role,
        label: v2.label.clone(),
        task_preview: v2.task_preview.clone(),
        state,
        started_at: v2.started_at,
        updated_at: v2.updated_at,
        finished_at: v2.finished_at,
        model_id: v2.model_id.clone(),
        provider_id: v2.provider_id.clone(),
        thinking_level: v2.thinking_level.clone(),
        model_selection: v2.model_selection,
        turns: v2.turns,
        tools: v2.tools,
        tokens: v2.tokens,
        activity,
        latest_text: v2.latest_text.clone(),
        milestones: v2.milestones.as_ref().and_then(|ms| {
            let filtered: Vec<_> = ms.iter().copied().filter(|m| is_v1_milestone(*m)).collect();
            if filtered.is_empty() { None } else { Some(filtered) }
        }),
        terminal_markdown: v2.terminal_markdown.clone(),
        error: v2.error.clone(),
        warnings: v2.warnings.clone(),
        projection_notices: v2.projection_notices.clone(),
    }
}

/// Checks whether two V1 snapshots refer to the exact same immutable run identity.
pub fn same_subagent_run_snapshot_identity_v1(left: &SubagentRunSnapshotV1, right: &SubagentRunSnapshotV1) -> bool {
    left.version == right.version
        && left.run_id == right.run_id
        && left.group_id == right.group_id
        && left.generation_id == right.generation_id
        && left.child_id == right.child_id
        && left.chat_id == right.chat_id
        && left.workspace_id == right.workspace_id
        && left.role == right.role
        && left.label == right.label
        && left.task_preview == right.task_preview
        && left.started_at == right.started_at
        && left.model_id == right.model_id
        && left.provider_id == right.provider_id
        && left.thinking_level == right.thinking_level
        && left.model_selection == right.model_selection
}

/// Checks whether two V2 snapshots refer to the exact same immutable run identity.
pub fn same_subagent_run_snapshot_identity_v2(left: &SubagentRunSnapshotV2, right: &SubagentRunSnapshotV2) -> bool {
    left.run_id == right.run_id
        && left.group_id == right.group_id
        && left.generation_id == right.generation_id
        && left.child_id == right.child_id
        && left.chat_id == right.chat_id
        && left.workspace_id == right.workspace_id
        && left.role == right.role
        && left.started_at == right.started_at
        && left.depth == right.depth
        && left.parent_run_id == right.parent_run_id
        && left.context == right.context
        && left.authority_revision == right.authority_revision
}

fn v1_state_rank(state: SubagentRunState) -> u8 {
    match state {
        SubagentRunState::Queued => 0,
        SubagentRunState::Starting => 1,
        SubagentRunState::Running => 2,
        SubagentRunState::Completed
        | SubagentRunState::Failed
        | SubagentRunState::TimedOut
        | SubagentRunState::Interrupted => 3,
    }
}

/// Monotonic lifecycle check for V1 snapshots.
pub fn subagent_run_snapshot_progresses_v1(current: &SubagentRunSnapshotV1, next: &SubagentRunSnapshotV1) -> bool {
    if !same_subagent_run_snapshot_identity_v1(current, next) {
        return false;
    }
    if current.state.is_terminal() {
        return false;
    }
    if next.updated_at < current.updated_at
        || next.turns < current.turns
        || next.tools < current.tools
        || next.tokens < current.tokens
    {
        return false;
    }
    let cur_ms = current.milestones.as_deref().unwrap_or(&[]);
    let next_ms = next.milestones.as_deref().unwrap_or(&[]);
    if next_ms.len() < cur_ms.len() || cur_ms.iter().enumerate().any(|(i, m)| next_ms[i] != *m) {
        return false;
    }
    if v1_state_rank(next.state) < v1_state_rank(current.state) {
        return false;
    }
    subagent_projection_notices_are_monotonic(
        current.projection_notices.as_deref(),
        next.projection_notices.as_deref(),
        next.state.is_terminal(),
    )
}

fn v2_state_allows_transition(current: SubagentRunStateV2, next: SubagentRunStateV2) -> bool {
    if current == next {
        return true;
    }
    match current {
        SubagentRunStateV2::Queued => matches!(
            next,
            SubagentRunStateV2::Starting
                | SubagentRunStateV2::Running
                | SubagentRunStateV2::NeedsAttention
                | SubagentRunStateV2::Completed
                | SubagentRunStateV2::Failed
                | SubagentRunStateV2::TimedOut
                | SubagentRunStateV2::Stopped
                | SubagentRunStateV2::Interrupted
                | SubagentRunStateV2::Unknown
        ),
        SubagentRunStateV2::Starting => matches!(
            next,
            SubagentRunStateV2::Running
                | SubagentRunStateV2::NeedsAttention
                | SubagentRunStateV2::Completed
                | SubagentRunStateV2::Failed
                | SubagentRunStateV2::TimedOut
                | SubagentRunStateV2::Stopped
                | SubagentRunStateV2::Interrupted
                | SubagentRunStateV2::Unknown
        ),
        SubagentRunStateV2::Running => matches!(
            next,
            SubagentRunStateV2::NeedsAttention
                | SubagentRunStateV2::Completed
                | SubagentRunStateV2::Failed
                | SubagentRunStateV2::TimedOut
                | SubagentRunStateV2::Stopped
                | SubagentRunStateV2::Interrupted
                | SubagentRunStateV2::Unknown
        ),
        SubagentRunStateV2::NeedsAttention => matches!(
            next,
            SubagentRunStateV2::Running
                | SubagentRunStateV2::Completed
                | SubagentRunStateV2::Failed
                | SubagentRunStateV2::TimedOut
                | SubagentRunStateV2::Stopped
                | SubagentRunStateV2::Interrupted
                | SubagentRunStateV2::Unknown
        ),
        _ => false,
    }
}

/// Monotonic lifecycle check for V2 snapshots (`subagentRunSnapshotProgresses`).
pub fn subagent_run_snapshot_progresses_v2(current: &SubagentRunSnapshotV2, next: &SubagentRunSnapshotV2) -> bool {
    if !same_subagent_run_snapshot_identity_v2(current, next) {
        return false;
    }
    // Execution can only transition foreground -> background (detach), never backward.
    if current.execution == SubagentExecutionModeV2::Background && next.execution == SubagentExecutionModeV2::Foreground
    {
        return false;
    }
    if next.updated_at < current.updated_at
        || next.turns < current.turns
        || next.tools < current.tools
        || next.tokens < current.tokens
    {
        return false;
    }
    if !v2_state_allows_transition(current.state, next.state) {
        return false;
    }
    if !subagent_acceptance_status_progresses(current.acceptance_status, next.acceptance_status) {
        return false;
    }
    if let (Some(cur_wf), Some(next_wf)) = (current.workflow.as_ref(), next.workflow.as_ref())
        && (cur_wf.workflow_id != next_wf.workflow_id || cur_wf.lane_id != next_wf.lane_id)
    {
        return false;
    }
    if !subagent_watchdog_status_progresses(current.watchdog_status, next.watchdog_status) {
        return false;
    }
    subagent_projection_notices_are_monotonic(
        current.projection_notices.as_deref(),
        next.projection_notices.as_deref(),
        next.state.is_terminal(),
    )
}

/// `SubagentHistoryDetailV1`: snapshot + bounded durable effect activity.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentHistoryDetailV1 {
    pub version: u8,
    pub snapshot: SubagentRunSnapshot,
    pub effects: Vec<SubagentEffectActivityV1>,
}

/// `SubagentHistoryDetailWithTranscriptV1`: `subagents:get` response.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentHistoryDetailWithTranscriptV1 {
    pub version: u8,
    pub snapshot: SubagentRunSnapshot,
    pub effects: Vec<SubagentEffectActivityV1>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<SubagentTranscriptV1>,
}

pub const SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_MARKER: &str = "[Earlier text removed to save space.]";
pub const SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_PREFIX: &str = "[Earlier text removed to save space.]\n";
pub const MAX_LIVE_SUBAGENT_TRANSCRIPTS: usize = 16;

/// Strict parser for `SubagentTranscriptV1` (`parseSubagentTranscript`).
pub fn parse_subagent_transcript(value: &serde_json::Value) -> Option<SubagentTranscriptV1> {
    let obj = value.as_object()?;
    if obj.len() != 5
        || !obj.contains_key("version")
        || !obj.contains_key("runId")
        || !obj.contains_key("revision")
        || !obj.contains_key("trimmed")
        || !obj.contains_key("entries")
    {
        return None;
    }
    let parsed: SubagentTranscriptV1 = serde_json::from_value(value.clone()).ok()?;
    validate_subagent_transcript(&parsed)?;
    Some(parsed)
}

pub fn validate_subagent_transcript(transcript: &SubagentTranscriptV1) -> Option<()> {
    if transcript.version != SUBAGENT_TRANSCRIPT_VERSION
        || !crate::safe_text::is_safe_subagent_identifier(&transcript.run_id)
        || transcript.revision == 0
        || transcript.entries.is_empty()
        || transcript.entries.len() > MAX_SUBAGENT_TRANSCRIPT_ENTRIES
    {
        return None;
    }
    for (idx, entry) in transcript.entries.iter().enumerate() {
        match (idx, entry) {
            (0, SubagentTranscriptEntry::Task { text, previous_run_id }) => {
                if text.chars().count() > MAX_SUBAGENT_TRANSCRIPT_TEXT_CHARS {
                    return None;
                }
                if let Some(prev) = previous_run_id
                    && !crate::safe_text::is_safe_subagent_identifier(prev)
                {
                    return None;
                }
            }
            (i, SubagentTranscriptEntry::Message { text, steps, started_at, finished_at }) if i > 0 => {
                if text.chars().count() > MAX_SUBAGENT_TRANSCRIPT_TEXT_CHARS || steps.len() > 256 {
                    return None;
                }
                if let Some(fin) = finished_at
                    && fin < started_at
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(())
}

/// Folds a newer `SubagentTranscriptUpdateV1` into an accumulated update (`accumulateSubagentTranscriptUpdate`).
pub fn accumulate_subagent_transcript_update(
    live: Option<&SubagentTranscriptUpdateV1>,
    update: SubagentTranscriptUpdateV1,
) -> SubagentTranscriptUpdateV1 {
    let Some(live) = live else {
        return update;
    };
    if live.run_id != update.run_id {
        return update;
    }
    if update.revision <= live.revision {
        return live.clone();
    }
    if update.base_revision > live.revision {
        return update;
    }
    let mut by_index = std::collections::BTreeMap::<usize, SubagentTranscriptEntry>::new();
    for ch in &live.changes {
        if ch.index < update.entry_count {
            by_index.insert(ch.index, ch.entry.clone());
        }
    }
    for ch in update.changes {
        by_index.insert(ch.index, ch.entry);
    }
    SubagentTranscriptUpdateV1 {
        version: SUBAGENT_TRANSCRIPT_VERSION,
        run_id: update.run_id,
        base_revision: live.base_revision,
        revision: update.revision,
        trimmed: live.trimmed || update.trimmed,
        entry_count: update.entry_count,
        changes: by_index.into_iter().map(|(index, entry)| SubagentTranscriptChange { index, entry }).collect(),
    }
}

/// Result of `merge_subagent_transcript`.
#[derive(Debug, Clone, PartialEq)]
pub struct MergedSubagentTranscript {
    pub transcript: Option<SubagentTranscriptV1>,
    pub complete: bool,
}

/// Late-joiner merge (`mergeSubagentTranscript`).
pub fn merge_subagent_transcript(
    saved: Option<&SubagentTranscriptV1>,
    live: Option<&SubagentTranscriptUpdateV1>,
) -> MergedSubagentTranscript {
    let base = saved.cloned();
    let Some(live) = live else {
        return MergedSubagentTranscript { transcript: base, complete: true };
    };
    if let Some(ref b) = base
        && (live.run_id != b.run_id || b.revision >= live.revision)
    {
        return MergedSubagentTranscript { transcript: base, complete: true };
    }
    let base_rev = base.as_ref().map_or(0, |b| b.revision);
    if live.base_revision > base_rev {
        return MergedSubagentTranscript { transcript: base, complete: false };
    }
    let mut slots: Vec<Option<SubagentTranscriptEntry>> = vec![None; live.entry_count];
    if let Some(ref b) = base {
        for (i, entry) in b.entries.iter().take(live.entry_count).enumerate() {
            slots[i] = Some(entry.clone());
        }
    }
    for ch in &live.changes {
        if ch.index < live.entry_count {
            slots[ch.index] = Some(ch.entry.clone());
        }
    }
    let mut entries = Vec::with_capacity(live.entry_count);
    for slot in slots {
        let Some(entry) = slot else {
            return MergedSubagentTranscript { transcript: base, complete: false };
        };
        entries.push(entry);
    }
    let candidate = SubagentTranscriptV1 {
        version: SUBAGENT_TRANSCRIPT_VERSION,
        run_id: live.run_id.clone(),
        revision: live.revision,
        trimmed: base.as_ref().is_some_and(|b| b.trimmed) || live.trimmed,
        entries,
    };
    if validate_subagent_transcript(&candidate).is_some() {
        MergedSubagentTranscript { transcript: Some(candidate), complete: true }
    } else {
        MergedSubagentTranscript { transcript: base, complete: false }
    }
}

/// UTF-8 byte length of a serialized `SubagentTranscriptV1`.
pub fn subagent_transcript_bytes(transcript: &SubagentTranscriptV1) -> usize {
    serde_json::to_vec(transcript).map_or(usize::MAX, |v| v.len())
}

/// Trims a transcript under `max_bytes` (`trimSubagentTranscriptToBytes`):
/// oldest steps go first, then oldest message text becomes the marker, then newest message front-cut.
pub fn trim_subagent_transcript_to_bytes(transcript: &SubagentTranscriptV1, max_bytes: usize) -> SubagentTranscriptV1 {
    if subagent_transcript_bytes(transcript) <= max_bytes {
        return transcript.clone();
    }
    let mut out = transcript.clone();
    out.trimmed = true;
    // Phase 1: drop oldest steps from earliest message onward.
    for idx in 1..out.entries.len() {
        loop {
            let cur_bytes = subagent_transcript_bytes(&out);
            if cur_bytes <= max_bytes {
                break;
            }
            let over = cur_bytes - max_bytes;
            let entry_size = serde_json::to_vec(&out.entries[idx]).map_or(1, |v| v.len());
            let Some(SubagentTranscriptEntry::Message { steps, .. }) = out.entries.get_mut(idx) else {
                break;
            };
            if steps.is_empty() {
                break;
            }
            let avg = (entry_size / (steps.len() + 1)).max(1);
            let drop_count = (over.div_ceil(avg)).clamp(1, steps.len());
            steps.drain(0..drop_count);
            for (order, step) in steps.iter_mut().enumerate() {
                if let Some(obj) = step.as_object_mut() {
                    obj.insert("order".to_owned(), serde_json::Value::from(order).into());
                }
            }
        }
    }
    // Phase 2: replace older message texts (except newest) with marker.
    if out.entries.len() > 2 {
        for idx in 1..out.entries.len() - 1 {
            if subagent_transcript_bytes(&out) <= max_bytes {
                break;
            }
            if let Some(SubagentTranscriptEntry::Message { text, steps, .. }) = out.entries.get_mut(idx)
                && text != SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_MARKER
            {
                *text = SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_MARKER.to_owned();
                steps.clear();
            }
        }
    }
    // Phase 3: front-cut newest message text if still over.
    let last_idx = out.entries.len().saturating_sub(1);
    if last_idx > 0 && subagent_transcript_bytes(&out) > max_bytes {
        for _ in 0..8 {
            let current_bytes = subagent_transcript_bytes(&out);
            if current_bytes <= max_bytes {
                break;
            }
            let over = current_bytes - max_bytes;
            let Some(SubagentTranscriptEntry::Message { text, steps, .. }) = out.entries.get_mut(last_idx) else {
                break;
            };
            let stripped =
                text.strip_prefix(SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_PREFIX).unwrap_or(text.as_str()).to_owned();
            let prefix_len_before = text.len() - stripped.len();
            let chars: Vec<char> = stripped.chars().collect();
            let keep_chars = chars.len().saturating_sub(over + SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_PREFIX.len());
            let removed = chars.len() - keep_chars;
            let kept: String = chars[removed..].iter().collect();
            *text = format!("{SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_PREFIX}{kept}");
            for step in steps.iter_mut() {
                if let Some(obj) = step.as_object_mut() {
                    let old_offset = obj.get("contentOffset").and_then(|v| v.as_f64()).unwrap_or(0.0) as usize;
                    let body_offset = old_offset.saturating_sub(prefix_len_before);
                    let next_offset = if body_offset <= removed {
                        0
                    } else {
                        SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_PREFIX.len() + (body_offset - removed)
                    };
                    obj.insert("contentOffset".to_owned(), serde_json::Value::from(next_offset).into());
                }
            }
            if keep_chars == 0 {
                break;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Renderer-exact helpers from `renderer/shared/subagent-runs.ts` (V1<->V2 adapters, pending
// question activity, state progression, update monotonicity, history detail parsing).
// ---------------------------------------------------------------------------------------------

/// `boundedUnicodePrefix` (`renderer/shared/unicode-prefix.ts`): at most `max_code_units` UTF-16
/// units, keeping a surrogate pair that straddles the cut whole.
fn bounded_utf16_prefix(value: &str, max_code_units: usize) -> &str {
    let mut units = 0usize;
    for (index, ch) in value.char_indices() {
        if units >= max_code_units {
            return &value[..index];
        }
        units += ch.len_utf16();
    }
    value
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// `subagentPendingQuestionActivity`: single-line, redacted, bounded activity for a
/// `needs_attention` snapshot. `None` stands for a non-string question.
pub fn subagent_pending_question_activity(question: Option<&str>) -> String {
    let Some(question) = question else {
        return SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY.to_owned();
    };
    let single_line = |value: &str| -> String {
        let replaced: String =
            value.chars().map(|ch| if has_control(ch.encode_utf8(&mut [0u8; 4]), false) { ' ' } else { ch }).collect();
        replaced.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let sanitized = single_line(&crate::safe_text::sanitize_subagent_snapshot_text(question));
    if sanitized.is_empty() {
        return SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY.to_owned();
    }
    let mut bounded = sanitized.clone();
    if utf16_len(&bounded) > MAX_SUBAGENT_ACTIVITY_CHARS {
        let prefix = bounded_utf16_prefix(&sanitized, MAX_SUBAGENT_ACTIVITY_CHARS - 4);
        let cut = match prefix.rfind(' ') {
            Some(word_break) if utf16_len(&prefix[..word_break]) >= MAX_SUBAGENT_ACTIVITY_CHARS / 2 => {
                &prefix[..word_break]
            }
            _ => prefix,
        };
        let trimmed = cut
            .trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, '.' | ',' | ';' | ':' | '!' | '?' | '-'));
        bounded = format!("{trimmed}...");
    }
    if is_safe_wire_text(&bounded, MAX_SUBAGENT_ACTIVITY_CHARS, false) {
        bounded
    } else {
        SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY.to_owned()
    }
}

/// `subagentPendingQuestion`: the child's real pending question, or `None` when the run is not
/// waiting or only carries the generic fallback.
pub fn subagent_pending_question(state: &str, activity: Option<&str>) -> Option<String> {
    if state != "needs_attention" {
        return None;
    }
    let activity = activity?.trim();
    (!activity.is_empty() && activity != SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY).then(|| activity.to_owned())
}

const V2_ACTIVE_STATE_NAMES: &[&str] = &["queued", "starting", "running", "needs_attention"];
const V2_STATE_NAMES: &[&str] = &[
    "queued",
    "starting",
    "running",
    "needs_attention",
    "completed",
    "failed",
    "timed_out",
    "interrupted",
    "stopped",
    "unknown",
];

/// Wire name of a V2 state (`"needs_attention"`, `"timed_out"`, ...).
pub fn subagent_run_state_v2_name(state: SubagentRunStateV2) -> &'static str {
    match state {
        SubagentRunStateV2::Queued => "queued",
        SubagentRunStateV2::Starting => "starting",
        SubagentRunStateV2::Running => "running",
        SubagentRunStateV2::NeedsAttention => "needs_attention",
        SubagentRunStateV2::Completed => "completed",
        SubagentRunStateV2::Failed => "failed",
        SubagentRunStateV2::TimedOut => "timed_out",
        SubagentRunStateV2::Interrupted => "interrupted",
        SubagentRunStateV2::Stopped => "stopped",
        SubagentRunStateV2::Unknown => "unknown",
    }
}

fn subagent_run_state_name(state: SubagentRunState) -> &'static str {
    match state {
        SubagentRunState::Queued => "queued",
        SubagentRunState::Starting => "starting",
        SubagentRunState::Running => "running",
        SubagentRunState::Completed => "completed",
        SubagentRunState::Failed => "failed",
        SubagentRunState::TimedOut => "timed_out",
        SubagentRunState::Interrupted => "interrupted",
    }
}

/// `isSubagentRunStateTerminal` (accepts V1 and V2 state names).
pub fn is_subagent_run_state_terminal(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "timed_out" | "interrupted" | "stopped" | "unknown")
}

/// `subagentRunStateProgresses`: terminal runs never move; active runs progress
/// `queued -> starting -> running/needs_attention -> terminal`. `allow_stopped` defaults to true.
pub fn subagent_run_state_progresses(current: &str, next: &str, allow_stopped: Option<bool>) -> bool {
    if !V2_ACTIVE_STATE_NAMES.contains(&current) || !V2_STATE_NAMES.contains(&next) {
        return false;
    }
    if allow_stopped == Some(false) && next == "stopped" {
        return false;
    }
    match current {
        "queued" => true,
        "starting" => next != "queued",
        _ => next != "queued" && next != "starting",
    }
}

fn snapshot_state_name(snapshot: &SubagentRunSnapshot) -> &'static str {
    match snapshot {
        SubagentRunSnapshot::V1(s) => subagent_run_state_name(s.state),
        SubagentRunSnapshot::V2(s) => subagent_run_state_v2_name(s.state),
    }
}

fn same_workflow_identity(left: Option<&SubagentWorkflowMetaV1>, right: Option<&SubagentWorkflowMetaV1>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(l), Some(r)) => {
            l.workflow_id == r.workflow_id
                && l.workflow_label == r.workflow_label
                && l.lane_id == r.lane_id
                && l.lane_label == r.lane_label
                && l.lane_index == r.lane_index
                && l.stage_key == r.stage_key
                && l.stage_index == r.stage_index
                && l.stage_count == r.stage_count
                && l.isolation == r.isolation
        }
        _ => false,
    }
}

/// `sameSubagentRunSnapshotIdentity` (V1 and V2, exact TS field set).
pub fn same_subagent_run_snapshot_identity(current: &SubagentRunSnapshot, next: &SubagentRunSnapshot) -> bool {
    match (current, next) {
        (SubagentRunSnapshot::V1(c), SubagentRunSnapshot::V1(n)) => same_subagent_run_snapshot_identity_v1(c, n),
        (SubagentRunSnapshot::V2(c), SubagentRunSnapshot::V2(n)) => {
            c.run_id == n.run_id
                && c.group_id == n.group_id
                && c.generation_id == n.generation_id
                && c.child_id == n.child_id
                && c.chat_id == n.chat_id
                && c.workspace_id == n.workspace_id
                && c.role == n.role
                && c.label == n.label
                && c.task_preview == n.task_preview
                && c.started_at == n.started_at
                && c.model_id == n.model_id
                && c.provider_id == n.provider_id
                && c.thinking_level == n.thinking_level
                && c.model_selection == n.model_selection
                && c.authority_revision == n.authority_revision
                && c.depth == n.depth
                && c.execution == n.execution
                && c.context == n.context
                && c.agent_name == n.agent_name
                && same_workflow_identity(c.workflow.as_ref(), n.workflow.as_ref())
                && c.parent_run_id == n.parent_run_id
                && c.retry_of_run_id == n.retry_of_run_id
        }
        _ => false,
    }
}

fn worktree_disposition_advances(current: SubagentWorktreeDisposition, next: SubagentWorktreeDisposition) -> bool {
    use SubagentWorktreeDisposition as D;
    match current {
        D::Active => matches!(next, D::Cleaned | D::RetainedDirty | D::RetainedCommits | D::Discarded),
        D::RetainedDirty | D::RetainedCommits => next == D::Discarded,
        _ => false,
    }
}

fn terminal_worktree_summary_advances(current: &SubagentRunSnapshotV2, next: &SubagentRunSnapshotV2) -> bool {
    let (Some(cw), Some(nw)) = (current.worktree_summary.as_ref(), next.worktree_summary.as_ref()) else {
        return false;
    };
    if current.state.is_active()
        || current.state != next.state
        || cw.branch != nw.branch
        || !worktree_disposition_advances(cw.disposition, nw.disposition)
    {
        return false;
    }
    next.updated_at == current.updated_at
        && current.activity == next.activity
        && current.finished_at == next.finished_at
        && current.turns == next.turns
        && current.tools == next.tools
        && current.tokens == next.tokens
        && current.latest_text == next.latest_text
        && current.terminal_markdown == next.terminal_markdown
        && current.error == next.error
        && current.milestones == next.milestones
        && current.projection_notices == next.projection_notices
        && current.warnings == next.warnings
        && current.acceptance_status == next.acceptance_status
        && current.watchdog_status == next.watchdog_status
        && current.can_resume_workflow == next.can_resume_workflow
        && current.usage == next.usage
        && current.workflow == next.workflow
}

/// `subagentRunSnapshotProgresses` (shared V1/V2 renderer fence).
pub fn subagent_run_snapshot_progresses(current: &SubagentRunSnapshot, next: &SubagentRunSnapshot) -> bool {
    struct Common<'a> {
        updated_at: i64,
        turns: u32,
        tools: u32,
        tokens: u64,
        milestones: &'a [SubagentMilestoneKind],
        notices: Option<&'a [SubagentProjectionNoticeKind]>,
    }
    fn common(s: &SubagentRunSnapshot) -> Common<'_> {
        match s {
            SubagentRunSnapshot::V1(s) => Common {
                updated_at: s.updated_at,
                turns: s.turns,
                tools: s.tools,
                tokens: s.tokens,
                milestones: s.milestones.as_deref().unwrap_or(&[]),
                notices: s.projection_notices.as_deref(),
            },
            SubagentRunSnapshot::V2(s) => Common {
                updated_at: s.updated_at,
                turns: s.turns,
                tools: s.tools,
                tokens: s.tokens,
                milestones: s.milestones.as_deref().unwrap_or(&[]),
                notices: s.projection_notices.as_deref(),
            },
        }
    }
    if let (SubagentRunSnapshot::V2(c), SubagentRunSnapshot::V2(n)) = (current, next)
        && !c.state.is_active()
    {
        return terminal_worktree_summary_advances(c, n);
    }
    let (c, n) = (common(current), common(next));
    let next_state = snapshot_state_name(next);
    let base = n.updated_at >= c.updated_at
        && n.turns >= c.turns
        && n.tools >= c.tools
        && n.tokens >= c.tokens
        && n.milestones.len() >= c.milestones.len()
        && c.milestones.iter().enumerate().all(|(i, m)| n.milestones[i] == *m)
        && subagent_projection_notices_are_monotonic(c.notices, n.notices, is_subagent_run_state_terminal(next_state));
    let v2_extra = match (current, next) {
        (SubagentRunSnapshot::V1(_), SubagentRunSnapshot::V1(_)) => true,
        (SubagentRunSnapshot::V2(c), SubagentRunSnapshot::V2(n)) => {
            subagent_acceptance_status_progresses(c.acceptance_status, n.acceptance_status)
                && subagent_watchdog_status_progresses(c.watchdog_status, n.watchdog_status)
                && usage_progresses(c.usage.as_ref(), n.usage.as_ref())
                && workflow_meta_progresses(c.workflow.as_ref(), n.workflow.as_ref())
        }
        _ => return false,
    };
    base && v2_extra && subagent_run_state_progresses(snapshot_state_name(current), next_state, None)
}

fn usage_progresses(current: Option<&SubagentRunUsageSummaryV2>, next: Option<&SubagentRunUsageSummaryV2>) -> bool {
    let Some(c) = current else { return true };
    let Some(n) = next else { return false };
    n.input_tokens >= c.input_tokens
        && n.output_tokens >= c.output_tokens
        && n.cache_read_tokens >= c.cache_read_tokens
        && n.cache_write_tokens >= c.cache_write_tokens
        && n.turns >= c.turns
        && match (c.cost_usd, n.cost_usd) {
            (None, _) => true,
            (Some(cc), Some(nc)) => nc >= cc,
            (Some(_), None) => false,
        }
}

fn workflow_meta_progresses(current: Option<&SubagentWorkflowMetaV1>, next: Option<&SubagentWorkflowMetaV1>) -> bool {
    match (current, next) {
        (None, None) => true,
        (Some(c), Some(n)) => {
            same_workflow_identity(Some(c), Some(n))
                && (c.lane_status == SubagentWorkflowLaneStatus::Running || n.lane_status == c.lane_status)
                && (c.blocked_by_stage_key.is_none() || n.blocked_by_stage_key == c.blocked_by_stage_key)
                && (c.skip_reason.is_none() || n.skip_reason == c.skip_reason)
        }
        _ => false,
    }
}

/// `parsedSubagentRunSnapshotUpdateIsMonotonic`: identity fence plus revision/lifecycle progression;
/// same-revision exact replays only when `allow_exact_replay`.
pub fn parsed_subagent_run_snapshot_update_is_monotonic(
    current: &SubagentRunSnapshot,
    next: &SubagentRunSnapshot,
    allow_exact_replay: bool,
) -> bool {
    if !same_subagent_run_snapshot_identity(current, next) {
        return false;
    }
    let (cr, nr) = (snapshot_revision(current), snapshot_revision(next));
    if nr == cr {
        return allow_exact_replay && current == next;
    }
    nr > cr && subagent_run_snapshot_progresses(current, next)
}

fn snapshot_revision(snapshot: &SubagentRunSnapshot) -> u64 {
    match snapshot {
        SubagentRunSnapshot::V1(s) => s.revision,
        SubagentRunSnapshot::V2(s) => s.revision,
    }
}

/// `subagentRunSnapshotUpdateIsMonotonic`: parses both sides, then applies the parsed fence.
pub fn subagent_run_snapshot_update_is_monotonic(
    current: &serde_json::Value,
    next: &serde_json::Value,
    allow_exact_replay: bool,
) -> bool {
    match (parse_subagent_run_snapshot(current), parse_subagent_run_snapshot(next)) {
        (Some(c), Some(n)) => parsed_subagent_run_snapshot_update_is_monotonic(&c, &n, allow_exact_replay),
        _ => false,
    }
}

/// `v2BaseProjection`: the V1 wire projection of a raw V2 record.
fn v2_base_projection(
    value: &serde_json::Map<String, serde_json::Value>,
    state: SubagentRunStateV2,
) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    out.insert("version".into(), serde_json::Value::from(SUBAGENT_RUN_SNAPSHOT_VERSION));
    let v1_state = match state {
        SubagentRunStateV2::NeedsAttention => "running",
        SubagentRunStateV2::Stopped => "interrupted",
        SubagentRunStateV2::Unknown => "failed",
        other => subagent_run_state_v2_name(other),
    };
    for key in [
        "runId",
        "groupId",
        "generationId",
        "childId",
        "chatId",
        "workspaceId",
        "revision",
        "role",
        "label",
        "taskPreview",
    ] {
        out.insert(key.into(), value.get(key).cloned().unwrap_or(serde_json::Value::Null));
    }
    out.insert("state".into(), serde_json::Value::from(v1_state));
    for (key, required) in [
        ("activity", false),
        ("startedAt", true),
        ("updatedAt", true),
        ("finishedAt", false),
        ("modelId", true),
        ("providerId", false),
        ("thinkingLevel", false),
        ("modelSelection", false),
        ("turns", true),
        ("tools", true),
        ("tokens", true),
    ] {
        match value.get(key) {
            Some(v) => {
                out.insert(key.into(), v.clone());
            }
            None if required => {
                out.insert(key.into(), serde_json::Value::Null);
            }
            None => {}
        }
    }
    if let Some(milestones) = value.get("milestones") {
        let projected = match milestones.as_array() {
            Some(items) => serde_json::Value::Array(
                items
                    .iter()
                    .filter(|m| {
                        m.as_str().is_some_and(|s| {
                            matches!(s, "reading" | "listing" | "matching" | "searching" | "inspecting" | "composing")
                        })
                    })
                    .cloned()
                    .collect(),
            ),
            None => milestones.clone(),
        };
        out.insert("milestones".into(), projected);
    }
    for key in ["projectionNotices", "latestText", "terminalMarkdown", "error"] {
        if let Some(v) = value.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    out.insert("warnings".into(), value.get("warnings").cloned().unwrap_or(serde_json::Value::Null));
    serde_json::Value::Object(out)
}

/// The TS-only V2 checks layered on the struct validation: lineage/retry identities, waiting
/// activity, and the V1 projection parse (redaction, bounds, provider/thinking/selection).
fn v2_projection_v1(value: &serde_json::Value, parsed: &SubagentRunSnapshotV2) -> Option<SubagentRunSnapshotV1> {
    let obj = value.as_object()?;
    if let Some(retry) = parsed.retry_of_run_id.as_deref()
        && (!crate::safe_text::is_safe_subagent_identifier(retry) || retry == parsed.run_id)
    {
        return None;
    }
    if parsed.state == SubagentRunStateV2::NeedsAttention && (parsed.activity.is_none() || parsed.finished_at.is_some())
    {
        return None;
    }
    parse_subagent_run_snapshot_v1(&v2_base_projection(obj, parsed.state))
}

/// `adaptSubagentRunSnapshotV2ToV1`: validates once and returns the V1 projection.
pub fn adapt_subagent_run_snapshot_v2_to_v1(snapshot: &SubagentRunSnapshotV2) -> Option<SubagentRunSnapshotV1> {
    let value = serde_json::to_value(snapshot).ok()?;
    let parsed = parse_subagent_run_snapshot_v2(&value)?;
    v2_projection_v1(&value, &parsed)
}

/// `adaptSubagentRunSnapshotV1ToV2`: active V1 evidence becomes `interrupted`; terminal
/// presentation is preserved at authority revision 0.
pub fn adapt_subagent_run_snapshot_v1_to_v2(snapshot: &SubagentRunSnapshotV1) -> Option<SubagentRunSnapshotV2> {
    let value = serde_json::to_value(snapshot).ok()?;
    let parsed = parse_subagent_run_snapshot_v1(&value)?;
    let mut obj = serde_json::to_value(&parsed).ok()?.as_object()?.clone();
    let active = parsed.state.is_active();
    obj.insert("version".into(), serde_json::Value::from(SUBAGENT_RUN_SNAPSHOT_VERSION_V2));
    if active {
        obj.insert("state".into(), serde_json::Value::from("interrupted"));
        obj.insert("finishedAt".into(), serde_json::Value::from(parsed.updated_at));
    }
    obj.insert("depth".into(), serde_json::Value::from(1));
    obj.insert("execution".into(), serde_json::Value::from("foreground"));
    obj.insert("context".into(), serde_json::Value::from("fresh"));
    obj.insert("authorityRevision".into(), serde_json::Value::from(0));
    parse_subagent_run_snapshot_v2(&serde_json::Value::Object(obj))
}

pub const MAX_SUBAGENT_EFFECT_ACTIVITY: usize = 512;

fn parse_subagent_effect_activity_v1(value: &serde_json::Value) -> Option<SubagentEffectActivityV1> {
    let obj = value.as_object()?;
    if obj.len() != 5 || !["version", "kind", "state", "label", "updatedAt"].iter().all(|k| obj.contains_key(*k)) {
        return None;
    }
    let parsed: SubagentEffectActivityV1 = serde_json::from_value(value.clone()).ok()?;
    let kind_ok = matches!(parsed.kind.as_str(), "mcp_mutation" | "shell");
    let state_ok = matches!(
        parsed.state.as_str(),
        "prepared"
            | "authorized"
            | "dispatch_started"
            | "completed"
            | "remote_error"
            | "cancelled_before_dispatch"
            | "unknown"
    );
    (parsed.version == 1
        && kind_ok
        && state_ok
        && !parsed.label.is_empty()
        && utf16_len(&parsed.label) <= MAX_SUBAGENT_ACTIVITY_CHARS
        && crate::safe_text::sanitize_subagent_snapshot_text(&parsed.label) == parsed.label
        && parsed.updated_at >= 0)
        .then_some(parsed)
}

/// `parseSubagentHistoryDetailV1`: exact `{version, snapshot, effects}` with bounded sanitized effects.
pub fn parse_subagent_history_detail_v1(value: &serde_json::Value) -> Option<SubagentHistoryDetailV1> {
    let obj = value.as_object()?;
    if obj.len() != 3 || !["version", "snapshot", "effects"].iter().all(|k| obj.contains_key(*k)) {
        return None;
    }
    if obj.get("version")?.as_u64()? != 1 {
        return None;
    }
    let effects = obj.get("effects")?.as_array()?;
    if effects.len() > MAX_SUBAGENT_EFFECT_ACTIVITY {
        return None;
    }
    let snapshot = parse_subagent_run_snapshot(obj.get("snapshot")?)?;
    let effects = effects.iter().map(parse_subagent_effect_activity_v1).collect::<Option<Vec<_>>>()?;
    Some(SubagentHistoryDetailV1 { version: 1, snapshot, effects })
}
