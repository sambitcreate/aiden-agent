//! Public delegated-agent roster and revision 73 opt-in agent contracts (`agents:read`,
//! `agents:worktrees`, `agents:background-v1`, `agents:control-v1`, `agents:questions-v1`,
//! `agents:acceptance-v1`, `agents:custom-v1`, `agents:usage-v1`, `agents:watchdog-v1`,
//! `agents:workflows-v1`, `agents:workflow-resume-v1`).
//!
//! Ported 1:1 from `main/services/aiden-remote-protocol.ts`.

use std::collections::BTreeSet;

use aiden_json::{Object, Value};

use crate::error::{ProtoError, fail};
use crate::fixture::fixture_record;
use crate::limits::{
    AGENT_QUESTION_MAX_OPTIONS, AGENT_QUESTION_MIN_OPTIONS, AGENT_QUESTION_OPTION_MAX_CHARS,
    AGENT_QUESTION_REPLY_MAX_CHARS, AGENT_QUESTION_SUMMARY_MAX_CHARS, AGENT_STEER_MAX_CHARS, MAX_IDENTIFIER_LENGTH,
    MAX_SAFE_INTEGER,
};
use crate::private_fields::assert_no_private_child_fields;
use crate::progress::CHAT_PROGRESS_EPOCH_MAX_LENGTH;
use crate::text::scalar_len;
use crate::time::{compare_rfc3339, parse_rfc3339};
use crate::tokens::is_forbidden_wire_key;

/// `AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION`.
pub const CHAT_AGENT_ROSTER_VERSION: f64 = 1.0;
/// `AIDEN_REMOTE_CHAT_AGENT_INTERRUPT_FEATURE`.
pub const CHAT_AGENT_INTERRUPT_FEATURE: &str = "chat-agent-interrupt-v1";
/// `AIDEN_REMOTE_CHAT_MAX_AGENTS`.
pub const CHAT_MAX_AGENTS: usize = 64;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_DEPTH`.
pub const CHAT_AGENT_MAX_DEPTH: u32 = 8;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_LABEL_CHARACTERS`.
pub const CHAT_AGENT_MAX_LABEL_CHARACTERS: usize = 120;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_TASK_PREVIEW_CHARACTERS`.
pub const CHAT_AGENT_MAX_TASK_PREVIEW_CHARACTERS: usize = 240;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_ACTIVITY_CHARACTERS`.
pub const CHAT_AGENT_MAX_ACTIVITY_CHARACTERS: usize = 160;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_MODEL_ID_CHARACTERS`.
pub const CHAT_AGENT_MAX_MODEL_ID_CHARACTERS: usize = 160;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_ERROR_CHARACTERS`.
pub const CHAT_AGENT_MAX_ERROR_CHARACTERS: usize = 240;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_WARNINGS`.
pub const CHAT_AGENT_MAX_WARNINGS: usize = 5;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_WARNING_CHARACTERS`.
pub const CHAT_AGENT_MAX_WARNING_CHARACTERS: usize = 240;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_MILESTONES`.
pub const CHAT_AGENT_MAX_MILESTONES: usize = 12;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_NOTICES`.
pub const CHAT_AGENT_MAX_NOTICES: usize = 3;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_BRANCH_CHARACTERS`.
pub const CHAT_AGENT_MAX_WORKTREE_BRANCH_CHARACTERS: usize = 120;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_CHANGED_FILES`.
pub const CHAT_AGENT_MAX_WORKTREE_CHANGED_FILES: usize = 50;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_FILE_PATH_CHARACTERS`.
pub const CHAT_AGENT_MAX_WORKTREE_FILE_PATH_CHARACTERS: usize = 240;
/// `AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_STAT_LINE_CHARACTERS`.
pub const CHAT_AGENT_MAX_WORKTREE_STAT_LINE_CHARACTERS: usize = 160;
/// `AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS`.
pub const CHAT_MAX_PREVIOUS_TURNS: usize = 16;

/// Workflow bounds from `renderer/shared/subagent-runs.ts`.
pub const MAX_SUBAGENT_WORKFLOW_LANES: u64 = 8;
pub const MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE: u64 = 8;
pub const MAX_SUBAGENT_WORKFLOW_ID_CHARS: usize = 64;
pub const MAX_SUBAGENT_WORKFLOW_LABEL_CHARS: usize = 120;

/// Usage bounds from `renderer/shared/subagent-runs.ts`.
pub const MAX_SUBAGENT_USAGE_TOKEN_COUNT: u64 = 1_000_000_000_000;
pub const MAX_SUBAGENT_USAGE_TURNS: u64 = 10_000;
pub const MAX_SUBAGENT_USAGE_COST_USD: f64 = 100_000.0;

/// `AIDEN_REMOTE_CHAT_AGENT_STATES`.
pub const CHAT_AGENT_STATES: [&str; 10] = [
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

/// `AIDEN_REMOTE_CHAT_AGENT_TERMINAL_STATES`.
pub const CHAT_AGENT_TERMINAL_STATES: [&str; 6] =
    ["completed", "failed", "timed_out", "interrupted", "stopped", "unknown"];

/// `AIDEN_REMOTE_CHAT_AGENT_ROLES`.
pub const CHAT_AGENT_ROLES: [&str; 4] = ["scout", "planner", "reviewer", "implementer"];

/// `AIDEN_REMOTE_CHAT_AGENT_MILESTONES`.
pub const CHAT_AGENT_MILESTONES: [&str; 12] = [
    "reading",
    "listing",
    "matching",
    "searching",
    "inspecting",
    "composing",
    "verifying",
    "workflow_started",
    "stage_completed",
    "lane_blocked",
    "stage_skipped",
    "stage_reused",
];

/// `AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES`.
pub const CHAT_AGENT_ACCEPTANCE_STATUSES: [&str; 4] = ["pending", "pending_review", "accepted", "rejected"];

/// `AIDEN_REMOTE_CHAT_AGENT_NOTICES`.
pub const CHAT_AGENT_NOTICES: [&str; 3] = ["task_truncated", "report_truncated", "display_filtered"];

/// `AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS`.
pub const CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS: [&str; 2] = ["unsupported", "invalid_snapshot"];

/// `AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS`.
pub const CHAT_AGENT_WORKTREE_DISPOSITIONS: [&str; 5] =
    ["active", "cleaned", "retained_dirty", "retained_commits", "discarded"];

/// `AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS`.
pub const CHAT_AGENT_EXECUTIONS: [&str; 2] = ["foreground", "background"];

/// `AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS`.
pub const CHAT_AGENT_QUESTION_KINDS: [&str; 2] = ["need_decision", "interview_request"];

/// `SUBAGENT_WATCHDOG_STATUSES`.
pub const CHAT_AGENT_WATCHDOG_STATUSES: [&str; 4] = ["passed", "concern", "blocked", "unavailable"];

/// `SUBAGENT_WORKFLOW_LANE_STATUSES`.
pub const CHAT_AGENT_WORKFLOW_LANE_STATUSES: [&str; 5] = ["running", "completed", "blocked", "failed", "skipped"];

/// `SUBAGENT_WORKFLOW_ISOLATIONS`.
pub const CHAT_AGENT_WORKFLOW_ISOLATIONS: [&str; 2] = ["shared", "lane-worktree"];

/// `GENERATION_THINKING_LEVELS`.
pub const GENERATION_THINKING_LEVELS: [&str; 6] = ["off", "minimal", "low", "medium", "high", "xhigh"];

/// `AidenRemoteChatAgentWorktree`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatAgentWorktree {
    pub branch: String,
    pub disposition: String,
    pub changed_file_count: u64,
    pub ahead_commit_count: u64,
    pub changed_files: Vec<String>,
    pub truncated: bool,
    pub stat_line: Option<String>,
}

impl ChatAgentWorktree {
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("branch", self.branch.as_str().into());
        out.insert("disposition", self.disposition.as_str().into());
        out.insert("changedFileCount", (self.changed_file_count as f64).into());
        out.insert("aheadCommitCount", (self.ahead_commit_count as f64).into());
        out.insert("changedFiles", Value::Array(self.changed_files.iter().map(|s| s.as_str().into()).collect()));
        out.insert("truncated", Value::Bool(self.truncated));
        if let Some(stat_line) = &self.stat_line {
            out.insert("statLine", stat_line.as_str().into());
        }
        Value::Object(out)
    }
}

/// `AidenRemoteChatAgentQuestion`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatAgentQuestion {
    pub question_id: String,
    pub kind: String,
    pub summary: String,
    pub options: Option<Vec<String>>,
    pub asked_at: String,
    pub expires_at: String,
}

impl ChatAgentQuestion {
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("questionId", self.question_id.as_str().into());
        out.insert("kind", self.kind.as_str().into());
        out.insert("summary", self.summary.as_str().into());
        if let Some(options) = &self.options {
            out.insert("options", Value::Array(options.iter().map(|s| s.as_str().into()).collect()));
        }
        out.insert("askedAt", self.asked_at.as_str().into());
        out.insert("expiresAt", self.expires_at.as_str().into());
        Value::Object(out)
    }
}

/// `SubagentRunUsageSummaryV2`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatAgentUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub turns: u64,
    pub estimated_cost_usd: Option<f64>,
}

impl ChatAgentUsage {
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("inputTokens", (self.input_tokens as f64).into());
        out.insert("outputTokens", (self.output_tokens as f64).into());
        out.insert("cacheReadTokens", (self.cache_read_tokens as f64).into());
        out.insert("cacheWriteTokens", (self.cache_write_tokens as f64).into());
        out.insert("turns", (self.turns as f64).into());
        if let Some(cost) = self.estimated_cost_usd {
            out.insert("estimatedCostUsd", cost.into());
        }
        Value::Object(out)
    }
}

/// `AidenRemoteChatAgentWorkflow`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatAgentWorkflow {
    pub workflow_id: String,
    pub workflow_label: Option<String>,
    pub lane_id: String,
    pub lane_label: Option<String>,
    pub lane_index: u64,
    pub stage_key: String,
    pub stage_index: u64,
    pub stage_count: u64,
    pub lane_status: String,
    pub blocked_by_stage_key: Option<String>,
    pub isolation: Option<String>,
}

impl ChatAgentWorkflow {
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("workflowId", self.workflow_id.as_str().into());
        if let Some(label) = &self.workflow_label {
            out.insert("workflowLabel", label.as_str().into());
        }
        out.insert("laneId", self.lane_id.as_str().into());
        if let Some(label) = &self.lane_label {
            out.insert("laneLabel", label.as_str().into());
        }
        out.insert("laneIndex", (self.lane_index as f64).into());
        out.insert("stageKey", self.stage_key.as_str().into());
        out.insert("stageIndex", (self.stage_index as f64).into());
        out.insert("stageCount", (self.stage_count as f64).into());
        out.insert("laneStatus", self.lane_status.as_str().into());
        if let Some(blocked_by) = &self.blocked_by_stage_key {
            out.insert("blockedByStageKey", blocked_by.as_str().into());
        }
        if let Some(isolation) = &self.isolation {
            out.insert("isolation", isolation.as_str().into());
        }
        Value::Object(out)
    }
}

/// `AidenRemoteChatAgent`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatAgent {
    pub agent_id: String,
    pub parent_agent_id: Option<String>,
    pub depth: u32,
    pub revision: u64,
    pub role: String,
    pub label: String,
    pub task_preview: String,
    pub state: String,
    pub activity: Option<String>,
    pub started_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
    pub model_id: String,
    pub turns: u64,
    pub tools: u64,
    pub tokens: u64,
    pub milestones: Option<Vec<String>>,
    pub notices: Option<Vec<String>>,
    pub error: Option<String>,
    pub warnings: Option<Vec<String>>,
    pub worktree: Option<ChatAgentWorktree>,
    pub execution: Option<String>,
    pub pending_question: Option<ChatAgentQuestion>,
    pub acceptance_status: Option<String>,
    pub agent_name: Option<String>,
    pub model_label: Option<String>,
    pub effort: Option<String>,
    pub usage: Option<ChatAgentUsage>,
    pub watchdog_status: Option<String>,
    pub workflow: Option<ChatAgentWorkflow>,
    pub can_resume_workflow: Option<bool>,
}

impl ChatAgent {
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("agentId", self.agent_id.as_str().into());
        if let Some(parent) = &self.parent_agent_id {
            out.insert("parentAgentId", parent.as_str().into());
        }
        out.insert("depth", f64::from(self.depth).into());
        out.insert("revision", (self.revision as f64).into());
        out.insert("role", self.role.as_str().into());
        out.insert("label", self.label.as_str().into());
        out.insert("taskPreview", self.task_preview.as_str().into());
        out.insert("state", self.state.as_str().into());
        if let Some(activity) = &self.activity {
            out.insert("activity", activity.as_str().into());
        }
        out.insert("startedAt", self.started_at.as_str().into());
        out.insert("updatedAt", self.updated_at.as_str().into());
        if let Some(finished_at) = &self.finished_at {
            out.insert("finishedAt", finished_at.as_str().into());
        }
        out.insert("modelId", self.model_id.as_str().into());
        out.insert("turns", (self.turns as f64).into());
        out.insert("tools", (self.tools as f64).into());
        out.insert("tokens", (self.tokens as f64).into());
        if let Some(milestones) = &self.milestones {
            out.insert("milestones", Value::Array(milestones.iter().map(|s| s.as_str().into()).collect()));
        }
        if let Some(notices) = &self.notices {
            out.insert("notices", Value::Array(notices.iter().map(|s| s.as_str().into()).collect()));
        }
        if let Some(error) = &self.error {
            out.insert("error", error.as_str().into());
        }
        if let Some(warnings) = &self.warnings {
            out.insert("warnings", Value::Array(warnings.iter().map(|s| s.as_str().into()).collect()));
        }
        if let Some(worktree) = &self.worktree {
            out.insert("worktree", worktree.to_value());
        }
        if let Some(execution) = &self.execution {
            out.insert("execution", execution.as_str().into());
        }
        if let Some(question) = &self.pending_question {
            out.insert("pendingQuestion", question.to_value());
        }
        if let Some(status) = &self.acceptance_status {
            out.insert("acceptanceStatus", status.as_str().into());
        }
        if let Some(name) = &self.agent_name {
            out.insert("agentName", name.as_str().into());
        }
        if let Some(model_label) = &self.model_label {
            out.insert("modelLabel", model_label.as_str().into());
        }
        if let Some(effort) = &self.effort {
            out.insert("effort", effort.as_str().into());
        }
        if let Some(usage) = &self.usage {
            out.insert("usage", usage.to_value());
        }
        if let Some(watchdog) = &self.watchdog_status {
            out.insert("watchdogStatus", watchdog.as_str().into());
        }
        if let Some(workflow) = &self.workflow {
            out.insert("workflow", workflow.to_value());
        }
        if let Some(can_resume) = self.can_resume_workflow {
            out.insert("canResumeWorkflow", Value::Bool(can_resume));
        }
        Value::Object(out)
    }
}

/// `AidenRemoteChatPreviousTurn`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPreviousTurn {
    pub turn_id: String,
    pub started_at: String,
}

impl ChatPreviousTurn {
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("turnId", self.turn_id.as_str().into());
        out.insert("startedAt", self.started_at.as_str().into());
        Value::Object(out)
    }
}

/// `AidenRemoteChatAgentRoster`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatAgentRoster {
    pub chat_id: String,
    pub turn_id: Option<String>,
    pub previous_turns: Option<Vec<ChatPreviousTurn>>,
    pub availability: String,
    pub unavailable_reason: Option<String>,
    pub epoch: String,
    pub revision: u64,
    pub updated_at: String,
    pub agents: Vec<ChatAgent>,
}

impl ChatAgentRoster {
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("version", CHAT_AGENT_ROSTER_VERSION.into());
        out.insert("chatId", self.chat_id.as_str().into());
        if let Some(turn_id) = &self.turn_id {
            out.insert("turnId", turn_id.as_str().into());
        }
        if let Some(previous_turns) = &self.previous_turns {
            out.insert("previousTurns", Value::Array(previous_turns.iter().map(ChatPreviousTurn::to_value).collect()));
        }
        out.insert("availability", self.availability.as_str().into());
        if let Some(reason) = &self.unavailable_reason {
            out.insert("unavailableReason", reason.as_str().into());
        }
        out.insert("epoch", self.epoch.as_str().into());
        out.insert("revision", (self.revision as f64).into());
        out.insert("updatedAt", self.updated_at.as_str().into());
        out.insert("agents", Value::Array(self.agents.iter().map(ChatAgent::to_value).collect()));
        Value::Object(out)
    }
}

/// `AidenRemoteAgentSteerRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSteerRequest {
    pub instruction: String,
}

/// `AidenRemoteAgentDiscardWorktreeRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDiscardWorktreeRequest {
    pub confirmed: bool,
}

/// `AidenRemoteAgentQuestionAnswerRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentQuestionAnswerRequest {
    pub reply: String,
}

/// `AidenRemoteChatAgentInterruptFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentInterruptFixture {
    pub agent_id: String,
    pub response: ChatAgentRoster,
}

/// `AidenRemoteAgentWorktreesFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentWorktreesFixture {
    pub capability: String,
    pub agent_roster: ChatAgentRoster,
}

/// `AidenRemoteAgentBackgroundFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentBackgroundFixture {
    pub capability: String,
    pub agent_roster: ChatAgentRoster,
}

/// `AidenRemoteAgentControlFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentControlFixture {
    pub capability: String,
    pub steer_request: AgentSteerRequest,
    pub discard_worktree_request: AgentDiscardWorktreeRequest,
    pub agent_roster: ChatAgentRoster,
}

/// `AidenRemoteAgentQuestionsFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentQuestionsFixture {
    pub capability: String,
    pub answer_request: AgentQuestionAnswerRequest,
    pub agent_roster: ChatAgentRoster,
}

/// `AidenRemoteAgentAcceptanceFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentAcceptanceFixture {
    pub capability: String,
    pub agent_roster: ChatAgentRoster,
}

/// `AidenRemoteAgentCustomFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentCustomFixture {
    pub capability: String,
    pub agent_roster: ChatAgentRoster,
}

/// `AidenRemoteAgentUsageFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentUsageFixture {
    pub capability: String,
    pub agent_roster: ChatAgentRoster,
}

/// `AidenRemoteAgentWatchdogFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentWatchdogFixture {
    pub capability: String,
    pub agent_roster: ChatAgentRoster,
}

/// `AidenRemoteAgentWorkflowsFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentWorkflowsFixture {
    pub capability: String,
    pub agent_roster: ChatAgentRoster,
}

/// `AidenRemoteAgentWorkflowResumeFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentWorkflowResumeFixture {
    pub capability: String,
    pub agent_roster: ChatAgentRoster,
}

// ---------------------------------------------------------------------------
// Helpers matching `aiden-remote-protocol.ts`
// ---------------------------------------------------------------------------

fn exact_keys(record: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    match record.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => fail(format!("{label} contains unsupported field {key}.")),
        None => Ok(()),
    }
}

fn check_no_forbidden_keys_shallow(record: &Object, label: &str) -> Result<(), ProtoError> {
    if record.keys().any(|key| is_forbidden_wire_key(key)) {
        return fail(format!("{label} contains a forbidden wire field."));
    }
    Ok(())
}

fn check_no_forbidden_keys_deep(value: &Value, label: &str) -> Result<(), ProtoError> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if is_forbidden_wire_key(k) {
                    return fail(format!("{label} contains a forbidden wire field {k}."));
                }
                check_no_forbidden_keys_deep(v, label)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                check_no_forbidden_keys_deep(item, label)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// `boundedText` (TS `aiden-remote.ts`): 1 through `maximum` Unicode scalars and no lone surrogate
/// (NOTE R-peers: a cut through a surrogate pair is refused with the TS "characters" message).
fn bounded_text(value: Option<&Value>, label: &str, maximum: usize) -> Result<String, ProtoError> {
    crate::text::bounded_js_text(value, label, maximum, false).map(str::to_owned)
}

fn optional_bounded_text(
    record: &Object,
    key: &str,
    label: &str,
    maximum: usize,
) -> Result<Option<String>, ProtoError> {
    match record.get(key) {
        None => Ok(None),
        Some(value) => bounded_text(Some(value), label, maximum).map(Some),
    }
}

fn bounded_string_field(record: &Object, key: &str, maximum: usize, label: &str) -> Result<String, ProtoError> {
    match record.get(key) {
        Some(Value::String(text)) if !text.is_empty() && scalar_len(text) <= maximum => Ok(text.to_string()),
        _ => fail(format!("{label} field {key} must be a non-empty bounded string.")),
    }
}

fn is_safe_subagent_identifier(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn progress_identifier(record: &Object, key: &str, label: &str, maximum: usize) -> Result<String, ProtoError> {
    let value = bounded_string_field(record, key, maximum, label)?;
    if !is_safe_subagent_identifier(&value) {
        return fail(format!("{label} {key} must use the safe identifier grammar."));
    }
    Ok(value)
}

fn progress_timestamp(record: &Object, key: &str, label: &str) -> Result<String, ProtoError> {
    let value = bounded_string_field(record, key, 128, label)?;
    parse_rfc3339(&value, &format!("{label} {key}"))?;
    Ok(value)
}

fn member<'a>(value: Option<&'a Value>, values: &[&str], label: &str) -> Result<&'a str, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(text) if values.contains(&text) => Ok(text),
        _ => fail(format!("{label} is invalid.")),
    }
}

fn required_integer(record: &Object, key: &str) -> Result<i64, ProtoError> {
    match record.get(key).and_then(Value::as_f64) {
        Some(number) if number.is_finite() && number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER as f64 => {
            Ok(number as i64)
        }
        _ => fail(format!("Aiden Remote fixture field {key} must be a safe integer.")),
    }
}

fn non_negative_integer_field(record: &Object, key: &str, label: &str) -> Result<u64, ProtoError> {
    let n = required_integer(record, key)
        .map_err(|_| ProtoError::new(format!("{label} {key} must be a non-negative integer.")))?;
    if n < 0 {
        return fail(format!("{label} {key} must be a non-negative integer."));
    }
    Ok(n as u64)
}

fn unique_bounded_strings(
    record: &Object,
    key: &str,
    allowed: &[&str],
    maximum: usize,
    label: &str,
) -> Result<Option<Vec<String>>, ProtoError> {
    let Some(raw) = record.get(key) else {
        return Ok(None);
    };
    let Some(entries) = raw.as_array().filter(|arr| arr.len() <= maximum) else {
        return fail(format!("{label} {key} must be a bounded array."));
    };
    let mut out = Vec::with_capacity(entries.len());
    let mut seen = BTreeSet::new();
    for entry in entries {
        let item = member(Some(entry), allowed, &format!("{label} {key}"))?;
        if !seen.insert(item) {
            return fail(format!("{label} {key} entries must be unique."));
        }
        out.push(item.to_owned());
    }
    Ok(Some(out))
}

/// Normalize subagent model text (matches `main/services/subagents/model-text.ts`).
pub fn normalize_subagent_model_text(value: &str) -> String {
    // 1. \r\n? -> \n
    let mut line_norm = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            line_norm.push('\n');
        } else {
            line_norm.push(c);
        }
    }
    // 2. Strip ANSI escape sequences
    let mut no_ansi = String::with_capacity(line_norm.len());
    let bytes = line_norm.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'[' => {
                    let mut j = i + 2;
                    while j < bytes.len() && (0x30..=0x3f).contains(&bytes[j]) {
                        j += 1;
                    }
                    while j < bytes.len() && (0x20..=0x2f).contains(&bytes[j]) {
                        j += 1;
                    }
                    if j < bytes.len() && (0x40..=0x7e).contains(&bytes[j]) {
                        i = j + 1;
                        continue;
                    }
                }
                b']' => {
                    let mut j = i + 2;
                    let mut found = false;
                    while j < bytes.len() {
                        if bytes[j] == 0x07 {
                            i = j + 1;
                            found = true;
                            break;
                        }
                        if bytes[j] == 0x1b && j + 1 < bytes.len() && bytes[j + 1] == b'\\' {
                            i = j + 2;
                            found = true;
                            break;
                        }
                        j += 1;
                    }
                    if found {
                        continue;
                    }
                }
                b'(' | b')' if i + 2 < bytes.len() && matches!(bytes[i + 2], b'0'..=b'2' | b'A'..=b'Z') => {
                    i += 3;
                    continue;
                }
                _ => {}
            }
        }
        let ch = line_norm[i..].chars().next().unwrap_or('\0');
        no_ansi.push(ch);
        i += ch.len_utf8();
    }
    // 3. Replace unsafe control chars with space
    no_ansi
        .chars()
        .map(|c| {
            let code = c as u32;
            if (code <= 0x08)
                || code == 0x0b
                || code == 0x0c
                || (0x0e..=0x1f).contains(&code)
                || (0x7f..=0x9f).contains(&code)
            {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// True for Unicode Default_Ignorable_Code_Point / bidi/format characters stripped by
/// `sanitizeSubagentSnapshotText`.
pub fn is_default_ignorable(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFF8
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

/// Strip default-ignorable and unsafe control characters for visibility checks.
pub fn has_visible_subagent_text(value: &str) -> bool {
    value
        .chars()
        .filter(|&c| {
            let code = c as u32;
            !is_default_ignorable(c)
                && !((code <= 0x08)
                    || code == 0x0b
                    || code == 0x0c
                    || (0x0e..=0x1f).contains(&code)
                    || (0x7f..=0x9f).contains(&code))
        })
        .any(|c| !c.is_whitespace())
}

fn is_safe_model_label(label: &str) -> bool {
    if label.is_empty() || label.encode_utf16().count() > 120 {
        return false;
    }
    if label.contains('\r') || label.contains('\n') || label.contains('\u{2028}') || label.contains('\u{2029}') {
        return false;
    }
    if label.chars().any(|c| {
        let code = c as u32;
        is_default_ignorable(c) || code <= 0x1f || (0x7f..=0x9f).contains(&code)
    }) {
        return false;
    }
    true
}

fn is_safe_agent_name_slug(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..].iter().all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

// ---------------------------------------------------------------------------
// Parsers
// ---------------------------------------------------------------------------

fn parse_chat_agent_worktree_path(value: &Value, label: &str) -> Result<String, ProtoError> {
    let path =
        bounded_text(Some(value), &format!("{label} changedFile"), CHAT_AGENT_MAX_WORKTREE_FILE_PATH_CHARACTERS)?;
    let is_windows_drive = {
        let b = path.as_bytes();
        b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
    };
    if path.starts_with('/')
        || path.starts_with('~')
        || path.contains('\\')
        || is_windows_drive
        || path.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return fail(format!("{label} changedFiles entries must be safe relative paths."));
    }
    Ok(path)
}

/// `parseAidenRemoteChatAgentWorktree`.
pub fn parse_chat_agent_worktree(value: Option<&Value>, label: &str) -> Result<ChatAgentWorktree, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} must be an object."));
    };
    exact_keys(
        record,
        &["branch", "disposition", "changedFileCount", "aheadCommitCount", "changedFiles", "truncated", "statLine"],
        label,
    )?;
    let branch =
        bounded_text(record.get("branch"), &format!("{label} branch"), CHAT_AGENT_MAX_WORKTREE_BRANCH_CHARACTERS)?;
    if branch.starts_with('-')
        || branch.contains("..")
        || branch.contains("@{")
        || branch.chars().any(char::is_whitespace)
    {
        return fail(format!("{label} branch is invalid."));
    }
    let disposition =
        member(record.get("disposition"), &CHAT_AGENT_WORKTREE_DISPOSITIONS, &format!("{label} disposition"))?
            .to_owned();
    let changed_file_count = non_negative_integer_field(record, "changedFileCount", label)?;
    let ahead_commit_count = non_negative_integer_field(record, "aheadCommitCount", label)?;
    let Some(entries) = record
        .get("changedFiles")
        .and_then(Value::as_array)
        .filter(|arr| arr.len() <= CHAT_AGENT_MAX_WORKTREE_CHANGED_FILES)
    else {
        return fail(format!("{label} changedFiles must be a bounded array."));
    };
    let mut changed_files = Vec::with_capacity(entries.len());
    let mut seen = BTreeSet::new();
    for entry in entries {
        let p = parse_chat_agent_worktree_path(entry, label)?;
        if !seen.insert(p.clone()) {
            return fail(format!("{label} changedFiles entries must be unique."));
        }
        changed_files.push(p);
    }
    let Some(truncated) = record.get("truncated").and_then(Value::as_bool) else {
        return fail(format!("{label} truncated must be a boolean."));
    };
    if (changed_files.len() as u64) > changed_file_count {
        return fail(format!("{label} changedFiles must not exceed changedFileCount."));
    }
    if changed_file_count > (changed_files.len() as u64) && !truncated {
        return fail(format!("{label} truncated must be true when changedFileCount exceeds changedFiles."));
    }
    let stat_line = optional_bounded_text(
        record,
        "statLine",
        &format!("{label} statLine"),
        CHAT_AGENT_MAX_WORKTREE_STAT_LINE_CHARACTERS,
    )?;
    Ok(ChatAgentWorktree {
        branch,
        disposition,
        changed_file_count,
        ahead_commit_count,
        changed_files,
        truncated,
        stat_line,
    })
}

/// `parseAidenRemoteChatAgentQuestion`.
pub fn parse_chat_agent_question(value: Option<&Value>, label: &str) -> Result<ChatAgentQuestion, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} must be an object."));
    };
    exact_keys(record, &["questionId", "kind", "summary", "options", "askedAt", "expiresAt"], label)?;
    let question_id = progress_identifier(record, "questionId", label, MAX_IDENTIFIER_LENGTH)?;
    let kind = member(record.get("kind"), &CHAT_AGENT_QUESTION_KINDS, &format!("{label} kind"))?.to_owned();
    let summary = bounded_text(record.get("summary"), &format!("{label} summary"), AGENT_QUESTION_SUMMARY_MAX_CHARS)?;
    if !has_visible_subagent_text(&summary) {
        return fail(format!("{label} summary must contain visible text."));
    }
    let options = if let Some(raw_options) = record.get("options") {
        let Some(entries) = raw_options
            .as_array()
            .filter(|arr| arr.len() >= AGENT_QUESTION_MIN_OPTIONS && arr.len() <= AGENT_QUESTION_MAX_OPTIONS)
        else {
            return fail(format!(
                "{label} options must contain {AGENT_QUESTION_MIN_OPTIONS}..{AGENT_QUESTION_MAX_OPTIONS} items."
            ));
        };
        let mut parsed = Vec::with_capacity(entries.len());
        let mut seen = BTreeSet::new();
        for (idx, entry) in entries.iter().enumerate() {
            let text = bounded_text(Some(entry), &format!("{label} options[{idx}]"), AGENT_QUESTION_OPTION_MAX_CHARS)?;
            if !has_visible_subagent_text(&text) {
                return fail(format!("{label} options[{idx}] must contain visible text."));
            }
            if !seen.insert(text.clone()) {
                return fail(format!("{label} options must be unique."));
            }
            parsed.push(text);
        }
        Some(parsed)
    } else {
        None
    };
    let asked_at = progress_timestamp(record, "askedAt", label)?;
    let expires_at = progress_timestamp(record, "expiresAt", label)?;
    let asked_ms = parse_rfc3339(&asked_at, &format!("{label} askedAt"))?;
    let expires_ms = parse_rfc3339(&expires_at, &format!("{label} expiresAt"))?;
    if expires_ms < asked_ms {
        return fail(format!("{label} expiresAt must not precede askedAt."));
    }
    Ok(ChatAgentQuestion { question_id, kind, summary, options, asked_at, expires_at })
}

/// `parseSubagentRunUsageSummaryV2`.
pub fn parse_chat_agent_usage(value: Option<&Value>, label: &str) -> Result<ChatAgentUsage, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} usage must be a valid numeric usage summary."));
    };
    let required = ["inputTokens", "outputTokens", "cacheReadTokens", "cacheWriteTokens", "turns"];
    let optional = ["estimatedCostUsd"];
    if record.keys().any(|k| !required.contains(&k.as_str()) && !optional.contains(&k.as_str()))
        || required.iter().any(|k| !record.contains_key(k))
    {
        return fail(format!("{label} usage must be a valid numeric usage summary."));
    }
    let non_neg_bounded = |key: &str, max: u64| -> Result<u64, ProtoError> {
        let n = non_negative_integer_field(record, key, label)
            .map_err(|_| ProtoError::new(format!("{label} usage must be a valid numeric usage summary.")))?;
        if n > max {
            return fail(format!("{label} usage must be a valid numeric usage summary."));
        }
        Ok(n)
    };
    let input_tokens = non_neg_bounded("inputTokens", MAX_SUBAGENT_USAGE_TOKEN_COUNT)?;
    let output_tokens = non_neg_bounded("outputTokens", MAX_SUBAGENT_USAGE_TOKEN_COUNT)?;
    let cache_read_tokens = non_neg_bounded("cacheReadTokens", MAX_SUBAGENT_USAGE_TOKEN_COUNT)?;
    let cache_write_tokens = non_neg_bounded("cacheWriteTokens", MAX_SUBAGENT_USAGE_TOKEN_COUNT)?;
    let turns = non_neg_bounded("turns", MAX_SUBAGENT_USAGE_TURNS)?;
    let estimated_cost_usd = if let Some(raw) = record.get("estimatedCostUsd") {
        let Some(num) = raw.as_f64() else {
            return fail(format!("{label} usage must be a valid numeric usage summary."));
        };
        if !num.is_finite() || num < 0.0 || (num == 0.0 && num.is_sign_negative()) || num > MAX_SUBAGENT_USAGE_COST_USD
        {
            return fail(format!("{label} usage must be a valid numeric usage summary."));
        }
        Some((num * 1_000_000.0).round() / 1_000_000.0)
    } else {
        None
    };
    Ok(ChatAgentUsage { input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, turns, estimated_cost_usd })
}

/// `parseAidenRemoteChatAgentWorkflow`.
pub fn parse_chat_agent_workflow(value: Option<&Value>, label: &str) -> Result<ChatAgentWorkflow, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} must be an object."));
    };
    exact_keys(
        record,
        &[
            "workflowId",
            "workflowLabel",
            "laneId",
            "laneLabel",
            "laneIndex",
            "stageKey",
            "stageIndex",
            "stageCount",
            "laneStatus",
            "blockedByStageKey",
            "isolation",
        ],
        label,
    )?;
    let workflow_id =
        bounded_text(record.get("workflowId"), &format!("{label} workflowId"), MAX_SUBAGENT_WORKFLOW_ID_CHARS)?;
    if !is_safe_subagent_identifier(&workflow_id) {
        return fail(format!("{label} workflowId must be a safe identifier."));
    }
    let lane_id = bounded_text(record.get("laneId"), &format!("{label} laneId"), MAX_SUBAGENT_WORKFLOW_ID_CHARS)?;
    if !is_safe_subagent_identifier(&lane_id) {
        return fail(format!("{label} laneId must be a safe identifier."));
    }
    let stage_key = bounded_text(record.get("stageKey"), &format!("{label} stageKey"), MAX_SUBAGENT_WORKFLOW_ID_CHARS)?;
    if !is_safe_subagent_identifier(&stage_key) {
        return fail(format!("{label} stageKey must be a safe identifier."));
    }
    let lane_index = non_negative_integer_field(record, "laneIndex", label)?;
    if lane_index >= MAX_SUBAGENT_WORKFLOW_LANES {
        return fail(format!("{label} laneIndex out of range."));
    }
    let stage_count = non_negative_integer_field(record, "stageCount", label)?;
    if !(1..=MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE).contains(&stage_count) {
        return fail(format!("{label} stageCount out of range."));
    }
    let stage_index = non_negative_integer_field(record, "stageIndex", label)?;
    if stage_index >= stage_count {
        return fail(format!("{label} stageIndex must be less than stageCount."));
    }
    let lane_status =
        member(record.get("laneStatus"), &CHAT_AGENT_WORKFLOW_LANE_STATUSES, &format!("{label} laneStatus"))?
            .to_owned();
    let workflow_label = optional_bounded_text(
        record,
        "workflowLabel",
        &format!("{label} workflowLabel"),
        MAX_SUBAGENT_WORKFLOW_LABEL_CHARS,
    )?;
    let lane_label =
        optional_bounded_text(record, "laneLabel", &format!("{label} laneLabel"), MAX_SUBAGENT_WORKFLOW_LABEL_CHARS)?;
    let blocked_by_stage_key = optional_bounded_text(
        record,
        "blockedByStageKey",
        &format!("{label} blockedByStageKey"),
        MAX_SUBAGENT_WORKFLOW_ID_CHARS,
    )?;
    if let Some(ref b) = blocked_by_stage_key
        && !is_safe_subagent_identifier(b)
    {
        return fail(format!("{label} blockedByStageKey must be a safe identifier."));
    }
    let isolation = if let Some(iso_val) = record.get("isolation") {
        Some(member(Some(iso_val), &CHAT_AGENT_WORKFLOW_ISOLATIONS, &format!("{label} isolation"))?.to_owned())
    } else {
        None
    };
    Ok(ChatAgentWorkflow {
        workflow_id,
        workflow_label,
        lane_id,
        lane_label,
        lane_index,
        stage_key,
        stage_index,
        stage_count,
        lane_status,
        blocked_by_stage_key,
        isolation,
    })
}

fn parse_chat_agent(value: Option<&Value>, label: &str) -> Result<ChatAgent, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} agent must be an object."));
    };
    exact_keys(
        record,
        &[
            "agentId",
            "parentAgentId",
            "depth",
            "revision",
            "role",
            "label",
            "taskPreview",
            "state",
            "activity",
            "startedAt",
            "updatedAt",
            "finishedAt",
            "modelId",
            "turns",
            "tools",
            "tokens",
            "milestones",
            "notices",
            "error",
            "warnings",
            "worktree",
            "execution",
            "pendingQuestion",
            "acceptanceStatus",
            "agentName",
            "modelLabel",
            "effort",
            "usage",
            "watchdogStatus",
            "workflow",
            "canResumeWorkflow",
        ],
        &format!("{label} agent"),
    )?;
    let agent_id = progress_identifier(record, "agentId", label, MAX_IDENTIFIER_LENGTH)?;
    let parent_agent_id = if record.contains_key("parentAgentId") {
        Some(progress_identifier(record, "parentAgentId", label, MAX_IDENTIFIER_LENGTH)?)
    } else {
        None
    };
    let depth_i = required_integer(record, "depth")?;
    if depth_i < 1 || depth_i > i64::from(CHAT_AGENT_MAX_DEPTH) {
        return fail(format!("{label} agent depth must be 1–{CHAT_AGENT_MAX_DEPTH}."));
    }
    let depth = depth_i as u32;
    if (depth >= 2) != parent_agent_id.is_some() {
        return fail(format!("{label} agent parentAgentId is required exactly when depth is at least 2."));
    }
    if parent_agent_id.as_deref() == Some(agent_id.as_str()) {
        return fail(format!("{label} agent must not be its own parent."));
    }
    let rev_i = required_integer(record, "revision")?;
    if rev_i < 1 {
        return fail(format!("{label} agent revision must be a positive integer."));
    }
    let revision = rev_i as u64;
    let role = member(record.get("role"), &CHAT_AGENT_ROLES, &format!("{label} agent role"))?.to_owned();
    let agent_label =
        bounded_text(record.get("label"), &format!("{label} agent label"), CHAT_AGENT_MAX_LABEL_CHARACTERS)?;
    let task_preview = bounded_text(
        record.get("taskPreview"),
        &format!("{label} agent taskPreview"),
        CHAT_AGENT_MAX_TASK_PREVIEW_CHARACTERS,
    )?;
    let state = member(record.get("state"), &CHAT_AGENT_STATES, &format!("{label} agent state"))?.to_owned();
    let activity = optional_bounded_text(
        record,
        "activity",
        &format!("{label} agent activity"),
        CHAT_AGENT_MAX_ACTIVITY_CHARACTERS,
    )?;
    let started_at = progress_timestamp(record, "startedAt", label)?;
    let updated_at = progress_timestamp(record, "updatedAt", label)?;
    if compare_rfc3339(&updated_at, &format!("{label} updatedAt"), &started_at, &format!("{label} startedAt"))?.is_lt()
    {
        return fail(format!("{label} agent updatedAt must not precede startedAt."));
    }
    let finished_at = if record.contains_key("finishedAt") {
        let fin = progress_timestamp(record, "finishedAt", label)?;
        if compare_rfc3339(&fin, &format!("{label} finishedAt"), &started_at, &format!("{label} startedAt"))?.is_lt() {
            return fail(format!("{label} agent finishedAt must not precede startedAt."));
        }
        Some(fin)
    } else {
        None
    };
    let model_id =
        bounded_text(record.get("modelId"), &format!("{label} agent modelId"), CHAT_AGENT_MAX_MODEL_ID_CHARACTERS)?;
    let turns = non_negative_integer_field(record, "turns", &format!("{label} agent"))?;
    let tools = non_negative_integer_field(record, "tools", &format!("{label} agent"))?;
    let tokens = non_negative_integer_field(record, "tokens", &format!("{label} agent"))?;
    let milestones = unique_bounded_strings(
        record,
        "milestones",
        &CHAT_AGENT_MILESTONES,
        CHAT_AGENT_MAX_MILESTONES,
        &format!("{label} agent"),
    )?;
    let notices = unique_bounded_strings(
        record,
        "notices",
        &CHAT_AGENT_NOTICES,
        CHAT_AGENT_MAX_NOTICES,
        &format!("{label} agent"),
    )?;
    let error =
        optional_bounded_text(record, "error", &format!("{label} agent error"), CHAT_AGENT_MAX_ERROR_CHARACTERS)?;
    let warnings = if let Some(raw_warnings) = record.get("warnings") {
        let Some(entries) = raw_warnings.as_array().filter(|arr| arr.len() <= CHAT_AGENT_MAX_WARNINGS) else {
            return fail(format!("{label} agent warnings must be a bounded array."));
        };
        let mut parsed = Vec::with_capacity(entries.len());
        for entry in entries {
            parsed.push(bounded_text(
                Some(entry),
                &format!("{label} agent warning"),
                CHAT_AGENT_MAX_WARNING_CHARACTERS,
            )?);
        }
        Some(parsed)
    } else {
        None
    };
    let terminal = CHAT_AGENT_TERMINAL_STATES.contains(&state.as_str());
    if terminal != finished_at.is_some() {
        return fail(format!("{label} agent finishedAt is required exactly for terminal states."));
    }
    if !terminal && (error.is_some() || warnings.as_ref().is_some_and(|w| !w.is_empty())) {
        return fail(format!("{label} agent terminal fields are invalid on an active state."));
    }
    if !terminal && notices.as_ref().is_some_and(|n| n.iter().any(|s| s == "report_truncated")) {
        return fail(format!("{label} agent report notices are terminal facts."));
    }
    let worktree = if record.contains_key("worktree") {
        Some(parse_chat_agent_worktree(record.get("worktree"), &format!("{label} agent worktree"))?)
    } else {
        None
    };
    let execution = if record.contains_key("execution") {
        Some(member(record.get("execution"), &CHAT_AGENT_EXECUTIONS, &format!("{label} agent execution"))?.to_owned())
    } else {
        None
    };
    let pending_question = if record.contains_key("pendingQuestion") {
        Some(parse_chat_agent_question(record.get("pendingQuestion"), &format!("{label} agent pendingQuestion"))?)
    } else {
        None
    };
    if terminal && pending_question.is_some() {
        return fail(format!("{label} agent pendingQuestion is invalid on a terminal state."));
    }
    let acceptance_status = if record.contains_key("acceptanceStatus") {
        Some(
            member(
                record.get("acceptanceStatus"),
                &CHAT_AGENT_ACCEPTANCE_STATUSES,
                &format!("{label} agent acceptanceStatus"),
            )?
            .to_owned(),
        )
    } else {
        None
    };
    let agent_name = if let Some(val) = record.get("agentName") {
        match val.as_str() {
            Some(slug) if is_safe_agent_name_slug(slug) => Some(slug.to_owned()),
            _ => return fail(format!("{label} agent agentName must be a safe slug (1-64 chars).")),
        }
    } else {
        None
    };
    let model_label = if let Some(val) = record.get("modelLabel") {
        match val.as_str() {
            Some(s) if is_safe_model_label(s) => Some(s.to_owned()),
            _ => return fail(format!("{label} agent modelLabel must be a safe single-line string (1-120 chars).")),
        }
    } else {
        None
    };
    let effort = if let Some(val) = record.get("effort") {
        Some(member(Some(val), &GENERATION_THINKING_LEVELS, &format!("{label} agent effort"))?.to_owned())
    } else {
        None
    };
    let usage = if record.contains_key("usage") {
        Some(parse_chat_agent_usage(record.get("usage"), &format!("{label} agent"))?)
    } else {
        None
    };
    let watchdog_status = if let Some(val) = record.get("watchdogStatus") {
        Some(member(Some(val), &CHAT_AGENT_WATCHDOG_STATUSES, &format!("{label} agent watchdogStatus"))?.to_owned())
    } else {
        None
    };
    let workflow = if record.contains_key("workflow") {
        Some(parse_chat_agent_workflow(record.get("workflow"), &format!("{label} agent workflow"))?)
    } else {
        None
    };
    let can_resume_workflow = if let Some(val) = record.get("canResumeWorkflow") {
        match val.as_bool() {
            Some(b) => Some(b),
            None => return fail(format!("{label} agent canResumeWorkflow must be a boolean.")),
        }
    } else {
        None
    };
    Ok(ChatAgent {
        agent_id,
        parent_agent_id,
        depth,
        revision,
        role,
        label: agent_label,
        task_preview,
        state,
        activity,
        started_at,
        updated_at,
        finished_at,
        model_id,
        turns,
        tools,
        tokens,
        milestones,
        notices,
        error,
        warnings,
        worktree,
        execution,
        pending_question,
        acceptance_status,
        agent_name,
        model_label,
        effort,
        usage,
        watchdog_status,
        workflow,
        can_resume_workflow,
    })
}

fn parse_previous_turns(
    record: &Object,
    label: &str,
    current_turn_id: Option<&str>,
) -> Result<Option<Vec<ChatPreviousTurn>>, ProtoError> {
    let Some(raw) = record.get("previousTurns") else {
        return Ok(None);
    };
    let Some(entries) = raw.as_array().filter(|arr| arr.len() <= CHAT_MAX_PREVIOUS_TURNS) else {
        return fail(format!(
            "{label} previousTurns must be a bounded array of at most {CHAT_MAX_PREVIOUS_TURNS} entries."
        ));
    };
    let mut turns = Vec::with_capacity(entries.len());
    let mut seen = BTreeSet::new();
    for (idx, entry) in entries.iter().enumerate() {
        let entry_label = format!("{label} previousTurns[{idx}]");
        let Some(obj) = entry.as_object() else {
            return fail(format!("{entry_label} must be an object."));
        };
        exact_keys(obj, &["turnId", "startedAt"], &entry_label)?;
        let turn_id = progress_identifier(obj, "turnId", &entry_label, MAX_IDENTIFIER_LENGTH)?;
        let started_at = progress_timestamp(obj, "startedAt", &entry_label)?;
        if !seen.insert(turn_id.clone()) {
            return fail(format!("{label} previousTurns turnIds must be unique."));
        }
        turns.push(ChatPreviousTurn { turn_id, started_at });
    }
    if let Some(current) = current_turn_id
        && turns.iter().any(|t| t.turn_id == current)
    {
        return fail(format!("{label} previousTurns must exclude the current turn."));
    }
    for idx in 1..turns.len() {
        let prior = &turns[idx - 1];
        let current = &turns[idx];
        if compare_rfc3339(
            &prior.started_at,
            &format!("{label} previousTurns[{}] startedAt", idx - 1),
            &current.started_at,
            &format!("{label} previousTurns[{idx}] startedAt"),
        )?
        .is_lt()
        {
            return fail(format!("{label} previousTurns must be ordered newest-first."));
        }
    }
    Ok(Some(turns))
}

/// `parseAidenRemoteChatAgentRoster`.
pub fn parse_chat_agent_roster(value: Option<&Value>, label: &str) -> Result<ChatAgentRoster, ProtoError> {
    let Some(val) = value else {
        return fail(format!("{label} must be an object."));
    };
    let Some(record) = val.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    assert_no_private_child_fields(val, label)?;
    check_no_forbidden_keys_deep(val, label)?;
    exact_keys(
        record,
        &[
            "version",
            "chatId",
            "turnId",
            "previousTurns",
            "availability",
            "unavailableReason",
            "epoch",
            "revision",
            "updatedAt",
            "agents",
        ],
        label,
    )?;
    if record.get("version").and_then(Value::as_f64) != Some(CHAT_AGENT_ROSTER_VERSION) {
        return fail(format!("{label} has an unsupported version."));
    }
    let chat_id = bounded_string_field(record, "chatId", MAX_IDENTIFIER_LENGTH, label)?;
    let availability = member(record.get("availability"), &["ready", "unavailable"], &format!("{label} availability"))?;
    let turn_id = if record.contains_key("turnId") {
        Some(progress_identifier(record, "turnId", label, MAX_IDENTIFIER_LENGTH)?)
    } else {
        None
    };
    let previous_turns = parse_previous_turns(record, label, turn_id.as_deref())?;
    let epoch = progress_identifier(record, "epoch", label, CHAT_PROGRESS_EPOCH_MAX_LENGTH)?;
    let rev_i = required_integer(record, "revision")?;
    if rev_i < 1 {
        return fail(format!("{label} revision must be a positive integer."));
    }
    let revision = rev_i as u64;
    let updated_at = progress_timestamp(record, "updatedAt", label)?;
    let Some(entries) = record.get("agents").and_then(Value::as_array).filter(|arr| arr.len() <= CHAT_MAX_AGENTS)
    else {
        return fail(format!("{label} agents must be a bounded array."));
    };
    let mut agents = Vec::with_capacity(entries.len());
    let mut ids = BTreeSet::new();
    for entry in entries {
        let agent = parse_chat_agent(Some(entry), label)?;
        if !ids.insert(agent.agent_id.clone()) {
            return fail(format!("{label} agent ids must be unique."));
        }
        agents.push(agent);
    }
    for agent in &agents {
        if let Some(parent_id) = &agent.parent_agent_id
            && !ids.contains(parent_id)
        {
            return fail(format!("{label} agent parent must appear in the same roster."));
        }
    }
    if availability == "ready" {
        if record.contains_key("unavailableReason") {
            return fail(format!("{label} unavailableReason is only valid when unavailable."));
        }
        if !agents.is_empty() && turn_id.is_none() {
            return fail(format!("{label} turnId is required while agents are listed."));
        }
        return Ok(ChatAgentRoster {
            chat_id,
            turn_id,
            previous_turns,
            availability: availability.to_owned(),
            unavailable_reason: None,
            epoch,
            revision,
            updated_at,
            agents,
        });
    }
    let unavailable_reason = member(
        record.get("unavailableReason"),
        &CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS,
        &format!("{label} unavailableReason"),
    )?
    .to_owned();
    if !agents.is_empty() {
        return fail(format!("{label} agents must be empty when unavailable."));
    }
    Ok(ChatAgentRoster {
        chat_id,
        turn_id,
        previous_turns,
        availability: "unavailable".to_owned(),
        unavailable_reason: Some(unavailable_reason),
        epoch,
        revision,
        updated_at,
        agents: Vec::new(),
    })
}

/// `parseAidenRemoteAgentSteerRequest`.
pub fn parse_agent_steer_request(value: Option<&Value>, label: &str) -> Result<AgentSteerRequest, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} must be an object."));
    };
    check_no_forbidden_keys_shallow(record, label)?;
    exact_keys(record, &["instruction"], label)?;
    let Some(instruction) = record.get("instruction").and_then(Value::as_str) else {
        return fail(format!("{label} instruction must be 1..{AGENT_STEER_MAX_CHARS} non-empty characters."));
    };
    if instruction.encode_utf16().count() > AGENT_STEER_MAX_CHARS || instruction.contains('\0') {
        return fail(format!("{label} instruction must be 1..{AGENT_STEER_MAX_CHARS} non-empty characters."));
    }
    let normalized = normalize_subagent_model_text(instruction);
    if normalized.trim().is_empty()
        || !has_visible_subagent_text(&normalized)
        || normalized.encode_utf16().count() > AGENT_STEER_MAX_CHARS
    {
        return fail(format!("{label} instruction must be 1..{AGENT_STEER_MAX_CHARS} non-empty characters."));
    }
    Ok(AgentSteerRequest { instruction: normalized })
}

/// `parseAidenRemoteAgentDiscardWorktreeRequest`.
pub fn parse_agent_discard_worktree_request(
    value: Option<&Value>,
    label: &str,
) -> Result<AgentDiscardWorktreeRequest, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} must be an object."));
    };
    check_no_forbidden_keys_shallow(record, label)?;
    exact_keys(record, &["confirmed"], label)?;
    if record.get("confirmed").and_then(Value::as_bool) != Some(true) {
        return fail(format!("{label} requires confirmed: true."));
    }
    Ok(AgentDiscardWorktreeRequest { confirmed: true })
}

/// `parseAidenRemoteAgentQuestionAnswerRequest`.
pub fn parse_agent_question_answer_request(
    value: Option<&Value>,
    label: &str,
) -> Result<AgentQuestionAnswerRequest, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} must be an object."));
    };
    check_no_forbidden_keys_shallow(record, label)?;
    exact_keys(record, &["reply"], label)?;
    let Some(reply) = record.get("reply").and_then(Value::as_str) else {
        return fail(format!("{label} reply must be 1..{AGENT_QUESTION_REPLY_MAX_CHARS} non-empty characters."));
    };
    if reply.encode_utf16().count() > AGENT_QUESTION_REPLY_MAX_CHARS || reply.contains('\0') {
        return fail(format!("{label} reply must be 1..{AGENT_QUESTION_REPLY_MAX_CHARS} non-empty characters."));
    }
    let normalized = normalize_subagent_model_text(reply);
    if normalized.trim().is_empty()
        || !has_visible_subagent_text(&normalized)
        || normalized.encode_utf16().count() > AGENT_QUESTION_REPLY_MAX_CHARS
    {
        return fail(format!("{label} reply must be 1..{AGENT_QUESTION_REPLY_MAX_CHARS} non-empty characters."));
    }
    Ok(AgentQuestionAnswerRequest { reply: normalized })
}

// ---------------------------------------------------------------------------
// Fixture section parsers
// ---------------------------------------------------------------------------

/// Validate `agentInterrupt` against `agentRoster` and `server.features`.
pub fn parse_agent_interrupt_fixture(
    value: &Value,
    agent_roster: &ChatAgentRoster,
    server_features: &[String],
) -> Result<AgentInterruptFixture, ProtoError> {
    if !server_features.iter().any(|f| f == CHAT_AGENT_INTERRUPT_FEATURE) {
        return fail("Fixture server must advertise chat agent interrupt.");
    }
    let Some(record) = value.as_object() else {
        return fail("Agent interrupt fixture must be an object.");
    };
    exact_keys(record, &["agentId", "response"], "Agent interrupt fixture")?;
    let response = parse_chat_agent_roster(record.get("response"), "Fixture chat agent interrupt roster")?;
    let interrupted_agent_id = record.get("agentId").and_then(Value::as_str).unwrap_or_default();
    let interrupted_before = agent_roster.agents.iter().find(|a| a.agent_id == interrupted_agent_id);
    let interrupted_after = response.agents.iter().find(|a| a.agent_id == interrupted_agent_id);
    let valid = match (interrupted_before, interrupted_after) {
        (Some(before), Some(after)) => {
            response.chat_id == agent_roster.chat_id
                && response.turn_id == agent_roster.turn_id
                && response.epoch == agent_roster.epoch
                && response.revision > agent_roster.revision
                && after.revision > before.revision
                && after.state == "stopped"
        }
        _ => false,
    };
    if !valid {
        return fail("Agent interrupt fixture must stop an agent from the fixture roster.");
    }
    Ok(AgentInterruptFixture { agent_id: interrupted_agent_id.to_owned(), response })
}

pub fn parse_agent_worktrees_fixture(value: &Value) -> Result<AgentWorktreesFixture, ProtoError> {
    let section = fixture_record(Some(value), "Agent worktrees fixture", &["capability", "agentRoster"], &[])?;
    if section.get("capability").and_then(Value::as_str) != Some("agents:worktrees") {
        return fail("Agent worktrees fixture must name agents:worktrees.");
    }
    let agent_roster = parse_chat_agent_roster(section.get("agentRoster"), "Agent worktrees fixture roster")?;
    if agent_roster.availability != "ready" || !agent_roster.agents.iter().any(|a| a.worktree.is_some()) {
        return fail("Agent worktrees fixture must include at least one agent worktree summary.");
    }
    Ok(AgentWorktreesFixture { capability: "agents:worktrees".to_owned(), agent_roster })
}

pub fn parse_agent_background_fixture(value: &Value) -> Result<AgentBackgroundFixture, ProtoError> {
    let section = fixture_record(Some(value), "Agent background fixture", &["capability", "agentRoster"], &[])?;
    if section.get("capability").and_then(Value::as_str) != Some("agents:background-v1") {
        return fail("Agent background fixture must name agents:background-v1.");
    }
    let agent_roster = parse_chat_agent_roster(section.get("agentRoster"), "Agent background fixture roster")?;
    if agent_roster.availability != "ready"
        || !agent_roster.agents.iter().any(|a| a.execution.as_deref() == Some("background"))
    {
        return fail("Agent background fixture must include at least one background agent.");
    }
    Ok(AgentBackgroundFixture { capability: "agents:background-v1".to_owned(), agent_roster })
}

pub fn parse_agent_control_fixture(value: &Value) -> Result<AgentControlFixture, ProtoError> {
    let section = fixture_record(
        Some(value),
        "Agent control fixture",
        &["capability", "steerRequest", "discardWorktreeRequest", "agentRoster"],
        &[],
    )?;
    if section.get("capability").and_then(Value::as_str) != Some("agents:control-v1") {
        return fail("Agent control fixture must name agents:control-v1.");
    }
    let steer_request = parse_agent_steer_request(section.get("steerRequest"), "Agent control fixture steerRequest")?;
    let discard_worktree_request = parse_agent_discard_worktree_request(
        section.get("discardWorktreeRequest"),
        "Agent control fixture discardWorktreeRequest",
    )?;
    let agent_roster = parse_chat_agent_roster(section.get("agentRoster"), "Agent control fixture roster")?;
    if agent_roster.availability != "ready" || agent_roster.agents.is_empty() {
        return fail("Agent control fixture roster must be ready with at least one agent.");
    }
    Ok(AgentControlFixture {
        capability: "agents:control-v1".to_owned(),
        steer_request,
        discard_worktree_request,
        agent_roster,
    })
}

pub fn parse_agent_questions_fixture(value: &Value) -> Result<AgentQuestionsFixture, ProtoError> {
    let section =
        fixture_record(Some(value), "Agent questions fixture", &["capability", "answerRequest", "agentRoster"], &[])?;
    if section.get("capability").and_then(Value::as_str) != Some("agents:questions-v1") {
        return fail("Agent questions fixture must name agents:questions-v1.");
    }
    let answer_request =
        parse_agent_question_answer_request(section.get("answerRequest"), "Agent questions fixture answerRequest")?;
    let agent_roster = parse_chat_agent_roster(section.get("agentRoster"), "Agent questions fixture roster")?;
    if agent_roster.availability != "ready" || !agent_roster.agents.iter().any(|a| a.pending_question.is_some()) {
        return fail("Agent questions fixture roster must be ready with at least one agent carrying pendingQuestion.");
    }
    Ok(AgentQuestionsFixture { capability: "agents:questions-v1".to_owned(), answer_request, agent_roster })
}

pub fn parse_agent_acceptance_fixture(value: &Value) -> Result<AgentAcceptanceFixture, ProtoError> {
    let section = fixture_record(Some(value), "Agent acceptance fixture", &["capability", "agentRoster"], &[])?;
    if section.get("capability").and_then(Value::as_str) != Some("agents:acceptance-v1") {
        return fail("Agent acceptance fixture must name agents:acceptance-v1.");
    }
    let agent_roster = parse_chat_agent_roster(section.get("agentRoster"), "Agent acceptance fixture roster")?;
    if agent_roster.availability != "ready"
        || !agent_roster.agents.iter().any(|a| {
            a.acceptance_status.is_some() && a.milestones.as_ref().is_some_and(|m| m.iter().any(|s| s == "verifying"))
        })
    {
        return fail(
            "Agent acceptance fixture roster must be ready with at least one agent carrying acceptanceStatus and verifying milestone.",
        );
    }
    Ok(AgentAcceptanceFixture { capability: "agents:acceptance-v1".to_owned(), agent_roster })
}

pub fn parse_agent_custom_fixture(value: &Value) -> Result<AgentCustomFixture, ProtoError> {
    let section = fixture_record(Some(value), "Agent custom fixture", &["capability", "agentRoster"], &[])?;
    if section.get("capability").and_then(Value::as_str) != Some("agents:custom-v1") {
        return fail("Agent custom fixture must name agents:custom-v1.");
    }
    let agent_roster = parse_chat_agent_roster(section.get("agentRoster"), "Agent custom fixture roster")?;
    if agent_roster.availability != "ready" || !agent_roster.agents.iter().any(|a| a.agent_name.is_some()) {
        return fail("Agent custom fixture roster must be ready with at least one agent carrying agentName.");
    }
    Ok(AgentCustomFixture { capability: "agents:custom-v1".to_owned(), agent_roster })
}

pub fn parse_agent_usage_fixture(value: &Value) -> Result<AgentUsageFixture, ProtoError> {
    let section = fixture_record(Some(value), "Agent usage fixture", &["capability", "agentRoster"], &[])?;
    if section.get("capability").and_then(Value::as_str) != Some("agents:usage-v1") {
        return fail("Agent usage fixture must name agents:usage-v1.");
    }
    let agent_roster = parse_chat_agent_roster(section.get("agentRoster"), "Agent usage fixture roster")?;
    if agent_roster.availability != "ready"
        || !agent_roster.agents.iter().any(|a| a.usage.is_some() && a.model_label.is_some())
    {
        return fail("Agent usage fixture roster must be ready with at least one agent carrying modelLabel and usage.");
    }
    Ok(AgentUsageFixture { capability: "agents:usage-v1".to_owned(), agent_roster })
}

pub fn parse_agent_watchdog_fixture(value: &Value) -> Result<AgentWatchdogFixture, ProtoError> {
    let section = fixture_record(Some(value), "Agent watchdog fixture", &["capability", "agentRoster"], &[])?;
    if section.get("capability").and_then(Value::as_str) != Some("agents:watchdog-v1") {
        return fail("Agent watchdog fixture must name agents:watchdog-v1.");
    }
    let agent_roster = parse_chat_agent_roster(section.get("agentRoster"), "Agent watchdog fixture roster")?;
    if agent_roster.availability != "ready" || !agent_roster.agents.iter().any(|a| a.watchdog_status.is_some()) {
        return fail("Agent watchdog fixture roster must be ready with at least one agent carrying watchdogStatus.");
    }
    Ok(AgentWatchdogFixture { capability: "agents:watchdog-v1".to_owned(), agent_roster })
}

pub fn parse_agent_workflows_fixture(value: &Value) -> Result<AgentWorkflowsFixture, ProtoError> {
    let section = fixture_record(Some(value), "Agent workflows fixture", &["capability", "agentRoster"], &[])?;
    if section.get("capability").and_then(Value::as_str) != Some("agents:workflows-v1") {
        return fail("Agent workflows fixture must name agents:workflows-v1.");
    }
    let agent_roster = parse_chat_agent_roster(section.get("agentRoster"), "Agent workflows fixture roster")?;
    let has_workflow = agent_roster.agents.iter().any(|a| {
        a.workflow.is_some()
            && a.milestones.as_ref().is_some_and(|m| {
                m.iter().any(|s| {
                    matches!(s.as_str(), "workflow_started" | "stage_completed" | "lane_blocked" | "stage_skipped")
                })
            })
    });
    if agent_roster.availability != "ready" || !has_workflow {
        return fail(
            "Agent workflows fixture roster must be ready with at least one agent carrying workflow metadata and a workflow milestone.",
        );
    }
    Ok(AgentWorkflowsFixture { capability: "agents:workflows-v1".to_owned(), agent_roster })
}

pub fn parse_agent_workflow_resume_fixture(value: &Value) -> Result<AgentWorkflowResumeFixture, ProtoError> {
    let section = fixture_record(Some(value), "Agent workflow resume fixture", &["capability", "agentRoster"], &[])?;
    if section.get("capability").and_then(Value::as_str) != Some("agents:workflow-resume-v1") {
        return fail("Agent workflow resume fixture must name agents:workflow-resume-v1.");
    }
    let agent_roster = parse_chat_agent_roster(section.get("agentRoster"), "Agent workflow resume fixture roster")?;
    let has_resume = agent_roster.agents.iter().any(|a| {
        a.workflow.is_some()
            && a.can_resume_workflow == Some(true)
            && a.milestones.as_ref().is_some_and(|m| m.iter().any(|s| s == "stage_reused"))
    });
    if agent_roster.availability != "ready" || !has_resume {
        return fail(
            "Agent workflow resume fixture roster must be ready with at least one agent carrying workflow metadata, canResumeWorkflow: true, and the \"stage_reused\" milestone.",
        );
    }
    Ok(AgentWorkflowResumeFixture { capability: "agents:workflow-resume-v1".to_owned(), agent_roster })
}
