//! Delegated-agent roster projection, control mutations, pending escalations, and workflow
//! resume for `AidenRemoteChatProgressService`.
//!
//! Ported 1:1 from `main/services/aiden-remote-chat-progress.ts`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use aiden_remote_proto::agent_roster::{
    CHAT_AGENT_ACCEPTANCE_STATUSES, CHAT_AGENT_EXECUTIONS, CHAT_AGENT_MILESTONES, CHAT_AGENT_NOTICES,
    CHAT_AGENT_QUESTION_KINDS, CHAT_AGENT_ROLES, CHAT_AGENT_STATES, CHAT_AGENT_TERMINAL_STATES,
    CHAT_AGENT_WATCHDOG_STATUSES, CHAT_AGENT_WORKFLOW_ISOLATIONS, CHAT_AGENT_WORKFLOW_LANE_STATUSES,
    CHAT_AGENT_WORKTREE_DISPOSITIONS, GENERATION_THINKING_LEVELS, MAX_SUBAGENT_WORKFLOW_ID_CHARS,
    MAX_SUBAGENT_WORKFLOW_LABEL_CHARS, MAX_SUBAGENT_WORKFLOW_LANES, MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE,
    has_visible_subagent_text, is_default_ignorable, parse_chat_agent_roster, parse_chat_agent_usage,
};
use aiden_remote_proto::{Capability, ErrorCode};
use base64::Engine as _;
use indexmap::IndexMap;
use sha2::Digest as _;

use crate::error::{HostError, HostResult};
use crate::host_runs::iso;
use crate::util::BoxFut;

/// `AgentRosterProjectionOptions`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AgentRosterProjectionOptions {
    pub include_worktrees: bool,
    pub include_background: bool,
    pub include_questions: bool,
    pub include_acceptance: bool,
    pub include_custom_agents: bool,
    pub include_usage: bool,
    pub include_watchdog: bool,
    pub include_workflows: bool,
    pub include_workflow_resume: bool,
}

impl AgentRosterProjectionOptions {
    /// Build options from a device's granted capabilities (matches `openEvents` in TS).
    pub fn from_grants(grants: &[Capability]) -> Self {
        let include_workflows = grants.contains(&Capability::AgentsWorkflowsV1);
        Self {
            include_worktrees: grants.contains(&Capability::AgentsWorktrees),
            include_background: grants.contains(&Capability::AgentsBackgroundV1),
            include_questions: grants.contains(&Capability::AgentsQuestionsV1),
            include_acceptance: grants.contains(&Capability::AgentsAcceptanceV1),
            include_custom_agents: grants.contains(&Capability::AgentsCustomV1),
            include_usage: grants.contains(&Capability::AgentsUsageV1),
            include_watchdog: grants.contains(&Capability::AgentsWatchdogV1),
            include_workflows,
            include_workflow_resume: include_workflows && grants.contains(&Capability::AgentsWorkflowResumeV1),
        }
    }

    pub(crate) fn version_suffix(&self) -> String {
        let include_workflow_resume = self.include_workflows && self.include_workflow_resume;
        format!(
            "{}{}{}{}{}{}{}{}{}",
            if self.include_worktrees { ":worktrees" } else { "" },
            if self.include_background { ":background" } else { "" },
            if self.include_questions { ":questions" } else { "" },
            if self.include_acceptance { ":acceptance" } else { "" },
            if self.include_custom_agents { ":custom-agents" } else { "" },
            if self.include_usage { ":usage" } else { "" },
            if self.include_watchdog { ":watchdog" } else { "" },
            if self.include_workflows { ":workflows" } else { "" },
            if include_workflow_resume { ":workflow-resume" } else { "" },
        )
    }
}

/// One-shot trusted list wrapper (`markTrustedSubagentRunSnapshotList` / `consumeTrustedSubagentRunSnapshotList`).
///
/// The first consumer skips redundant re-parsing while still enforcing `chatId` ownership.
/// Any subsequent reuse of the same list falls back to full untrusted validation.
#[derive(Debug)]
pub struct TrustedSubagentSnapshots {
    items: Mutex<Vec<Value>>,
    trusted: AtomicBool,
}

impl TrustedSubagentSnapshots {
    pub fn new(items: Vec<Value>) -> Arc<Self> {
        Arc::new(Self { items: Mutex::new(items), trusted: AtomicBool::new(true) })
    }

    pub fn consume_trusted(&self) -> bool {
        self.trusted.swap(false, Ordering::SeqCst)
    }

    pub fn snapshot_values(&self) -> Vec<Value> {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Mutate the underlying list (used in tests to verify that a reused list is re-validated).
    pub fn mutate<F: FnOnce(&mut Vec<Value>)>(&self, f: F) {
        let mut guard = self.items.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard);
    }
}

/// Result returned by `read_agents`.
#[derive(Debug, Clone)]
pub enum AgentSnapshotList {
    Untrusted(Vec<Value>),
    Trusted(Arc<TrustedSubagentSnapshots>),
}

impl From<Vec<Value>> for AgentSnapshotList {
    fn from(values: Vec<Value>) -> Self {
        Self::Untrusted(values)
    }
}

/// Pending blocking escalation (`SubagentPendingEscalationView`).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingAgentQuestion {
    pub escalation_id: String,
    pub run_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub kind: String,
    pub summary: String,
    pub options: Option<Vec<String>>,
    pub created_at: f64,
    pub expires_at: f64,
}

pub type ReadAgentsFn = Arc<dyn Fn(String) -> BoxFut<'static, HostResult<AgentSnapshotList>> + Send + Sync>;
pub type PublicTurnIdFn = Arc<dyn Fn(&str, &str) -> Option<String> + Send + Sync>;
pub type StopAgentFn = Arc<dyn Fn(String, String) -> BoxFut<'static, HostResult<bool>> + Send + Sync>;
pub type SteerAgentFn = Arc<dyn Fn(String, String, String) -> BoxFut<'static, HostResult<bool>> + Send + Sync>;
pub type RetryAgentFn = Arc<dyn Fn(String, String) -> BoxFut<'static, HostResult<bool>> + Send + Sync>;
pub type DetachAgentFn = Arc<dyn Fn(String, String) -> BoxFut<'static, HostResult<bool>> + Send + Sync>;
pub type DiscardWorktreeFn = Arc<dyn Fn(String, String, bool) -> BoxFut<'static, HostResult<bool>> + Send + Sync>;
pub type ReadAgentQuestionsFn =
    Arc<dyn Fn(String) -> BoxFut<'static, HostResult<Vec<PendingAgentQuestion>>> + Send + Sync>;
pub type AnswerAgentQuestionFn =
    Arc<dyn Fn(String, String, String, String) -> BoxFut<'static, HostResult<bool>> + Send + Sync>;
pub type ResumeWorkflowFn = Arc<dyn Fn(String, String) -> BoxFut<'static, HostResult<bool>> + Send + Sync>;

/// Optional subagent ports attached to [`crate::chat_progress::ChatProgressService`].
#[derive(Clone, Default)]
pub struct AgentProgressPorts {
    pub read_agents: Option<ReadAgentsFn>,
    pub public_turn_id: Option<PublicTurnIdFn>,
    pub stop_agent: Option<StopAgentFn>,
    pub steer_agent: Option<SteerAgentFn>,
    pub retry_agent: Option<RetryAgentFn>,
    pub detach_agent: Option<DetachAgentFn>,
    pub discard_agent_worktree: Option<DiscardWorktreeFn>,
    pub read_agent_questions: Option<ReadAgentQuestionsFn>,
    pub answer_agent_question: Option<AnswerAgentQuestionFn>,
    pub resume_workflow: Option<ResumeWorkflowFn>,
}

/// Deterministic host-scoped public identifier (`publicId` in TS).
pub fn mint_public_id(instance_id: &str, kind: &str, chat_id: &str, private_id: &str) -> String {
    let payload = aiden_json::to_string(&aiden_json::json!([instance_id, kind, chat_id, private_id]));
    let hash = sha2::Sha256::digest(payload.as_bytes());
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash);
    format!("{kind}_{encoded}")
}

/// `boundedUnicodePrefix`: at most `max_code_units` UTF-16 code units; a cut that would separate a
/// surrogate pair keeps the whole pair (NOTE R-peers: TS counts UTF-16 units, not scalars).
pub fn bounded_unicode_prefix(text: &str, max_code_units: usize) -> String {
    let mut units = 0usize;
    let mut out = String::new();
    for c in text.chars() {
        if units >= max_code_units {
            break;
        }
        out.push(c);
        units += c.len_utf16();
    }
    out
}

/// Minimal renderer-safe sanitization (strips default-ignorable / control characters).
pub fn sanitize_snapshot_text(value: &str) -> String {
    value
        .chars()
        .filter(|&c| {
            let code = c as u32;
            !is_default_ignorable(c)
                && !(code <= 0x08
                    || code == 0x0b
                    || code == 0x0c
                    || (0x0e..=0x1f).contains(&code)
                    || (0x7f..=0x9f).contains(&code))
        })
        .collect()
}

fn activity_for_milestone(milestone: &str) -> Option<&'static str> {
    match milestone {
        "reading" => Some("Reading"),
        "listing" => Some("Listing"),
        "matching" => Some("Matching"),
        "searching" => Some("Searching"),
        "inspecting" => Some("Inspecting"),
        "composing" => Some("Composing"),
        "verifying" => Some("Verifying work"),
        "workflow_started" => Some("Workflow started"),
        "stage_completed" => Some("Stage completed"),
        "lane_blocked" => Some("Lane blocked"),
        "stage_skipped" => Some("Stage skipped"),
        "stage_reused" => Some("Stage reused"),
        _ => None,
    }
}

fn role_display_name(role: &str) -> &'static str {
    match role {
        "scout" => "Scout",
        "planner" => "Planner",
        "reviewer" => "Reviewer",
        "implementer" => "Implementer",
        _ => "Agent",
    }
}

fn is_workflow_milestone(m: &str) -> bool {
    matches!(m, "workflow_started" | "stage_completed" | "lane_blocked" | "stage_skipped" | "stage_reused")
}

fn is_safe_custom_agent_name(name: &str) -> bool {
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

fn is_safe_id(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedWorktreeSummary {
    pub branch: String,
    pub disposition: String,
    pub changed_file_count: u64,
    pub ahead_commit_count: u64,
    pub changed_files: Vec<String>,
    pub truncated: bool,
    pub stat_line: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedWorkflowMeta {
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

#[derive(Debug, Clone)]
pub(crate) struct ParsedRunSnapshot {
    pub version: u8,
    pub run_id: String,
    pub parent_run_id: Option<String>,
    pub generation_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub depth: u32,
    pub execution: String,
    pub context: String,
    pub revision: u64,
    pub role: String,
    pub label: String,
    pub state: String,
    pub started_at: f64,
    pub updated_at: f64,
    pub finished_at: Option<f64>,
    pub model_id: String,
    pub thinking_level: Option<String>,
    pub turns: u64,
    pub tools: u64,
    pub tokens: u64,
    pub milestones: Option<Vec<String>>,
    pub projection_notices: Option<Vec<String>>,
    pub worktree_summary: Option<ParsedWorktreeSummary>,
    pub acceptance_status: Option<String>,
    pub agent_name: Option<String>,
    pub usage: Option<Value>,
    pub watchdog_status: Option<String>,
    pub workflow: Option<ParsedWorkflowMeta>,
    pub can_resume_workflow: bool,
}

fn parse_workflow_meta(val: &Value) -> Option<ParsedWorkflowMeta> {
    let obj = val.as_object()?;
    let workflow_id = obj.get("workflowId").and_then(Value::as_str)?;
    if workflow_id.is_empty()
        || workflow_id.chars().count() > MAX_SUBAGENT_WORKFLOW_ID_CHARS
        || !is_safe_id(workflow_id)
    {
        return None;
    }
    let lane_id = obj.get("laneId").and_then(Value::as_str)?;
    if lane_id.is_empty() || lane_id.chars().count() > MAX_SUBAGENT_WORKFLOW_ID_CHARS || !is_safe_id(lane_id) {
        return None;
    }
    let stage_key = obj.get("stageKey").and_then(Value::as_str)?;
    if stage_key.is_empty() || stage_key.chars().count() > MAX_SUBAGENT_WORKFLOW_ID_CHARS || !is_safe_id(stage_key) {
        return None;
    }
    let lane_index =
        obj.get("laneIndex").and_then(Value::as_f64).filter(|n| n.is_finite() && n.fract() == 0.0 && *n >= 0.0)? as u64;
    if lane_index >= MAX_SUBAGENT_WORKFLOW_LANES {
        return None;
    }
    let stage_count =
        obj.get("stageCount").and_then(Value::as_f64).filter(|n| n.is_finite() && n.fract() == 0.0 && *n >= 1.0)?
            as u64;
    if stage_count > MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE {
        return None;
    }
    let stage_index =
        obj.get("stageIndex").and_then(Value::as_f64).filter(|n| n.is_finite() && n.fract() == 0.0 && *n >= 0.0)?
            as u64;
    if stage_index >= stage_count {
        return None;
    }
    let lane_status = obj.get("laneStatus").and_then(Value::as_str)?;
    if !CHAT_AGENT_WORKFLOW_LANE_STATUSES.contains(&lane_status) {
        return None;
    }
    let workflow_label = obj
        .get("workflowLabel")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.chars().count() <= MAX_SUBAGENT_WORKFLOW_LABEL_CHARS)
        .map(str::to_owned);
    let lane_label = obj
        .get("laneLabel")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.chars().count() <= MAX_SUBAGENT_WORKFLOW_LABEL_CHARS)
        .map(str::to_owned);
    let blocked_by_stage_key = match obj.get("blockedByStageKey") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if s.is_empty() || s.chars().count() > MAX_SUBAGENT_WORKFLOW_ID_CHARS || !is_safe_id(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let isolation = match obj.get("isolation") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !CHAT_AGENT_WORKFLOW_ISOLATIONS.contains(&s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    Some(ParsedWorkflowMeta {
        workflow_id: workflow_id.to_owned(),
        workflow_label,
        lane_id: lane_id.to_owned(),
        lane_label,
        lane_index,
        stage_key: stage_key.to_owned(),
        stage_index,
        stage_count,
        lane_status: lane_status.to_owned(),
        blocked_by_stage_key,
        isolation,
    })
}

fn parse_worktree_summary(val: &Value) -> Option<ParsedWorktreeSummary> {
    let obj = val.as_object()?;
    let branch = obj.get("branch").and_then(Value::as_str)?.to_owned();
    let disposition = obj.get("disposition").and_then(Value::as_str)?;
    if !CHAT_AGENT_WORKTREE_DISPOSITIONS.contains(&disposition) {
        return None;
    }
    let changed_file_count =
        obj.get("changedFileCount").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0)? as u64;
    let ahead_commit_count =
        obj.get("aheadCommitCount").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0)? as u64;
    let changed_files: Vec<String> = obj
        .get("changedFiles")
        .and_then(Value::as_array)?
        .iter()
        .map(|v| v.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    let truncated = obj.get("truncated").and_then(Value::as_bool).unwrap_or(false)
        || changed_file_count > changed_files.len() as u64;
    let stat_line = obj.get("statLine").and_then(Value::as_str).map(str::to_owned);
    Some(ParsedWorktreeSummary {
        branch,
        disposition: disposition.to_owned(),
        changed_file_count,
        ahead_commit_count,
        changed_files,
        truncated,
        stat_line,
    })
}

pub(crate) fn parse_run_snapshot(val: &Value, strict: bool) -> Option<ParsedRunSnapshot> {
    let obj = val.as_object()?;
    let version_f = obj.get("version").and_then(Value::as_f64)?;
    let version = if version_f == 1.0 {
        1u8
    } else if version_f == 2.0 {
        2u8
    } else {
        return None;
    };
    let run_id = obj.get("runId").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_owned();
    let generation_id = obj.get("generationId").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_owned();
    let chat_id = obj.get("chatId").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_owned();
    let workspace_id = obj.get("workspaceId").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_owned();
    let role = obj.get("role").and_then(Value::as_str)?;
    if !CHAT_AGENT_ROLES.contains(&role) {
        return None;
    }
    let state = obj.get("state").and_then(Value::as_str)?;
    if strict && !CHAT_AGENT_STATES.contains(&state) {
        return None;
    }
    let revision = obj.get("revision").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 1.0)? as u64;
    let label = obj.get("label").and_then(Value::as_str)?.to_owned();
    let started_at = obj.get("startedAt").and_then(Value::as_f64).filter(|n| n.is_finite())?;
    let updated_at = obj.get("updatedAt").and_then(Value::as_f64).filter(|n| n.is_finite())?;
    let finished_at = obj.get("finishedAt").and_then(Value::as_f64).filter(|n| n.is_finite());
    let model_id = obj.get("modelId").and_then(Value::as_str)?.to_owned();
    let thinking_level = obj.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned);
    let turns = obj.get("turns").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0)? as u64;
    let tools = obj.get("tools").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0)? as u64;
    let tokens = obj.get("tokens").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0)? as u64;

    if strict {
        // Basic required V1/V2 fields validation
        if obj.get("groupId").and_then(Value::as_str).is_none_or(str::is_empty)
            || obj.get("childId").and_then(Value::as_str).is_none_or(str::is_empty)
            || obj.get("taskPreview").and_then(Value::as_str).is_none()
            || !obj.get("warnings").is_some_and(Value::is_array)
        {
            return None;
        }
    }

    let depth = if version == 2 {
        obj.get("depth").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 1.0 && *n <= 8.0)? as u32
    } else {
        1
    };
    let parent_run_id = obj.get("parentRunId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let execution = if version == 2 {
        let e = obj.get("execution").and_then(Value::as_str)?;
        if strict && !CHAT_AGENT_EXECUTIONS.contains(&e) {
            return None;
        }
        e.to_owned()
    } else {
        "foreground".to_owned()
    };
    let context = if version == 2 {
        obj.get("context").and_then(Value::as_str).unwrap_or("fresh").to_owned()
    } else {
        "fresh".to_owned()
    };

    let milestones = match obj.get("milestones") {
        None => None,
        Some(Value::Array(arr)) => {
            let mut list = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str()?;
                if strict && !CHAT_AGENT_MILESTONES.contains(&s) {
                    return None;
                }
                list.push(s.to_owned());
            }
            Some(list)
        }
        Some(_) => return None,
    };

    let projection_notices = match obj.get("projectionNotices") {
        None => None,
        Some(Value::Array(arr)) => {
            let mut list = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str()?;
                if strict && !CHAT_AGENT_NOTICES.contains(&s) {
                    return None;
                }
                list.push(s.to_owned());
            }
            Some(list)
        }
        Some(_) => return None,
    };

    let worktree_summary = obj.get("worktreeSummary").and_then(parse_worktree_summary);
    let acceptance_status = obj
        .get("acceptanceStatus")
        .and_then(Value::as_str)
        .filter(|s| CHAT_AGENT_ACCEPTANCE_STATUSES.contains(s))
        .map(str::to_owned);
    let agent_name = obj.get("agentName").and_then(Value::as_str).map(str::to_owned);
    let usage = obj.get("usage").cloned();
    let watchdog_status = obj
        .get("watchdogStatus")
        .and_then(Value::as_str)
        .filter(|s| CHAT_AGENT_WATCHDOG_STATUSES.contains(s))
        .map(str::to_owned);
    let workflow = obj.get("workflow").and_then(parse_workflow_meta);
    let can_resume_workflow = obj.get("canResumeWorkflow").and_then(Value::as_bool).unwrap_or(false);

    Some(ParsedRunSnapshot {
        version,
        run_id,
        parent_run_id,
        generation_id,
        chat_id,
        workspace_id,
        depth,
        execution,
        context,
        revision,
        role: role.to_owned(),
        label,
        state: state.to_owned(),
        started_at,
        updated_at,
        finished_at,
        model_id,
        thinking_level,
        turns,
        tools,
        tokens,
        milestones,
        projection_notices,
        worktree_summary,
        acceptance_status,
        agent_name,
        usage,
        watchdog_status,
        workflow,
        can_resume_workflow,
    })
}

pub(crate) fn decode_agent_list(list: &AgentSnapshotList) -> Vec<Option<ParsedRunSnapshot>> {
    match list {
        AgentSnapshotList::Untrusted(values) => values.iter().map(|v| parse_run_snapshot(v, true)).collect(),
        AgentSnapshotList::Trusted(trusted) => {
            let skip_strict = trusted.consume_trusted();
            let values = trusted.snapshot_values();
            values.iter().map(|v| parse_run_snapshot(v, !skip_strict)).collect()
        }
    }
}

pub(crate) fn project_pending_questions(
    instance_id: &str,
    chat_id: &str,
    raw_questions: &[PendingAgentQuestion],
) -> HashMap<(String, String), Value> {
    let mut map = HashMap::new();
    for q in raw_questions {
        if q.chat_id != chat_id {
            continue;
        }
        let key = (q.run_id.clone(), q.workspace_id.clone());
        if map.contains_key(&key) {
            continue;
        }
        if !CHAT_AGENT_QUESTION_KINDS.contains(&q.kind.as_str()) {
            continue;
        }
        let summary = bounded_unicode_prefix(sanitize_snapshot_text(&q.summary).trim(), 500);
        if summary.is_empty() || !has_visible_subagent_text(&summary) {
            continue;
        }
        let mut clean_options = Vec::new();
        if let Some(opts) = &q.options {
            let mut seen = BTreeSet::new();
            for opt in opts {
                let clean = bounded_unicode_prefix(sanitize_snapshot_text(opt).trim(), 120);
                if !clean.is_empty() && has_visible_subagent_text(&clean) && seen.insert(clean.clone()) {
                    clean_options.push(clean);
                }
            }
        }
        let mut obj = Object::new();
        obj.insert("questionId", mint_public_id(instance_id, "question", chat_id, &q.escalation_id).into());
        obj.insert("kind", q.kind.as_str().into());
        obj.insert("summary", summary.as_str().into());
        if (2..=5).contains(&clean_options.len()) {
            obj.insert("options", Value::Array(clean_options.into_iter().map(|s| s.into()).collect()));
        }
        obj.insert("askedAt", iso(q.created_at).into());
        obj.insert("expiresAt", iso(q.expires_at.max(q.created_at)).into());
        map.insert(key, Value::Object(obj));
    }
    map
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_roster_value(
    instance_id: &str,
    chat_id: &str,
    turn_id: Option<&str>,
    active_generation_id: Option<&str>,
    latest_generation_id: Option<&str>,
    public_turn_fn: Option<&PublicTurnIdFn>,
    snapshots: &[ParsedRunSnapshot],
    pending_questions: &HashMap<(String, String), Value>,
    options: AgentRosterProjectionOptions,
) -> HostResult<Value> {
    let include_workflow_resume = options.include_workflows && options.include_workflow_resume;
    let turn_public_id = |gen_id: &str| -> String {
        public_turn_fn
            .and_then(|f| f(chat_id, gen_id))
            .unwrap_or_else(|| mint_public_id(instance_id, "turn", chat_id, gen_id))
    };

    let filtered: Vec<&ParsedRunSnapshot> = snapshots
        .iter()
        .filter(|run| {
            run.version == 1
                || run.execution == "foreground"
                || (options.include_background && run.execution == "background")
        })
        .collect();

    let generation_id: Option<String> = if let Some(requested_turn) = turn_id {
        let found = filtered
            .iter()
            .find(|run| turn_public_id(&run.generation_id) == requested_turn)
            .map(|run| run.generation_id.clone());
        if found.is_none() {
            return Err(HostError::service(ErrorCode::NotFound, "This turn is unavailable.", 404));
        }
        found
    } else if let Some(active) = active_generation_id {
        Some(active.to_owned())
    } else if let Some(latest) = latest_generation_id {
        Some(latest.to_owned())
    } else {
        filtered
            .iter()
            .fold(None::<&ParsedRunSnapshot>, |acc, run| match acc {
                None => Some(run),
                Some(prev) if run.started_at > prev.started_at => Some(run),
                Some(prev) => Some(prev),
            })
            .map(|run| run.generation_id.clone())
    };

    let mut selected_by_id: IndexMap<&str, &ParsedRunSnapshot> = IndexMap::new();
    for run in &filtered {
        let in_turn = generation_id.as_deref() == Some(run.generation_id.as_str());
        let live_bg = options.include_background
            && turn_id.is_none()
            && run.version == 2
            && run.execution == "background"
            && !CHAT_AGENT_TERMINAL_STATES.contains(&run.state.as_str());
        if in_turn || live_bg {
            selected_by_id.insert(run.run_id.as_str(), run);
        }
    }
    if selected_by_id.len() > 64 {
        return Err(HostError::service(ErrorCode::InternalError, "Agent progress is unavailable.", 500));
    }

    let mut agents = Vec::with_capacity(selected_by_id.len());
    for (_, run) in &selected_by_id {
        let terminal = CHAT_AGENT_TERMINAL_STATES.contains(&run.state.as_str());
        let is_live_bg = run.version == 2 && run.execution == "background";
        let base_state = if !terminal && !is_live_bg && active_generation_id != Some(run.generation_id.as_str()) {
            "interrupted"
        } else {
            run.state.as_str()
        };
        let finished = CHAT_AGENT_TERMINAL_STATES.contains(&base_state);
        let pending_q = if options.include_questions && !finished {
            pending_questions.get(&(run.run_id.clone(), run.workspace_id.clone()))
        } else {
            None
        };
        let state = if pending_q.is_some() { "needs_attention" } else { base_state };

        let visible_milestones: Option<Vec<String>> = run.milestones.as_ref().map(|ms| {
            let mut seen = BTreeSet::new();
            let mut out = Vec::new();
            for entry in ms {
                let keep = if entry == "verifying" {
                    options.include_acceptance
                } else if entry == "stage_reused" {
                    include_workflow_resume
                } else if is_workflow_milestone(entry) {
                    options.include_workflows
                } else {
                    true
                };
                if keep && seen.insert(entry.clone()) {
                    out.push(entry.clone());
                }
            }
            out
        });
        let last_milestone = visible_milestones.as_ref().and_then(|m| m.last()).map(String::as_str);

        let mut agent = Object::new();
        agent.insert("agentId", mint_public_id(instance_id, "agent", chat_id, &run.run_id).into());
        if run.version == 2
            && let Some(parent_run_id) = &run.parent_run_id
        {
            agent.insert("parentAgentId", mint_public_id(instance_id, "agent", chat_id, parent_run_id).into());
        }
        agent.insert("depth", f64::from(if run.version == 2 { run.depth } else { 1 }).into());
        agent.insert("revision", (run.revision as f64).into());
        agent.insert("role", run.role.as_str().into());

        let sanitized_label = bounded_unicode_prefix(&sanitize_snapshot_text(&run.label), 120);
        let label_str = if sanitized_label.is_empty() { role_display_name(&run.role) } else { &sanitized_label };
        agent.insert("label", label_str.into());
        agent.insert("taskPreview", format!("{} task", role_display_name(&run.role)).into());
        agent.insert("state", state.into());
        if let Some(activity) = last_milestone.and_then(activity_for_milestone) {
            agent.insert("activity", activity.into());
        }
        agent.insert("startedAt", iso(run.started_at).into());
        agent.insert("updatedAt", iso(run.updated_at).into());
        if finished {
            agent.insert("finishedAt", iso(run.finished_at.unwrap_or(run.updated_at)).into());
        }
        let sanitized_model = bounded_unicode_prefix(&sanitize_snapshot_text(&run.model_id), 160);
        let model_str = if sanitized_model.is_empty() { "Model" } else { &sanitized_model };
        agent.insert("modelId", model_str.into());
        agent.insert("turns", (run.turns as f64).into());
        agent.insert("tools", (run.tools as f64).into());
        agent.insert("tokens", (run.tokens as f64).into());

        if let Some(ref vm) = visible_milestones
            && (!vm.is_empty() || run.milestones.as_ref().is_some_and(Vec::is_empty))
        {
            agent.insert("milestones", Value::Array(vm.iter().map(|s| s.as_str().into()).collect()));
        }
        if let Some(ref notices) = run.projection_notices
            && !notices.is_empty()
        {
            let mut seen = BTreeSet::new();
            let unique: Vec<Value> =
                notices.iter().filter(|n| seen.insert((*n).clone())).map(|n| n.as_str().into()).collect();
            agent.insert("notices", Value::Array(unique));
        }

        // Rev 71: worktree
        if options.include_worktrees
            && run.version == 2
            && let Some(ref wt) = run.worktree_summary
        {
            let mut w = Object::new();
            w.insert("branch", wt.branch.as_str().into());
            w.insert("disposition", wt.disposition.as_str().into());
            w.insert("changedFileCount", (wt.changed_file_count as f64).into());
            w.insert("aheadCommitCount", (wt.ahead_commit_count as f64).into());
            w.insert("changedFiles", Value::Array(wt.changed_files.iter().map(|s| s.as_str().into()).collect()));
            w.insert("truncated", Value::Bool(wt.truncated || wt.changed_file_count > wt.changed_files.len() as u64));
            if let Some(ref sl) = wt.stat_line {
                w.insert("statLine", sl.as_str().into());
            }
            agent.insert("worktree", Value::Object(w));
        }

        // Rev 72: execution
        if options.include_background && run.version == 2 {
            agent.insert("execution", run.execution.as_str().into());
        }

        // Rev 74: pendingQuestion
        if let Some(pq) = pending_q {
            agent.insert("pendingQuestion", pq.clone());
        }

        // Rev 75: acceptanceStatus
        if options.include_acceptance
            && run.version == 2
            && let Some(ref acc) = run.acceptance_status
        {
            agent.insert("acceptanceStatus", acc.as_str().into());
        }

        // Rev 76: agentName
        if options.include_custom_agents
            && run.version == 2
            && let Some(ref name) = run.agent_name
            && is_safe_custom_agent_name(name)
        {
            agent.insert("agentName", name.as_str().into());
        }

        // Rev 77: modelLabel, effort, usage
        if options.include_usage {
            let raw_label = sanitize_snapshot_text(&run.model_id).replace(['\r', '\n'], " ");
            let trimmed = raw_label.trim();
            if !trimmed.is_empty() {
                let bounded = bounded_unicode_prefix(trimmed, 120);
                let final_label = bounded.trim();
                if !final_label.is_empty() {
                    agent.insert("modelLabel", final_label.into());
                }
            }
            if let Some(ref tl) = run.thinking_level
                && GENERATION_THINKING_LEVELS.contains(&tl.as_str())
            {
                agent.insert("effort", tl.as_str().into());
            }
            if run.version == 2
                && let Some(ref u) = run.usage
                && let Ok(parsed_u) = parse_chat_agent_usage(Some(u), "Chat agent")
            {
                agent.insert("usage", parsed_u.to_value());
            }
        }

        // Rev 78: watchdogStatus
        if options.include_watchdog
            && run.version == 2
            && let Some(ref wd) = run.watchdog_status
            && CHAT_AGENT_WATCHDOG_STATUSES.contains(&wd.as_str())
        {
            agent.insert("watchdogStatus", wd.as_str().into());
        }

        // Rev 79: workflow (without skipReason, opaque workflowId)
        if options.include_workflows
            && run.version == 2
            && let Some(ref wf) = run.workflow
        {
            let mut wf_obj = Object::new();
            wf_obj.insert("workflowId", mint_public_id(instance_id, "workflow", chat_id, &wf.workflow_id).into());
            if let Some(ref l) = wf.workflow_label {
                wf_obj.insert("workflowLabel", l.as_str().into());
            }
            wf_obj.insert("laneId", wf.lane_id.as_str().into());
            if let Some(ref l) = wf.lane_label {
                wf_obj.insert("laneLabel", l.as_str().into());
            }
            wf_obj.insert("laneIndex", (wf.lane_index as f64).into());
            wf_obj.insert("stageKey", wf.stage_key.as_str().into());
            wf_obj.insert("stageIndex", (wf.stage_index as f64).into());
            wf_obj.insert("stageCount", (wf.stage_count as f64).into());
            wf_obj.insert("laneStatus", wf.lane_status.as_str().into());
            if let Some(ref b) = wf.blocked_by_stage_key {
                wf_obj.insert("blockedByStageKey", b.as_str().into());
            }
            if let Some(ref iso_val) = wf.isolation {
                wf_obj.insert("isolation", iso_val.as_str().into());
            }
            agent.insert("workflow", Value::Object(wf_obj));
        }

        // Rev 80: canResumeWorkflow
        if include_workflow_resume && run.version == 2 && run.can_resume_workflow {
            agent.insert("canResumeWorkflow", Value::Bool(true));
        }

        agents.push(Value::Object(agent));
    }

    // previousTurns: newest-first by min(startedAt), tie-break by generationId asc, max 16
    let mut prior: BTreeMap<String, f64> = BTreeMap::new();
    for run in &filtered {
        if generation_id.as_deref() == Some(run.generation_id.as_str()) {
            continue;
        }
        prior
            .entry(run.generation_id.clone())
            .and_modify(|min_ts| {
                if run.started_at < *min_ts {
                    *min_ts = run.started_at;
                }
            })
            .or_insert(run.started_at);
    }
    let mut prior_vec: Vec<(String, f64)> = prior.into_iter().collect();
    prior_vec.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    prior_vec.truncate(16);

    let mut out = Object::new();
    out.insert("version", 1.into());
    out.insert("chatId", chat_id.into());
    if let Some(ref gen_id) = generation_id {
        out.insert("turnId", turn_public_id(gen_id).into());
    }
    out.insert("availability", "ready".into());
    out.insert("agents", Value::Array(agents));
    if !prior_vec.is_empty() {
        let prev_values: Vec<Value> = prior_vec
            .into_iter()
            .map(|(gen_id, started_at)| {
                let mut item = Object::new();
                item.insert("turnId", turn_public_id(&gen_id).into());
                item.insert("startedAt", iso(started_at).into());
                Value::Object(item)
            })
            .collect();
        out.insert("previousTurns", Value::Array(prev_values));
    }

    Ok(Value::Object(out))
}

pub(crate) fn validate_roster(wire: &Value) -> HostResult<()> {
    parse_chat_agent_roster(Some(wire), "Chat agent roster").map_err(|e| HostError::msg(e.message()))?;
    Ok(())
}
