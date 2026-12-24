//! Content-Addressed Step Reuse, V2 Workflow Store Records & Drift Guards
//! (1:1 port of `main/services/subagents/workflow-reuse-core.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use aiden_shared::redaction::redact_credential_tokens;
use aiden_subagents::safe_text::is_safe_subagent_identifier;
use aiden_subagents::wire::SubagentWorkflowIsolation;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::workflow::lanes_core::{MAX_SUBAGENT_WORKFLOW_LABEL_CHARS, sanitize_workflow_handoff_text};
use crate::workflow::resources::is_valid_workflow_resource_name;

pub const WORKFLOW_RECORD_VERSION_V2: u8 = 2;
pub const MAX_STORED_WORKFLOW_RUNS_V2: usize = 64;
pub const MAX_WORKFLOW_STEPS_PER_RUN_V2: usize = 64;
pub const MAX_WORKFLOW_RESUME_CHAIN_DEPTH: u32 = 16;
pub const MAX_WORKFLOW_REPLAY_BYTES: usize = 16_384;
pub const MAX_WORKFLOW_DESCRIPTOR_PAYLOAD_BYTES: usize = 65_536;
pub const WORKFLOW_AUTO_RESUME_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1_000;
pub const WORKFLOW_AUTO_RESUME_SCAN_LIMIT: usize = 50;
pub const DEFAULT_WORKFLOW_CLAIM_TTL_MS: i64 = 30 * 60 * 1_000;

pub const ERR_PRIOR_PROCESS_STILL_ALIVE: &str = "PRIOR_PROCESS_STILL_ALIVE";
pub const ERR_WORKFLOW_RESUME_BUSY: &str = "WORKFLOW_RESUME_BUSY";
pub const ERR_AUTHORITY_DENIED_ON_RESUME: &str = "AUTHORITY_DENIED_ON_RESUME";
pub const ERR_WORKTREE_DRIFT_DETECTED: &str = "WORKTREE_DRIFT_DETECTED";
pub const ERR_RESUME_CHAIN_LIMIT_EXCEEDED: &str = "RESUME_CHAIN_LIMIT_EXCEEDED";
pub const ERR_CROSS_SCOPE_REUSE_FORBIDDEN: &str = "CROSS_SCOPE_REUSE_FORBIDDEN";
pub const ERR_WORKFLOW_NOT_FOUND: &str = "WORKFLOW_NOT_FOUND";
pub const ERR_WORKFLOW_RESUME_DISABLED: &str = "WORKFLOW_RESUME_DISABLED";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct WorkflowResumeError {
    pub code: &'static str,
    pub message: String,
}

impl WorkflowResumeError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

static RE_SHA256: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-f0-9]{64}$").unwrap_or_else(|_| unreachable!()));
static RE_GIT_SHA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-f0-9]{7,64}$").unwrap_or_else(|_| unreachable!()));
static RE_SAFE_STEP_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$").unwrap_or_else(|_| unreachable!()));
static RE_SCRIPT_MUTATION_HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:implementer|workspaceWrite|shell|web|mcp|mcpMutations|runs\.host)\b")
        .unwrap_or_else(|_| unreachable!())
});

const SNAPSHOT_ROLES: &[&str] = &["scout", "planner", "reviewer", "implementer"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowRunStateV2 {
    Running,
    Completed,
    Partial,
    Failed,
    Interrupted,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStepOutcomeV2 {
    Completed,
    Failed,
    Blocked,
    Interrupted,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStepAcceptanceOutcomeV2 {
    NotRequired,
    Passed,
    Rejected,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowDescriptorKind {
    Pipeline,
    Script,
    Resource,
}

impl WorkflowDescriptorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pipeline => "pipeline",
            Self::Script => "script",
            Self::Resource => "resource",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowActiveClaimV2 {
    pub claim_id: String,
    pub owner_id: String,
    pub claimed_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowLaunchDescriptorV2 {
    pub version: u8,
    pub kind: WorkflowDescriptorKind,
    pub definition_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub isolation: SubagentWorkflowIsolation,
    pub sanitized_payload_json: String,
    pub reusable_authority: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepCapabilitiesV2 {
    pub workspace_read: bool,
    pub workspace_write: bool,
    pub shell: bool,
    pub web: bool,
    pub delegation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepJournalEntryV2 {
    pub step_key: String,
    pub lane_id: String,
    pub stage_index: usize,
    pub role: String,
    pub fingerprint: String,
    pub outcome: WorkflowStepOutcomeV2,
    pub acceptance_outcome: WorkflowStepAcceptanceOutcomeV2,
    pub acceptance_required: bool,
    pub required_capabilities: WorkflowStepCapabilitiesV2,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_git_head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_structured_output_json: Option<String>,
    pub recorded_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunRecordV2 {
    pub version: u8,
    pub workflow_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub state: WorkflowRunStateV2,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_from_workflow_id: Option<String>,
    pub resume_chain_depth: u32,
    pub auto_resume_eligible: bool,
    pub descriptor: WorkflowLaunchDescriptorV2,
    pub steps: Vec<WorkflowStepJournalEntryV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_claim: Option<WorkflowActiveClaimV2>,
}

fn truncate_utf8_to_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

fn sanitize_json_recursively(val: &serde_json::Value, depth: usize) -> serde_json::Value {
    if depth > 8 {
        return serde_json::Value::String("[truncated]".to_owned());
    }
    match val {
        serde_json::Value::String(s) => serde_json::Value::String(sanitize_workflow_handoff_text(s)),
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(|i| sanitize_json_recursively(i, depth + 1)).collect())
        }
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(k.clone(), sanitize_json_recursively(v, depth + 1));
            }
            serde_json::Value::Object(out)
        }
        other => other.clone(),
    }
}

fn strip_reuse_from(val: &serde_json::Value) -> serde_json::Value {
    let Some(map) = val.as_object() else {
        return val.clone();
    };
    let mut copy = serde_json::Map::new();
    for (k, v) in map {
        if k == "reuseFrom" {
            continue;
        }
        copy.insert(k.clone(), v.clone());
    }
    serde_json::Value::Object(copy)
}

fn redact_payload_recursively(val: &serde_json::Value, depth: usize) -> serde_json::Value {
    if depth > 16 {
        return serde_json::Value::String("[truncated]".to_owned());
    }
    match val {
        serde_json::Value::String(s) => serde_json::Value::String(redact_credential_tokens(s, "[REDACTED]")),
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(|i| redact_payload_recursively(i, depth + 1)).collect())
        }
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(k.clone(), redact_payload_recursively(v, depth + 1));
            }
            serde_json::Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Strip `reuseFrom` and redact credentials (`sanitizeWorkflowDescriptorPayloadJson`).
pub fn sanitize_workflow_descriptor_payload_json(payload: &serde_json::Value) -> String {
    let stripped = strip_reuse_from(payload);
    let redacted = redact_payload_recursively(&stripped, 0);
    serde_json::to_string(&redacted).unwrap_or_else(|_| "{}".to_owned())
}

/// Deterministic canonical JSON with sorted object keys (`canonicalizeJsonForFingerprint`).
pub fn canonicalize_json_for_fingerprint(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::Null => "null".to_owned(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned()),
        serde_json::Value::Array(arr) => {
            let items: Vec<String> = arr.iter().map(canonicalize_json_for_fingerprint).collect();
            format!("[{}]", items.join(","))
        }
        serde_json::Value::Object(map) => {
            let mut entries: Vec<(&String, &serde_json::Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            let parts: Vec<String> = entries
                .into_iter()
                .map(|(k, v)| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_owned()),
                        canonicalize_json_for_fingerprint(v)
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

/// `computeWorkflowDefinitionDigest`.
pub fn compute_workflow_definition_digest(
    kind: WorkflowDescriptorKind,
    payload: &serde_json::Value,
    resource_file_digest: Option<&str>,
) -> String {
    let canonical = canonicalize_json_for_fingerprint(&strip_reuse_from(payload));
    let mut hasher = Sha256::new();
    hasher.update(b"aiden-workflow-def-v2\0");
    hasher.update(kind.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(canonical.as_bytes());
    if let Some(d) = resource_file_digest {
        hasher.update(b"\0resource-digest\0");
        hasher.update(d.as_bytes());
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// `computeWorkflowStepFingerprint`.
pub fn compute_workflow_step_fingerprint(
    definition_digest: &str,
    lane_id: Option<&str>,
    step_key: &str,
    canonical_params: &serde_json::Value,
    base_git_head_sha: Option<&str>,
) -> String {
    let params_text = canonicalize_json_for_fingerprint(canonical_params);
    let mut hasher = Sha256::new();
    hasher.update(b"aiden-workflow-step-v2\0");
    hasher.update(definition_digest.as_bytes());
    hasher.update(b"\0");
    hasher.update(lane_id.unwrap_or("").as_bytes());
    hasher.update(b"\0");
    hasher.update(step_key.as_bytes());
    hasher.update(b"\0");
    hasher.update(params_text.as_bytes());
    hasher.update(b"\0");
    hasher.update(base_git_head_sha.unwrap_or("").as_bytes());
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Credential-redacted, XML/bidi-neutralized replay summary `<= 16 KiB` (`sanitizeWorkflowReplaySummary`).
pub fn sanitize_workflow_replay_summary(raw: Option<&str>) -> Option<String> {
    let text = raw?;
    let cleaned = sanitize_workflow_handoff_text(text).trim().to_owned();
    if cleaned.is_empty() {
        return None;
    }
    Some(truncate_utf8_to_bytes(&cleaned, MAX_WORKFLOW_REPLAY_BYTES))
}

/// Redacted structured JSON replay payload `<= 16 KiB` (`sanitizeWorkflowReplayStructuredJson`).
pub fn sanitize_workflow_replay_structured_json(raw: Option<&serde_json::Value>) -> Option<String> {
    let val = raw?;
    let sanitized = sanitize_json_recursively(val, 0);
    let json = serde_json::to_string(&sanitized).ok()?;
    if json.len() > MAX_WORKFLOW_REPLAY_BYTES {
        return None;
    }
    Some(json)
}

fn has_only_allowed_keys(
    obj: &serde_json::Map<String, serde_json::Value>,
    required: &[&str],
    optional: &[&str],
) -> bool {
    for &req in required {
        if !obj.contains_key(req) {
            return false;
        }
    }
    obj.keys().all(|k| required.contains(&k.as_str()) || optional.contains(&k.as_str()))
}

/// Strict parser for `WorkflowRunRecordV2` (`parseWorkflowRunRecordV2`).
pub fn parse_workflow_run_record_v2(value: &serde_json::Value) -> Option<WorkflowRunRecordV2> {
    let obj = value.as_object()?;
    if !has_only_allowed_keys(
        obj,
        &[
            "version",
            "workflowId",
            "chatId",
            "workspaceId",
            "state",
            "createdAt",
            "updatedAt",
            "resumeChainDepth",
            "autoResumeEligible",
            "descriptor",
            "steps",
        ],
        &["finishedAt", "resumedFromWorkflowId", "activeClaim"],
    ) {
        return None;
    }
    let desc_obj = obj.get("descriptor")?.as_object()?;
    if !has_only_allowed_keys(
        desc_obj,
        &["version", "kind", "definitionDigest", "isolation", "sanitizedPayloadJson", "reusableAuthority"],
        &["resourceName", "label"],
    ) {
        return None;
    }
    if desc_obj.get("reusableAuthority").and_then(serde_json::Value::as_bool) != Some(false) {
        return None;
    }
    let steps_arr = obj.get("steps")?.as_array()?;
    if steps_arr.len() > MAX_WORKFLOW_STEPS_PER_RUN_V2 {
        return None;
    }
    for st in steps_arr {
        let s_obj = st.as_object()?;
        if !has_only_allowed_keys(
            s_obj,
            &[
                "stepKey",
                "laneId",
                "stageIndex",
                "role",
                "fingerprint",
                "outcome",
                "acceptanceOutcome",
                "acceptanceRequired",
                "requiredCapabilities",
                "recordedAt",
            ],
            &["baseGitHeadSha", "worktreeHeadSha", "runId", "replaySummary", "replayStructuredOutputJson"],
        ) {
            return None;
        }
    }
    if let Some(claim_val) = obj.get("activeClaim") {
        let c_obj = claim_val.as_object()?;
        if !has_only_allowed_keys(c_obj, &["claimId", "ownerId", "claimedAt", "expiresAt"], &[]) {
            return None;
        }
    }

    let rec: WorkflowRunRecordV2 = serde_json::from_value(value.clone()).ok()?;
    if rec.version != WORKFLOW_RECORD_VERSION_V2
        || !is_safe_subagent_identifier(&rec.workflow_id)
        || !is_safe_subagent_identifier(&rec.chat_id)
        || !is_safe_subagent_identifier(&rec.workspace_id)
        || rec.created_at < 0
        || rec.updated_at < rec.created_at
        || rec.resume_chain_depth > MAX_WORKFLOW_RESUME_CHAIN_DEPTH
    {
        return None;
    }
    if rec.finished_at.is_some_and(|f| f < rec.created_at) {
        return None;
    }
    if let Some(ref rf) = rec.resumed_from_workflow_id
        && (!is_safe_subagent_identifier(rf) || rf == &rec.workflow_id)
    {
        return None;
    }
    if rec.descriptor.version != WORKFLOW_RECORD_VERSION_V2
        || rec.descriptor.reusable_authority
        || !RE_SHA256.is_match(&rec.descriptor.definition_digest)
        || rec.descriptor.sanitized_payload_json.is_empty()
        || rec.descriptor.sanitized_payload_json.len() > MAX_WORKFLOW_DESCRIPTOR_PAYLOAD_BYTES
    {
        return None;
    }
    if serde_json::from_str::<serde_json::Value>(&rec.descriptor.sanitized_payload_json).is_err() {
        return None;
    }
    if let Some(ref rn) = rec.descriptor.resource_name
        && !is_valid_workflow_resource_name(rn)
    {
        return None;
    }
    if let Some(ref lbl) = rec.descriptor.label
        && (lbl.trim().is_empty()
            || lbl.len() > MAX_SUBAGENT_WORKFLOW_LABEL_CHARS
            || lbl.contains('\r')
            || lbl.contains('\n')
            || lbl.contains('\0'))
    {
        return None;
    }
    if let Some(ref claim) = rec.active_claim
        && (!is_safe_subagent_identifier(&claim.claim_id)
            || !is_safe_subagent_identifier(&claim.owner_id)
            || claim.claimed_at < 0
            || claim.expires_at < claim.claimed_at)
    {
        return None;
    }

    let mut seen_steps = HashSet::new();
    for step in &rec.steps {
        if !RE_SAFE_STEP_KEY.is_match(&step.step_key)
            || !RE_SAFE_STEP_KEY.is_match(&step.lane_id)
            || step.stage_index >= MAX_WORKFLOW_STEPS_PER_RUN_V2
            || !SNAPSHOT_ROLES.contains(&step.role.as_str())
            || !RE_SHA256.is_match(&step.fingerprint)
            || step.recorded_at < 0
        {
            return None;
        }
        if step.base_git_head_sha.as_deref().is_some_and(|s| !RE_GIT_SHA.is_match(s)) {
            return None;
        }
        if step.worktree_head_sha.as_deref().is_some_and(|s| !RE_GIT_SHA.is_match(s)) {
            return None;
        }
        if step.run_id.as_deref().is_some_and(|r| !is_safe_subagent_identifier(r)) {
            return None;
        }
        if step.replay_summary.as_ref().is_some_and(|s| s.len() > MAX_WORKFLOW_REPLAY_BYTES) {
            return None;
        }
        if let Some(ref sj) = step.replay_structured_output_json
            && (sj.len() > MAX_WORKFLOW_REPLAY_BYTES || serde_json::from_str::<serde_json::Value>(sj).is_err())
        {
            return None;
        }
        if !seen_steps.insert(format!("{}\0{}", step.lane_id, step.step_key)) {
            return None;
        }
    }
    Some(rec)
}

/// Reconcile a persisted workflow record after restart (`reconcileWorkflowRunAfterRestart`).
/// Preserves `updated_at` so >24h crashed workflows are NOT auto-resumed (`#268-1`).
pub fn reconcile_workflow_run_after_restart(record: &WorkflowRunRecordV2, restart_time: i64) -> WorkflowRunRecordV2 {
    let needs_interrupt = record.state == WorkflowRunStateV2::Running;
    let has_stale_claim = record.active_claim.is_some();
    if !needs_interrupt && !has_stale_claim {
        return record.clone();
    }
    let mut next = record.clone();
    next.active_claim = None;
    if needs_interrupt {
        next.state = WorkflowRunStateV2::Interrupted;
        next.finished_at = Some(record.updated_at.max(restart_time));
    }
    next
}

fn caps_may_mutate(caps: Option<&serde_json::Value>) -> bool {
    let Some(obj) = caps.and_then(serde_json::Value::as_object) else {
        return false;
    };
    if obj.get("workspaceWrite").and_then(serde_json::Value::as_bool) == Some(true)
        || obj.get("shell").and_then(serde_json::Value::as_bool) == Some(true)
        || obj.get("web").and_then(serde_json::Value::as_bool) == Some(true)
    {
        return true;
    }
    if obj.get("mcp").and_then(serde_json::Value::as_array).is_some_and(|a| !a.is_empty()) {
        return true;
    }
    if obj.get("mcpMutations").and_then(serde_json::Value::as_array).is_some_and(|a| !a.is_empty()) {
        return true;
    }
    false
}

fn step_may_mutate_from_spec(
    stage: &serde_json::Map<String, serde_json::Value>,
    root_caps: Option<&serde_json::Value>,
) -> bool {
    if stage.get("role").and_then(serde_json::Value::as_str) == Some("implementer") {
        return true;
    }
    let Some(stage_caps) = stage.get("capabilities") else {
        return caps_may_mutate(root_caps);
    };
    if caps_may_mutate(Some(stage_caps)) {
        return true;
    }
    if let (Some(s), Some(r)) = (stage_caps.as_object(), root_caps.and_then(serde_json::Value::as_object)) {
        if !s.contains_key("web") && r.get("web").and_then(serde_json::Value::as_bool) == Some(true) {
            return true;
        }
        if !s.contains_key("mcp") && r.get("mcp").and_then(serde_json::Value::as_array).is_some_and(|a| !a.is_empty()) {
            return true;
        }
        if !s.contains_key("mcpMutations")
            && r.get("mcpMutations").and_then(serde_json::Value::as_array).is_some_and(|a| !a.is_empty())
        {
            return true;
        }
    }
    false
}

/// Detect whether ANY remaining uncompleted step may mutate (`workflowHasUncompletedMutatingSteps`).
pub fn workflow_has_uncompleted_mutating_steps(
    workflow: &WorkflowRunRecordV2,
    reused_steps: Option<&HashMap<String, WorkflowStepJournalEntryV2>>,
) -> bool {
    if workflow.steps.iter().any(|s| {
        s.outcome != WorkflowStepOutcomeV2::Completed
            && (s.required_capabilities.workspace_write || s.required_capabilities.shell || s.required_capabilities.web)
    }) {
        return true;
    }
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(&workflow.descriptor.sanitized_payload_json) else {
        return true;
    };
    let Some(payload_obj) = payload.as_object() else {
        return true;
    };

    match workflow.descriptor.kind {
        WorkflowDescriptorKind::Pipeline => {
            let Some(lanes) = payload_obj.get("lanes").and_then(serde_json::Value::as_array) else {
                return true;
            };
            let mut completed_keys = HashSet::new();
            if let Some(reused) = reused_steps {
                for k in reused.keys() {
                    completed_keys.insert(k.clone());
                }
            } else {
                for step in &workflow.steps {
                    if step.outcome == WorkflowStepOutcomeV2::Completed
                        && (!step.acceptance_required
                            || step.acceptance_outcome == WorkflowStepAcceptanceOutcomeV2::Passed)
                    {
                        completed_keys.insert(format!("{}::{}", step.lane_id, step.step_key));
                    }
                }
            }
            let root_caps = payload_obj.get("capabilities");
            for raw_lane in lanes {
                let Some(lane_obj) = raw_lane.as_object() else {
                    return true;
                };
                let lane_id = lane_obj.get("laneId").and_then(serde_json::Value::as_str).unwrap_or("");
                let Some(stages) = lane_obj.get("stages").and_then(serde_json::Value::as_array) else {
                    return true;
                };
                for raw_stage in stages {
                    let Some(stage_obj) = raw_stage.as_object() else {
                        return true;
                    };
                    let step_key = stage_obj.get("key").and_then(serde_json::Value::as_str).unwrap_or("");
                    if completed_keys.contains(&format!("{lane_id}::{step_key}")) {
                        continue;
                    }
                    if step_may_mutate_from_spec(stage_obj, root_caps) {
                        return true;
                    }
                }
            }
            false
        }
        WorkflowDescriptorKind::Resource => true,
        WorkflowDescriptorKind::Script => {
            if caps_may_mutate(payload_obj.get("capabilities")) {
                return true;
            }
            let script = payload_obj.get("script").and_then(serde_json::Value::as_str).unwrap_or("");
            RE_SCRIPT_MUTATION_HINT.is_match(script)
        }
    }
}

/// `isWorkflowEligibleForAutoResume`.
pub fn is_workflow_eligible_for_auto_resume(record: &WorkflowRunRecordV2, now: i64) -> bool {
    if record.state != WorkflowRunStateV2::Interrupted
        || !record.auto_resume_eligible
        || record.resume_chain_depth >= MAX_WORKFLOW_RESUME_CHAIN_DEPTH
    {
        return false;
    }
    if record.active_claim.as_ref().is_some_and(|c| c.expires_at > now) {
        return false;
    }
    let age = now - record.updated_at;
    (0..=WORKFLOW_AUTO_RESUME_MAX_AGE_MS).contains(&age)
}

/// `isWorkflowExplicitlyResumable`.
pub fn is_workflow_explicitly_resumable(record: &WorkflowRunRecordV2) -> bool {
    if record.resume_chain_depth >= MAX_WORKFLOW_RESUME_CHAIN_DEPTH {
        return false;
    }
    matches!(
        record.state,
        WorkflowRunStateV2::Interrupted
            | WorkflowRunStateV2::Failed
            | WorkflowRunStateV2::Partial
            | WorkflowRunStateV2::Stopped
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeReuseStatus {
    pub clean: bool,
    pub current_head_sha: Option<String>,
}

pub struct EvaluateStepReuseInput<'a> {
    pub source_workflow: &'a WorkflowRunRecordV2,
    pub target_chat_id: &'a str,
    pub target_workspace_id: &'a str,
    pub lane_id: &'a str,
    pub step_key: &'a str,
    pub expected_fingerprint: &'a str,
    pub live_capabilities: WorkflowStepCapabilitiesV2,
    pub worktree_status: Option<&'a WorktreeReuseStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepReuseEvaluationResult {
    Reusable { entry: WorkflowStepJournalEntryV2 },
    NotReusable { reason: &'static str, error_code: Option<&'static str>, detail: String },
}

/// Strict fail-closed step cache-hit validator (`evaluateWorkflowStepReuseEligibility`).
pub fn evaluate_workflow_step_reuse_eligibility(input: &EvaluateStepReuseInput<'_>) -> StepReuseEvaluationResult {
    if input.source_workflow.chat_id != input.target_chat_id
        || input.source_workflow.workspace_id != input.target_workspace_id
    {
        return StepReuseEvaluationResult::NotReusable {
            reason: "cross_scope_forbidden",
            error_code: Some(ERR_CROSS_SCOPE_REUSE_FORBIDDEN),
            detail: "Workflow step reuse is forbidden across different chats or workspaces.".to_owned(),
        };
    }
    let Some(entry) =
        input.source_workflow.steps.iter().find(|s| s.lane_id == input.lane_id && s.step_key == input.step_key)
    else {
        return StepReuseEvaluationResult::NotReusable {
            reason: "missing_step",
            error_code: None,
            detail: format!("Prior workflow has no journal entry for {}/{}.", input.lane_id, input.step_key),
        };
    };
    if entry.outcome != WorkflowStepOutcomeV2::Completed {
        return StepReuseEvaluationResult::NotReusable {
            reason: "not_completed",
            error_code: None,
            detail: format!(
                "Step {}/{} ended with outcome {:?} and cannot be reused.",
                input.lane_id, input.step_key, entry.outcome
            ),
        };
    }
    if entry.acceptance_required && entry.acceptance_outcome != WorkflowStepAcceptanceOutcomeV2::Passed {
        return StepReuseEvaluationResult::NotReusable {
            reason: "acceptance_not_passed",
            error_code: None,
            detail: format!(
                "Step {}/{} requires Track B acceptance \"passed\" (observed {:?}).",
                input.lane_id, input.step_key, entry.acceptance_outcome
            ),
        };
    }
    if entry.fingerprint != input.expected_fingerprint {
        return StepReuseEvaluationResult::NotReusable {
            reason: "fingerprint_mismatch",
            error_code: None,
            detail: format!("Step {}/{} fingerprint changed; re-executing.", input.lane_id, input.step_key),
        };
    }
    let req = entry.required_capabilities;
    let live = input.live_capabilities;
    if (req.workspace_read && !live.workspace_read)
        || (req.workspace_write && !live.workspace_write)
        || (req.shell && !live.shell)
        || (req.web && !live.web)
        || (req.delegation && !live.delegation)
    {
        return StepReuseEvaluationResult::NotReusable {
            reason: "capability_denied",
            error_code: Some(ERR_AUTHORITY_DENIED_ON_RESUME),
            detail: format!(
                "Current live authority no longer permits the capabilities required by step {}/{}.",
                input.lane_id, input.step_key
            ),
        };
    }
    if let Some(ref recorded_sha) = entry.worktree_head_sha {
        let ok = input
            .worktree_status
            .is_some_and(|st| st.clean && st.current_head_sha.as_deref() == Some(recorded_sha.as_str()));
        if !ok {
            return StepReuseEvaluationResult::NotReusable {
                reason: "worktree_drift",
                error_code: Some(ERR_WORKTREE_DRIFT_DETECTED),
                detail: format!(
                    "Worktree drifted from recorded HEAD {recorded_sha} (clean={}, current={}).",
                    input.worktree_status.is_some_and(|s| s.clean),
                    input.worktree_status.and_then(|s| s.current_head_sha.as_deref()).unwrap_or("unknown")
                ),
            };
        }
    }
    StepReuseEvaluationResult::Reusable { entry: entry.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_shared::redaction::{clear_secret_group, register_secret_values};

    // rust-only
    #[test]
    fn a_registered_secret_is_redacted_at_any_depth_of_a_saved_payload() {
        let secret = "lin_api_Wm40rkYa81vDz2";
        register_secret_values("test:reuse", [secret]);
        let saved = redact_payload_recursively(&serde_json::json!({"a": [{"b": format!("x {secret}")}]}), 0);
        assert_eq!(saved, serde_json::json!({"a": [{"b": "x [REDACTED]"}]}));
        clear_secret_group("test:reuse");
    }
}
